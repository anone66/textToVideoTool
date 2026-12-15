"""DeepSeek 优先 + OpenAI 兼容异步 LLM 客户端与 JSON 容错解析。"""

from __future__ import annotations

import asyncio
import json
import logging
import random
import re
import time
from dataclasses import dataclass
from typing import Any

import httpx

from novelvoice.core.models import LlmProfile, ProxySettings
from novelvoice.infra.config import ResourceCatalog

logger = logging.getLogger(__name__)

_THINK_TAG_RE = re.compile(r"<think>.*?</think>", re.DOTALL)
_CODE_FENCE_RE = re.compile(r"```(?:json)?\s*(.*?)```", re.DOTALL | re.IGNORECASE)


class LlmError(Exception):
    """LLM 调用业务异常（带可读中文说明与状态码）。"""

    def __init__(self, message: str, status_code: int | None = None, retryable: bool = False) -> None:
        super().__init__(message)
        self.status_code = status_code
        self.retryable = retryable


@dataclass
class LlmResponse:
    content: str
    model: str
    prompt_tokens: int = 0
    completion_tokens: int = 0
    cached_tokens: int = 0
    latency_ms: int = 0


def extract_and_repair_json(raw_text: str) -> dict[str, Any]:
    """从 LLM 输出中提取并尽可能修复 JSON 对象。"""
    cleaned = _THINK_TAG_RE.sub("", raw_text).strip()
    fence = _CODE_FENCE_RE.search(cleaned)
    if fence:
        cleaned = fence.group(1).strip()

    # 1. 直接解析
    try:
        parsed = json.loads(cleaned)
        if isinstance(parsed, dict):
            return parsed
    except json.JSONDecodeError:
        pass

    # 2. 提取最外层花括号
    first_brace = cleaned.find("{")
    last_brace = cleaned.rfind("}")
    if first_brace != -1 and last_brace > first_brace:
        candidate = cleaned[first_brace : last_brace + 1]
        try:
            parsed = json.loads(candidate)
            if isinstance(parsed, dict):
                return parsed
        except json.JSONDecodeError:
            cleaned = candidate

    # 3. 轻度截断补全（去掉末尾悬挂逗号并补齐未闭合括号）
    if first_brace != -1:
        snippet = cleaned[first_brace:].rstrip()
        # 移除末尾不完整属性/逗号
        snippet = re.sub(r",\s*$", "", snippet)
        stack: list[str] = []
        in_str = False
        escaped = False
        for ch in snippet:
            if escaped:
                escaped = False
                continue
            if ch == "\\" and in_str:
                escaped = True
                continue
            if ch == '"':
                in_str = not in_str
                continue
            if not in_str:
                if ch in "{[":
                    stack.append("}" if ch == "{" else "]")
                elif ch in "}]" and stack and stack[-1] == ch:
                    stack.pop()
        if in_str:
            snippet += '"'
        snippet = re.sub(r",\s*$", "", snippet)
        repaired = snippet + "".join(reversed(stack))
        try:
            parsed = json.loads(repaired)
            if isinstance(parsed, dict):
                return parsed
        except json.JSONDecodeError:
            pass

    raise ValueError(f"无法将模型返回解析为合法 JSON（前 200 字）：{raw_text[:200]}")


def _build_chat_url(base_url: str) -> str:
    base = base_url.rstrip("/")
    if base.endswith("/chat/completions"):
        return base
    return f"{base}/chat/completions"


def _resolve_httpx_proxy(proxy_settings: ProxySettings, target: str) -> tuple[str | None, bool]:
    if proxy_settings.mode == "none":
        return None, False
    if proxy_settings.mode == "custom":
        url = proxy_settings.llm_proxy if target == "llm" else proxy_settings.fish_proxy
        return (url.strip() or None), False
    return None, True


