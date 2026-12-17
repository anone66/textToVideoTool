"""合成队列与流水线实时进度页：固定紧凑 4 步总览看板 + 多视角标签/可拖拽双栏工作区。"""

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
    QPushButton,
    QSizePolicy,
    QSplitter,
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
    "pausing": "warning",
    "paused": "warning",
    "cancelling": "warning",
    "cancelled": "neutral",
    "failed": "error",
}

_QUEUE_STATE_CHIP: dict[str, tuple[str, ChipKind]] = {
    "idle": ("空闲", "neutral"),
    "running": ("运行中", "info"),
    "pausing": ("等待暂停", "warning"),
    "paused": ("已暂停", "warning"),
    "cancelling": ("等待中止", "warning"),
    "cancelled": ("已中止", "neutral"),
    "done": ("已完成", "success"),
}


class _StageStepCard(M3Card):
    """流水线单步状态小卡：固定自然高度，永不被下方面板挤压变形。"""

    def __init__(self, step_title: str, default_detail: str, parent: QWidget | None = None) -> None:
        super().__init__(subtle=True, padding=10, parent=parent)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)
        self.setMinimumHeight(82)
        self.body_layout.setSpacing(6)

        head = QHBoxLayout()
        head.setContentsMargins(0, 0, 0, 0)
        head.setSpacing(6)
        self._title_lbl = QLabel(step_title)
        self._title_lbl.setStyleSheet("font-weight: 600; font-size: 13px;")
        self._chip = M3Chip("待命", "neutral")
        head.addWidget(self._title_lbl, 1)
        head.addWidget(self._chip)
        self.body_layout.addLayout(head)

        self._bar = QProgressBar()
        self._bar.setFixedHeight(6)
        self._bar.setTextVisible(False)
        self._bar.setRange(0, 100)
        self._bar.setValue(0)
        self.body_layout.addWidget(self._bar)

        self._detail_lbl = QLabel(default_detail)
        self._detail_lbl.setObjectName("MutedText")
        self._detail_lbl.setToolTip(default_detail)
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
        self._detail_lbl.setToolTip(detail)

    def apply_theme(self, tokens: M3Tokens) -> None:
        self._chip.apply_theme(tokens)


