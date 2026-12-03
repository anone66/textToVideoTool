"""合成队列与用量监控页：实时单句进度、限流状态提示、暂停/继续/取消与 API 用量统计。"""

from __future__ import annotations

from datetime import datetime

from PySide6.QtCore import Qt, Signal
from PySide6.QtWidgets import (
    QHBoxLayout,
    QLabel,
    QPlainTextEdit,
    QProgressBar,
    QVBoxLayout,
    QWidget,
)

from novelvoice.ui.context import AppContext
from novelvoice.ui.theme.tokens import LIGHT_TOKENS, M3Tokens
from novelvoice.ui.widgets.m3_widgets import M3Button, M3Card, M3Chip


class QueuePage(QWidget):
    pause_requested = Signal()
    resume_requested = Signal()
    cancel_requested = Signal()

    def __init__(self, ctx: AppContext, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.ctx = ctx
        self._tokens = LIGHT_TOKENS

        root = QVBoxLayout(self)
        root.setContentsMargins(24, 20, 24, 20)
        root.setSpacing(14)

        head = QHBoxLayout()
        title = QLabel("合成队列与运行日志")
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

        # 实时进度卡
        prog_card = M3Card(padding=18)
        top_row = QHBoxLayout()
        self._status_lbl = QLabel("当前无运行中任务")
        self._status_lbl.setObjectName("SectionTitle")
        self._state_chip = M3Chip("空闲", "neutral")
        top_row.addWidget(self._status_lbl, 1)
        top_row.addWidget(self._state_chip)
        prog_card.body_layout.addLayout(top_row)

        self._bar = QProgressBar()
        self._bar.setRange(0, 100)
        self._bar.setValue(0)
        prog_card.body_layout.addWidget(self._bar)

        self._detail_lbl = QLabel("提示：中断或关闭软件后重新启动，已合成片段将直接命中本地缓存自动续传。")
        self._detail_lbl.setObjectName("MutedText")
        prog_card.body_layout.addWidget(self._detail_lbl)
        root.addWidget(prog_card)

        # 用量统计卡
        usage_row = QHBoxLayout()
        usage_row.setSpacing(14)
        self._llm_usage_card = M3Card(subtle=True, padding=16)
        self._llm_usage_lbl = QLabel("DeepSeek / LLM 累计用量：0 输入 / 0 缓存命中 / 0 输出 tokens")
        self._llm_usage_card.body_layout.addWidget(self._llm_usage_lbl)

        self._fish_usage_card = M3Card(subtle=True, padding=16)
        self._fish_usage_lbl = QLabel("Fish Audio 累计用量：0 UTF-8 字节 · 预估费用 $0.000")
        self._fish_usage_card.body_layout.addWidget(self._fish_usage_lbl)

        usage_row.addWidget(self._llm_usage_card, 1)
        usage_row.addWidget(self._fish_usage_card, 1)
        root.addLayout(usage_row)

        # 实时日志流
        log_card = M3Card(padding=14)
        log_head = QHBoxLayout()
        log_title = QLabel("任务执行日志")
        log_title.setObjectName("SectionTitle")
        clear_btn = M3Button("清空日志", variant="text")
        clear_btn.clicked.connect(lambda: self._log_view.clear())
        self._clear_btn = clear_btn
        log_head.addWidget(log_title)
        log_head.addStretch()
        log_head.addWidget(clear_btn)
        log_card.body_layout.addLayout(log_head)

        self._log_view = QPlainTextEdit()
        self._log_view.setReadOnly(True)
        log_card.body_layout.addWidget(self._log_view, 1)
        root.addWidget(log_card, 1)

    def apply_theme(self, tokens: M3Tokens) -> None:
        self._tokens = tokens
        for w in (self._pause_btn, self._resume_btn, self._cancel_btn, self._state_chip, self._clear_btn):
            w.apply_theme(tokens)

    def append_log(self, msg: str) -> None:
        ts = datetime.now().strftime("%H:%M:%S")
        self._log_view.appendPlainText(f"[{ts}] {msg}")

    def set_running_state(self, status_text: str, running: bool, chip_kind: str = "info") -> None:
        self._status_lbl.setText(status_text)
        self._state_chip.set_chip("运行中" if running else "空闲", chip_kind)  # type: ignore[arg-type]

    def set_clip_progress(self, done: int, total: int, desc: str) -> None:
        self._bar.setRange(0, max(1, total))
        self._bar.setValue(done)
        self._detail_lbl.setText(f"片段进度：{done} / {total} · {desc}")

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
