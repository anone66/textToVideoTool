"""章节管理页：批量选择章节、切换全自动/审校模式、一键生成、播放与定位导出目录。"""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path

from PySide6.QtCore import Qt, Signal
from PySide6.QtWidgets import (
    QCheckBox,
    QHBoxLayout,
    QHeaderView,
    QLabel,
    QMessageBox,
    QTableWidget,
    QTableWidgetItem,
    QVBoxLayout,
    QWidget,
)

from novelvoice.core.models import Chapter, ChapterStatus, WorkflowMode
from novelvoice.ui.context import AppContext
from novelvoice.ui.pages.export_dialog import BatchExportDialog
from novelvoice.ui.theme.tokens import LIGHT_TOKENS, M3Tokens
from novelvoice.ui.widgets.m3_widgets import ChipKind, M3Button, M3Card, M3Chip, M3Switch, PlaylistItem

_STATUS_DISPLAY: dict[ChapterStatus, tuple[str, ChipKind]] = {
    ChapterStatus.RAW: ("未处理", "neutral"),
    ChapterStatus.ANNOTATING: ("标注中...", "info"),
    ChapterStatus.ANNOTATED: ("待审校", "warning"),
    ChapterStatus.REVIEWED: ("已审校", "info"),
    ChapterStatus.QUEUED: ("排队中", "info"),
    ChapterStatus.SYNTHESIZING: ("合成中...", "info"),
    ChapterStatus.SYNTHESIZED: ("已合成", "info"),
    ChapterStatus.PAUSED: ("已暂停", "warning"),
    ChapterStatus.EXPORTING: ("混音导出中...", "info"),
    ChapterStatus.DONE: ("已完成", "success"),
    ChapterStatus.FAILED: ("有异常", "error"),
}


