"""合成队列与流水线实时进度页：4 步处理总览看板、章节级实时进度表、暂停/继续/取消与 API 用量统计。"""

from __future__ import annotations

from datetime import datetime
import time

from PySide6.QtCore import Qt, QTimer, Signal
from PySide6.QtWidgets import (
    QHBoxLayout,
    QHeaderView,
    QLabel,
    QPlainTextEdit,
    QProgressBar,
    QTableWidget,
    QTableWidgetItem,
    QVBoxLayout,
    QWidget,
)

from novelvoice.app.orchestrator import PipelineProgressSnapshot
from novelvoice.core.llm_client import LlmRequestEvent
from novelvoice.infra.proxy import RouteStatusReport, proxy_host_port, resolve_proxy_for_target
from novelvoice.ui.context import AppContext
from novelvoice.ui.theme.tokens import LIGHT_TOKENS, M3Tokens
from novelvoice.ui.widgets.m3_widgets import ChipKind, M3Button, M3Card, M3Chip

_LLM_STATUS_STYLE: dict[str, tuple[str, ChipKind]] = {
    "sending": ("请求中", "info"),
    "retrying": ("重试中", "warning"),
    "done": ("已完成", "success"),
    "failed": ("失败", "error"),
}
_MAX_LLM_TRACE_ROWS = 200

_STAGE_CHIP_KIND: dict[str, ChipKind] = {
    "queued": "neutral",
    "annotating": "info",
    "annotated": "warning",
    "waiting_synth": "info",
    "synthesizing": "info",
    "waiting_export": "info",
    "exporting": "info",
    "done": "success",
    "paused": "warning",
    "failed": "error",
}


class _StageStepCard(M3Card):
    """流水线单步状态小卡：标题 + 状态徽章 + 迷你进度条 + 实时指标。"""

    def __init__(self, step_title: str, default_detail: str, parent: QWidget | None = None) -> None:
        super().__init__(subtle=True, padding=12, parent=parent)
        self.body_layout.setSpacing(6)

        head = QHBoxLayout()
        head.setSpacing(6)
        self._title_lbl = QLabel(step_title)
        self._title_lbl.setStyleSheet("font-weight: 600; font-size: 13px;")
        self._chip = M3Chip("待命", "neutral")
        head.addWidget(self._title_lbl, 1)
        head.addWidget(self._chip)
        self.body_layout.addLayout(head)

        self._bar = QProgressBar()
        self._bar.setFixedHeight(8)
        self._bar.setTextVisible(False)
        self._bar.setRange(0, 100)
        self._bar.setValue(0)
        self.body_layout.addWidget(self._bar)

        self._detail_lbl = QLabel(default_detail)
        self._detail_lbl.setObjectName("MutedText")
        self._detail_lbl.setWordWrap(True)
        self.body_layout.addWidget(self._detail_lbl)

    def set_state(self, chip_text: str, chip_kind: ChipKind, done: int, total: int, detail: str) -> None:
        self._chip.set_chip(chip_text, chip_kind)
        if total <= 0:
            self._bar.setRange(0, 100)
            self._bar.setValue(100 if chip_kind == "success" else 0)
        else:
            self._bar.setRange(0, total)
            self._bar.setValue(max(0, min(done, total)))
        self._detail_lbl.setText(detail)

    def apply_theme(self, tokens: M3Tokens) -> None:
        self._chip.apply_theme(tokens)


