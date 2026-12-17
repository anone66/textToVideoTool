"""Fish Audio REST API 异步客户端（严格模型枚举校验、s3-pro-free 约束与音色库检索）。"""

from __future__ import annotations

import logging
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable, Literal

import httpx

from novelvoice.core.models import FishSettings, ProxySettings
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

FishErrorKind = Literal["auth", "insufficient_balance", "rate_limit", "bad_request", "server", "network"]


class FishError(Exception):
    """Fish Audio 接口分类异常。"""

    def __init__(self, message: str, *, status_code: int | None = None, kind: FishErrorKind = "server") -> None:
        super().__init__(message)
        self.status_code = status_code
        self.kind = kind


@dataclass
class FishVoiceModel:
    id: str
    title: str
    description: str = ""
    author: str = ""
    languages: list[str] | None = None
    tags: list[str] | None = None
    like_count: int = 0
    task_count: int = 0
    sample_audio_url: str = ""


def _resolve_proxy(proxy_settings: ProxySettings, target_url: str = "") -> tuple[str | None, bool]:
    resolved = resolve_proxy_for_target(proxy_settings, "fish", target_url=target_url)
    if resolved.mode == "custom" or resolved.source == "system_socks":
        return resolved.effective_proxy, resolved.trust_env
    return None, resolved.trust_env