class ChaptersPage(QWidget):
    run_chapters_requested = Signal(list)  # list[chapter_id]
    reprocess_chapters_requested = Signal(list)  # list[chapter_id]
    open_review_requested = Signal(str)  # chapter_id
    play_audio_requested = Signal(str, str)  # file_path, title
    enqueue_playlist_requested = Signal(list, bool)  # list[PlaylistItem], replace
    notify_requested = Signal(str)
    mode_changed = Signal(str)

    def __init__(self, ctx: AppContext, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.ctx = ctx
        self._tokens = LIGHT_TOKENS
        self._chapters: list[Chapter] = []
        self._filter_keyword = ""

        root = QVBoxLayout(self)
        root.setContentsMargins(24, 20, 24, 20)
        root.setSpacing(14)

        # 顶部工具条
        head = QHBoxLayout()
        title_box = QVBoxLayout()
        self._title_lbl = QLabel("章节管理")
        self._title_lbl.setObjectName("PageTitle")
        self._meta_lbl = QLabel("请先在首页打开或新建项目")
        self._meta_lbl.setObjectName("MutedText")
        title_box.addWidget(self._title_lbl)
        title_box.addWidget(self._meta_lbl)
        head.addLayout(title_box)
        head.addStretch()

        self._auto_lbl = QLabel("全自动模式")
        self._auto_switch = M3Switch(True)
        self._auto_switch.toggled.connect(self._on_auto_toggled)

        self._reprocess_btn = M3Button("完全重新处理", variant="outlined", icon_name="refresh")
        self._reprocess_btn.setToolTip("清空所选章节的旧分句、LLM 标注、音频缓存及导出文件，从头完全重新处理")
        self._reprocess_btn.clicked.connect(self._on_reprocess_clicked)

        self._run_btn = M3Button("一键全自动有声化", variant="filled", icon_name="auto_awesome")
        self._run_btn.clicked.connect(self._on_run_clicked)

        self._open_dir_btn = M3Button("打开导出目录", variant="outlined", icon_name="folder_open")
        self._open_dir_btn.clicked.connect(self._open_export_dir)

        self._batch_export_btn = M3Button("批量导出音频", variant="outlined", icon_name="download")
        self._batch_export_btn.setToolTip("批量整理导出已合并的 MP3 为「项目-章节-音频」结构")
        self._batch_export_btn.clicked.connect(self._open_batch_export)

        self._play_all_btn = M3Button("循环播放已完成", variant="tonal", icon_name="playlist_play")
        self._play_all_btn.setToolTip("将所有已合并完成的章节按顺序加入播放列表并循环播放")
        self._play_all_btn.clicked.connect(self._enqueue_all_done)

        head.addWidget(self._auto_lbl)
        head.addWidget(self._auto_switch)
        head.addSpacing(8)
        head.addWidget(self._reprocess_btn)
        head.addWidget(self._run_btn)
        root.addLayout(head)

        # 第二行工具栏：快捷选择 + 播放列表/批量导出/打开目录
        sel_bar = QHBoxLayout()
        sel_bar.setSpacing(8)
        self._sel_all_btn = M3Button("全选", variant="text")
        self._sel_all_btn.clicked.connect(lambda: self._set_all_checked(True))
        self._sel_none_btn = M3Button("取消全选", variant="text")
        self._sel_none_btn.clicked.connect(lambda: self._set_all_checked(False))
        self._sel_unfinished_btn = M3Button("仅选未完成", variant="text")
        self._sel_unfinished_btn.clicked.connect(self._select_unfinished)
        self._sel_done_btn = M3Button("仅选已完成", variant="text")
        self._sel_done_btn.clicked.connect(self._select_done)
        self._count_lbl = QLabel("")
        self._count_lbl.setObjectName("MutedText")
        sel_bar.addWidget(self._sel_all_btn)
        sel_bar.addWidget(self._sel_none_btn)
        sel_bar.addWidget(self._sel_unfinished_btn)
        sel_bar.addWidget(self._sel_done_btn)
        sel_bar.addSpacing(12)
        sel_bar.addWidget(self._play_all_btn)
        sel_bar.addWidget(self._batch_export_btn)
        sel_bar.addWidget(self._open_dir_btn)
        sel_bar.addStretch()
        sel_bar.addWidget(self._count_lbl)
        root.addLayout(sel_bar)

        # 章节表格卡片
        card = M3Card(padding=12)
        self._table = QTableWidget(0, 6)
        self._table.setHorizontalHeaderLabels(["选择", "序号", "章节标题", "字数", "状态", "快捷操作"])
        self._table.verticalHeader().setVisible(False)
        self._table.setSelectionBehavior(QTableWidget.SelectionBehavior.SelectRows)
        self._table.setEditTriggers(QTableWidget.EditTrigger.NoEditTriggers)
        header = self._table.horizontalHeader()
        header.setSectionResizeMode(0, QHeaderView.ResizeMode.Fixed)
        header.setSectionResizeMode(1, QHeaderView.ResizeMode.Fixed)
        header.setSectionResizeMode(2, QHeaderView.ResizeMode.Stretch)
        header.setSectionResizeMode(3, QHeaderView.ResizeMode.Fixed)
        header.setSectionResizeMode(4, QHeaderView.ResizeMode.Fixed)
        header.setSectionResizeMode(5, QHeaderView.ResizeMode.Fixed)
        self._table.setColumnWidth(0, 52)
        self._table.setColumnWidth(1, 64)
        self._table.setColumnWidth(3, 84)
        self._table.setColumnWidth(4, 118)
        self._table.setColumnWidth(5, 336)
        card.body_layout.addWidget(self._table)
        root.addWidget(card, 1)

    def apply_theme(self, tokens: M3Tokens) -> None:
        self._tokens = tokens
        for w in (
            self._auto_switch,
            self._reprocess_btn,
            self._run_btn,
            self._open_dir_btn,
            self._batch_export_btn,
            self._play_all_btn,
            self._sel_all_btn,
            self._sel_none_btn,
            self._sel_unfinished_btn,
            self._sel_done_btn,
        ):
            w.apply_theme(tokens)
        self.refresh()

    def set_search_filter(self, keyword: str) -> None:
        self._filter_keyword = keyword.strip().lower()
        self.refresh()

    def refresh(self) -> None:
        book = self.ctx.current_book
        repo = self.ctx.current_repo
        if not book or not repo:
            self._title_lbl.setText("章节管理")
            self._meta_lbl.setText("当前未打开项目，请先在首页创建或打开项目。")
            self._table.setRowCount(0)
            self._run_btn.setEnabled(False)
            self._reprocess_btn.setEnabled(False)
            return

        self._run_btn.setEnabled(True)
        self._reprocess_btn.setEnabled(True)
        self._title_lbl.setText(f"章节管理 · {book.title}")
        self._auto_switch.blockSignals(True)
        is_auto = book.workflow_mode == WorkflowMode.AUTO
        self._auto_switch.setChecked(is_auto)
        self._auto_switch.blockSignals(False)
        self._update_mode_ui(is_auto)

        self._chapters = repo.list_chapters()
        visible = [
            c
            for c in self._chapters
            if not self._filter_keyword
            or self._filter_keyword in c.title.lower()
            or self._filter_keyword in c.volume_name.lower()
        ]
        done_cnt = sum(1 for c in self._chapters if c.status == ChapterStatus.DONE)
        self._meta_lbl.setText(
            f"共 {len(self._chapters)} 章（已完成 {done_cnt} 章） · 模型：{book.fish_model} · 配乐：{book.bgm_mode.value}"
        )
        self._count_lbl.setText(f"显示 {len(visible)} / {len(self._chapters)} 章")

        self._table.setRowCount(0)
        self._table.setRowCount(len(visible))
        for row, ch in enumerate(visible):
            self._table.setRowHeight(row, 50)

            cb_wrap = QWidget()
            cb_lay = QHBoxLayout(cb_wrap)
            cb_lay.setContentsMargins(0, 0, 0, 0)
            cb_lay.setAlignment(Qt.AlignmentFlag.AlignCenter)
            cb = QCheckBox()
            cb.setProperty("chapter_id", ch.id)
            cb.setChecked(ch.status != ChapterStatus.DONE)
            cb_lay.addWidget(cb)
            self._table.setCellWidget(row, 0, cb_wrap)

            idx_item = QTableWidgetItem(f"{ch.chapter_index:03d}")
            idx_item.setTextAlignment(Qt.AlignmentFlag.AlignCenter)
            self._table.setItem(row, 1, idx_item)

            title_text = f"[{ch.volume_name}] {ch.title}" if ch.volume_name else ch.title
            t_item = QTableWidgetItem(title_text)
            if ch.error_message:
                t_item.setToolTip(f"异常信息：{ch.error_message}")
            self._table.setItem(row, 2, t_item)

            cnt_item = QTableWidgetItem(f"{ch.char_count:,}")
            cnt_item.setTextAlignment(Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter)
            self._table.setItem(row, 3, cnt_item)

            label, kind = _STATUS_DISPLAY.get(ch.status, (str(ch.status), "neutral"))
            chip = M3Chip(label, kind)
            chip.apply_theme(self._tokens)
            if ch.error_message:
                chip.setToolTip(ch.error_message)
            chip_wrap = QWidget()
            chip_lay = QHBoxLayout(chip_wrap)
            chip_lay.setContentsMargins(8, 6, 8, 6)
            chip_lay.addWidget(chip)
            self._table.setCellWidget(row, 4, chip_wrap)

            act_wrap = QWidget()
            act_lay = QHBoxLayout(act_wrap)
            act_lay.setContentsMargins(4, 4, 4, 4)
            act_lay.setSpacing(6)

            rev_btn = M3Button("剧本审校", variant="text", compact=True)
            rev_btn.apply_theme(self._tokens)
            rev_btn.clicked.connect(lambda _=False, cid=ch.id: self.open_review_requested.emit(cid))
            act_lay.addWidget(rev_btn)

            has_audio = bool(ch.export_path and Path(ch.export_path).is_file())
            if has_audio:
                play_btn = M3Button("播放", variant="tonal", compact=True)
                play_btn.apply_theme(self._tokens)
                play_btn.clicked.connect(
                    lambda _=False, p=ch.export_path, t=ch.title: self.play_audio_requested.emit(p, t)
                )
                act_lay.addWidget(play_btn)

                add_q_btn = M3Button("+列表", variant="outlined", compact=True)
                add_q_btn.setToolTip("加入播放列表循环播放")
                add_q_btn.apply_theme(self._tokens)
                add_q_btn.clicked.connect(
                    lambda _=False, c=ch: self._enqueue_single_done(c)
                )
                act_lay.addWidget(add_q_btn)

            if ch.status == ChapterStatus.DONE or has_audio:
                reproc_btn = M3Button("重处理", variant="outlined", compact=True)
                reproc_btn.setToolTip("完全重新处理本章：清空旧分句、LLM 标注、音频缓存及导出文件后从头生成")
                reproc_btn.apply_theme(self._tokens)
                reproc_btn.clicked.connect(
                    lambda _=False, cid=ch.id: self.reprocess_chapters_requested.emit([cid])
                )
                act_lay.addWidget(reproc_btn)

            act_lay.addStretch()
            self._table.setCellWidget(row, 5, act_wrap)

    def _update_mode_ui(self, is_auto: bool) -> None:
        if is_auto:
            self._auto_lbl.setText("全自动模式")
            self._run_btn.setText("一键全自动有声化")
        else:
            self._auto_lbl.setText("审校后合成")
            self._run_btn.setText("运行选定章节（标注/已审校合成）")

    def _on_auto_toggled(self, checked: bool) -> None:
        if not self.ctx.current_book or not self.ctx.current_repo:
            return
        new_mode = WorkflowMode.AUTO if checked else WorkflowMode.REVIEW
        self.ctx.current_book.workflow_mode = new_mode
        self.ctx.current_repo.save_book(self.ctx.current_book)
        self._update_mode_ui(checked)
        self.mode_changed.emit(new_mode.value)

    def _selected_chapter_ids(self) -> list[str]:
        ids: list[str] = []
        for row in range(self._table.rowCount()):
            w = self._table.cellWidget(row, 0)
            if w:
                cb = w.findChild(QCheckBox)
                if cb and cb.isChecked():
                    cid = cb.property("chapter_id")
                    if cid:
                        ids.append(str(cid))
        return ids

    def _set_all_checked(self, state: bool) -> None:
        for row in range(self._table.rowCount()):
            w = self._table.cellWidget(row, 0)
            if w:
                cb = w.findChild(QCheckBox)
                if cb:
                    cb.setChecked(state)

    def _select_unfinished(self) -> None:
        done_ids = {c.id for c in self._chapters if c.status == ChapterStatus.DONE}
        for row in range(self._table.rowCount()):
            w = self._table.cellWidget(row, 0)
            if w:
                cb = w.findChild(QCheckBox)
                if cb:
                    cb.setChecked(str(cb.property("chapter_id")) not in done_ids)

    def _select_done(self) -> None:
        done_ids = {c.id for c in self._chapters if c.status == ChapterStatus.DONE}
        for row in range(self._table.rowCount()):
            w = self._table.cellWidget(row, 0)
            if w:
                cb = w.findChild(QCheckBox)
                if cb:
                    cb.setChecked(str(cb.property("chapter_id")) in done_ids)

    def _on_run_clicked(self) -> None:
        ids = self._selected_chapter_ids()
        if not ids:
            QMessageBox.information(self, "未选择章节", "请先勾选至少一个章节。")
            return
        self.run_chapters_requested.emit(ids)

    def _on_reprocess_clicked(self) -> None:
        ids = self._selected_chapter_ids()
        if not ids:
            QMessageBox.information(
                self,
                "未选择章节",
                "请先勾选需要完全重新处理的章节（可点击「仅选已完成」快速勾选全部已完成音频）。",
            )
            return
        self.reprocess_chapters_requested.emit(ids)

    def _done_chapters_with_files(self) -> list[Chapter]:
        return [
            c
            for c in self._chapters
            if c.export_path and Path(c.export_path).is_file()
        ]

    def _enqueue_single_done(self, ch: Chapter) -> None:
        if not ch.export_path or not Path(ch.export_path).is_file():
            return
        item = PlaylistItem(file_path=ch.export_path, title=f"{ch.chapter_index:03d}. {ch.title}", chapter_id=ch.id)
        self.enqueue_playlist_requested.emit([item], False)

    def _enqueue_all_done(self) -> None:
        done = self._done_chapters_with_files()
        if not done:
            QMessageBox.information(self, "暂无已完成音频", "当前还没有已合并完成的章节音频可以播放。")
            return
        items = [
            PlaylistItem(file_path=c.export_path, title=f"{c.chapter_index:03d}. {c.title}", chapter_id=c.id)
            for c in done
        ]
        self.enqueue_playlist_requested.emit(items, True)

    def _open_batch_export(self) -> None:
        if not self.ctx.current_book:
            return
        all_done = self._done_chapters_with_files()
        if not all_done:
            QMessageBox.information(self, "暂无已完成音频", "当前还没有已合并完成的章节音频可以导出。")
            return
        selected_ids = set(self._selected_chapter_ids())
        selected_done = [c for c in all_done if c.id in selected_ids]
        dlg = BatchExportDialog(self.ctx.current_book, all_done, selected_done, self)
        if dlg.exec() == BatchExportDialog.DialogCode.Accepted and dlg.exported_count > 0:
            self.notify_requested.emit(f"已批量导出 {dlg.exported_count} 个章节音频")

    def _open_export_dir(self) -> None:
        if not self.ctx.current_book:
            return
        export_dir = Path(self.ctx.current_book.export_dir)
        export_dir.mkdir(parents=True, exist_ok=True)
        if sys.platform == "win32":
            os.startfile(str(export_dir))  # type: ignore[attr-defined]
        elif sys.platform == "darwin":
            subprocess.Popen(["open", str(export_dir)])
        else:
            subprocess.Popen(["xdg-open", str(export_dir)])
