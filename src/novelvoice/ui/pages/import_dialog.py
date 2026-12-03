"""新建小说项目向导弹窗（选择 TXT -> 编码识别与分章预览 -> 模式/模型/BGM 初始设置）。"""

from __future__ import annotations

import shutil
from pathlib import Path

from PySide6.QtCore import Qt
from PySide6.QtWidgets import (
    QComboBox,
    QDialog,
    QFileDialog,
    QFormLayout,
    QHBoxLayout,
    QLabel,
    QLineEdit,
    QListWidget,
    QListWidgetItem,
    QMessageBox,
    QPlainTextEdit,
    QSplitter,
    QVBoxLayout,
    QWidget,
)

from novelvoice.core.importer import (
    DEFAULT_CHAPTER_PATTERN,
    ChapterDraft,
    detect_and_decode,
    drafts_to_chapters,
    split_chapters,
)
from novelvoice.core.models import BgmMode, WorkflowMode
from novelvoice.ui.context import AppContext
from novelvoice.ui.widgets.m3_widgets import M3Button, M3Card, M3Chip


class NewProjectDialog(QDialog):
    """Material 3 卡片式新建小说导入向导。"""

    def __init__(self, ctx: AppContext, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.ctx = ctx
        self.setWindowTitle("新建小说项目")
        self.resize(960, 660)

        self._raw_bytes: bytes = b""
        self._source_path: Path | None = None
        self._drafts: list[ChapterDraft] = []
        self.created_project_id: str = ""

        root = QVBoxLayout(self)
        root.setContentsMargins(20, 20, 20, 20)
        root.setSpacing(14)

        # 顶栏：选文件 + 基本信息
        top_card = M3Card(padding=16)
        file_row = QHBoxLayout()
        self._file_edit = QLineEdit()
        self._file_edit.setPlaceholderText("请选择简体中文小说 TXT 文件...")
        self._file_edit.setReadOnly(True)
        self._pick_btn = M3Button("选择 TXT 文件", variant="tonal", icon_name="folder_open")
        self._pick_btn.clicked.connect(self._pick_file)

        self._encoding_combo = QComboBox()
        self._encoding_combo.addItems(["自动识别", "utf-8", "gb18030", "gbk", "utf-16"])
        self._encoding_combo.currentTextChanged.connect(self._reparse)

        self._enc_chip = M3Chip("未选择", "neutral")

        file_row.addWidget(self._file_edit, 1)
        file_row.addWidget(self._pick_btn)
        file_row.addWidget(QLabel("编码："))
        file_row.addWidget(self._encoding_combo)
        file_row.addWidget(self._enc_chip)
        top_card.body_layout.addLayout(file_row)

        meta_row = QHBoxLayout()
        self._title_edit = QLineEdit()
        self._title_edit.setPlaceholderText("书名（自动取文件名）")
        self._author_edit = QLineEdit()
        self._author_edit.setPlaceholderText("作者（可选）")

        self._mode_combo = QComboBox()
        self._mode_combo.addItem("全自动模式（一键完成全部流程）", WorkflowMode.AUTO.value)
        self._mode_combo.addItem("审校模式（标注后人工确认再合成）", WorkflowMode.REVIEW.value)
        if ctx.config.default_workflow_mode == WorkflowMode.REVIEW:
            self._mode_combo.setCurrentIndex(1)

        self._model_combo = QComboBox()
        for m in ctx.catalog.fish_models:
            self._model_combo.addItem(m["label"], m["id"])
        idx = self._model_combo.findData(ctx.config.fish.model)
        if idx >= 0:
            self._model_combo.setCurrentIndex(idx)

        self._bgm_combo = QComboBox()
        self._bgm_combo.addItem("关闭背景音乐", "")
        for track in ctx.load_bgm_tracks():
            if track.enabled:
                self._bgm_combo.addItem(f"固定 BGM：{track.name}", track.id)

        meta_row.addWidget(QLabel("书名："))
        meta_row.addWidget(self._title_edit, 2)
        meta_row.addWidget(QLabel("作者："))
        meta_row.addWidget(self._author_edit, 1)
        meta_row.addWidget(QLabel("模式："))
        meta_row.addWidget(self._mode_combo, 2)
        meta_row.addWidget(QLabel("模型："))
        meta_row.addWidget(self._model_combo, 2)
        meta_row.addWidget(QLabel("配乐："))
        meta_row.addWidget(self._bgm_combo, 2)
        top_card.body_layout.addLayout(meta_row)

        regex_row = QHBoxLayout()
        self._regex_edit = QLineEdit(
            ctx.catalog.chapter_patterns_data.get("default_pattern", DEFAULT_CHAPTER_PATTERN)
        )
        self._reparse_btn = M3Button("重新分章", variant="outlined", icon_name="refresh")
        self._reparse_btn.clicked.connect(self._reparse)
        regex_row.addWidget(QLabel("分章正则："))
        regex_row.addWidget(self._regex_edit, 1)
        regex_row.addWidget(self._reparse_btn)
        top_card.body_layout.addLayout(regex_row)
        root.addWidget(top_card)

        # 中部：分章预览（左章表 + 右正文）
        preview_card = M3Card(padding=14)
        header_row = QHBoxLayout()
        self._summary_lbl = QLabel("分章预览（请先选择 TXT 文件）")
        self._summary_lbl.setObjectName("SectionTitle")
        header_row.addWidget(self._summary_lbl)
        header_row.addStretch()
        preview_card.body_layout.addLayout(header_row)

        splitter = QSplitter(Qt.Orientation.Horizontal)
        self._chapter_list = QListWidget()
        self._chapter_list.currentRowChanged.connect(self._on_chapter_selected)
        self._chapter_preview = QPlainTextEdit()
        self._chapter_preview.setReadOnly(True)
        self._chapter_preview.setPlaceholderText("点击左侧章节查看清洗后的正文预览...")
        splitter.addWidget(self._chapter_list)
        splitter.addWidget(self._chapter_preview)
        splitter.setStretchFactor(0, 2)
        splitter.setStretchFactor(1, 5)
        preview_card.body_layout.addWidget(splitter, 1)
        root.addWidget(preview_card, 1)

        # 底栏按钮
        btn_row = QHBoxLayout()
        btn_row.addStretch()
        cancel_btn = M3Button("取消", variant="text")
        cancel_btn.clicked.connect(self.reject)
        self._create_btn = M3Button("创建项目并导入章节", variant="filled", icon_name="check")
        self._create_btn.setEnabled(False)
        self._create_btn.clicked.connect(self._create_project)
        btn_row.addWidget(cancel_btn)
        btn_row.addWidget(self._create_btn)
        root.addLayout(btn_row)

    def _pick_file(self) -> None:
        path_str, _ = QFileDialog.getOpenFileName(
            self,
            "选择简体中文小说 TXT",
            "",
            "文本文件 (*.txt);;所有文件 (*.*)",
        )
        if not path_str:
            return
        self._source_path = Path(path_str)
        self._file_edit.setText(str(self._source_path))
        if not self._title_edit.text().strip():
            self._title_edit.setText(self._source_path.stem)
        self._raw_bytes = self._source_path.read_bytes()
        self._reparse()

    def _reparse(self) -> None:
        if not self._raw_bytes:
            return
        enc_choice = self._encoding_combo.currentText()
        override = None if enc_choice == "自动识别" else enc_choice
        text, detected = detect_and_decode(self._raw_bytes, encoding_override=override)
        self._enc_chip.set_chip(f"编码：{detected}", "info")

        pattern = self._regex_edit.text().strip() or DEFAULT_CHAPTER_PATTERN
        vol_pattern = self.ctx.catalog.chapter_patterns_data.get("volume_pattern", "")
        ad_patterns = self.ctx.catalog.chapter_patterns_data.get("ad_patterns", [])
        try:
            self._drafts = split_chapters(
                text,
                pattern=pattern,
                volume_pattern=vol_pattern,
                ad_patterns=ad_patterns,
            )
        except Exception as exc:
            QMessageBox.warning(self, "正则错误", f"分章正则表达式无效：{exc}")
            return

        self._chapter_list.clear()
        total_chars = 0
        for d in self._drafts:
            total_chars += d.char_count
            prefix = f"[{d.volume_name}] " if d.volume_name else ""
            item = QListWidgetItem(f"{d.index:03d}. {prefix}{d.title}（{d.char_count} 字）")
            self._chapter_list.addItem(item)

        self._summary_lbl.setText(f"分章预览：共识别 {len(self._drafts)} 章，合计约 {total_chars:,} 字")
        self._create_btn.setEnabled(bool(self._drafts))
        if self._drafts:
            self._chapter_list.setCurrentRow(0)

    def _on_chapter_selected(self, row: int) -> None:
        if 0 <= row < len(self._drafts):
            self._chapter_preview.setPlainText(self._drafts[row].clean_text)

    def _create_project(self) -> None:
        if not self._drafts:
            return
        title = self._title_edit.text().strip() or "未命名小说"
        author = self._author_edit.text().strip()
        wf_mode = WorkflowMode(self._mode_combo.currentData())
        fish_model = str(self._model_combo.currentData() or "s3-pro-free")
        bgm_id = str(self._bgm_combo.currentData() or "")
        bgm_mode = BgmMode.FIXED if bgm_id else BgmMode.OFF

        book, repo = self.ctx.project_manager.create_project(
            title=title,
            author=author,
            workflow_mode=wf_mode,
            llm_profile_id=self.ctx.config.active_llm_profile_id,
            fish_model=fish_model,
            bgm_mode=bgm_mode,
            default_bgm_id=bgm_id,
            bgm_volume_db=self.ctx.config.audio.bgm_default_volume_db,
        )
        if self._source_path and self._source_path.is_file():
            dst = self.ctx.paths.project_dir(book.id) / "source" / self._source_path.name
            shutil.copy2(self._source_path, dst)

        chapters = drafts_to_chapters(self._drafts)
        repo.upsert_chapters(chapters)
        self.ctx.open_project(book.id)
        self.created_project_id = book.id
        self.accept()
