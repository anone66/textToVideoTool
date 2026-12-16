"""统一代理 URL 规范化、系统/自定义代理解析、Socket 级实连校验与诊断工具。"""

from __future__ import annotations

import asyncio
import time
from dataclasses import dataclass
from typing import Any, Callable, Literal
from urllib.parse import urlsplit, urlunsplit
from urllib.request import getproxies

import httpx

from novelvoice.core.models import ProxySettings

ProxyTarget = Literal["llm", "fish", "update"]

_SUPPORTED_SCHEMES = {"http", "https", "socks5", "socks5h"}


def normalize_proxy_url(raw: str) -> str:
    """规范化用户输入的代理地址：去空白、修全角冒号、补默认 http://、兼容 socks://。"""
    text = (raw or "").strip().replace("：", ":")
    if not text:
        return ""
    if "://" not in text:
        text = f"http://{text}"
    parsed = urlsplit(text)
    scheme = parsed.scheme.lower()
    if scheme == "socks":
        scheme = "socks5"
    if scheme not in _SUPPORTED_SCHEMES:
        raise ValueError(
            f"不支持的代理协议「{parsed.scheme}」，仅支持 http://、https://、socks5:// 或 socks5h://"
        )
    if not parsed.hostname:
        raise ValueError(f"代理地址缺少主机名：{raw}")
    netloc = parsed.netloc
    return urlunsplit((scheme, netloc, parsed.path.rstrip("/"), "", ""))


def mask_proxy_url(url: str | None) -> str:
    """脱敏显示代理 URL（隐藏账密中的密码）。"""
    if not url:
        return ""
    try:
        parsed = urlsplit(url)
        if parsed.password:
            user = parsed.username or ""
            host = parsed.hostname or ""
            if ":" in host and not host.startswith("["):
                host = f"[{host}]"
            port = f":{parsed.port}" if parsed.port else ""
            netloc = f"{user}:***@{host}{port}"
            return urlunsplit((parsed.scheme, netloc, parsed.path, "", ""))
    except Exception:
        pass
    return url


def proxy_host_port(url: str | None) -> tuple[str, int] | None:
    """解析代理 URL 的 (host, port)。"""
    if not url:
        return None
    try:
        parsed = urlsplit(url)
        host = parsed.hostname
        if not host:
            return None
        if parsed.port is not None:
            return host, int(parsed.port)
        default_ports = {"http": 80, "https": 443, "socks5": 1080, "socks5h": 1080}
        return host, default_ports.get(parsed.scheme.lower(), 8080)
    except Exception:
        return None


def inspect_system_proxies() -> dict[str, str]:
    """读取当前系统的环境变量与系统注册表/系统设置代理（经脱敏处理）。"""
    raw = getproxies()
    result: dict[str, str] = {}
    for k, v in raw.items():
        if v:
            result[str(k).lower()] = str(v).strip()
    return result


@dataclass(frozen=True)
class ResolvedProxy:
    """针对某一具体目标（LLM / Fish / Update）的最终代理路由解析结果。"""

    target: ProxyTarget
    mode: Literal["system", "none", "custom"]
    effective_proxy: str | None
    trust_env: bool
    uses_proxy: bool
    source: str
    reason: str
    warning: str = ""
    raw_configured: str = ""

    @property
    def display_proxy(self) -> str:
        return mask_proxy_url(self.effective_proxy)

    def short_label(self) -> str:
        if self.uses_proxy and self.effective_proxy:
            hp = proxy_host_port(self.effective_proxy)
            if hp:
                scheme = urlsplit(self.effective_proxy).scheme
                return f"代理 {scheme}://{hp[0]}:{hp[1]}"
            return f"代理 {self.display_proxy}"
        return "直连"

    def detail_label(self) -> str:
        if self.uses_proxy and self.effective_proxy:
            return f"代理 {self.display_proxy}（{self.reason}）"
        return f"直连（{self.reason}）"


