"""批量导出已完成章节音频弹窗（默认形成「项目 / 章节 / 音频」三级目录结构）。"""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path

from PySide6.QtWidgets import (
    QCheckBox,
    QComboBox,
    QDialog,
    QFileDialog,
    QFormLayout,
    QHBoxLayout,
    QLabel,
    QLineEdit,
    QMessageBox,
    QVBoxLayout,
    QWidget,
)

from novelvoice.core.audio_engine import batch_export_chapters_structured, sanitize_filename
from novelvoice.core.models import Book, Chapter
from novelvoice.ui.widgets.m3_widgets import M3Button, M3Card, M3Chip


def _open_folder_in_explorer(folder: Path) -> None:
    if sys.platform == "win32":
        os.startfile(str(folder))  # type: ignore[attr-defined]
    elif sys.platform == "darwin":
        subprocess.Popen(["open", str(folder)])
    else:
        subprocess.Popen(["xdg-open", str(folder)])


class BatchExportDialog(QDialog):
    """将已完成章节音频批量整理导出到目标目录，默认形成「项目-章节-音频」结构。"""

    def __init__(
        self,
        book: Book,
        all_done_chapters: list[Chapter],
        selected_done_chapters: list[Chapter],
        parent: QWidget | None = None,
    ) -> None:
        super().__init__(parent)
        self.book = book
        self.all_done = all_done_chapters
        self.selected_done = selected_done_chapters
        self.exported_project_dir: Path | None = None
        self.exported_count: int = 0

        self.setWindowTitle("批量导出已完成音频")
        self.resize(620, 380)

        root = QVBoxLayout(self)
        root.setContentsMargins(20, 20, 20, 20)
        root.setSpacing(14)

        title = QLabel(f"批量导出音频 · {book.title}")
        title.setObjectName("PageTitle")
        root.addWidget(title)

        card = M3Card(padding=18)
        form = QFormLayout()
        form.setSpacing(12)

        # 目标根目录
        dir_row = QHBoxLayout()
        default_root = str(Path(book.export_dir).parent if book.export_dir else Path.home() / "Music")
        self._dir_edit = QLineEdit(default_root)
        pick_btn = M3Button("选择目录", variant="outlined", icon_name="folder_open")
        pick_btn.clicked.connect(self._pick_dir)
        dir_row.addWidget(self._dir_edit, 1)
        dir_row.addWidget(pick_btn)
        form.addRow("目标根目录：", dir_row)

        # 导出范围
        self._scope_combo = QComboBox()
        self._scope_combo.addItem(f"全部已完成章节（共 {len(all_done_chapters)} 章）", "all")
        if selected_done_chapters:
            self._scope_combo.addItem(f"仅已勾选的已完成章节（共 {len(selected_done_chapters)} 章）", "selected")
        form.addRow("导出范围：", self._scope_combo)

        # 目录结构
        self._structure_combo = QComboBox()
        self._structure_combo.addItem("项目 / 章节目录 / 音频文件（三级结构，推荐）", "nested")
        self._structure_combo.addItem("项目 / 音频文件（两级平铺）", "flat")
        self._structure_combo.currentIndexChanged.connect(self._update_preview)
        form.addRow("目录结构：", self._structure_combo)

        self._include_txt_cb = QCheckBox("同时在每个章节目录中附带该章纯文本（.txt）")
        form.addRow("", self._include_txt_cb)

        card.body_layout.addLayout(form)

        self._preview_lbl = QLabel("")
        self._preview_lbl.setObjectName("MutedText")
        self._preview_lbl.setWordWrap(True)
        card.body_layout.addWidget(self._preview_lbl)

        self._status_chip = M3Chip(f"就绪：可导出 {len(all_done_chapters)} 个音频文件", "info")
        card.body_layout.addWidget(self._status_chip)
        root.addWidget(card, 1)

        foot = QHBoxLayout()
        foot.addStretch()
        cancel_btn = M3Button("取消", variant="text")
        cancel_btn.clicked.connect(self.reject)
        export_btn = M3Button("立即批量导出", variant="filled", icon_name="download")
        export_btn.clicked.connect(self._do_export)
        foot.addWidget(cancel_btn)
        foot.addWidget(export_btn)
        root.addLayout(foot)

        self._dir_edit.textChanged.connect(self._update_preview)
        self._update_preview()

    def _pick_dir(self) -> None:
        chosen = QFileDialog.getExistingDirectory(self, "选择导出目标目录", self._dir_edit.text())
        if chosen:
            self._dir_edit.setText(chosen)

    def _update_preview(self) -> None:
        base = self._dir_edit.text().strip() or "<目标目录>"
        book_dir = sanitize_filename(self.book.title, max_len=40)
        sample_ch = self.all_done[0] if self.all_done else None
        ch_name = sanitize_filename(f"{sample_ch.chapter_index:03d}_{sample_ch.title}", max_len=40) if sample_ch else "001_第一章"
        if self._structure_combo.currentData() == "nested":
            preview = f"导出路径示例：{base}/{book_dir}/{ch_name}/{ch_name}.mp3"
        else:
            preview = f"导出路径示例：{base}/{book_dir}/{ch_name}.mp3"
        self._preview_lbl.setText(preview)

    def _do_export(self) -> None:
        dest_str = self._dir_edit.text().strip()
        if not dest_str:
            QMessageBox.warning(self, "路径为空", "请先选择一个有效的目标目录。")
            return
        chapters = self.selected_done if self._scope_combo.currentData() == "selected" else self.all_done
        if not chapters:
            QMessageBox.information(self, "无音频可导出", "当前范围内没有已合并完成的音频文件。")
            return

        nested = self._structure_combo.currentData() == "nested"
        include_txt = self._include_txt_cb.isChecked()
        try:
            prj_dir, exported = batch_export_chapters_structured(
                book_title=self.book.title,
                chapters=chapters,
                destination_root=Path(dest_str),
                nested_chapter_dirs=nested,
                include_text_file=include_txt,
            )
        except Exception as exc:
            QMessageBox.warning(self, "批量导出失败", str(exc))
            return

        self.exported_project_dir = prj_dir
        self.exported_count = len(exported)
        reply = QMessageBox.question(
            self,
            "批量导出完成",
            f"已成功导出 {len(exported)} 个章节音频到：\n{prj_dir}\n\n是否立即打开该目录？",
            QMessageBox.StandardButton.Yes | QMessageBox.StandardButton.No,
        )
        if reply == QMessageBox.StandardButton.Yes:
            _open_folder_in_explorer(prj_dir)
        self.accept()