class LlmClient:
    """面向 DeepSeek 与 OpenAI 兼容协议的异步客户端。"""

    def __init__(
        self,
        profile: LlmProfile,
        api_key: str,
        catalog: ResourceCatalog,
        proxy_settings: ProxySettings | None = None,
        transport: httpx.AsyncBaseTransport | None = None,
    ) -> None:
        self.profile = profile
        self.api_key = api_key.strip()
        self.catalog = catalog
        self.proxy_settings = proxy_settings or ProxySettings()
        self._transport = transport
        self._client: httpx.AsyncClient | None = None

    def _effective_reasoning_effort(self, override: str | None = None) -> str | None:
        raw = override if override is not None else self.profile.reasoning_effort
        if raw is None:
            return None
        cleaned = str(raw).strip()
        return cleaned or None

    def _is_thinking_enabled(self, effort: str | None = None) -> bool:
        resolved = self._effective_reasoning_effort(effort)
        if resolved and resolved.lower() != "none":
            return True
        return self.catalog.is_reasoning_model(self.profile.model)

    def _get_client(self) -> httpx.AsyncClient:
        if self._client is None:
            proxy_url, trust_env = _resolve_httpx_proxy(self.proxy_settings, "llm")
            timeout_sec = max(self.profile.timeout_sec, 180) if self._is_thinking_enabled() else self.profile.timeout_sec
            conc = max(1, int(self.profile.concurrency))
            kwargs: dict[str, Any] = {
                "timeout": httpx.Timeout(connect=20.0, read=float(timeout_sec), write=30.0, pool=20.0),
                "limits": httpx.Limits(
                    max_connections=max(100, conc + 20),
                    max_keepalive_connections=max(20, conc + 10),
                ),
                "trust_env": trust_env,
            }
            if proxy_url:
                kwargs["proxy"] = proxy_url
            if self._transport is not None:
                kwargs["transport"] = self._transport
            self._client = httpx.AsyncClient(**kwargs)
        return self._client

    async def aclose(self) -> None:
        if self._client is not None:
            await self._client.aclose()
            self._client = None

    async def chat_json(
        self,
        messages: list[dict[str, str]],
        *,
        max_tokens: int | None = None,
        reasoning_effort: str | None = None,
    ) -> tuple[dict[str, Any], LlmResponse]:
        resp = await self.chat(
            messages,
            json_mode=self.profile.use_json_mode,
            max_tokens=max_tokens,
            reasoning_effort=reasoning_effort,
        )
        data = extract_and_repair_json(resp.content)
        return data, resp

    async def chat(
        self,
        messages: list[dict[str, str]],
        *,
        json_mode: bool = False,
        max_tokens: int | None = None,
        reasoning_effort: str | None = None,
    ) -> LlmResponse:
        if not self.api_key and "127.0.0.1" not in self.profile.base_url and "localhost" not in self.profile.base_url:
            raise LlmError("尚未配置 LLM API Key，请先在设置页填写。", status_code=401, retryable=False)

        is_reasoning = self.catalog.is_reasoning_model(self.profile.model)
        effort = self._effective_reasoning_effort(reasoning_effort)
        payload: dict[str, Any] = {
            "model": self.profile.model,
            "messages": messages,
            "max_tokens": max_tokens or self.profile.max_tokens,
        }
        # DeepSeek reasoner 等推理模型不支持 temperature 参数，自动屏蔽防止 400
        if not is_reasoning:
            payload["temperature"] = self.profile.temperature
        if json_mode and not is_reasoning:
            payload["response_format"] = {"type": "json_object"}
        if effort is not None:
            payload["reasoning_effort"] = effort

        headers = {
            "Content-Type": "application/json",
            **self.profile.extra_headers,
        }
        if self.api_key:
            headers["Authorization"] = f"Bearer {self.api_key}"

        url = _build_chat_url(self.profile.base_url)
        client = self._get_client()

        last_exc: Exception | None = None
        for attempt in range(self.profile.max_retries + 1):
            t0 = time.perf_counter()
            try:
                r = await client.post(url, json=payload, headers=headers)
            except httpx.TimeoutException as exc:
                last_exc = LlmError(f"LLM 请求超时（第 {attempt + 1} 次）：{exc}", retryable=True)
                if attempt < self.profile.max_retries:
                    await asyncio.sleep(min(16.0, 2.0**attempt) + random.uniform(0.1, 0.5))
                    continue
                raise last_exc from exc
            except httpx.HTTPError as exc:
                last_exc = LlmError(f"LLM 网络请求失败：{exc}", retryable=True)
                if attempt < self.profile.max_retries:
                    await asyncio.sleep(min(16.0, 2.0**attempt) + random.uniform(0.1, 0.5))
                    continue
                raise last_exc from exc

            latency_ms = int((time.perf_counter() - t0) * 1000)

            if r.status_code == 200:
                body = r.json()
                choices = body.get("choices") or []
                if not choices:
                    raise LlmError("LLM 返回为空（缺少 choices 字段）", status_code=200)
                content = (choices[0].get("message") or {}).get("content") or ""
                usage = body.get("usage") or {}
                prompt_tokens = int(usage.get("prompt_tokens") or 0)
                completion_tokens = int(usage.get("completion_tokens") or 0)
                # DeepSeek 返回 prompt_cache_hit_tokens，OpenAI 返回 prompt_tokens_details.cached_tokens
                cached_tokens = int(
                    usage.get("prompt_cache_hit_tokens")
                    or (usage.get("prompt_tokens_details") or {}).get("cached_tokens")
                    or 0
                )
                return LlmResponse(
                    content=content,
                    model=body.get("model", self.profile.model),
                    prompt_tokens=prompt_tokens,
                    completion_tokens=completion_tokens,
                    cached_tokens=cached_tokens,
                    latency_ms=latency_ms,
                )

            err_snippet = r.text[:300]
            if r.status_code == 401:
                raise LlmError("LLM 鉴权失败（401），请检查 API Key 是否正确。", status_code=401, retryable=False)
            if r.status_code == 402:
                raise LlmError("LLM 账户余额不足（402），请先充值后再试。", status_code=402, retryable=False)
            if r.status_code == 400:
                # 若是 json_object 不被该第三方服务支持，自动降级重试一次
                if json_mode and "response_format" in payload:
                    payload.pop("response_format", None)
                    logger.warning("模型端点不支持 response_format=json_object，自动降级为纯文本 JSON 模式")
                    continue
                raise LlmError(f"LLM 参数错误（400）：{err_snippet}", status_code=400, retryable=False)
            if r.status_code in (429, 500, 502, 503, 504):
                last_exc = LlmError(
                    f"LLM 服务限流或暂时不可用（HTTP {r.status_code}）：{err_snippet}",
                    status_code=r.status_code,
                    retryable=True,
                )
                if attempt < self.profile.max_retries:
                    await asyncio.sleep(min(20.0, 2.0 ** (attempt + 1)) + random.uniform(0.1, 0.7))
                    continue
                raise last_exc

            raise LlmError(f"LLM 请求失败（HTTP {r.status_code}）：{err_snippet}", status_code=r.status_code)

        raise last_exc or LlmError("LLM 请求失败")

    async def test_connection(self) -> tuple[bool, str, int]:
        """发送最小连通性测试请求，返回 (是否成功, 说明文案, 延迟 ms)。"""
        messages = [
            {"role": "system", "content": "你是一个连通性检查助手，请只输出 JSON：{\"ok\": true}"},
            {"role": "user", "content": "ping"},
        ]
        try:
            test_max_tokens = 1024 if self._is_thinking_enabled() else 64
            data, resp = await self.chat_json(messages, max_tokens=test_max_tokens)
            ok = bool(data.get("ok", True))
            return ok, f"连接成功（模型：{resp.model}，延迟 {resp.latency_ms} ms）", resp.latency_ms
        except Exception as exc:
            return False, str(exc), 0