def _match_httpx_env_proxy(target_url: str, sys_proxies: dict[str, str]) -> tuple[str | None, str]:
    """按 httpx 规则匹配系统代理（并补齐 Windows 注册表仅配置 socks=... 的场景）。"""
    if not sys_proxies:
        return None, "未检测到系统代理"

    # 1. 复刻 httpx get_environment_proxies + URLPattern 匹配（含 NO_PROXY 判定）
    env_mounts = httpx._utils.get_environment_proxies()
    fallback_socks = ""
    if "socks" in sys_proxies and not any(k in env_mounts for k in ("all://", "https://", "http://")):
        try:
            raw_socks = sys_proxies["socks"].strip()
            if "://" not in raw_socks:
                raw_socks = f"socks5://{raw_socks}"
            fallback_socks = normalize_proxy_url(raw_socks)
            env_mounts["all://"] = fallback_socks
        except ValueError:
            fallback_socks = ""

    if not env_mounts:
        return None, "未检测到可用系统代理（或 NO_PROXY=*）"

    url_to_check = target_url.strip() or "https://example.com"
    if "://" not in url_to_check:
        url_to_check = f"https://{url_to_check}"
    parsed_target = httpx.URL(url_to_check)

    patterns = sorted(
        ((httpx._utils.URLPattern(k), v) for k, v in env_mounts.items()),
        key=lambda item: item[0],
    )
    for pattern, proxy_val in patterns:
        if pattern.matches(parsed_target):
            if proxy_val is None:
                return None, "命中系统 NO_PROXY 规则"
            try:
                norm = normalize_proxy_url(proxy_val)
            except ValueError:
                return None, f"系统代理格式无效：{proxy_val}"
            src = "系统 SOCKS 代理" if (fallback_socks and norm == fallback_socks) else "系统代理"
            return norm, src

    return None, "当前目标地址未匹配系统代理"


def resolve_proxy_for_target(
    proxy_settings: ProxySettings | None,
    target: ProxyTarget,
    target_url: str = "",
) -> ResolvedProxy:
    """统一解析目标请求最终将使用的代理，返回完整说明与潜在配置警告。"""
    ps = proxy_settings or ProxySettings()
    if target == "llm":
        raw_custom = (ps.llm_proxy or "").strip()
    elif target == "fish":
        raw_custom = (ps.fish_proxy or "").strip()
    else:
        raw_custom = (ps.fish_proxy or ps.llm_proxy or "").strip()

    if ps.mode == "none":
        warn = (
            "已填写自定义代理地址，但当前模式为「直连」，自定义代理未启用。"
            if raw_custom
            else ""
        )
        return ResolvedProxy(
            target=target,
            mode="none",
            effective_proxy=None,
            trust_env=False,
            uses_proxy=False,
            source="direct_mode",
            reason="已设为直连模式",
            warning=warn,
            raw_configured=raw_custom,
        )

    if ps.mode == "custom":
        if not raw_custom:
            return ResolvedProxy(
                target=target,
                mode="custom",
                effective_proxy=None,
                trust_env=False,
                uses_proxy=False,
                source="direct_empty_custom",
                reason="自定义模式但未填地址",
                warning="",
                raw_configured="",
            )
        try:
            norm = normalize_proxy_url(raw_custom)
        except ValueError as exc:
            return ResolvedProxy(
                target=target,
                mode="custom",
                effective_proxy=None,
                trust_env=False,
                uses_proxy=False,
                source="invalid_custom",
                reason=f"代理格式错误：{exc}",
                warning=str(exc),
                raw_configured=raw_custom,
            )
        return ResolvedProxy(
            target=target,
            mode="custom",
            effective_proxy=norm,
            trust_env=False,
            uses_proxy=True,
            source="custom",
            reason="自定义代理",
            warning="",
            raw_configured=raw_custom,
        )

    # mode == "system"
    sys_proxies = inspect_system_proxies()
    matched, reason = _match_httpx_env_proxy(target_url, sys_proxies)
    warn = (
        "已填写自定义代理地址，但当前模式为「跟随系统代理」，下方自定义地址不会生效；请切换为「自定义代理」。"
        if raw_custom
        else ""
    )
    # 若仅命中 Windows 注册表 socks=...，httpx 的 trust_env=True 无法识别该键，需显式传入 proxy
    use_explicit_socks = matched is not None and reason == "系统 SOCKS 代理"
    return ResolvedProxy(
        target=target,
        mode="system",
        effective_proxy=matched,
        trust_env=not use_explicit_socks,
        uses_proxy=matched is not None,
        source="system_socks" if use_explicit_socks else ("system" if matched else "direct_no_system_proxy"),
        reason=reason,
        warning=warn,
        raw_configured=raw_custom,
    )