class QueuePage(QWidget):
    pause_requested = Signal()
    resume_requested = Signal()
    cancel_requested = Signal()

    def __init__(self, ctx: AppContext, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.ctx = ctx
        self._tokens = LIGHT_TOKENS
        self._row_chapter_ids: list[str] = []
        self._row_chips: list[M3Chip] = []
        self._row_bars: list[QProgressBar] = []
        self._last_done_count = -1

        self._llm_trace_order: list[str] = []
        self._llm_trace_events: dict[str, LlmRequestEvent] = {}
        self._llm_trace_chips: dict[str, M3Chip] = {}
        self._last_routes: dict[str, RouteStatusReport] = {}

        self._llm_tick_timer = QTimer(self)
        self._llm_tick_timer.setInterval(200)
        self._llm_tick_timer.timeout.connect(self._tick_inflight_llm_elapsed)

        root = QVBoxLayout(self)
        root.setContentsMargins(24, 18, 24, 18)
        root.setSpacing(12)

        head = QHBoxLayout()
        title = QLabel("合成队列与流水线进度")
        title.setObjectName("PageTitle")
        head.addWidget(title)
        head.addStretch()

        self._pause_btn = M3Button("暂停", variant="outlined", icon_name="pause")
        self._pause_btn.clicked.connect(self.pause_requested.emit)
        self._resume_btn = M3Button("继续", variant="tonal", icon_name="play")
        self._resume_btn.clicked.connect(self.resume_requested.emit)
        self._cancel_btn = M3Button("中止队列", variant="danger", icon_name="stop")
        self._cancel_btn.clicked.connect(self.cancel_requested.emit)
        head.addWidget(self._pause_btn)
        head.addWidget(self._resume_btn)
        head.addWidget(self._cancel_btn)
        root.addLayout(head)

        # 1. 整体进度 + 4 步处理流水线总览卡
        prog_card = M3Card(padding=16)
        prog_card.body_layout.setSpacing(10)
        top_row = QHBoxLayout()
        self._status_lbl = QLabel("当前无运行中任务")
        self._status_lbl.setObjectName("SectionTitle")
        self._pct_lbl = QLabel("0%")
        self._pct_lbl.setStyleSheet("font-weight: 600; font-size: 14px;")
        self._state_chip = M3Chip("空闲", "neutral")
        top_row.addWidget(self._status_lbl, 1)
        top_row.addWidget(self._pct_lbl)
        top_row.addSpacing(6)
        top_row.addWidget(self._state_chip)
        prog_card.body_layout.addLayout(top_row)

        self._bar = QProgressBar()
        self._bar.setRange(0, 100)
        self._bar.setValue(0)
        prog_card.body_layout.addWidget(self._bar)

        self._detail_lbl = QLabel("提示：支持多章节多块并发批注、受限并发语音生成与多核音频合并；中断后重启可自动命中缓存续传。")
        self._detail_lbl.setObjectName("MutedText")
        prog_card.body_layout.addWidget(self._detail_lbl)

        # 4 个可视化阶段步骤卡
        steps_row = QHBoxLayout()
        steps_row.setSpacing(10)
        self._step_role = _StageStepCard("1. 角色准备", "等待启动")
        self._step_annot = _StageStepCard("2. 并发文本批注", "多章多块 · 充分上下文")
        self._step_synth = _StageStepCard("3. 并发语音生成", "已批注章节受限并发")
        self._step_export = _StageStepCard("4. 多核音频合并", "FFmpeg 多线程混音导出")
        self._step_cards = (self._step_role, self._step_annot, self._step_synth, self._step_export)
        for card in self._step_cards:
            steps_row.addWidget(card, 1)
        prog_card.body_layout.addLayout(steps_row)

        # 网络代理路由直观指示条
        route_row = QHBoxLayout()
        route_row.setSpacing(8)
        route_lbl = QLabel("网络路由：")
        route_lbl.setObjectName("MutedText")
        self._llm_route_chip = M3Chip("LLM: 解析中", "neutral")
        self._fish_route_chip = M3Chip("Fish: 解析中", "neutral")
        self._route_detail_lbl = QLabel("将在发起实际请求时自动验证 TCP 对端地址")
        self._route_detail_lbl.setObjectName("MutedText")
        route_row.addWidget(route_lbl)
        route_row.addWidget(self._llm_route_chip)
        route_row.addWidget(self._fish_route_chip)
        route_row.addWidget(self._route_detail_lbl, 1)
        prog_card.body_layout.addLayout(route_row)
        root.addWidget(prog_card)

        # 2. 章节实时进度明细表
        ch_card = M3Card(padding=12)
        ch_head = QHBoxLayout()
        ch_title = QLabel("章节实时进度")
        ch_title.setObjectName("SectionTitle")
        self._ch_summary_lbl = QLabel("暂无排队章节")
        self._ch_summary_lbl.setObjectName("MutedText")
        ch_head.addWidget(ch_title)
        ch_head.addStretch()
        ch_head.addWidget(self._ch_summary_lbl)
        ch_card.body_layout.addLayout(ch_head)

        self._chapter_table = QTableWidget(0, 5)
        self._chapter_table.setHorizontalHeaderLabels(["序号", "章节标题", "当前步骤", "阶段进度", "实时详情"])
        self._chapter_table.verticalHeader().setVisible(False)
        self._chapter_table.setSelectionMode(QTableWidget.SelectionMode.NoSelection)
        self._chapter_table.setEditTriggers(QTableWidget.EditTrigger.NoEditTriggers)
        self._chapter_table.setMinimumHeight(140)
        ch_header = self._chapter_table.horizontalHeader()
        ch_header.setSectionResizeMode(0, QHeaderView.ResizeMode.Fixed)
        ch_header.setSectionResizeMode(1, QHeaderView.ResizeMode.Interactive)
        ch_header.setSectionResizeMode(2, QHeaderView.ResizeMode.Fixed)
        ch_header.setSectionResizeMode(3, QHeaderView.ResizeMode.Fixed)
        ch_header.setSectionResizeMode(4, QHeaderView.ResizeMode.Stretch)
        self._chapter_table.setColumnWidth(0, 56)
        self._chapter_table.setColumnWidth(1, 210)
        self._chapter_table.setColumnWidth(2, 122)
        self._chapter_table.setColumnWidth(3, 150)
        ch_card.body_layout.addWidget(self._chapter_table, 1)
        root.addWidget(ch_card, 2)

        # 2.5 每一步 LLM 请求与响应时间实时进度表
        trace_card = M3Card(padding=12)
        trace_head = QHBoxLayout()
        trace_title = QLabel("LLM 请求与响应时间进度")
        trace_title.setObjectName("SectionTitle")
        self._llm_trace_summary_lbl = QLabel("等待 LLM 请求...")
        self._llm_trace_summary_lbl.setObjectName("MutedText")
        self._clear_trace_btn = M3Button("清空记录", variant="text", compact=True)
        self._clear_trace_btn.clicked.connect(self.clear_llm_traces)
        trace_head.addWidget(trace_title)
        trace_head.addSpacing(8)
        trace_head.addWidget(self._llm_trace_summary_lbl, 1)
        trace_head.addWidget(self._clear_trace_btn)
        trace_card.body_layout.addLayout(trace_head)

        self._llm_trace_table = QTableWidget(0, 6)
        self._llm_trace_table.setHorizontalHeaderLabels(["步骤 / 章节块", "状态", "代理路由", "发送时间", "响应耗时", "模型与详情"])
        self._llm_trace_table.verticalHeader().setVisible(False)
        self._llm_trace_table.setSelectionMode(QTableWidget.SelectionMode.NoSelection)
        self._llm_trace_table.setEditTriggers(QTableWidget.EditTrigger.NoEditTriggers)
        self._llm_trace_table.setMinimumHeight(120)
        tr_header = self._llm_trace_table.horizontalHeader()
        tr_header.setSectionResizeMode(0, QHeaderView.ResizeMode.Interactive)
        tr_header.setSectionResizeMode(1, QHeaderView.ResizeMode.Fixed)
        tr_header.setSectionResizeMode(2, QHeaderView.ResizeMode.Interactive)
        tr_header.setSectionResizeMode(3, QHeaderView.ResizeMode.Fixed)
        tr_header.setSectionResizeMode(4, QHeaderView.ResizeMode.Fixed)
        tr_header.setSectionResizeMode(5, QHeaderView.ResizeMode.Stretch)
        self._llm_trace_table.setColumnWidth(0, 210)
        self._llm_trace_table.setColumnWidth(1, 90)
        self._llm_trace_table.setColumnWidth(2, 185)
        self._llm_trace_table.setColumnWidth(3, 76)
        self._llm_trace_table.setColumnWidth(4, 96)
        trace_card.body_layout.addWidget(self._llm_trace_table, 1)
        root.addWidget(trace_card, 2)

        # 3. 用量统计卡
        usage_row = QHBoxLayout()
        usage_row.setSpacing(12)
        self._llm_usage_card = M3Card(subtle=True, padding=12)
        self._llm_usage_lbl = QLabel("DeepSeek / LLM 累计用量：0 输入 / 0 缓存命中 / 0 输出 tokens")
        self._llm_usage_card.body_layout.addWidget(self._llm_usage_lbl)

        self._fish_usage_card = M3Card(subtle=True, padding=12)
        self._fish_usage_lbl = QLabel("Fish Audio 累计用量：0 UTF-8 字节 · 预估费用 $0.000")
        self._fish_usage_card.body_layout.addWidget(self._fish_usage_lbl)

        usage_row.addWidget(self._llm_usage_card, 1)
        usage_row.addWidget(self._fish_usage_card, 1)
        root.addLayout(usage_row)

        # 4. 实时日志流
        log_card = M3Card(padding=12)
        log_head = QHBoxLayout()
        log_title = QLabel("任务执行日志")
        log_title.setObjectName("SectionTitle")
        clear_btn = M3Button("清空日志", variant="text", compact=True)
        clear_btn.clicked.connect(lambda: self._log_view.clear())
        self._clear_btn = clear_btn
        log_head.addWidget(log_title)
        log_head.addStretch()
        log_head.addWidget(clear_btn)
        log_card.body_layout.addLayout(log_head)

        self._log_view = QPlainTextEdit()
        self._log_view.setReadOnly(True)
        self._log_view.setMinimumHeight(96)
        log_card.body_layout.addWidget(self._log_view, 1)
        root.addWidget(log_card, 1)

        self.refresh_proxy_status()

    def apply_theme(self, tokens: M3Tokens) -> None:
        self._tokens = tokens
        for w in (
            self._pause_btn,
            self._resume_btn,
            self._cancel_btn,
            self._state_chip,
            self._clear_btn,
            self._clear_trace_btn,
            self._llm_route_chip,
            self._fish_route_chip,
        ):
            w.apply_theme(tokens)
        for card in self._step_cards:
            card.apply_theme(tokens)
        for chip in self._row_chips:
            chip.apply_theme(tokens)
        for chip in self._llm_trace_chips.values():
            chip.apply_theme(tokens)

    def refresh_proxy_status(self) -> None:
        """根据当前配置与最近一次实连验证结果刷新 LLM / Fish 代理状态条。"""
        cfg = self.ctx.config
        profile = cfg.get_active_llm_profile()
        r_llm = resolve_proxy_for_target(cfg.proxy, "llm", profile.base_url)
        r_fish = resolve_proxy_for_target(cfg.proxy, "fish", cfg.fish.base_url)

        llm_rep = self._last_routes.get("llm")
        fish_rep = self._last_routes.get("fish")

        self._apply_route_chip(self._llm_route_chip, "LLM", r_llm.uses_proxy, r_llm.display_proxy, r_llm.reason, llm_rep)
        self._apply_route_chip(self._fish_route_chip, "Fish", r_fish.uses_proxy, r_fish.display_proxy, r_fish.reason, fish_rep)

        mode_names = {"system": "跟随系统代理", "none": "直连", "custom": "自定义代理"}
        parts = [f"模式：{mode_names.get(cfg.proxy.mode, cfg.proxy.mode)}"]
        if llm_rep and llm_rep.peer_addr:
            parts.append(f"LLM 实连 {llm_rep.peer_addr} ({llm_rep.latency_ms} ms)")
        if fish_rep and fish_rep.peer_addr:
            parts.append(f"Fish 实连 {fish_rep.peer_addr} ({fish_rep.latency_ms} ms)")
        if not (llm_rep and llm_rep.peer_addr) and not (fish_rep and fish_rep.peer_addr):
            if r_llm.warning or r_fish.warning:
                parts.append(r_llm.warning or r_fish.warning)
            else:
                parts.append("发起请求后将自动显示实连对端 IP:端口")
        self._route_detail_lbl.setText(" · ".join(parts))

    def _apply_route_chip(
        self,
        chip: M3Chip,
        name: str,
        cfg_uses_proxy: bool,
        cfg_proxy: str,
        cfg_reason: str,
        report: RouteStatusReport | None,
    ) -> None:
        # 仅当 report 的模式与代理地址仍与当前配置一致时展示实连结果，避免改设置后残留旧状态
        valid_rep = report if (report is not None and report.mode == self.ctx.config.proxy.mode and report.proxy_url == cfg_proxy) else None
        if valid_rep is not None:
            text = valid_rep.badge_text()
            if not valid_rep.ok:
                kind: ChipKind = "error"
            elif valid_rep.uses_proxy and valid_rep.verified_via_proxy is True:
                kind = "success"
            elif valid_rep.uses_proxy:
                kind = "info"
            else:
                kind = "neutral"
            tip = f"{name} 最近请求：{valid_rep.detail} | 路由：{valid_rep.proxy_url or '直连'} | 实连：{valid_rep.peer_addr or '未知'}"
            chip.set_chip(text, kind)
            chip.setToolTip(tip)
            return

        if cfg_uses_proxy and cfg_proxy:
            hp = proxy_host_port(cfg_proxy)
            short = f"{hp[0]}:{hp[1]}" if hp else cfg_proxy
            chip.set_chip(f"{name}: 代理 {short}", "info")
            chip.setToolTip(f"{name} 配置路由：代理 {cfg_proxy}（{cfg_reason}，待请求验证）")
        else:
            chip.set_chip(f"{name}: 直连", "neutral")
            chip.setToolTip(f"{name} 配置路由：直连（{cfg_reason}）")

    def on_network_route_event(self, report: RouteStatusReport) -> None:
        self._last_routes[report.target] = report
        self.refresh_proxy_status()

    def clear_llm_traces(self) -> None:
        self._llm_tick_timer.stop()
        self._llm_trace_order.clear()
        self._llm_trace_events.clear()
        self._llm_trace_chips.clear()
        self._llm_trace_table.setRowCount(0)
        self._llm_trace_summary_lbl.setText("等待 LLM 请求...")

    @staticmethod
    def _format_event_route(ev: LlmRequestEvent) -> tuple[str, str]:
        if ev.uses_proxy and ev.proxy_url:
            hp = proxy_host_port(ev.proxy_url)
            short = f"{hp[0]}:{hp[1]}" if hp else ev.proxy_url
            mark = " ✓" if ev.verified_via_proxy is True else ""
            text = f"代理 {short}{mark}"
            tip = f"代理地址：{ev.proxy_url}（{ev.route_reason}）" + (f"\n实连对端：{ev.peer_addr}" if ev.peer_addr else "")
            return text, tip
        text = f"直连 ({ev.peer_addr})" if ev.peer_addr else "直连"
        tip = f"直连（{ev.route_reason}）" + (f"\n实连对端：{ev.peer_addr}" if ev.peer_addr else "")
        return text, tip

    @staticmethod
    def _format_event_elapsed(ev: LlmRequestEvent) -> str:
        if ev.status == "sending":
            elapsed = max(0.0, time.perf_counter() - ev.started_mono)
            return f"{elapsed:.1f} s..."
        if ev.latency_ms < 1000:
            base = f"{ev.latency_ms} ms"
        else:
            base = f"{ev.latency_ms / 1000.0:.2f} s"
        if ev.status == "retrying":
            return f"{base}（重试）"
        return base

    @staticmethod
    def _format_event_detail(ev: LlmRequestEvent) -> str:
        if ev.status == "sending":
            return f"{ev.model} · {ev.message}"
        if ev.status == "done":
            tok = (
                f"入 {ev.prompt_tokens:,} / 缓存 {ev.cached_tokens:,} / 出 {ev.completion_tokens:,}"
                if (ev.prompt_tokens or ev.completion_tokens)
                else "成功"
            )
            http_s = f"HTTP {ev.http_status} · " if ev.http_status else ""
            return f"{ev.model} · {http_s}{tok}"
        http_s = f"HTTP {ev.http_status} · " if ev.http_status else ""
        return f"{ev.model} · {http_s}{ev.message}"

    def on_llm_request_event(self, ev: LlmRequestEvent) -> None:
        """实时插入或原地刷新单步 LLM 请求的代理路由、状态与耗时。"""
        is_new = ev.request_id not in self._llm_trace_events
        self._llm_trace_events[ev.request_id] = ev

        if is_new:
            self._llm_trace_order.insert(0, ev.request_id)
            self._llm_trace_table.insertRow(0)
            self._llm_trace_table.setRowHeight(0, 38)

            step_item = QTableWidgetItem(ev.step_label)
            step_item.setToolTip(f"{ev.step_label}\n目标：{ev.url}")
            self._llm_trace_table.setItem(0, 0, step_item)

            st_text, st_kind = _LLM_STATUS_STYLE.get(ev.status, (ev.status, "neutral"))
            chip = M3Chip(st_text, st_kind)
            chip.apply_theme(self._tokens)
            chip_wrap = QWidget()
            chip_lay = QHBoxLayout(chip_wrap)
            chip_lay.setContentsMargins(6, 4, 6, 4)
            chip_lay.addWidget(chip)
            self._llm_trace_table.setCellWidget(0, 1, chip_wrap)
            self._llm_trace_chips[ev.request_id] = chip

            for col_i in (2, 3, 4, 5):
                it = QTableWidgetItem("")
                if col_i in (3, 4):
                    it.setTextAlignment(Qt.AlignmentFlag.AlignCenter)
                self._llm_trace_table.setItem(0, col_i, it)

            # 限制历史行数防止内存无限增长
            while len(self._llm_trace_order) > _MAX_LLM_TRACE_ROWS:
                old_id = self._llm_trace_order.pop()
                self._llm_trace_events.pop(old_id, None)
                self._llm_trace_chips.pop(old_id, None)
                self._llm_trace_table.removeRow(self._llm_trace_table.rowCount() - 1)

        row = self._llm_trace_order.index(ev.request_id)
        self._update_llm_trace_row(row, ev)
        self._update_llm_trace_summary()

        # 同步一条精简日志，方便从日志回溯每一步耗时与代理路由
        route_short, _ = self._format_event_route(ev)
        if ev.status == "sending":
            self.append_log(f"[LLM 发送] {ev.step_label}（第 {ev.attempt}/{ev.max_attempts} 次 · {route_short}）")
        elif ev.status == "done":
            self.append_log(
                f"[LLM 完成] {ev.step_label} · 耗时 {self._format_event_elapsed(ev)} · {route_short} · "
                f"tokens {ev.prompt_tokens}/{ev.completion_tokens}"
            )
        elif ev.status == "retrying":
            self.append_log(f"[LLM 重试] {ev.step_label} · {self._format_event_elapsed(ev)} · {ev.message}")
        elif ev.status == "failed":
            self.append_log(f"[LLM 失败] {ev.step_label} · {self._format_event_elapsed(ev)} · {route_short} · {ev.message}")

        has_inflight = any(e.status == "sending" for e in self._llm_trace_events.values())
        if has_inflight and not self._llm_tick_timer.isActive():
            self._llm_tick_timer.start()
        elif not has_inflight and self._llm_tick_timer.isActive():
            self._llm_tick_timer.stop()

    def _update_llm_trace_row(self, row: int, ev: LlmRequestEvent) -> None:
        step_item = self._llm_trace_table.item(row, 0)
        if step_item is not None:
            step_item.setText(ev.step_label)
            step_item.setToolTip(f"{ev.step_label}\n目标：{ev.url}")

        chip = self._llm_trace_chips.get(ev.request_id)
        if chip is not None:
            st_text, st_kind = _LLM_STATUS_STYLE.get(ev.status, (ev.status, "neutral"))
            if ev.status == "sending" and ev.attempt > 1:
                st_text = f"请求 #{ev.attempt}"
            chip.set_chip(st_text, st_kind)

        route_text, route_tip = self._format_event_route(ev)
        route_item = self._llm_trace_table.item(row, 2)
        if route_item is not None:
            route_item.setText(route_text)
            route_item.setToolTip(route_tip)

        send_item = self._llm_trace_table.item(row, 3)
        if send_item is not None:
            send_item.setText(datetime.fromtimestamp(ev.started_at).strftime("%H:%M:%S"))

        dur_item = self._llm_trace_table.item(row, 4)
        if dur_item is not None:
            dur_item.setText(self._format_event_elapsed(ev))

        detail_text = self._format_event_detail(ev)
        detail_item = self._llm_trace_table.item(row, 5)
        if detail_item is not None:
            detail_item.setText(detail_text)
            detail_item.setToolTip(detail_text)

    def _tick_inflight_llm_elapsed(self) -> None:
        has_inflight = False
        for row, req_id in enumerate(self._llm_trace_order):
            ev = self._llm_trace_events.get(req_id)
            if ev is not None and ev.status == "sending":
                has_inflight = True
                dur_item = self._llm_trace_table.item(row, 4)
                if dur_item is not None:
                    dur_item.setText(self._format_event_elapsed(ev))
        if not has_inflight:
            self._llm_tick_timer.stop()

    def _update_llm_trace_summary(self) -> None:
        events = list(self._llm_trace_events.values())
        sending_n = sum(1 for e in events if e.status in ("sending", "retrying"))
        done_evs = [e for e in events if e.status == "done"]
        fail_n = sum(1 for e in events if e.status == "failed")
        avg_part = ""
        if done_evs:
            avg_s = sum(e.latency_ms for e in done_evs) / len(done_evs) / 1000.0
            avg_part = f" · 平均耗时 {avg_s:.2f} s"
        self._llm_trace_summary_lbl.setText(
            f"进行中 {sending_n} · 已完成 {len(done_evs)} · 失败 {fail_n}{avg_part}"
        )

    def append_log(self, msg: str) -> None:
        ts = datetime.now().strftime("%H:%M:%S")
        self._log_view.appendPlainText(f"[{ts}] {msg}")

    def set_running_state(self, status_text: str, running: bool, chip_kind: str = "info") -> None:
        self._status_lbl.setText(status_text)
        self._state_chip.set_chip("运行中" if running else "空闲", chip_kind)  # type: ignore[arg-type]

    def set_clip_progress(self, done: int, total: int, desc: str) -> None:
        # 仅在没有结构化流水线快照驱动时作为回退展示
        if not self._row_chapter_ids:
            self._bar.setRange(0, max(1, total))
            self._bar.setValue(done)
            pct = int(round(done * 100 / max(1, total)))
            self._pct_lbl.setText(f"{pct}%")
            self._detail_lbl.setText(f"片段进度：{done} / {total} · {desc}")

    def apply_pipeline_snapshot(self, snap: PipelineProgressSnapshot) -> None:
        """实时更新 4 步总览看板、整体进度条与逐章状态明细表（原地刷新无闪烁）。"""
        self._bar.setRange(0, 100)
        self._bar.setValue(snap.overall_percent)
        self._pct_lbl.setText(f"{snap.overall_percent}%")
        self._detail_lbl.setText(snap.summary_text)

        # 步骤 1：角色准备
        role_map: dict[str, tuple[str, ChipKind, int, int]] = {
            "skipped": ("已就绪", "success", 1, 1),
            "running": ("抽取中", "info", 0, 1),
            "done": ("已完成", "success", 1, 1),
            "failed": ("动态发现", "warning", 1, 1),
        }
        r_text, r_kind, r_d, r_t = role_map.get(snap.role_extract_status, ("待命", "neutral", 0, 1))
        self._step_role.set_state(r_text, r_kind, r_d, r_t, snap.role_extract_detail)

        # 步骤 2：并发文本批注
        if snap.annotate_total_chapters == 0:
            self._step_annot.set_state("已跳过", "success", 1, 1, "所选章节均已完成文本批注")
        else:
            if snap.annotate_done_chapters >= snap.annotate_total_chapters:
                a_chip, a_kind = "已完成", "success"
            elif snap.annotate_active_chapters > 0 or snap.annotate_active_chunks > 0:
                a_chip = f"并发 {snap.annotate_active_chunks}/{snap.annotate_max_concurrency}"
                a_kind = "info"
            else:
                a_chip, a_kind = "等待中", "neutral"
            self._step_annot.set_state(
                a_chip,
                a_kind,
                snap.annotate_done_chunks,
                max(1, snap.annotate_total_chunks),
                f"章节 {snap.annotate_done_chapters}/{snap.annotate_total_chapters} · "
                f"分块 {snap.annotate_done_chunks}/{snap.annotate_total_chunks}（上限 {snap.annotate_max_concurrency} 路）",
            )

        # 步骤 3：并发语音生成
        if snap.synth_total_chapters == 0:
            self._step_synth.set_state("审校模式", "warning", 0, 1, "批注后等待人工审校再合成")
        else:
            if snap.synth_done_chapters >= snap.synth_total_chapters:
                s_chip, s_kind = "已完成", "success"
            elif snap.synth_active_chapters > 0 or snap.synth_active_clips > 0:
                s_chip = f"并发 {snap.synth_active_clips}/{snap.synth_max_concurrency}"
                s_kind = "info"
            else:
                s_chip, s_kind = "等待批注", "neutral"
            clip_tot = snap.synth_total_clips
            self._step_synth.set_state(
                s_chip,
                s_kind,
                snap.synth_done_clips if clip_tot > 0 else snap.synth_done_chapters,
                clip_tot if clip_tot > 0 else max(1, snap.synth_total_chapters),
                f"章节 {snap.synth_done_chapters}/{snap.synth_total_chapters} · "
                f"片段 {snap.synth_done_clips}/{clip_tot}（上限 {snap.synth_max_concurrency} 路）",
            )

        # 步骤 4：多核音频合并
        if snap.export_total_chapters == 0:
            self._step_export.set_state("未启用", "neutral", 0, 1, "审校确认后再执行音频合并")
        else:
            if snap.export_done_chapters >= snap.export_total_chapters:
                e_chip, e_kind = "已完成", "success"
            elif snap.export_active_chapters > 0:
                e_chip = f"并行 {snap.export_active_chapters}/{snap.export_max_workers}"
                e_kind = "info"
            else:
                e_chip, e_kind = "等待语音", "neutral"
            self._step_export.set_state(
                e_chip,
                e_kind,
                snap.export_done_chapters,
                max(1, snap.export_total_chapters),
                f"章节 {snap.export_done_chapters}/{snap.export_total_chapters} · "
                f"多核预算 {snap.export_total_threads} 线程",
            )

        # 更新章节明细表
        self._ch_summary_lbl.setText(
            f"共 {snap.total_chapters} 章 · 完成 {snap.done_chapters} · "
            f"待审校 {snap.review_waiting_chapters} · 暂停 {snap.paused_chapters} · 失败 {snap.failed_chapters}"
        )
        new_ids = [c.chapter_id for c in snap.chapters]
        if new_ids != self._row_chapter_ids:
            self._rebuild_chapter_rows(snap)
        else:
            self._update_chapter_rows_in_place(snap)

        # 每有章节推进完成时同步刷新用量卡
        progress_milestone = snap.done_chapters + snap.annotate_done_chapters + snap.synth_done_chapters
        if progress_milestone != self._last_done_count:
            self._last_done_count = progress_milestone
            self.refresh_usage()

    def _rebuild_chapter_rows(self, snap: PipelineProgressSnapshot) -> None:
        self._row_chapter_ids = [c.chapter_id for c in snap.chapters]
        self._row_chips = []
        self._row_bars = []
        self._chapter_table.setRowCount(len(snap.chapters))

        for row, ch in enumerate(snap.chapters):
            self._chapter_table.setRowHeight(row, 42)
            idx_item = QTableWidgetItem(f"{ch.chapter_index:03d}")
            idx_item.setTextAlignment(Qt.AlignmentFlag.AlignCenter)
            self._chapter_table.setItem(row, 0, idx_item)

            title_item = QTableWidgetItem(ch.title)
            self._chapter_table.setItem(row, 1, title_item)

            chip = M3Chip(ch.stage_label, _STAGE_CHIP_KIND.get(ch.stage, "neutral"))
            chip.apply_theme(self._tokens)
            chip_wrap = QWidget()
            chip_lay = QHBoxLayout(chip_wrap)
            chip_lay.setContentsMargins(6, 4, 6, 4)
            chip_lay.addWidget(chip)
            self._chapter_table.setCellWidget(row, 2, chip_wrap)
            self._row_chips.append(chip)

            bar = QProgressBar()
            bar.setFixedHeight(12)
            bar.setTextVisible(True)
            bar.setFormat("%p%")
            bar_wrap = QWidget()
            bar_lay = QHBoxLayout(bar_wrap)
            bar_lay.setContentsMargins(8, 6, 8, 6)
            bar_lay.addWidget(bar)
            self._chapter_table.setCellWidget(row, 3, bar_wrap)
            self._row_bars.append(bar)

            detail_item = QTableWidgetItem(ch.detail)
            detail_item.setToolTip(ch.detail)
            self._chapter_table.setItem(row, 4, detail_item)

        self._update_chapter_rows_in_place(snap)

    def _update_chapter_rows_in_place(self, snap: PipelineProgressSnapshot) -> None:
        for row, ch in enumerate(snap.chapters):
            if row >= len(self._row_chips):
                break
            kind = _STAGE_CHIP_KIND.get(ch.stage, "neutral")
            self._row_chips[row].set_chip(ch.stage_label, kind)

            bar = self._row_bars[row]
            if ch.stage == "exporting":
                bar.setRange(0, 100)
                bar.setValue(85)
            elif ch.stage in ("done", "annotated"):
                bar.setRange(0, 100)
                bar.setValue(100)
            else:
                tot = max(1, ch.progress_total)
                bar.setRange(0, tot)
                bar.setValue(max(0, min(ch.progress_done, tot)))

            detail_item = self._chapter_table.item(row, 4)
            if detail_item is not None:
                detail_item.setText(ch.detail)
                detail_item.setToolTip(ch.detail)

    def refresh_usage(self) -> None:
        repo = self.ctx.current_repo
        if not repo:
            return
        usage = repo.summarize_usage()
        llm = usage.get("llm", {})
        fish = usage.get("fish", {})
        self._llm_usage_lbl.setText(
            f"DeepSeek / LLM 累计用量：{int(llm.get('input_units', 0)):,} 输入 · "
            f"{int(llm.get('cached_units', 0)):,} 缓存命中 · {int(llm.get('output_units', 0)):,} 输出 tokens"
        )
        self._fish_usage_lbl.setText(
            f"Fish Audio 累计用量：{int(fish.get('input_units', 0)):,} UTF-8 字节 · "
            f"预估费用 ${fish.get('estimated_cost', 0.0):.4f}"
        )