class QueuePage(QWidget):
    pause_requested = Signal()
    resume_requested = Signal()
    cancel_requested = Signal()
    force_cancel_requested = Signal()
    chapter_pause_requested = Signal(str)
    chapter_resume_requested = Signal(str)
    chapter_cancel_requested = Signal(str)
    chapter_retry_requested = Signal(str)
    chapter_reprocess_requested = Signal(str)

    def __init__(self, ctx: AppContext, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.ctx = ctx
        self._tokens = LIGHT_TOKENS
        self._row_chapter_ids: list[str] = []
        self._row_chips: list[M3Chip] = []
        self._row_bars: list[QProgressBar] = []
        self._row_pct_labels: list[QLabel] = []
        self._row_actions: list[tuple[M3Button, M3Button, QLabel]] = []
        self._row_stages: list[str] = []
        self._last_done_count = -1
        self._log_line_count = 0
        self._active_view: str = "split"
        self._queue_state: str = "idle"
        self._inflight_requests: int = 0
        self._is_queue_live: bool = False

        self._llm_trace_order: list[str] = []
        self._llm_trace_events: dict[str, LlmRequestEvent] = {}
        self._llm_trace_chips: dict[str, M3Chip] = {}
        self._last_routes: dict[str, RouteStatusReport] = {}

        self._llm_tick_timer = QTimer(self)
        self._llm_tick_timer.setInterval(200)
        self._llm_tick_timer.timeout.connect(self._tick_inflight_llm_elapsed)

        root = QVBoxLayout(self)
        root.setContentsMargins(20, 14, 20, 14)
        root.setSpacing(10)

        # ---------- 顶栏：标题 + 状态徽章 + 队列控制 ----------
        head = QHBoxLayout()
        head.setSpacing(8)
        title = QLabel("合成队列与流水线进度")
        title.setObjectName("PageTitle")
        self._state_chip = M3Chip("空闲", "neutral")
        head.addWidget(title)
        head.addWidget(self._state_chip)
        head.addStretch()

        self._pause_resume_btn = M3Button("暂停队列", variant="outlined", icon_name="pause", compact=True)
        self._pause_resume_btn.clicked.connect(self._on_global_pause_resume_clicked)
        self._cancel_btn = M3Button("中止队列", variant="danger", icon_name="stop", compact=True)
        self._cancel_btn.clicked.connect(self._on_global_cancel_clicked)
        head.addWidget(self._pause_resume_btn)
        head.addWidget(self._cancel_btn)
        root.addLayout(head)

        # ---------- 1. 固定自然高度的紧凑总览卡（绝不被下方面板压扁） ----------
        prog_card = M3Card(padding=14)
        prog_card.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)
        prog_card.body_layout.setSpacing(8)

        top_row = QHBoxLayout()
        top_row.setSpacing(10)
        self._status_lbl = QLabel("当前无运行中任务")
        self._status_lbl.setObjectName("SectionTitle")
        self._detail_lbl = QLabel("支持多章多块并发批注、受限并发语音生成与多核音频合并；中断后重启自动命中缓存续传。")
        self._detail_lbl.setObjectName("MutedText")
        self._pct_lbl = QLabel("0%")
        self._pct_lbl.setStyleSheet("font-weight: 700; font-size: 15px;")
        top_row.addWidget(self._status_lbl)
        top_row.addWidget(self._detail_lbl, 1)
        top_row.addWidget(self._pct_lbl)
        prog_card.body_layout.addLayout(top_row)

        self._bar = QProgressBar()
        self._bar.setFixedHeight(8)
        self._bar.setTextVisible(False)
        self._bar.setRange(0, 100)
        self._bar.setValue(0)
        prog_card.body_layout.addWidget(self._bar)

        # 4 个可视化阶段步骤卡（完整可见、互不挤压）
        steps_row = QHBoxLayout()
        steps_row.setSpacing(8)
        self._step_role = _StageStepCard("1. 角色准备", "等待启动")
        self._step_annot = _StageStepCard("2. 并发批注", "多章多块 · 充分上下文")
        self._step_synth = _StageStepCard("3. 语音生成", "已批注章节并发合成")
        self._step_export = _StageStepCard("4. 音频合并", "FFmpeg 多核混音导出")
        self._step_cards = (self._step_role, self._step_annot, self._step_synth, self._step_export)
        for card in self._step_cards:
            steps_row.addWidget(card, 1)
        prog_card.body_layout.addLayout(steps_row)

        # 底部一行合并：代理路由徽章 + 累计用量精简指标
        meta_row = QHBoxLayout()
        meta_row.setSpacing(8)
        route_lbl = QLabel("路由：")
        route_lbl.setObjectName("MutedText")
        self._llm_route_chip = M3Chip("LLM: 解析中", "neutral")
        self._fish_route_chip = M3Chip("Fish: 解析中", "neutral")
        self._route_detail_lbl = QLabel("发起请求后自动验证 TCP 对端")
        self._route_detail_lbl.setObjectName("MutedText")

        self._llm_usage_lbl = QLabel("LLM 0入/0出")
        self._llm_usage_lbl.setObjectName("MutedText")
        self._fish_usage_lbl = QLabel("Fish 0B · $0.000")
        self._fish_usage_lbl.setObjectName("MutedText")

        meta_row.addWidget(route_lbl)
        meta_row.addWidget(self._llm_route_chip)
        meta_row.addWidget(self._fish_route_chip)
        meta_row.addWidget(self._route_detail_lbl, 1)
        meta_row.addWidget(self._llm_usage_lbl)
        sep_lbl = QLabel("|")
        sep_lbl.setObjectName("MutedText")
        meta_row.addWidget(sep_lbl)
        meta_row.addWidget(self._fish_usage_lbl)
        prog_card.body_layout.addLayout(meta_row)
        root.addWidget(prog_card)

        # ---------- 2. 宽敞主体工作区：胶囊视角切换 + 可拖拽分屏 ----------
        detail_card = M3Card(padding=12)
        detail_card.body_layout.setSpacing(8)

        tab_bar = QHBoxLayout()
        tab_bar.setSpacing(6)
        self._view_buttons: dict[str, QPushButton] = {}
        view_defs = [
            ("split", "双栏同看（章节 + LLM）"),
            ("chapters", "章节进度"),
            ("llm", "LLM 请求耗时"),
            ("logs", "执行日志"),
        ]
        for key, text in view_defs:
            btn = QPushButton(text)
            btn.setObjectName("SegmentTab")
            btn.setCursor(Qt.CursorShape.PointingHandCursor)
            btn.setFixedHeight(30)
            btn.clicked.connect(lambda _=False, k=key: self.set_active_view(k))
            tab_bar.addWidget(btn)
            self._view_buttons[key] = btn

        tab_bar.addStretch()

        self._clear_trace_btn = M3Button("清空请求记录", variant="text", compact=True)
        self._clear_trace_btn.clicked.connect(self.clear_llm_traces)
        self._clear_btn = M3Button("清空日志", variant="text", compact=True)
        self._clear_btn.clicked.connect(self._clear_logs)
        tab_bar.addWidget(self._clear_trace_btn)
        tab_bar.addWidget(self._clear_btn)
        detail_card.body_layout.addLayout(tab_bar)

        self._detail_splitter = QSplitter(Qt.Orientation.Vertical)
        self._detail_splitter.setChildrenCollapsible(False)

        # 面板 A：章节实时进度明细表
        self._chapter_panel = QWidget()
        ch_lay = QVBoxLayout(self._chapter_panel)
        ch_lay.setContentsMargins(0, 2, 0, 2)
        ch_lay.setSpacing(6)
        ch_head = QHBoxLayout()
        ch_title = QLabel("章节实时进度")
        ch_title.setStyleSheet("font-weight: 600; font-size: 13px;")
        self._ch_summary_lbl = QLabel("暂无排队章节")
        self._ch_summary_lbl.setObjectName("MutedText")
        ch_head.addWidget(ch_title)
        ch_head.addStretch()
        ch_head.addWidget(self._ch_summary_lbl)
        ch_lay.addLayout(ch_head)

        self._chapter_table = QTableWidget(0, 6)
        self._chapter_table.setHorizontalHeaderLabels(["序号", "章节标题", "当前步骤", "阶段进度", "实时详情", "操作"])
        self._chapter_table.verticalHeader().setVisible(False)
        self._chapter_table.setSelectionMode(QTableWidget.SelectionMode.NoSelection)
        self._chapter_table.setEditTriggers(QTableWidget.EditTrigger.NoEditTriggers)
        ch_header = self._chapter_table.horizontalHeader()
        ch_header.setSectionResizeMode(0, QHeaderView.ResizeMode.Fixed)
        ch_header.setSectionResizeMode(1, QHeaderView.ResizeMode.Interactive)
        ch_header.setSectionResizeMode(2, QHeaderView.ResizeMode.Fixed)
        ch_header.setSectionResizeMode(3, QHeaderView.ResizeMode.Fixed)
        ch_header.setSectionResizeMode(4, QHeaderView.ResizeMode.Stretch)
        ch_header.setSectionResizeMode(5, QHeaderView.ResizeMode.Fixed)
        self._chapter_table.setColumnWidth(0, 50)
        self._chapter_table.setColumnWidth(1, 180)
        self._chapter_table.setColumnWidth(2, 106)
        self._chapter_table.setColumnWidth(3, 134)
        self._chapter_table.setColumnWidth(5, 148)
        ch_lay.addWidget(self._chapter_table, 1)

        # 面板 B：每一步 LLM 请求与响应时间实时进度表
        self._trace_panel = QWidget()
        tr_lay = QVBoxLayout(self._trace_panel)
        tr_lay.setContentsMargins(0, 2, 0, 2)
        tr_lay.setSpacing(6)
        trace_head = QHBoxLayout()
        trace_title = QLabel("LLM 请求与响应时间进度")
        trace_title.setStyleSheet("font-weight: 600; font-size: 13px;")
        self._llm_trace_summary_lbl = QLabel("等待 LLM 请求...")
        self._llm_trace_summary_lbl.setObjectName("MutedText")
        trace_head.addWidget(trace_title)
        trace_head.addStretch()
        trace_head.addWidget(self._llm_trace_summary_lbl)
        tr_lay.addLayout(trace_head)

        self._llm_trace_table = QTableWidget(0, 6)
        self._llm_trace_table.setHorizontalHeaderLabels(["步骤 / 章节块", "状态", "代理路由", "发送时间", "响应耗时", "模型与详情"])
        self._llm_trace_table.verticalHeader().setVisible(False)
        self._llm_trace_table.setSelectionMode(QTableWidget.SelectionMode.NoSelection)
        self._llm_trace_table.setEditTriggers(QTableWidget.EditTrigger.NoEditTriggers)
        tr_header = self._llm_trace_table.horizontalHeader()
        tr_header.setSectionResizeMode(0, QHeaderView.ResizeMode.Interactive)
        tr_header.setSectionResizeMode(1, QHeaderView.ResizeMode.Fixed)
        tr_header.setSectionResizeMode(2, QHeaderView.ResizeMode.Interactive)
        tr_header.setSectionResizeMode(3, QHeaderView.ResizeMode.Fixed)
        tr_header.setSectionResizeMode(4, QHeaderView.ResizeMode.Fixed)
        tr_header.setSectionResizeMode(5, QHeaderView.ResizeMode.Stretch)
        self._llm_trace_table.setColumnWidth(0, 190)
        self._llm_trace_table.setColumnWidth(1, 82)
        self._llm_trace_table.setColumnWidth(2, 162)
        self._llm_trace_table.setColumnWidth(3, 70)
        self._llm_trace_table.setColumnWidth(4, 82)
        tr_lay.addWidget(self._llm_trace_table, 1)

        # 面板 C：任务执行日志流
        self._log_panel = QWidget()
        log_lay = QVBoxLayout(self._log_panel)
        log_lay.setContentsMargins(0, 2, 0, 2)
        log_lay.setSpacing(6)
        log_title = QLabel("任务执行日志")
        log_title.setStyleSheet("font-weight: 600; font-size: 13px;")
        log_lay.addWidget(log_title)

        self._log_view = QPlainTextEdit()
        self._log_view.setReadOnly(True)
        log_lay.addWidget(self._log_view, 1)

        self._detail_splitter.addWidget(self._chapter_panel)
        self._detail_splitter.addWidget(self._trace_panel)
        self._detail_splitter.addWidget(self._log_panel)
        detail_card.body_layout.addWidget(self._detail_splitter, 1)
        root.addWidget(detail_card, 1)

        self.set_active_view("split")
        self._sync_global_controls("idle", 0)
        self.refresh_proxy_status()

    def _on_global_pause_resume_clicked(self) -> None:
        if self._queue_state == "paused":
            self.resume_requested.emit()
        elif self._queue_state == "running":
            self.pause_requested.emit()

    def _on_global_cancel_clicked(self) -> None:
        if self._queue_state == "cancelling":
            self.force_cancel_requested.emit()
        elif self._queue_state in ("running", "pausing", "paused"):
            self.cancel_requested.emit()

    def _set_button_style(self, btn: M3Button, text: str, variant: str, icon_name: str = "") -> None:
        btn.setText(text)
        btn._variant = variant  # type: ignore[assignment]
        btn._icon_name = icon_name
        btn.setProperty("variant", variant)
        btn.style().unpolish(btn)
        btn.style().polish(btn)
        if not icon_name:
            from PySide6.QtGui import QIcon

            btn.setIcon(QIcon())
        btn.apply_theme(self._tokens)

    def _sync_global_controls(self, state: str, inflight: int = 0) -> None:
        """按队列单一状态机更新顶栏状态徽章与互斥按钮，不再同时并列显示无意义的暂停与继续。"""
        self._queue_state = state
        self._inflight_requests = inflight
        self._is_queue_live = state in ("running", "pausing", "paused", "cancelling")

        chip_text, chip_kind = _QUEUE_STATE_CHIP.get(state, ("空闲", "neutral"))
        if state == "pausing" and inflight > 0:
            chip_text = f"等待暂停 ({inflight})"
        elif state == "cancelling" and inflight > 0:
            chip_text = f"等待中止 ({inflight})"
        self._state_chip.set_chip(chip_text, chip_kind)

        if state in ("idle", "done", "cancelled"):
            self._pause_resume_btn.setVisible(False)
            self._cancel_btn.setVisible(False)
            return

        self._pause_resume_btn.setVisible(True)
        self._cancel_btn.setVisible(True)

        if state == "running":
            self._set_button_style(self._pause_resume_btn, "暂停队列", "outlined", "pause")
            self._pause_resume_btn.setEnabled(True)
            self._pause_resume_btn.setToolTip("等待当前进行中的请求自然完成后立即暂停，不丢失已生成内容")
            self._set_button_style(self._cancel_btn, "中止队列", "danger", "stop")
            self._cancel_btn.setEnabled(True)
            self._cancel_btn.setToolTip("不再发起新请求，等当前进行中的请求结束后立即中止并保留已缓存进度")
        elif state == "pausing":
            label = f"等待暂停 ({inflight})..." if inflight > 0 else "正在暂停..."
            self._set_button_style(self._pause_resume_btn, label, "outlined", "pause")
            self._pause_resume_btn.setEnabled(False)
            self._pause_resume_btn.setToolTip("正在等待当前在途请求自然收尾，随后立即进入暂停状态")
            self._set_button_style(self._cancel_btn, "中止队列", "danger", "stop")
            self._cancel_btn.setEnabled(True)
        elif state == "paused":
            self._set_button_style(self._pause_resume_btn, "继续队列", "filled", "play")
            self._pause_resume_btn.setEnabled(True)
            self._pause_resume_btn.setToolTip("从当前断点继续执行剩余任务")
            self._set_button_style(self._cancel_btn, "中止队列", "danger", "stop")
            self._cancel_btn.setEnabled(True)
        elif state == "cancelling":
            self._set_button_style(self._pause_resume_btn, "正在收尾...", "outlined", "pause")
            self._pause_resume_btn.setEnabled(False)
            self._set_button_style(self._cancel_btn, "强制立即中断", "danger", "stop")
            self._cancel_btn.setEnabled(True)
            self._cancel_btn.setToolTip("当前正在等待在途请求自然完成；若网络卡死，可再次点击立即强制中断")

    def set_active_view(self, view_key: str) -> None:
        """在双栏同看 / 章节进度 / LLM 请求耗时 / 执行日志之间切换，释放完整阅读空间。"""
        if view_key not in self._view_buttons:
            return
        self._active_view = view_key
        for k, btn in self._view_buttons.items():
            btn.setProperty("active", "true" if k == view_key else "false")
            btn.style().unpolish(btn)
            btn.style().polish(btn)

        self._chapter_panel.setVisible(view_key in ("split", "chapters"))
        self._trace_panel.setVisible(view_key in ("split", "llm"))
        self._log_panel.setVisible(view_key == "logs")

        self._clear_trace_btn.setVisible(view_key in ("split", "llm"))
        self._clear_btn.setVisible(view_key == "logs")

        if view_key == "split":
            self._detail_splitter.setSizes([240, 240, 0])
        elif view_key == "chapters":
            self._detail_splitter.setSizes([500, 0, 0])
        elif view_key == "llm":
            self._detail_splitter.setSizes([0, 500, 0])
        elif view_key == "logs":
            self._detail_splitter.setSizes([0, 0, 500])

    def _refresh_tab_badges(self) -> None:
        ch_n = len(self._row_chapter_ids)
        self._view_buttons["chapters"].setText(f"章节进度 ({ch_n})" if ch_n else "章节进度")

        events = list(self._llm_trace_events.values())
        inflight = sum(1 for e in events if e.status in ("sending", "retrying"))
        total_llm = len(events)
        if inflight > 0:
            self._view_buttons["llm"].setText(f"LLM 请求 ({inflight} 进行中 / {total_llm})")
        elif total_llm > 0:
            self._view_buttons["llm"].setText(f"LLM 请求 ({total_llm})")
        else:
            self._view_buttons["llm"].setText("LLM 请求耗时")

        self._view_buttons["logs"].setText(
            f"执行日志 ({self._log_line_count})" if self._log_line_count else "执行日志"
        )

    def _clear_logs(self) -> None:
        self._log_view.clear()
        self._log_line_count = 0
        self._refresh_tab_badges()

    def apply_theme(self, tokens: M3Tokens) -> None:
        self._tokens = tokens
        for w in (
            self._pause_resume_btn,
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
        for btn1, btn2, _ in self._row_actions:
            btn1.apply_theme(tokens)
            btn2.apply_theme(tokens)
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

        mode_names = {"system": "系统代理", "none": "直连", "custom": "自定义"}
        parts = [mode_names.get(cfg.proxy.mode, cfg.proxy.mode)]
        if llm_rep and llm_rep.peer_addr:
            parts.append(f"LLM 实连 {llm_rep.peer_addr}")
        if fish_rep and fish_rep.peer_addr:
            parts.append(f"Fish 实连 {fish_rep.peer_addr}")
        if not (llm_rep and llm_rep.peer_addr) and not (fish_rep and fish_rep.peer_addr):
            if r_llm.warning or r_fish.warning:
                parts.append(r_llm.warning or r_fish.warning)
            else:
                parts.append("请求后自动显示实连对端")
        detail_text = " · ".join(parts)
        self._route_detail_lbl.setText(detail_text)
        self._route_detail_lbl.setToolTip(detail_text)

    def _apply_route_chip(
        self,
        chip: M3Chip,
        name: str,
        cfg_uses_proxy: bool,
        cfg_proxy: str,
        cfg_reason: str,
        report: RouteStatusReport | None,
    ) -> None:
        valid_rep = (
            report
            if (report is not None and report.mode == self.ctx.config.proxy.mode and report.proxy_url == cfg_proxy)
            else None
        )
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
        self._refresh_tab_badges()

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
                f"入 {ev.prompt_tokens:,} / 缓 {ev.cached_tokens:,} / 出 {ev.completion_tokens:,}"
                if (ev.prompt_tokens or ev.completion_tokens)
                else "响应成功"
            )
            return f"{ev.model} · {tok}"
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

            while len(self._llm_trace_order) > _MAX_LLM_TRACE_ROWS:
                old_id = self._llm_trace_order.pop()
                self._llm_trace_events.pop(old_id, None)
                self._llm_trace_chips.pop(old_id, None)
                self._llm_trace_table.removeRow(self._llm_trace_table.rowCount() - 1)

        row = self._llm_trace_order.index(ev.request_id)
        self._update_llm_trace_row(row, ev)
        self._update_llm_trace_summary()
        self._refresh_tab_badges()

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
        self._log_line_count += 1
        self._refresh_tab_badges()

    def set_running_state(self, status_text: str, running: bool, chip_kind: str = "info") -> None:
        self._status_lbl.setText(status_text)
        if running:
            if self._queue_state not in ("running", "pausing", "paused", "cancelling"):
                self._sync_global_controls("running", 0)
        else:
            if chip_kind == "error":
                self._sync_global_controls("idle", 0)
                self._state_chip.set_chip("异常中止", "error")
            elif self._queue_state == "cancelled":
                self._sync_global_controls("cancelled", 0)
            elif chip_kind == "success":
                self._sync_global_controls("done", 0)
            else:
                self._sync_global_controls("idle", 0)
            # 队列结束后刷新单章操作按钮（让暂停/中止/失败章节露出「重试」按钮）
            for row, cid in enumerate(self._row_chapter_ids):
                if row < len(self._row_stages):
                    self._update_chapter_row_actions(row, cid, self._row_stages[row])

    def set_clip_progress(self, done: int, total: int, desc: str) -> None:
        if not self._row_chapter_ids:
            self._bar.setRange(0, max(1, total))
            self._bar.setValue(done)
            pct = int(round(done * 100 / max(1, total)))
            self._pct_lbl.setText(f"{pct}%")
            self._detail_lbl.setText(f"片段进度：{done} / {total} · {desc}")

    def apply_pipeline_snapshot(self, snap: PipelineProgressSnapshot) -> None:
        """实时更新 4 步总览看板、整体进度条、单一队列状态机与逐章独立操作。"""
        self._bar.setRange(0, 100)
        self._bar.setValue(snap.overall_percent)
        self._pct_lbl.setText(f"{snap.overall_percent}%")
        self._detail_lbl.setText(snap.summary_text)
        self._detail_lbl.setToolTip(snap.summary_text)
        self._sync_global_controls(snap.queue_state, snap.inflight_requests)

        role_map: dict[str, tuple[str, ChipKind, int, int]] = {
            "skipped": ("已就绪", "success", 1, 1),
            "running": ("抽取中", "info", 0, 1),
            "done": ("已完成", "success", 1, 1),
            "failed": ("动态发现", "warning", 1, 1),
        }
        r_text, r_kind, r_d, r_t = role_map.get(snap.role_extract_status, ("待命", "neutral", 0, 1))
        self._step_role.set_state(r_text, r_kind, r_d, r_t, snap.role_extract_detail)

        if snap.annotate_total_chapters == 0:
            self._step_annot.set_state("已跳过", "success", 1, 1, "所选章节均已批注")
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
                f"块 {snap.annotate_done_chunks}/{snap.annotate_total_chunks}",
            )

        if snap.synth_total_chapters == 0:
            self._step_synth.set_state("审校模式", "warning", 0, 1, "待人工审校后合成")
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
                f"句 {snap.synth_done_clips}/{clip_tot}",
            )

        if snap.export_total_chapters == 0:
            self._step_export.set_state("未启用", "neutral", 0, 1, "审校后再执行导出")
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
                f"章节 {snap.export_done_chapters}/{snap.export_total_chapters} · {snap.export_total_threads} 线程",
            )

        self._ch_summary_lbl.setText(
            f"共 {snap.total_chapters} 章 · 完成 {snap.done_chapters} · "
            f"待审校 {snap.review_waiting_chapters} · 暂停 {snap.paused_chapters} · "
            f"中止 {snap.cancelled_chapters} · 失败 {snap.failed_chapters}"
        )
        new_ids = [c.chapter_id for c in snap.chapters]
        if new_ids != self._row_chapter_ids:
            self._rebuild_chapter_rows(snap)
        else:
            self._update_chapter_rows_in_place(snap)
        self._refresh_tab_badges()

        progress_milestone = snap.done_chapters + snap.annotate_done_chapters + snap.synth_done_chapters
        if progress_milestone != self._last_done_count:
            self._last_done_count = progress_milestone
            self.refresh_usage()

    def _rebuild_chapter_rows(self, snap: PipelineProgressSnapshot) -> None:
        self._row_chapter_ids = [c.chapter_id for c in snap.chapters]
        self._row_chips = []
        self._row_bars = []
        self._row_pct_labels = []
        self._row_actions = []
        self._row_stages = [c.stage for c in snap.chapters]
        self._chapter_table.setRowCount(len(snap.chapters))

        for row, ch in enumerate(snap.chapters):
            self._chapter_table.setRowHeight(row, 42)
            idx_item = QTableWidgetItem(f"{ch.chapter_index:03d}")
            idx_item.setTextAlignment(Qt.AlignmentFlag.AlignCenter)
            self._chapter_table.setItem(row, 0, idx_item)

            title_item = QTableWidgetItem(ch.title)
            title_item.setToolTip(ch.title)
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
            bar.setFixedHeight(8)
            bar.setTextVisible(False)
            pct_lbl = QLabel("0%")
            pct_lbl.setObjectName("MutedText")
            pct_lbl.setFixedWidth(34)
            pct_lbl.setAlignment(Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter)
            bar_wrap = QWidget()
            bar_lay = QHBoxLayout(bar_wrap)
            bar_lay.setContentsMargins(8, 6, 8, 6)
            bar_lay.setSpacing(6)
            bar_lay.addWidget(bar, 1)
            bar_lay.addWidget(pct_lbl)
            self._chapter_table.setCellWidget(row, 3, bar_wrap)
            self._row_bars.append(bar)
            self._row_pct_labels.append(pct_lbl)

            detail_item = QTableWidgetItem(ch.detail)
            detail_item.setToolTip(ch.detail)
            self._chapter_table.setItem(row, 4, detail_item)

            # 第 5 列：单章独立状态操作按钮（按该章当前状态互斥显示）
            act_wrap = QWidget()
            act_lay = QHBoxLayout(act_wrap)
            act_lay.setContentsMargins(4, 4, 4, 4)
            act_lay.setSpacing(4)
            btn_primary = M3Button("暂停", variant="outlined", compact=True)
            btn_primary.setFixedHeight(28)
            btn_primary.apply_theme(self._tokens)
            btn_secondary = M3Button("中止", variant="danger", compact=True)
            btn_secondary.setFixedHeight(28)
            btn_secondary.apply_theme(self._tokens)
            done_lbl = QLabel("—")
            done_lbl.setObjectName("MutedText")
            done_lbl.setAlignment(Qt.AlignmentFlag.AlignCenter)

            cid = ch.chapter_id
            btn_primary.clicked.connect(lambda _=False, r=row, c=cid: self._on_row_primary_clicked(r, c))
            btn_secondary.clicked.connect(lambda _=False, r=row, c=cid: self._on_row_secondary_clicked(r, c))

            act_lay.addWidget(btn_primary)
            act_lay.addWidget(btn_secondary)
            act_lay.addWidget(done_lbl)
            act_lay.addStretch()
            self._chapter_table.setCellWidget(row, 5, act_wrap)
            self._row_actions.append((btn_primary, btn_secondary, done_lbl))

        self._update_chapter_rows_in_place(snap)

    def _on_row_primary_clicked(self, row: int, chapter_id: str) -> None:
        if row >= len(self._row_stages):
            return
        st = self._row_stages[row]
        if st in ("queued", "annotating", "waiting_synth", "synthesizing", "waiting_export", "exporting"):
            self.chapter_pause_requested.emit(chapter_id)
        elif st == "paused":
            if self._is_queue_live:
                self.chapter_resume_requested.emit(chapter_id)
            else:
                self.chapter_retry_requested.emit(chapter_id)
        elif st in ("cancelled", "failed"):
            self.chapter_retry_requested.emit(chapter_id)
        elif st == "done" and not self._is_queue_live:
            self.chapter_reprocess_requested.emit(chapter_id)

    def _on_row_secondary_clicked(self, row: int, chapter_id: str) -> None:
        if row >= len(self._row_stages):
            return
        st = self._row_stages[row]
        if st in ("queued", "annotating", "waiting_synth", "synthesizing", "waiting_export", "exporting", "pausing", "paused"):
            self.chapter_cancel_requested.emit(chapter_id)

    def _update_chapter_row_actions(self, row: int, chapter_id: str, stage: str) -> None:
        if row >= len(self._row_actions):
            return
        _ = chapter_id
        btn1, btn2, done_lbl = self._row_actions[row]

        if stage == "done":
            done_lbl.setVisible(False)
            self._set_button_style(btn1, "完全重做", "outlined")
            btn1.setEnabled(not self._is_queue_live)
            btn1.setToolTip(
                "等当前队列结束后可完全重新处理该章"
                if self._is_queue_live
                else "清空该章旧分句、LLM 标注、音频缓存及导出文件，从头完全重新处理"
            )
            btn1.setVisible(True)
            btn2.setVisible(False)
            return

        if stage == "annotated":
            btn1.setVisible(False)
            btn2.setVisible(False)
            done_lbl.setVisible(True)
            return

        done_lbl.setVisible(False)

        if stage in ("queued", "annotating", "waiting_synth", "synthesizing", "waiting_export", "exporting"):
            self._set_button_style(btn1, "暂停", "outlined")
            btn1.setEnabled(True)
            btn1.setToolTip("等待该章当前请求结束后暂停，不影响其他章节")
            btn1.setVisible(True)
            self._set_button_style(btn2, "中止", "danger")
            btn2.setEnabled(True)
            btn2.setToolTip("等待该章当前请求结束后中止，保留已缓存进度")
            btn2.setVisible(True)
        elif stage == "pausing":
            self._set_button_style(btn1, "待暂停", "outlined")
            btn1.setEnabled(False)
            btn1.setToolTip("正在等待该章在途请求完成...")
            btn1.setVisible(True)
            self._set_button_style(btn2, "中止", "danger")
            btn2.setEnabled(True)
            btn2.setVisible(True)
        elif stage == "paused":
            self._set_button_style(btn1, "继续", "tonal")
            btn1.setEnabled(True)
            btn1.setToolTip("继续执行该章节（已完成内容自动命中缓存）")
            btn1.setVisible(True)
            btn2.setVisible(self._is_queue_live)
            if self._is_queue_live:
                self._set_button_style(btn2, "中止", "danger")
                btn2.setEnabled(True)
        elif stage == "cancelling":
            self._set_button_style(btn1, "中止中", "outlined")
            btn1.setEnabled(False)
            btn1.setToolTip("正在等待该章在途请求收尾...")
            btn1.setVisible(True)
            btn2.setVisible(False)
        elif stage in ("cancelled", "failed"):
            self._set_button_style(btn1, "重试", "tonal")
            btn1.setEnabled(not self._is_queue_live)
            btn1.setToolTip("等当前队列结束后可单独重试该章" if self._is_queue_live else "重新执行该章节（已缓存片段秒过）")
            btn1.setVisible(True)
            btn2.setVisible(False)
        else:
            btn1.setVisible(False)
            btn2.setVisible(False)
            done_lbl.setVisible(True)

    def _update_chapter_rows_in_place(self, snap: PipelineProgressSnapshot) -> None:
        self._row_stages = [c.stage for c in snap.chapters]
        for row, ch in enumerate(snap.chapters):
            if row >= len(self._row_chips):
                break
            kind = _STAGE_CHIP_KIND.get(ch.stage, "neutral")
            self._row_chips[row].set_chip(ch.stage_label, kind)

            bar = self._row_bars[row]
            if ch.stage == "exporting":
                bar.setRange(0, 100)
                bar.setValue(85)
                pct = 85
            elif ch.stage in ("done", "annotated"):
                bar.setRange(0, 100)
                bar.setValue(100)
                pct = 100
            else:
                tot = max(1, ch.progress_total)
                val = max(0, min(ch.progress_done, tot))
                bar.setRange(0, tot)
                bar.setValue(val)
                pct = int(round(val * 100 / tot))

            if row < len(self._row_pct_labels):
                self._row_pct_labels[row].setText(f"{pct}%")

            detail_item = self._chapter_table.item(row, 4)
            if detail_item is not None:
                detail_item.setText(ch.detail)
                detail_item.setToolTip(ch.detail)

            self._update_chapter_row_actions(row, ch.chapter_id, ch.stage)

    def refresh_usage(self) -> None:
        repo = self.ctx.current_repo
        if not repo:
            return
        usage = repo.summarize_usage()
        llm = usage.get("llm", {})
        fish = usage.get("fish", {})
        in_tok = int(llm.get("input_units", 0))
        cached_tok = int(llm.get("cached_units", 0))
        out_tok = int(llm.get("output_units", 0))
        fish_bytes = int(fish.get("input_units", 0))
        fish_cost = float(fish.get("estimated_cost", 0.0))

        self._llm_usage_lbl.setText(f"LLM {in_tok:,}入/{out_tok:,}出")
        self._llm_usage_lbl.setToolTip(
            f"DeepSeek / LLM 累计用量：{in_tok:,} 输入 · {cached_tok:,} 缓存命中 · {out_tok:,} 输出 tokens"
        )
        self._fish_usage_lbl.setText(f"Fish {fish_bytes:,}B · ${fish_cost:.4f}")
        self._fish_usage_lbl.setToolTip(
            f"Fish Audio 累计用量：{fish_bytes:,} UTF-8 字节 · 预估费用 ${fish_cost:.4f}"
        )