def apply_proxy_to_httpx_kwargs(kwargs: dict[str, Any], resolved: ResolvedProxy) -> dict[str, Any]:
    """将 ResolvedProxy 应用到 httpx.AsyncClient 构造参数中。"""
    kwargs["trust_env"] = resolved.trust_env
    if resolved.effective_proxy and (resolved.mode == "custom" or resolved.source == "system_socks"):
        kwargs["proxy"] = resolved.effective_proxy
    return kwargs


def inspect_client_proxy_for_url(client: httpx.AsyncClient, url: str) -> tuple[bool, str]:
    """检查 httpx.AsyncClient 对特定 URL 实际选中的 transport 是否为代理连接池。"""
    try:
        transport = client._transport_for_url(httpx.URL(url))  # noqa: SLF001
        pool = getattr(transport, "_pool", None)
        if pool is not None:
            cls_name = type(pool).__name__
            if "Proxy" in cls_name:
                proxy_url_obj = getattr(pool, "_proxy_url", None)
                if proxy_url_obj is not None:
                    scheme = proxy_url_obj.scheme.decode("ascii", "ignore") if isinstance(proxy_url_obj.scheme, bytes) else str(proxy_url_obj.scheme)
                    host = proxy_url_obj.host.decode("ascii", "ignore") if isinstance(proxy_url_obj.host, bytes) else str(proxy_url_obj.host)
                    port = proxy_url_obj.port
                    return True, f"{scheme}://{host}:{port}" if port else f"{scheme}://{host}"
                return True, cls_name
    except Exception:
        pass
    return False, ""


class RequestTraceCollector:
    """通过 httpcore trace 钩子捕获本次请求实际建立/复用的 TCP 对端地址与隧道状态。"""

    def __init__(self, resolved: ResolvedProxy, transport_uses_proxy: bool = False) -> None:
        self.resolved = resolved
        self.transport_uses_proxy = transport_uses_proxy
        self.tcp_host: str = ""
        self.tcp_port: int | None = None
        self.peer_addr: str = ""
        self.via_tunnel: bool = False
        self.connect_fired: bool = False

    async def trace(self, event_name: str, info: dict[str, Any]) -> None:
        if event_name == "connection.connect_tcp.started":
            self.connect_fired = True
            host = info.get("host")
            port = info.get("port")
            if host:
                self.tcp_host = str(host)
            if port is not None:
                try:
                    self.tcp_port = int(port)
                except (TypeError, ValueError):
                    pass
        elif event_name == "connection.connect_tcp.complete":
            stream = info.get("return_value")
            self._extract_stream_peer(stream)
        elif event_name.startswith("proxy.connect_tunnel"):
            self.via_tunnel = True

    def _extract_stream_peer(self, stream: Any) -> None:
        if stream is None or not hasattr(stream, "get_extra_info"):
            return
        try:
            addr = stream.get_extra_info("server_addr")
            if isinstance(addr, tuple) and len(addr) >= 2:
                self.peer_addr = f"{addr[0]}:{addr[1]}"
        except Exception:
            pass

    def capture_from_response(self, response: httpx.Response) -> None:
        if not self.peer_addr:
            stream = response.extensions.get("network_stream")
            self._extract_stream_peer(stream)

    def resolved_peer_display(self) -> str:
        if self.peer_addr:
            return self.peer_addr
        if self.tcp_host and self.tcp_port is not None:
            return f"{self.tcp_host}:{self.tcp_port}"
        return ""

    def verified_via_proxy(self) -> bool | None:
        """返回实测是否经过代理：True=确认走代理，False=确认直连，None=无法判定（如 MockTransport）。"""
        if self.via_tunnel:
            return True
        proxy_hp = proxy_host_port(self.resolved.effective_proxy)
        if proxy_hp is not None:
            p_host, p_port = proxy_hp
            if self.tcp_host and self.tcp_port is not None:
                if self.tcp_port == p_port and (
                    self.tcp_host == p_host
                    or (p_host in ("localhost", "127.0.0.1", "::1") and self.tcp_host in ("localhost", "127.0.0.1", "::1"))
                ):
                    return True
            if self.peer_addr:
                if self.peer_addr.endswith(f":{p_port}") and (
                    self.peer_addr.startswith(f"{p_host}:")
                    or (
                        p_host in ("localhost", "127.0.0.1", "::1")
                        and self.peer_addr.startswith(("127.0.0.1:", "::1:"))
                    )
                ):
                    return True
        if self.transport_uses_proxy:
            return True
        if self.peer_addr or self.connect_fired:
            return False
        return None


