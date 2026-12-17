"""代理规范化/实连校验、每步 LLM 请求与响应时间追踪及面板 UI 验证测试。"""

from __future__ import annotations

import asyncio
import json
import os
import time
from pathlib import Path

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

import pytest
from PySide6.QtWidgets import QApplication

from novelvoice.core.fish_client import FishAudioClient
from novelvoice.core.llm_client import LlmClient, LlmRequestEvent
from novelvoice.core.models import FishSettings, LlmProfile, ProxySettings
from novelvoice.infra.config import ResourceCatalog
from novelvoice.infra.paths import resolve_paths
from novelvoice.infra.proxy import (
    RouteStatusReport,
    mask_proxy_url,
    normalize_proxy_url,
    probe_proxy_endpoint,
    resolve_proxy_for_target,
)
from novelvoice.ui.context import AppContext
from novelvoice.ui.main_window import MainWindow


def _get_app() -> QApplication:
    app = QApplication.instance()
    if app is None:
        app = QApplication([])
    assert isinstance(app, QApplication)
    return app


def test_proxy_url_normalization_and_resolution(monkeypatch: pytest.MonkeyPatch) -> None:
    assert normalize_proxy_url("127.0.0.1:7890") == "http://127.0.0.1:7890"
    assert normalize_proxy_url(" 127.0.0.1：7890/ ") == "http://127.0.0.1:7890"
    assert normalize_proxy_url("socks://127.0.0.1:7891") == "socks5://127.0.0.1:7891"
    assert normalize_proxy_url("socks5h://127.0.0.1:7891") == "socks5h://127.0.0.1:7891"
    assert mask_proxy_url("http://user:secret123@127.0.0.1:7890") == "http://user:***@127.0.0.1:7890"

    with pytest.raises(ValueError, match="不支持的代理协议"):
        normalize_proxy_url("ftp://127.0.0.1:21")

    # system 模式下填了自定义地址应明确给出提醒，防止用户误以为已生效
    monkeypatch.setattr("novelvoice.infra.proxy.inspect_system_proxies", lambda: {})
    r_warn = resolve_proxy_for_target(
        ProxySettings(mode="system", llm_proxy="127.0.0.1:7890"),
        "llm",
        "https://api.deepseek.com/chat/completions",
    )
    assert not r_warn.uses_proxy
    assert "跟随系统代理" in r_warn.warning

    # custom 模式下自动补全 http:// 并关闭 trust_env
    r_custom = resolve_proxy_for_target(
        ProxySettings(mode="custom", llm_proxy="127.0.0.1:7890", fish_proxy=""),
        "llm",
        "https://api.deepseek.com/chat/completions",
    )
    assert r_custom.uses_proxy
    assert r_custom.effective_proxy == "http://127.0.0.1:7890"
    assert r_custom.trust_env is False

    # Windows 注册表仅提供 socks=... 时，自动转为显式 socks5:// 代理
    monkeypatch.setattr("novelvoice.infra.proxy.inspect_system_proxies", lambda: {"socks": "127.0.0.1:10808"})
    monkeypatch.setattr("httpx._utils.get_environment_proxies", lambda: {})
    r_win_socks = resolve_proxy_for_target(
        ProxySettings(mode="system"),
        "fish",
        "https://api.fish.audio/v1/tts",
    )
    assert r_win_socks.uses_proxy
    assert r_win_socks.effective_proxy == "socks5://127.0.0.1:10808"
    assert r_win_socks.source == "system_socks"
    assert r_win_socks.trust_env is False


