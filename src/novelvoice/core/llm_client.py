"""DeepSeek 优先 + OpenAI 兼容异步 LLM 客户端与 JSON 容错解析。"""

from __future__ import annotations

import asyncio
import json
import logging
import random
import re
import time
import uuid
from dataclasses import dataclass
from typing import Any, Callable, Literal

import httpx

from novelvoice.core.models import LlmProfile, ProxySettings
from novelvoice.infra.config import ResourceCatalog
from novelvoice.infra.proxy import (
    RequestTraceCollector,
    ResolvedProxy,
    RouteStatusReport,
    apply_proxy_to_httpx_kwargs,
    format_route_suffix,
    inspect_client_proxy_for_url,
    mask_proxy_url,
    probe_proxy_endpoint,
    resolve_proxy_for_target,
)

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
    uses_proxy: bool = False
    proxy_url: str = ""
    peer_addr: str = ""
    verified_via_proxy: bool | None = None


@dataclass(frozen=True)
class LlmRequestEvent:
    """单次 LLM 请求（含每次发送/重试/完成/失败）的实时追踪事件。"""

    request_id: str
    step_label: str
    stage: str  # test | role_extract | annotate | chat
    status: Literal["sending", "retrying", "done", "failed"]
    model: str
    url: str
    attempt: int
    max_attempts: int
    proxy_mode: str
    uses_proxy: bool
    proxy_url: str
    route_reason: str
    started_at: float
    started_mono: float
    finished_at: float | None = None
    latency_ms: int = 0
    http_status: int | None = None
    prompt_tokens: int = 0
    cached_tokens: int = 0
    completion_tokens: int = 0
    peer_addr: str = ""
    verified_via_proxy: bool | None = None
    chapter_id: str = ""
    chunk_index: int = 0
    chunk_total: int = 0
    message: str = ""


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


def _resolve_httpx_proxy(proxy_settings: ProxySettings, target: str, target_url: str = "") -> tuple[str | None, bool]:
    resolved = resolve_proxy_for_target(
        proxy_settings,
        "llm" if target == "llm" else "fish",
        target_url=target_url,
    )
    if resolved.mode == "custom" or resolved.source == "system_socks":
        return resolved.effective_proxy, resolved.trust_env
    return None, resolved.trust_env