@dataclass(frozen=True)
class RouteStatusReport:
    """某次实际网络请求（LLM 或 Fish）完成后上报的实时路由验证结果。"""

    target: Literal["llm", "fish"]
    mode: str
    uses_proxy: bool
    proxy_url: str
    verified_via_proxy: bool | None
    peer_addr: str
    latency_ms: int
    ok: bool
    reason: str = ""
    detail: str = ""
    timestamp: float = 0.0

    def badge_text(self) -> str:
        target_name = "LLM" if self.target == "llm" else "Fish"
        if self.uses_proxy and self.proxy_url:
            hp = proxy_host_port(self.proxy_url)
            short = f"{hp[0]}:{hp[1]}" if hp else self.proxy_url
            if self.verified_via_proxy is True:
                return f"{target_name}: 代理 {short} ✓"
            return f"{target_name}: 代理 {short}"
        if self.verified_via_proxy is False and self.peer_addr:
            return f"{target_name}: 直连 ({self.peer_addr})"
        return f"{target_name}: 直连"


@dataclass(frozen=True)
class ProxyProbeResult:
    """代理端口 TCP 可达性探测结果。"""

    proxy_url: str
    reachable: bool
    latency_ms: int
    message: str


async def probe_proxy_endpoint(proxy_url: str, timeout_sec: float = 3.0) -> ProxyProbeResult:
    """对代理地址执行轻量 TCP 握手，验证代理端口是否已监听且可达。"""
    hp = proxy_host_port(proxy_url)
    masked = mask_proxy_url(proxy_url)
    if hp is None:
        return ProxyProbeResult(proxy_url=masked, reachable=False, latency_ms=0, message=f"代理地址无法解析：{masked}")
    host, port = hp
    t0 = time.perf_counter()
    try:
        reader, writer = await asyncio.wait_for(asyncio.open_connection(host, port), timeout=timeout_sec)
        ms = int((time.perf_counter() - t0) * 1000)
        writer.close()
        try:
            await writer.wait_closed()
        except Exception:
            pass
        _ = reader
        return ProxyProbeResult(
            proxy_url=masked,
            reachable=True,
            latency_ms=ms,
            message=f"代理端口 {host}:{port} 可达（TCP 握手 {ms} ms）",
        )
    except asyncio.TimeoutError:
        return ProxyProbeResult(
            proxy_url=masked,
            reachable=False,
            latency_ms=int(timeout_sec * 1000),
            message=f"连接代理端口 {host}:{port} 超时（>{timeout_sec:.0f}s），请检查代理软件/防火墙配置",
        )
    except OSError as exc:
        return ProxyProbeResult(
            proxy_url=masked,
            reachable=False,
            latency_ms=0,
            message=f"无法连接代理端口 {host}:{port}（{exc}），请确认代理软件已启动且端口一致",
        )


def format_route_suffix(
    resolved: ResolvedProxy,
    *,
    peer_addr: str = "",
    verified_via_proxy: bool | None = None,
) -> str:
    """将路由与实连对端信息格式化为紧凑中文说明，供测试结果与日志展示。"""
    if resolved.uses_proxy and resolved.effective_proxy:
        route_str = f"经由代理 {resolved.display_proxy}"
        if verified_via_proxy is True and peer_addr:
            return f"{route_str} · 实连 {peer_addr}（已验证）"
        if peer_addr:
            return f"{route_str} · 实连 {peer_addr}"
        return route_str
    route_str = f"直连（{resolved.reason}）"
    if peer_addr:
        return f"{route_str} · 实连 {peer_addr}"
    return route_str