@pytest.mark.asyncio
async def test_real_local_proxy_verification_for_llm_and_fish(tmp_path: Path) -> None:
    """启动真实本地 HTTP 代理监听，验证 LLM 与 Fish 请求均真实走代理并上报 Socket 对端与 LLM 耗时事件。"""
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    catalog = ResourceCatalog(paths)

    seen_request_lines: list[str] = []

    async def _proxy_handler(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        try:
            raw = await reader.read(65536)
            if not raw:
                return
            first_line = raw.split(b"\r\n", 1)[0].decode("latin1", "ignore")
            seen_request_lines.append(first_line)

            if "/chat/completions" in first_line:
                body = json.dumps(
                    {
                        "model": "deepseek-chat",
                        "choices": [{"message": {"content": '{"ok": true}'}}],
                        "usage": {"prompt_tokens": 18, "completion_tokens": 6, "prompt_cache_hit_tokens": 10},
                    }
                ).encode("utf-8")
            else:
                body = json.dumps({"total": 42, "items": []}).encode("utf-8")

            resp = (
                b"HTTP/1.1 200 OK\r\n"
                b"Content-Type: application/json\r\n"
                + f"Content-Length: {len(body)}\r\n".encode("ascii")
                + b"Connection: keep-alive\r\n\r\n"
                + body
            )
            writer.write(resp)
            await writer.drain()
            await asyncio.sleep(0.05)
        finally:
            writer.close()

    server = await asyncio.start_server(_proxy_handler, "127.0.0.1", 0)
    port = server.sockets[0].getsockname()[1]

    try:
        probe = await probe_proxy_endpoint(f"http://127.0.0.1:{port}")
        assert probe.reachable

        ps = ProxySettings(
            mode="custom",
            # 故意省略 http:// 验证自动规范化
            llm_proxy=f"127.0.0.1:{port}",
            fish_proxy=f"http://127.0.0.1:{port}",
        )

        llm_events: list[LlmRequestEvent] = []
        route_reports: list[RouteStatusReport] = []

        # 使用 http:// 目标以便测试纯 HTTP 代理转发（无需伪造 TLS 证书）
        llm = LlmClient(
            LlmProfile(base_url="http://mock-llm.invalid/v1", model="deepseek-chat", max_retries=0),
            "sk-test",
            catalog,
            proxy_settings=ps,
            on_request_event=llm_events.append,
            on_route_event=route_reports.append,
        )
        ok_llm, msg_llm, ms_llm = await llm.test_connection()
        await llm.aclose()

        assert ok_llm, msg_llm
        assert ms_llm >= 0
        assert f"127.0.0.1:{port}" in msg_llm
        assert "已验证" in msg_llm
        assert [e.status for e in llm_events] == ["sending", "done"]
        assert llm_events[-1].verified_via_proxy is True
        assert llm_events[-1].peer_addr == f"127.0.0.1:{port}"
        assert llm_events[-1].prompt_tokens == 18
        assert llm_events[-1].cached_tokens == 10
        assert llm_events[-1].completion_tokens == 6

        fish = FishAudioClient(
            "fish-test-key",
            FishSettings(base_url="http://mock-fish.invalid"),
            catalog,
            proxy_settings=ps,
            on_route_event=route_reports.append,
        )
        ok_fish, msg_fish, _ = await fish.test_connection()
        await fish.aclose()

        assert ok_fish, msg_fish
        assert f"127.0.0.1:{port}" in msg_fish
        assert "已验证" in msg_fish
        assert any("/chat/completions" in line for line in seen_request_lines)
        assert any("/model" in line for line in seen_request_lines)
        assert {r.target for r in route_reports} == {"llm", "fish"}
        assert all(r.verified_via_proxy is True for r in route_reports)
    finally:
        server.close()
        await server.wait_closed()


def test_settings_and_queue_ui_proxy_and_llm_timeline(tmp_path: Path) -> None:
    _get_app()
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    ctx = AppContext(paths)
    win = MainWindow(ctx, show_disclaimer=False)

    # 1. 设置页：默认 system 模式下用户在 LLM 代理框键入地址时，自动切换为 custom 并规范化保存
    assert win.settings_page._proxy_mode_combo.currentData() == "system"
    win.settings_page._llm_proxy_edit.setText("127.0.0.1:7890")
    win.settings_page._llm_proxy_edit.textEdited.emit("127.0.0.1:7890")
    assert win.settings_page._proxy_mode_combo.currentData() == "custom"
    win.settings_page._fish_proxy_edit.setText("socks5://127.0.0.1:7891")
    win.settings_page._save_all()

    assert ctx.config.proxy.mode == "custom"
    assert ctx.config.proxy.llm_proxy == "http://127.0.0.1:7890"
    assert ctx.config.proxy.fish_proxy == "socks5://127.0.0.1:7891"
    assert "代理" in win.settings_page._llm_proxy_preview_chip.text()
    assert "代理" in win.settings_page._fish_proxy_preview_chip.text()
    assert "LLM:代理" in win._proxy_pill_btn.text()
    assert "Fish:代理" in win._proxy_pill_btn.text()

    # 2. 队列页：接收实时路由报告与每步 LLM 请求/完成事件
    win.navigate_to("queue")
    now = time.time()
    mono = time.perf_counter()
    ev_sending = LlmRequestEvent(
        request_id="req_001",
        step_label="001 第一章 风起 · 块 1/2",
        stage="annotate",
        status="sending",
        model="deepseek-chat",
        url="https://api.deepseek.com/chat/completions",
        attempt=1,
        max_attempts=4,
        proxy_mode="custom",
        uses_proxy=True,
        proxy_url="http://127.0.0.1:7890",
        route_reason="自定义代理",
        started_at=now,
        started_mono=mono,
        message="等待响应（第 1/4 次）",
    )
    win._on_llm_request_event(ev_sending)
    assert win.queue_page._llm_trace_table.rowCount() == 1
    assert win.queue_page._llm_tick_timer.isActive()
    assert "代理 127.0.0.1:7890" in win.queue_page._llm_trace_table.item(0, 2).text()

    ev_done = LlmRequestEvent(
        request_id="req_001",
        step_label="001 第一章 风起 · 块 1/2",
        stage="annotate",
        status="done",
        model="deepseek-chat",
        url="https://api.deepseek.com/chat/completions",
        attempt=1,
        max_attempts=4,
        proxy_mode="custom",
        uses_proxy=True,
        proxy_url="http://127.0.0.1:7890",
        route_reason="自定义代理",
        started_at=now,
        started_mono=mono,
        finished_at=now + 2.45,
        latency_ms=2450,
        http_status=200,
        prompt_tokens=1200,
        cached_tokens=800,
        completion_tokens=420,
        peer_addr="127.0.0.1:7890",
        verified_via_proxy=True,
        message="响应成功",
    )
    win._on_llm_request_event(ev_done)
    assert not win.queue_page._llm_tick_timer.isActive()
    assert win.queue_page._llm_trace_table.item(0, 2).text() == "代理 127.0.0.1:7890 ✓"
    assert win.queue_page._llm_trace_table.item(0, 4).text() == "2.45 s"
    assert "1,200" in win.queue_page._llm_trace_table.item(0, 5).text()
    assert "已完成 1" in win.queue_page._llm_trace_summary_lbl.text()

    win._on_network_route_event(
        RouteStatusReport(
            target="llm",
            mode="custom",
            uses_proxy=True,
            proxy_url="http://127.0.0.1:7890",
            verified_via_proxy=True,
            peer_addr="127.0.0.1:7890",
            latency_ms=2450,
            ok=True,
            reason="自定义代理",
            detail="HTTP 200 · 2450 ms",
            timestamp=now + 2.45,
        )
    )
    assert "✓" in win.queue_page._llm_route_chip.text()
    assert "LLM:代理✓" in win._proxy_pill_btn.text()

    # 验证队列页多视角切换（双栏同看 / 章节进度 / LLM 请求耗时 / 执行日志）
    win.queue_page.set_active_view("chapters")
    assert not win.queue_page._chapter_panel.isHidden()
    assert win.queue_page._trace_panel.isHidden()
    assert win.queue_page._log_panel.isHidden()

    win.queue_page.set_active_view("llm")
    assert win.queue_page._chapter_panel.isHidden()
    assert not win.queue_page._trace_panel.isHidden()
    assert win.queue_page._log_panel.isHidden()

    win.queue_page.set_active_view("logs")
    assert win.queue_page._chapter_panel.isHidden()
    assert win.queue_page._trace_panel.isHidden()
    assert not win.queue_page._log_panel.isHidden()

    win.queue_page.set_active_view("split")
    assert not win.queue_page._chapter_panel.isHidden()
    assert not win.queue_page._trace_panel.isHidden()
    assert win.queue_page._log_panel.isHidden()

    # 主题切换不应报错
    win.apply_theme("dark")
    win.apply_theme("light")
    win.close()