class LlmClient:
    """面向 DeepSeek 与 OpenAI 兼容协议的异步客户端。"""

    def __init__(
        self,
        profile: LlmProfile,
        api_key: str,
        catalog: ResourceCatalog,
        proxy_settings: ProxySettings | None = None,
        transport: httpx.AsyncBaseTransport | None = None,
        on_request_event: Callable[[LlmRequestEvent], None] | None = None,
        on_route_event: Callable[[RouteStatusReport], None] | None = None,
    ) -> None:
        self.profile = profile
        self.api_key = api_key.strip()
        self.catalog = catalog
        self.proxy_settings = proxy_settings or ProxySettings()
        self._transport = transport
        self._on_request_event = on_request_event
        self._on_route_event = on_route_event
        self._client: httpx.AsyncClient | None = None
        self.last_route_report: RouteStatusReport | None = None

    def resolved_proxy(self) -> ResolvedProxy:
        return resolve_proxy_for_target(
            self.proxy_settings,
            "llm",
            target_url=_build_chat_url(self.profile.base_url),
        )

    def _emit_request_event(self, event: LlmRequestEvent) -> None:
        if self._on_request_event is not None:
            try:
                self._on_request_event(event)
            except Exception:
                logger.debug("发射 LLM 请求追踪事件失败", exc_info=True)

    def _emit_route_report(self, report: RouteStatusReport) -> None:
        self.last_route_report = report
        if self._on_route_event is not None:
            try:
                self._on_route_event(report)
            except Exception:
                logger.debug("发射 LLM 路由报告失败", exc_info=True)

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
            resolved = self.resolved_proxy()
            if resolved.source == "invalid_custom":
                raise LlmError(f"LLM 自定义代理格式错误：{resolved.warning}", retryable=False)
            timeout_sec = max(self.profile.timeout_sec, 180) if self._is_thinking_enabled() else self.profile.timeout_sec
            conc = max(1, int(self.profile.concurrency))
            kwargs: dict[str, Any] = {
                "timeout": httpx.Timeout(connect=20.0, read=float(timeout_sec), write=30.0, pool=20.0),
                "limits": httpx.Limits(
                    max_connections=max(100, conc + 20),
                    max_keepalive_connections=max(20, conc + 10),
                ),
            }
            apply_proxy_to_httpx_kwargs(kwargs, resolved)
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
        step_label: str = "",
        stage: str = "chat",
        chapter_id: str = "",
        chunk_index: int = 0,
        chunk_total: int = 0,
    ) -> tuple[dict[str, Any], LlmResponse]:
        resp = await self.chat(
            messages,
            json_mode=self.profile.use_json_mode,
            max_tokens=max_tokens,
            reasoning_effort=reasoning_effort,
            step_label=step_label,
            stage=stage,
            chapter_id=chapter_id,
            chunk_index=chunk_index,
            chunk_total=chunk_total,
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
        step_label: str = "",
        stage: str = "chat",
        chapter_id: str = "",
        chunk_index: int = 0,
        chunk_total: int = 0,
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
        resolved = self.resolved_proxy()
        transport_uses_proxy, transport_proxy_str = inspect_client_proxy_for_url(client, url)
        effective_uses_proxy = resolved.uses_proxy or transport_uses_proxy
        effective_proxy_disp = resolved.display_proxy or mask_proxy_url(transport_proxy_str)

        req_label = step_label.strip() or f"LLM 请求（{self.profile.model}）"
        max_attempts = self.profile.max_retries + 1
        request_id = f"llm_{uuid.uuid4().hex[:10]}"

        last_exc: Exception | None = None
        for attempt in range(max_attempts):
            collector = RequestTraceCollector(resolved, transport_uses_proxy=transport_uses_proxy)
            started_at = time.time()
            t0 = time.perf_counter()

            self._emit_request_event(
                LlmRequestEvent(
                    request_id=request_id,
                    step_label=req_label,
                    stage=stage or "chat",
                    status="sending",
                    model=self.profile.model,
                    url=url,
                    attempt=attempt + 1,
                    max_attempts=max_attempts,
                    proxy_mode=resolved.mode,
                    uses_proxy=effective_uses_proxy,
                    proxy_url=effective_proxy_disp,
                    route_reason=resolved.reason,
                    started_at=started_at,
                    started_mono=t0,
                    chapter_id=chapter_id,
                    chunk_index=chunk_index,
                    chunk_total=chunk_total,
                    message=f"等待响应（第 {attempt + 1}/{max_attempts} 次）",
                )
            )
            logger.info(
                "[LLM] 发送 %s（第 %d/%d 次）model=%s | 路由=%s",
                req_label,
                attempt + 1,
                max_attempts,
                self.profile.model,
                resolved.detail_label(),
            )

            try:
                r = await client.post(url, json=payload, headers=headers, extensions={"trace": collector.trace})
                collector.capture_from_response(r)
            except httpx.TimeoutException as exc:
                latency_ms = int((time.perf_counter() - t0) * 1000)
                peer = collector.resolved_peer_display()
                verified = collector.verified_via_proxy()
                last_exc = LlmError(f"LLM 请求超时（第 {attempt + 1} 次）：{exc}", retryable=True)
                will_retry = attempt < self.profile.max_retries
                self._emit_route_report(
                    RouteStatusReport(
                        target="llm",
                        mode=resolved.mode,
                        uses_proxy=effective_uses_proxy,
                        proxy_url=effective_proxy_disp,
                        verified_via_proxy=verified,
                        peer_addr=peer,
                        latency_ms=latency_ms,
                        ok=False,
                        reason=resolved.reason,
                        detail=str(last_exc),
                        timestamp=time.time(),
                    )
                )
                self._emit_request_event(
                    LlmRequestEvent(
                        request_id=request_id,
                        step_label=req_label,
                        stage=stage or "chat",
                        status="retrying" if will_retry else "failed",
                        model=self.profile.model,
                        url=url,
                        attempt=attempt + 1,
                        max_attempts=max_attempts,
                        proxy_mode=resolved.mode,
                        uses_proxy=effective_uses_proxy,
                        proxy_url=effective_proxy_disp,
                        route_reason=resolved.reason,
                        started_at=started_at,
                        started_mono=t0,
                        finished_at=time.time(),
                        latency_ms=latency_ms,
                        peer_addr=peer,
                        verified_via_proxy=verified,
                        chapter_id=chapter_id,
                        chunk_index=chunk_index,
                        chunk_total=chunk_total,
                        message=f"超时，准备重试（{exc}）" if will_retry else str(last_exc),
                    )
                )
                if will_retry:
                    await asyncio.sleep(min(16.0, 2.0**attempt) + random.uniform(0.1, 0.5))
                    continue
                raise last_exc from exc
            except httpx.HTTPError as exc:
                latency_ms = int((time.perf_counter() - t0) * 1000)
                peer = collector.resolved_peer_display()
                verified = collector.verified_via_proxy()
                last_exc = LlmError(f"LLM 网络请求失败：{exc}", retryable=True)
                will_retry = attempt < self.profile.max_retries
                self._emit_route_report(
                    RouteStatusReport(
                        target="llm",
                        mode=resolved.mode,
                        uses_proxy=effective_uses_proxy,
                        proxy_url=effective_proxy_disp,
                        verified_via_proxy=verified,
                        peer_addr=peer,
                        latency_ms=latency_ms,
                        ok=False,
                        reason=resolved.reason,
                        detail=str(last_exc),
                        timestamp=time.time(),
                    )
                )
                self._emit_request_event(
                    LlmRequestEvent(
                        request_id=request_id,
                        step_label=req_label,
                        stage=stage or "chat",
                        status="retrying" if will_retry else "failed",
                        model=self.profile.model,
                        url=url,
                        attempt=attempt + 1,
                        max_attempts=max_attempts,
                        proxy_mode=resolved.mode,
                        uses_proxy=effective_uses_proxy,
                        proxy_url=effective_proxy_disp,
                        route_reason=resolved.reason,
                        started_at=started_at,
                        started_mono=t0,
                        finished_at=time.time(),
                        latency_ms=latency_ms,
                        peer_addr=peer,
                        verified_via_proxy=verified,
                        chapter_id=chapter_id,
                        chunk_index=chunk_index,
                        chunk_total=chunk_total,
                        message=f"网络失败，准备重试（{exc}）" if will_retry else str(last_exc),
                    )
                )
                if will_retry:
                    await asyncio.sleep(min(16.0, 2.0**attempt) + random.uniform(0.1, 0.5))
                    continue
                raise last_exc from exc

            latency_ms = int((time.perf_counter() - t0) * 1000)
            peer = collector.resolved_peer_display()
            verified = collector.verified_via_proxy()

            if r.status_code == 200:
                body = r.json()
                choices = body.get("choices") or []
                if not choices:
                    err_msg = "LLM 返回为空（缺少 choices 字段）"
                    self._emit_request_event(
                        LlmRequestEvent(
                            request_id=request_id,
                            step_label=req_label,
                            stage=stage or "chat",
                            status="failed",
                            model=self.profile.model,
                            url=url,
                            attempt=attempt + 1,
                            max_attempts=max_attempts,
                            proxy_mode=resolved.mode,
                            uses_proxy=effective_uses_proxy,
                            proxy_url=effective_proxy_disp,
                            route_reason=resolved.reason,
                            started_at=started_at,
                            started_mono=t0,
                            finished_at=time.time(),
                            latency_ms=latency_ms,
                            http_status=200,
                            peer_addr=peer,
                            verified_via_proxy=verified,
                            chapter_id=chapter_id,
                            chunk_index=chunk_index,
                            chunk_total=chunk_total,
                            message=err_msg,
                        )
                    )
                    raise LlmError(err_msg, status_code=200)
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
                resp_model = body.get("model", self.profile.model)
                self._emit_route_report(
                    RouteStatusReport(
                        target="llm",
                        mode=resolved.mode,
                        uses_proxy=effective_uses_proxy,
                        proxy_url=effective_proxy_disp,
                        verified_via_proxy=verified,
                        peer_addr=peer,
                        latency_ms=latency_ms,
                        ok=True,
                        reason=resolved.reason,
                        detail=f"HTTP 200 · {latency_ms} ms",
                        timestamp=time.time(),
                    )
                )
                self._emit_request_event(
                    LlmRequestEvent(
                        request_id=request_id,
                        step_label=req_label,
                        stage=stage or "chat",
                        status="done",
                        model=resp_model,
                        url=url,
                        attempt=attempt + 1,
                        max_attempts=max_attempts,
                        proxy_mode=resolved.mode,
                        uses_proxy=effective_uses_proxy,
                        proxy_url=effective_proxy_disp,
                        route_reason=resolved.reason,
                        started_at=started_at,
                        started_mono=t0,
                        finished_at=time.time(),
                        latency_ms=latency_ms,
                        http_status=200,
                        prompt_tokens=prompt_tokens,
                        cached_tokens=cached_tokens,
                        completion_tokens=completion_tokens,
                        peer_addr=peer,
                        verified_via_proxy=verified,
                        chapter_id=chapter_id,
                        chunk_index=chunk_index,
                        chunk_total=chunk_total,
                        message="响应成功",
                    )
                )
                logger.info(
                    "[LLM] 完成 %s | 耗时 %d ms | tokens=%d(缓存 %d)/%d | %s",
                    req_label,
                    latency_ms,
                    prompt_tokens,
                    cached_tokens,
                    completion_tokens,
                    format_route_suffix(resolved, peer_addr=peer, verified_via_proxy=verified),
                )
                return LlmResponse(
                    content=content,
                    model=resp_model,
                    prompt_tokens=prompt_tokens,
                    completion_tokens=completion_tokens,
                    cached_tokens=cached_tokens,
                    latency_ms=latency_ms,
                    uses_proxy=effective_uses_proxy,
                    proxy_url=effective_proxy_disp,
                    peer_addr=peer,
                    verified_via_proxy=verified,
                )

            err_snippet = r.text[:300]
            self._emit_route_report(
                RouteStatusReport(
                    target="llm",
                    mode=resolved.mode,
                    uses_proxy=effective_uses_proxy,
                    proxy_url=effective_proxy_disp,
                    verified_via_proxy=verified,
                    peer_addr=peer,
                    latency_ms=latency_ms,
                    ok=False,
                    reason=resolved.reason,
                    detail=f"HTTP {r.status_code}",
                    timestamp=time.time(),
                )
            )
            if r.status_code == 401:
                err_msg = "LLM 鉴权失败（401），请检查 API Key 是否正确。"
                self._emit_request_event(
                    LlmRequestEvent(
                        request_id=request_id,
                        step_label=req_label,
                        stage=stage or "chat",
                        status="failed",
                        model=self.profile.model,
                        url=url,
                        attempt=attempt + 1,
                        max_attempts=max_attempts,
                        proxy_mode=resolved.mode,
                        uses_proxy=effective_uses_proxy,
                        proxy_url=effective_proxy_disp,
                        route_reason=resolved.reason,
                        started_at=started_at,
                        started_mono=t0,
                        finished_at=time.time(),
                        latency_ms=latency_ms,
                        http_status=401,
                        peer_addr=peer,
                        verified_via_proxy=verified,
                        chapter_id=chapter_id,
                        chunk_index=chunk_index,
                        chunk_total=chunk_total,
                        message=err_msg,
                    )
                )
                raise LlmError(err_msg, status_code=401, retryable=False)
            if r.status_code == 402:
                err_msg = "LLM 账户余额不足（402），请先充值后再试。"
                self._emit_request_event(
                    LlmRequestEvent(
                        request_id=request_id,
                        step_label=req_label,
                        stage=stage or "chat",
                        status="failed",
                        model=self.profile.model,
                        url=url,
                        attempt=attempt + 1,
                        max_attempts=max_attempts,
                        proxy_mode=resolved.mode,
                        uses_proxy=effective_uses_proxy,
                        proxy_url=effective_proxy_disp,
                        route_reason=resolved.reason,
                        started_at=started_at,
                        started_mono=t0,
                        finished_at=time.time(),
                        latency_ms=latency_ms,
                        http_status=402,
                        peer_addr=peer,
                        verified_via_proxy=verified,
                        chapter_id=chapter_id,
                        chunk_index=chunk_index,
                        chunk_total=chunk_total,
                        message=err_msg,
                    )
                )
                raise LlmError(err_msg, status_code=402, retryable=False)
            if r.status_code == 400:
                # 若是 json_object 不被该第三方服务支持，自动降级重试一次
                if json_mode and "response_format" in payload:
                    payload.pop("response_format", None)
                    logger.warning("模型端点不支持 response_format=json_object，自动降级为纯文本 JSON 模式")
                    self._emit_request_event(
                        LlmRequestEvent(
                            request_id=request_id,
                            step_label=req_label,
                            stage=stage or "chat",
                            status="retrying",
                            model=self.profile.model,
                            url=url,
                            attempt=attempt + 1,
                            max_attempts=max_attempts,
                            proxy_mode=resolved.mode,
                            uses_proxy=effective_uses_proxy,
                            proxy_url=effective_proxy_disp,
                            route_reason=resolved.reason,
                            started_at=started_at,
                            started_mono=t0,
                            finished_at=time.time(),
                            latency_ms=latency_ms,
                            http_status=400,
                            peer_addr=peer,
                            verified_via_proxy=verified,
                            chapter_id=chapter_id,
                            chunk_index=chunk_index,
                            chunk_total=chunk_total,
                            message="不支持 json_object，降级纯文本 JSON 重试",
                        )
                    )
                    continue
                err_msg = f"LLM 参数错误（400）：{err_snippet}"
                self._emit_request_event(
                    LlmRequestEvent(
                        request_id=request_id,
                        step_label=req_label,
                        stage=stage or "chat",
                        status="failed",
                        model=self.profile.model,
                        url=url,
                        attempt=attempt + 1,
                        max_attempts=max_attempts,
                        proxy_mode=resolved.mode,
                        uses_proxy=effective_uses_proxy,
                        proxy_url=effective_proxy_disp,
                        route_reason=resolved.reason,
                        started_at=started_at,
                        started_mono=t0,
                        finished_at=time.time(),
                        latency_ms=latency_ms,
                        http_status=400,
                        peer_addr=peer,
                        verified_via_proxy=verified,
                        chapter_id=chapter_id,
                        chunk_index=chunk_index,
                        chunk_total=chunk_total,
                        message=err_msg,
                    )
                )
                raise LlmError(err_msg, status_code=400, retryable=False)
            if r.status_code in (429, 500, 502, 503, 504):
                last_exc = LlmError(
                    f"LLM 服务限流或暂时不可用（HTTP {r.status_code}）：{err_snippet}",
                    status_code=r.status_code,
                    retryable=True,
                )
                will_retry = attempt < self.profile.max_retries
                self._emit_request_event(
                    LlmRequestEvent(
                        request_id=request_id,
                        step_label=req_label,
                        stage=stage or "chat",
                        status="retrying" if will_retry else "failed",
                        model=self.profile.model,
                        url=url,
                        attempt=attempt + 1,
                        max_attempts=max_attempts,
                        proxy_mode=resolved.mode,
                        uses_proxy=effective_uses_proxy,
                        proxy_url=effective_proxy_disp,
                        route_reason=resolved.reason,
                        started_at=started_at,
                        started_mono=t0,
                        finished_at=time.time(),
                        latency_ms=latency_ms,
                        http_status=r.status_code,
                        peer_addr=peer,
                        verified_via_proxy=verified,
                        chapter_id=chapter_id,
                        chunk_index=chunk_index,
                        chunk_total=chunk_total,
                        message=f"HTTP {r.status_code}，退避重试中" if will_retry else str(last_exc),
                    )
                )
                if will_retry:
                    await asyncio.sleep(min(20.0, 2.0 ** (attempt + 1)) + random.uniform(0.1, 0.7))
                    continue
                raise last_exc

            err_msg = f"LLM 请求失败（HTTP {r.status_code}）：{err_snippet}"
            self._emit_request_event(
                LlmRequestEvent(
                    request_id=request_id,
                    step_label=req_label,
                    stage=stage or "chat",
                    status="failed",
                    model=self.profile.model,
                    url=url,
                    attempt=attempt + 1,
                    max_attempts=max_attempts,
                    proxy_mode=resolved.mode,
                    uses_proxy=effective_uses_proxy,
                    proxy_url=effective_proxy_disp,
                    route_reason=resolved.reason,
                    started_at=started_at,
                    started_mono=t0,
                    finished_at=time.time(),
                    latency_ms=latency_ms,
                    http_status=r.status_code,
                    peer_addr=peer,
                    verified_via_proxy=verified,
                    chapter_id=chapter_id,
                    chunk_index=chunk_index,
                    chunk_total=chunk_total,
                    message=err_msg,
                )
            )
            raise LlmError(err_msg, status_code=r.status_code)

        raise last_exc or LlmError("LLM 请求失败")

    async def test_connection(self) -> tuple[bool, str, int]:
        """发送最小连通性测试请求，返回 (是否成功, 说明文案含代理实连信息, 延迟 ms)。"""
        resolved = self.resolved_proxy()
        if resolved.source == "invalid_custom":
            return False, f"LLM 代理配置无效：{resolved.warning}", 0
        if self._transport is None and resolved.uses_proxy and resolved.effective_proxy:
            probe = await probe_proxy_endpoint(resolved.effective_proxy)
            if not probe.reachable:
                self._emit_route_report(
                    RouteStatusReport(
                        target="llm",
                        mode=resolved.mode,
                        uses_proxy=True,
                        proxy_url=resolved.display_proxy,
                        verified_via_proxy=False,
                        peer_addr="",
                        latency_ms=probe.latency_ms,
                        ok=False,
                        reason=resolved.reason,
                        detail=probe.message,
                        timestamp=time.time(),
                    )
                )
                return False, f"代理不可达：{probe.message}", probe.latency_ms

        messages = [
            {"role": "system", "content": "你是一个连通性检查助手，请只输出 JSON：{\"ok\": true}"},
            {"role": "user", "content": "ping"},
        ]
        try:
            test_max_tokens = 1024 if self._is_thinking_enabled() else 64
            data, resp = await self.chat_json(
                messages,
                max_tokens=test_max_tokens,
                step_label="LLM 连通性测试",
                stage="test",
            )
            ok = bool(data.get("ok", True))
            route_text = format_route_suffix(
                resolved,
                peer_addr=resp.peer_addr,
                verified_via_proxy=resp.verified_via_proxy,
            )
            warn_part = f"（提示：{resolved.warning}）" if resolved.warning else ""
            return ok, f"连接成功（模型：{resp.model}，延迟 {resp.latency_ms} ms · {route_text}）{warn_part}", resp.latency_ms
        except Exception as exc:
            route_text = format_route_suffix(resolved)
            return False, f"{exc}（当前路由：{route_text}）", 0
