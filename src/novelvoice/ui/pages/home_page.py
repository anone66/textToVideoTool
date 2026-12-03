"""首页：Google Drive 风格最近项目网格、API 状态概览卡片与快速新建入口。"""

from __future__ import annotations

from PySide6.QtCore import Qt, Signal
from PySide6.QtWidgets import (
    QGridLayout,
    QHBoxLayout,
    QLabel,
    QMessageBox,
    QProgressBar,
    QScrollArea,
    QVBoxLayout,
    QWidget,
)

from novelvoice.core.models import ProjectSummary, WorkflowMode
from novelvoice.ui.context import AppContext
from novelvoice.ui.theme.tokens import LIGHT_TOKENS, M3Tokens
from novelvoice.ui.widgets.m3_widgets import M3Button, M3Card, M3Chip


class HomePage(QWidget):
    new_project_requested = Signal()
    open_project_requested = Signal(str)
    go_settings_requested = Signal()

    def __init__(self, ctx: AppContext, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.ctx = ctx
        self._tokens = LIGHT_TOKENS

        outer = QVBoxLayout(self)
        outer.setContentsMargins(24, 20, 24, 20)
        outer.setSpacing(18)

        # 欢迎标题行
        head = QHBoxLayout()
        title_col = QVBoxLayout()
        title_col.setSpacing(4)
        self._title = QLabel("欢迎使用 NovelVoice Studio")
        self._title.setObjectName("PageTitle")
        self._sub = QLabel("简体中文小说多角色有声化工作台 · DeepSeek 精细标注 + Fish Audio 合成 + 背景音乐混音")
        self._sub.setObjectName("MutedText")
        title_col.addWidget(self._title)
        title_col.addWidget(self._sub)
        head.addLayout(title_col)
        head.addStretch()

        self._new_btn = M3Button("新建小说项目", variant="filled", icon_name="add")
        self._new_btn.clicked.connect(self.new_project_requested.emit)
        self._cfg_btn = M3Button("配置 API Key", variant="outlined", icon_name="settings")
        self._cfg_btn.clicked.connect(self.go_settings_requested.emit)
        head.addWidget(self._cfg_btn)
        head.addWidget(self._new_btn)
        outer.addLayout(head)

        # 三张状态概览卡
        status_row = QHBoxLayout()
        status_row.setSpacing(14)

        self._llm_card = M3Card(subtle=True, padding=16)
        self._llm_title = QLabel("文本标注模型（LLM）")
        self._llm_title.setObjectName("MutedText")
        self._llm_val = QLabel("DeepSeek / deepseek-chat")
        self._llm_val.setObjectName("SectionTitle")
        self._llm_chip = M3Chip("未配置 Key", "warning")
        self._llm_card.body_layout.addWidget(self._llm_title)
        self._llm_card.body_layout.addWidget(self._llm_val)
        self._llm_card.body_layout.addWidget(self._llm_chip, 0, Qt.AlignmentFlag.AlignLeft)

        self._fish_card = M3Card(subtle=True, padding=16)
        self._fish_title = QLabel("Fish Audio 语音模型")
        self._fish_title.setObjectName("MutedText")
        self._fish_val = QLabel("s3-pro-free（免费默认）")
        self._fish_val.setObjectName("SectionTitle")
        self._fish_chip = M3Chip("未配置 Key", "warning")
        self._fish_card.body_layout.addWidget(self._fish_title)
        self._fish_card.body_layout.addWidget(self._fish_val)
        self._fish_card.body_layout.addWidget(self._fish_chip, 0, Qt.AlignmentFlag.AlignLeft)

        self._env_card = M3Card(subtle=True, padding=16)
        self._env_title = QLabel("运行环境与音频引擎")
        self._env_title.setObjectName("MutedText")
        self._env_val = QLabel("便携模式")
        self._env_val.setObjectName("SectionTitle")
        self._env_chip = M3Chip("检测中", "info")
        self._env_card.body_layout.addWidget(self._env_title)
        self._env_card.body_layout.addWidget(self._env_val)
        self._env_card.body_layout.addWidget(self._env_chip, 0, Qt.AlignmentFlag.AlignLeft)

        status_row.addWidget(self._llm_card, 1)
        status_row.addWidget(self._fish_card, 1)
        status_row.addWidget(self._env_card, 1)
        outer.addLayout(status_row)

        # 最近项目区
        sec_lbl = QLabel("我的小说项目")
        sec_lbl.setObjectName("SectionTitle")
        outer.addWidget(sec_lbl)

        self._scroll = QScrollArea()
        self._scroll.setWidgetResizable(True)
        self._scroll.viewport().setAutoFillBackground(False)
        self._grid_host = QWidget()
        self._grid_host.setAutoFillBackground(False)
        self._grid_host.setObjectName("ScrollCanvas")
        self._grid = QGridLayout(self._grid_host)
        self._grid.setContentsMargins(0, 0, 8, 8)
        self._grid.setSpacing(14)
        self._grid.setColumnStretch(0, 1)
        self._grid.setColumnStretch(1, 1)
        self._scroll.setWidget(self._grid_host)
        outer.addWidget(self._scroll, 1)

    def apply_theme(self, tokens: M3Tokens) -> None:
        self._tokens = tokens
        for w in (self._new_btn, self._cfg_btn, self._llm_chip, self._fish_chip, self._env_chip):
            w.apply_theme(tokens)
        self.refresh()

    def refresh(self) -> None:
        profile = self.ctx.config.get_active_llm_profile()
        self._llm_val.setText(f"{profile.name} · {profile.model}")
        if self.ctx.secrets.has(profile.secret_key_name) or "127.0.0.1" in profile.base_url:
            self._llm_chip.set_chip("API Key 已就绪", "success")
        else:
            self._llm_chip.set_chip("需前往设置填写 Key", "warning")

        model_info = self.ctx.catalog.get_fish_model_info(self.ctx.config.fish.model)
        self._fish_val.setText(model_info["label"])
        if self.ctx.secrets.has(self.ctx.config.fish.secret_key_name):
            self._fish_chip.set_chip("Fish Key 已就绪", "success")
        else:
            self._fish_chip.set_chip("需前往设置填写 Key", "warning")

        mode_str = "便携模式 (data/)" if self.ctx.paths.is_portable_mode else "本地用户目录"
        self._env_val.setText(mode_str)
        if self.ctx.paths.resolve_ffmpeg():
            self._env_chip.set_chip("FFmpeg 音频引擎就绪", "success")
        else:
            self._env_chip.set_chip("未找到 FFmpeg", "error")

        # 刷新项目卡片网格（立即解绑父容器防止 deleteLater 延迟造成重影）
        while self._grid.count():
            item = self._grid.takeAt(0)
            w = item.widget()
            if w is not None:
                w.setParent(None)
                w.deleteLater()

        projects = self.ctx.project_manager.list_projects()
        if not projects:
            empty_card = M3Card(subtle=True, padding=32)
            lbl = QLabel("还没有小说项目。点击右上角「新建小说项目」导入简体中文 TXT 开始吧！")
            lbl.setAlignment(Qt.AlignmentFlag.AlignCenter)
            lbl.setObjectName("MutedText")
            empty_card.body_layout.addWidget(lbl)
            self._grid.addWidget(empty_card, 0, 0, 1, 2)
            return

        for idx, prj in enumerate(projects):
            card = self._build_project_card(prj)
            self._grid.addWidget(card, idx // 2, idx % 2)
        self._grid.setRowStretch((len(projects) + 1) // 2, 1)

    def _build_project_card(self, prj: ProjectSummary) -> M3Card:
        card = M3Card(padding=18)
        top = QHBoxLayout()
        name_lbl = QLabel(prj.title)
        name_lbl.setObjectName("SectionTitle")
        mode_chip = M3Chip(
            "全自动" if prj.workflow_mode == WorkflowMode.AUTO else "审校模式",
            "info" if prj.workflow_mode == WorkflowMode.AUTO else "neutral",
        )
        mode_chip.apply_theme(self._tokens)
        top.addWidget(name_lbl, 1)
        top.addWidget(mode_chip)
        card.body_layout.addLayout(top)

        meta = QLabel(
            f"作者：{prj.author or '未知'}  ·  模型：{prj.fish_model}  ·  已完成 {prj.done_count} / {prj.chapter_count} 章"
        )
        meta.setObjectName("MutedText")
        card.body_layout.addWidget(meta)

        bar = QProgressBar()
        bar.setTextVisible(False)
        bar.setRange(0, max(1, prj.chapter_count))
        bar.setValue(prj.done_count)
        card.body_layout.addWidget(bar)

        actions = QHBoxLayout()
        open_btn = M3Button("打开项目", variant="tonal")
        open_btn.apply_theme(self._tokens)
        open_btn.clicked.connect(lambda _=False, pid=prj.id: self.open_project_requested.emit(pid))

        del_btn = M3Button("删除", variant="text")
        del_btn.apply_theme(self._tokens)
        del_btn.clicked.connect(lambda _=False, p=prj: self._confirm_delete(p))

        actions.addWidget(open_btn)
        actions.addStretch()
        actions.addWidget(del_btn)
        card.body_layout.addLayout(actions)
        return card

    def _confirm_delete(self, prj: ProjectSummary) -> None:
        reply = QMessageBox.question(
            self,
            "删除项目",
            f"确定删除项目「{prj.title}」吗？（已导出的 MP3 音频将默认保留在原导出目录）",
            QMessageBox.StandardButton.Yes | QMessageBox.StandardButton.No,
        )
        if reply == QMessageBox.StandardButton.Yes:
            if self.ctx.current_book and self.ctx.current_book.id == prj.id:
                self.ctx.current_book = None
                self.ctx.current_repo = None
            self.ctx.project_manager.delete_project(prj.id, keep_exports=True)
            self.refresh()