class FishAudioClient:
    """直调 Fish Audio REST API（/v1/tts、/model）。"""

    def __init__(
        self,
        api_key: str,
        settings: FishSettings,
        catalog: ResourceCatalog,
        proxy_settings: ProxySettings | None = None,
        transport: httpx.AsyncBaseTransport | None = None,
        on_route_event: Callable[[RouteStatusReport], None] | None = None,
    ) -> None:
        self.api_key = api_key.strip()
        self.settings = settings
        self.catalog = catalog
        self.proxy_settings = proxy_settings or ProxySettings()
        self._transport = transport
        self._on_route_event = on_route_event
        self._client: httpx.AsyncClient | None = None
        self.last_route_report: RouteStatusReport | None = None

    def resolved_proxy(self, target_url: str = "") -> ResolvedProxy:
        return resolve_proxy_for_target(
            self.proxy_settings,
            "fish",
            target_url=target_url or f"{self.settings.base_url.rstrip('/')}/v1/tts",
        )

    def _emit_route_report(self, report: RouteStatusReport) -> None:
        self.last_route_report = report
        if self._on_route_event is not None:
            try:
                self._on_route_event(report)
            except Exception:
                logger.debug("发射 Fish 路由报告失败", exc_info=True)

    def _get_client(self) -> httpx.AsyncClient:
        if self._client is None:
            resolved = self.resolved_proxy()
            if resolved.source == "invalid_custom":
                raise FishError(f"Fish 自定义代理格式错误：{resolved.warning}", kind="network")
            conc = max(1, int(self.settings.concurrency))
            kwargs: dict[str, Any] = {
                "timeout": httpx.Timeout(connect=20.0, read=120.0, write=30.0, pool=20.0),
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

    def _auth_headers(self, model_id: str | None = None) -> dict[str, str]:
        if not self.api_key:
            raise FishError("尚未配置 Fish Audio API Key，请先在设置页填写。", status_code=401, kind="auth")
        headers = {
            "Authorization": f"Bearer {self.api_key}",
            "Content-Type": "application/json",
        }
        if model_id is not None:
            # 严格校验枚举，避免拼写错误被服务端静默回退到 s2.1-pro
            if model_id not in self.catalog.valid_fish_model_ids():
                raise FishError(f"非法的 Fish 模型名：{model_id}", status_code=400, kind="bad_request")
            headers["model"] = model_id
        return headers

    def resolve_safe_latency(self, model_id: str, requested_latency: str) -> str:
        info = self.catalog.get_fish_model_info(model_id)
        allowed = info.get("allowed_latencies", ["normal", "balanced"])
        if requested_latency in allowed:
            return requested_latency
        return "normal"

    async def synthesize(
        self,
        *,
        text: str,
        reference_id: str = "",
        model_id: str | None = None,
        speed: float = 1.0,
        volume_db: float = 0.0,
        audio_format: str | None = None,
        mp3_bitrate: int | None = None,
        sample_rate: int | None = None,
        latency: str | None = None,
        normalize: bool | None = None,
        language: str | None = None,
        inline_dict_items: list[dict[str, object]] | None = None,
        quality_guard: bool | None = None,
        temperature: float | None = None,
        top_p: float | None = None,
    ) -> bytes:
        """调用 POST /v1/tts 合成单句音频，返回原始音频字节流。"""
        chosen_model = model_id or self.settings.model
        headers = self._auth_headers(chosen_model)
        safe_latency = self.resolve_safe_latency(chosen_model, latency or self.settings.latency)
        fmt = audio_format or self.settings.format

        eff_temp = max(0.1, min(1.0, float(self.settings.temperature if temperature is None else temperature)))
        eff_top_p = max(0.1, min(1.0, float(self.settings.top_p if top_p is None else top_p)))
        payload: dict[str, Any] = {
            "text": text,
            "format": fmt,
            "latency": safe_latency,
            "normalize": self.settings.normalize if normalize is None else normalize,
            "language": language or self.settings.language or "zh",
            "temperature": round(eff_temp, 2),
            "top_p": round(eff_top_p, 2),
            "prosody": {
                "speed": max(0.5, min(2.0, float(speed))),
                "volume": float(volume_db),
            },
        }
        if reference_id.strip():
            payload["reference_id"] = reference_id.strip()
        if fmt == "mp3":
            payload["mp3_bitrate"] = mp3_bitrate or self.settings.mp3_bitrate
        elif fmt == "wav":
            payload["sample_rate"] = sample_rate or self.settings.sample_rate

        if inline_dict_items:
            payload["pronunciation_dictionary"] = [{"items": inline_dict_items}]

        use_qg = self.settings.quality_guard if quality_guard is None else quality_guard
        if use_qg:
            payload["features"] = ["quality-guard"]

        url = f"{self.settings.base_url.rstrip('/')}/v1/tts"
        client = self._get_client()
        resolved = self.resolved_proxy(url)
        transport_uses_proxy, transport_proxy_str = inspect_client_proxy_for_url(client, url)
        effective_uses_proxy = resolved.uses_proxy or transport_uses_proxy
        effective_proxy_disp = resolved.display_proxy or mask_proxy_url(transport_proxy_str)
        collector = RequestTraceCollector(resolved, transport_uses_proxy=transport_uses_proxy)

        t0 = time.perf_counter()
        try:
            r = await client.post(url, json=payload, headers=headers, extensions={"trace": collector.trace})
            collector.capture_from_response(r)
        except httpx.TimeoutException as exc:
            ms = int((time.perf_counter() - t0) * 1000)
            self._emit_route_report(
                RouteStatusReport(
                    target="fish",
                    mode=resolved.mode,
                    uses_proxy=effective_uses_proxy,
                    proxy_url=effective_proxy_disp,
                    verified_via_proxy=collector.verified_via_proxy(),
                    peer_addr=collector.resolved_peer_display(),
                    latency_ms=ms,
                    ok=False,
                    reason=resolved.reason,
                    detail=f"TTS 超时：{exc}",
                    timestamp=time.time(),
                )
            )
            raise FishError(f"Fish Audio 请求超时：{exc}", kind="network") from exc
        except httpx.HTTPError as exc:
            ms = int((time.perf_counter() - t0) * 1000)
            self._emit_route_report(
                RouteStatusReport(
                    target="fish",
                    mode=resolved.mode,
                    uses_proxy=effective_uses_proxy,
                    proxy_url=effective_proxy_disp,
                    verified_via_proxy=collector.verified_via_proxy(),
                    peer_addr=collector.resolved_peer_display(),
                    latency_ms=ms,
                    ok=False,
                    reason=resolved.reason,
                    detail=f"TTS 网络异常：{exc}",
                    timestamp=time.time(),
                )
            )
            raise FishError(f"Fish Audio 网络异常：{exc}", kind="network") from exc

        ms = int((time.perf_counter() - t0) * 1000)
        peer = collector.resolved_peer_display()
        verified = collector.verified_via_proxy()
        self._emit_route_report(
            RouteStatusReport(
                target="fish",
                mode=resolved.mode,
                uses_proxy=effective_uses_proxy,
                proxy_url=effective_proxy_disp,
                verified_via_proxy=verified,
                peer_addr=peer,
                latency_ms=ms,
                ok=(r.status_code == 200),
                reason=resolved.reason,
                detail=f"POST /v1/tts HTTP {r.status_code} · {ms} ms",
                timestamp=time.time(),
            )
        )
        logger.debug(
            "[Fish] POST /v1/tts HTTP %d | %d ms | %s",
            r.status_code,
            ms,
            format_route_suffix(resolved, peer_addr=peer, verified_via_proxy=verified),
        )

        if r.status_code == 200:
            if not r.content:
                raise FishError("Fish Audio 返回了空音频内容", status_code=200, kind="server")
            return r.content

        err_msg = r.text[:300]
        if r.status_code == 401:
            raise FishError("Fish Audio API Key 无效或已过期（401），请检查设置。", status_code=401, kind="auth")
        if r.status_code == 402:
            raise FishError(
                "Fish Audio 账户余额不足（402）。请充值，或在设置中切换为免费模型 s3-pro-free。",
                status_code=402,
                kind="insufficient_balance",
            )
        if r.status_code == 429:
            raise FishError(
                f"Fish Audio 触发并发或免费层限流（429）：{err_msg}",
                status_code=429,
                kind="rate_limit",
            )
        if r.status_code == 400:
            raise FishError(f"Fish Audio 请求参数错误（400）：{err_msg}", status_code=400, kind="bad_request")

        raise FishError(f"Fish Audio 服务异常（HTTP {r.status_code}）：{err_msg}", status_code=r.status_code, kind="server")

    async def list_models(
        self,
        *,
        title: str = "",
        tag: str = "",
        language: str = "zh",
        self_only: bool = False,
        sort_by: str = "task_count",
        page_number: int = 1,
        page_size: int = 20,
    ) -> tuple[int, list[FishVoiceModel]]:
        """检索 Fish Audio 公共或个人中文音色列表（GET /model）。"""
        headers = self._auth_headers(None)
        headers.pop("Content-Type", None)
        params: dict[str, Any] = {
            "page_number": page_number,
            "page_size": page_size,
            "sort_by": sort_by,
        }
        if title.strip():
            params["title"] = title.strip()
        if tag.strip():
            params["tag"] = tag.strip()
        if language.strip() and not self_only:
            params["language"] = language.strip()
        if self_only:
            params["self"] = "true"

        url = f"{self.settings.base_url.rstrip('/')}/model"
        client = self._get_client()
        resolved = self.resolved_proxy(url)
        transport_uses_proxy, transport_proxy_str = inspect_client_proxy_for_url(client, url)
        effective_uses_proxy = resolved.uses_proxy or transport_uses_proxy
        effective_proxy_disp = resolved.display_proxy or mask_proxy_url(transport_proxy_str)
        collector = RequestTraceCollector(resolved, transport_uses_proxy=transport_uses_proxy)

        t0 = time.perf_counter()
        try:
            r = await client.get(url, params=params, headers=headers, extensions={"trace": collector.trace})
            collector.capture_from_response(r)
        except httpx.HTTPError as exc:
            ms = int((time.perf_counter() - t0) * 1000)
            self._emit_route_report(
                RouteStatusReport(
                    target="fish",
                    mode=resolved.mode,
                    uses_proxy=effective_uses_proxy,
                    proxy_url=effective_proxy_disp,
                    verified_via_proxy=collector.verified_via_proxy(),
                    peer_addr=collector.resolved_peer_display(),
                    latency_ms=ms,
                    ok=False,
                    reason=resolved.reason,
                    detail=f"GET /model 失败：{exc}",
                    timestamp=time.time(),
                )
            )
            raise FishError(f"获取音色列表网络失败：{exc}", kind="network") from exc

        ms = int((time.perf_counter() - t0) * 1000)
        self._emit_route_report(
            RouteStatusReport(
                target="fish",
                mode=resolved.mode,
                uses_proxy=effective_uses_proxy,
                proxy_url=effective_proxy_disp,
                verified_via_proxy=collector.verified_via_proxy(),
                peer_addr=collector.resolved_peer_display(),
                latency_ms=ms,
                ok=(r.status_code == 200),
                reason=resolved.reason,
                detail=f"GET /model HTTP {r.status_code} · {ms} ms",
                timestamp=time.time(),
            )
        )

        if r.status_code == 401:
            raise FishError("Fish Audio API Key 无效（401）", status_code=401, kind="auth")
        if r.status_code != 200:
            raise FishError(f"获取音色列表失败（HTTP {r.status_code}）：{r.text[:200]}", status_code=r.status_code)

        body = r.json()
        total = int(body.get("total") or 0)
        items: list[FishVoiceModel] = []
        for raw in body.get("items") or []:
            samples = raw.get("samples") or []
            sample_url = ""
            if samples and isinstance(samples[0], dict):
                sample_url = str(samples[0].get("audio") or "")
            author_obj = raw.get("author") or {}
            author_name = str(author_obj.get("nickname") or "") if isinstance(author_obj, dict) else ""
            items.append(
                FishVoiceModel(
                    id=str(raw.get("_id") or raw.get("id") or ""),
                    title=str(raw.get("title") or "未命名音色"),
                    description=str(raw.get("description") or ""),
                    author=author_name,
                    languages=list(raw.get("languages") or []),
                    tags=list(raw.get("tags") or []),
                    like_count=int(raw.get("like_count") or 0),
                    task_count=int(raw.get("task_count") or 0),
                    sample_audio_url=sample_url,
                )
            )
        return total, items

    async def download_sample_audio(self, sample_url: str, dest_path: Path) -> Path:
        """下载音色库官方示例音频到本地缓存文件（不消耗 TTS 额度）。"""
        url = sample_url.strip()
        if not url:
            raise FishError("该音色未提供官方示例音频链接", status_code=400, kind="bad_request")
        if dest_path.is_file() and dest_path.stat().st_size > 200:
            return dest_path

        client = self._get_client()
        try:
            r = await client.get(url, follow_redirects=True)
        except httpx.HTTPError as exc:
            raise FishError(f"下载示例音频失败：{exc}", kind="network") from exc

        if r.status_code != 200 or not r.content:
            raise FishError(f"示例音频无法下载（HTTP {r.status_code}）", status_code=r.status_code)

        dest_path.parent.mkdir(parents=True, exist_ok=True)
        tmp = dest_path.with_suffix(dest_path.suffix + ".tmp")
        tmp.write_bytes(r.content)
        tmp.replace(dest_path)
        return dest_path

    async def test_connection(self) -> tuple[bool, str, int]:
        """不消耗 TTS 额度，通过 GET /model 验证 API Key 连通性与代理生效状态。"""
        resolved = self.resolved_proxy(f"{self.settings.base_url.rstrip('/')}/model")
        if resolved.source == "invalid_custom":
            return False, f"Fish 代理配置无效：{resolved.warning}", 0
        if self._transport is None and resolved.uses_proxy and resolved.effective_proxy:
            probe = await probe_proxy_endpoint(resolved.effective_proxy)
            if not probe.reachable:
                self._emit_route_report(
                    RouteStatusReport(
                        target="fish",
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

        t0 = time.perf_counter()
        try:
            total, _ = await self.list_models(page_size=1, language="zh")
            ms = int((time.perf_counter() - t0) * 1000)
            rep = self.last_route_report
            route_text = format_route_suffix(
                resolved,
                peer_addr=rep.peer_addr if rep else "",
                verified_via_proxy=rep.verified_via_proxy if rep else None,
            )
            warn_part = f"（提示：{resolved.warning}）" if resolved.warning else ""
            return True, f"Fish Audio 连接正常（可用中文音色 {total} 个，延迟 {ms} ms · {route_text}）{warn_part}", ms
        except Exception as exc:
            route_text = format_route_suffix(resolved)
            return False, f"{exc}（当前路由：{route_text}）", 0
