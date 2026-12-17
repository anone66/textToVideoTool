"""剧本审校页：虚拟滚动 QTableView、行内编辑与保真校验、Fish 渲染预览、单句试听与重做。"""

from __future__ import annotations

from typing import Any

from PySide6.QtCore import QAbstractTableModel, QModelIndex, Qt, Signal
from PySide6.QtGui import QColor
from PySide6.QtWidgets import (
    QComboBox,
    QHBoxLayout,
    QHeaderView,
    QLabel,
    QLineEdit,
    QMessageBox,
    QPlainTextEdit,
    QStyledItemDelegate,
    QStyleOptionViewItem,
    QTableView,
    QVBoxLayout,
    QWidget,
)

from novelvoice.core.annotator import validate_verbatim
from novelvoice.core.models import Chapter, ChapterStatus, Character, Segment, SegmentType, ValidationState
from novelvoice.core.renderer import render_segment_for_fish
from novelvoice.core.voice_resolver import resolve_voice_for_character
from novelvoice.ui.context import AppContext
from novelvoice.ui.theme.tokens import LIGHT_TOKENS, M3Tokens
from novelvoice.ui.widgets.m3_widgets import M3Button, M3Card, M3Chip


class SegmentTableModel(QAbstractTableModel):
    """虚拟滚动剧本模型（支撑 5000+ 片段流畅渲染与行内编辑）。"""

    HEADERS = ["序号", "说话人", "情绪", "演绎指令", "标注正文（保留原文零改动）", "氛围", "置信度", "状态"]

    segment_edited = Signal(object)  # Segment

    def __init__(self, ctx: AppContext, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.ctx = ctx
        self._segments: list[Segment] = []
        self._chars_by_id: dict[str, Character] = {}
        self._chars_by_name: dict[str, Character] = {}

    def set_data(self, segments: list[Segment], characters: list[Character]) -> None:
        self.beginResetModel()
        self._segments = segments
        self._chars_by_id = {c.id: c for c in characters}
        self._chars_by_name = {c.name: c for c in characters}
        self.endResetModel()

    def segment_at(self, row: int) -> Segment | None:
        if 0 <= row < len(self._segments):
            return self._segments[row]
        return None

    def rowCount(self, parent: QModelIndex = QModelIndex()) -> int:
        return len(self._segments)

    def columnCount(self, parent: QModelIndex = QModelIndex()) -> int:
        return len(self.HEADERS)

    def headerData(self, section: int, orientation: Qt.Orientation, role: int = Qt.ItemDataRole.DisplayRole) -> Any:
        if orientation == Qt.Orientation.Horizontal and role == Qt.ItemDataRole.DisplayRole:
            return self.HEADERS[section]
        return None

    def flags(self, index: QModelIndex) -> Qt.ItemFlag:
        base = super().flags(index)
        if index.column() in (1, 2, 3, 4, 5):
            return base | Qt.ItemFlag.ItemIsEditable
        return base

    def data(self, index: QModelIndex, role: int = Qt.ItemDataRole.DisplayRole) -> Any:
        if not index.isValid() or not (0 <= index.row() < len(self._segments)):
            return None
        seg = self._segments[index.row()]
        col = index.column()

        if role in (Qt.ItemDataRole.DisplayRole, Qt.ItemDataRole.EditRole):
            if col == 0:
                return str(seg.seq_order)
            if col == 1:
                ch = self._chars_by_id.get(seg.speaker_id)
                return ch.name if ch else seg.speaker_id
            if col == 2:
                return seg.emotion
            if col == 3:
                return seg.direction
            if col == 4:
                return seg.annotated_text if seg.seg_type != SegmentType.SCENE_BREAK else "── 场景切换（静音）──"
            if col == 5:
                return seg.bgm_mood
            if col == 6:
                return f"{int(seg.confidence * 100)}%"
            if col == 7:
                return seg.validation_state.value

        if role == Qt.ItemDataRole.ForegroundRole:
            if col == 1:
                ch = self._chars_by_id.get(seg.speaker_id)
                if ch:
                    return QColor(ch.color_hex)
            if col == 6 and seg.confidence < self.ctx.config.annotation.low_confidence_threshold:
                return QColor("#C5221F")
            if col == 7 and seg.validation_state in (ValidationState.FALLBACK, ValidationState.ERROR):
                return QColor("#C5221F")

        if role == Qt.ItemDataRole.TextAlignmentRole and col in (0, 5, 6, 7):
            return Qt.AlignmentFlag.AlignCenter

        return None

    def setData(self, index: QModelIndex, value: Any, role: int = Qt.ItemDataRole.EditRole) -> bool:
        if role != Qt.ItemDataRole.EditRole or not index.isValid():
            return False
        seg = self._segments[index.row()]
        col = index.column()
        text = str(value or "").strip()

        if col == 1:
            ch = self._chars_by_name.get(text) or self._chars_by_id.get(text)
            if not ch:
                return False
            seg.speaker_id = ch.id
        elif col == 2:
            if text and text not in self.ctx.catalog.emotions:
                return False
            seg.emotion = text
        elif col == 3:
            seg.direction = text.replace("[", "").replace("]", "")[:30]
        elif col == 4:
            cleaned, state, _ = validate_verbatim(seg.raw_text, text, self.ctx.catalog)
            if state == ValidationState.ERROR:
                # 人工编辑如果改了原文，仍允许保存但标记为 REPAIRED（尊重人工最终决策）
                seg.annotated_text = text
                seg.validation_state = ValidationState.REPAIRED
            else:
                seg.annotated_text = cleaned
                seg.validation_state = state
        elif col == 5:
            if text and text not in self.ctx.catalog.bgm_moods:
                return False
            seg.bgm_mood = text
        else:
            return False

        seg.edited_by_user = True
        self.dataChanged.emit(index, index)
        self.segment_edited.emit(seg)
        return True


class ReviewItemDelegate(QStyledItemDelegate):
    """剧本审校表专用编辑器：说话人/情绪/氛围使用下拉框，指令/正文使用宽松不裁切的输入框。"""

    def __init__(self, ctx: AppContext, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.ctx = ctx

    def createEditor(self, parent: QWidget, option: QStyleOptionViewItem, index: QModelIndex) -> QWidget:
        col = index.column()
        if col in (1, 2, 5):
            combo = QComboBox(parent)
            combo.setMinimumHeight(32)
            if col == 1:
                chars = self.ctx.current_repo.list_characters() if self.ctx.current_repo else []
                for ch in chars:
                    combo.addItem(ch.name)
            elif col == 2:
                combo.addItem("")
                for emo in sorted(self.ctx.catalog.emotions):
                    combo.addItem(emo)
            elif col == 5:
                combo.addItem("")
                for mood in sorted(self.ctx.catalog.bgm_moods):
                    combo.addItem(mood)
            return combo

        editor = QLineEdit(parent)
        editor.setMinimumHeight(32)
        return editor

    def setEditorData(self, editor: QWidget, index: QModelIndex) -> None:
        val = str(index.data(Qt.ItemDataRole.EditRole) or "")
        if isinstance(editor, QComboBox):
            idx = editor.findText(val)
            editor.setCurrentIndex(max(0, idx))
        elif isinstance(editor, QLineEdit):
            editor.setText(val)

    def setModelData(self, editor: QWidget, model: Any, index: QModelIndex) -> None:
        if isinstance(editor, QComboBox):
            model.setData(index, editor.currentText(), Qt.ItemDataRole.EditRole)
        elif isinstance(editor, QLineEdit):
            model.setData(index, editor.text(), Qt.ItemDataRole.EditRole)

    def updateEditorGeometry(self, editor: QWidget, option: QStyleOptionViewItem, index: QModelIndex) -> None:
        # 填满整个单元格并留 2px 精致呼吸边
        rect = option.rect.adjusted(2, 2, -2, -2)
        editor.setGeometry(rect)


class ReviewPage(QWidget):
    preview_segment_requested = Signal(object, bool)  # Segment, bypass_cache
    synthesize_chapter_requested = Signal(str)  # chapter_id
    reprocess_chapter_requested = Signal(str)  # chapter_id
    notify_requested = Signal(str)

    def __init__(self, ctx: AppContext, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.ctx = ctx
        self._tokens = LIGHT_TOKENS
        self._current_chapter_id: str = ""
        self._all_segments: list[Segment] = []

        root = QVBoxLayout(self)
        root.setContentsMargins(24, 20, 24, 20)
        root.setSpacing(12)

        # 顶栏：选择章节 + 筛选 + 确认已审校
        head = QHBoxLayout()
        title = QLabel("剧本审校与单句试听")
        title.setObjectName("PageTitle")
        head.addWidget(title)
        head.addSpacing(12)

        self._chapter_combo = QComboBox()
        self._chapter_combo.setMinimumWidth(240)
        self._chapter_combo.currentIndexChanged.connect(self._on_chapter_changed)

        self._filter_combo = QComboBox()
        self._filter_combo.addItem("全部片段", "all")
        self._filter_combo.addItem("仅看低置信度", "low_conf")
        self._filter_combo.addItem("仅看校验降级", "fallback")
        self._filter_combo.addItem("仅看对白", "dialogue")
        self._filter_combo.currentIndexChanged.connect(self._apply_filter)

        self._reprocess_chapter_btn = M3Button("完全重处理本章", variant="outlined", icon_name="refresh")
        self._reprocess_chapter_btn.setToolTip("清空本章旧分句、LLM 标注、音频缓存与导出文件，从头重新处理")
        self._reprocess_chapter_btn.clicked.connect(self._reprocess_current_chapter)

        self._mark_reviewed_btn = M3Button("确认审校并合成导出", variant="filled", icon_name="check")
        self._mark_reviewed_btn.clicked.connect(self._mark_reviewed_and_synth)

        head.addWidget(self._chapter_combo, 1)
        head.addWidget(self._filter_combo)
        head.addWidget(self._reprocess_chapter_btn)
        head.addWidget(self._mark_reviewed_btn)
        root.addLayout(head)

        # 虚拟滚动表格
        table_card = M3Card(padding=10)
        self._model = SegmentTableModel(ctx, self)
        self._model.segment_edited.connect(self._on_segment_edited)
        self._table = QTableView()
        self._table.setModel(self._model)
        self._table.setItemDelegate(ReviewItemDelegate(ctx, self._table))
        self._table.verticalHeader().setVisible(False)
        self._table.verticalHeader().setDefaultSectionSize(42)
        self._table.setSelectionBehavior(QTableView.SelectionBehavior.SelectRows)
        self._table.setSelectionMode(QTableView.SelectionMode.SingleSelection)
        self._table.selectionModel().currentRowChanged.connect(self._on_row_selected)
        h = self._table.horizontalHeader()
        h.setSectionResizeMode(0, QHeaderView.ResizeMode.Fixed)
        h.setSectionResizeMode(1, QHeaderView.ResizeMode.Fixed)
        h.setSectionResizeMode(2, QHeaderView.ResizeMode.Fixed)
        h.setSectionResizeMode(3, QHeaderView.ResizeMode.Interactive)
        h.setSectionResizeMode(4, QHeaderView.ResizeMode.Stretch)
        h.setSectionResizeMode(5, QHeaderView.ResizeMode.Fixed)
        h.setSectionResizeMode(6, QHeaderView.ResizeMode.Fixed)
        h.setSectionResizeMode(7, QHeaderView.ResizeMode.Fixed)
        self._table.setColumnWidth(0, 52)
        self._table.setColumnWidth(1, 100)
        self._table.setColumnWidth(2, 90)
        self._table.setColumnWidth(3, 150)
        self._table.setColumnWidth(5, 80)
        self._table.setColumnWidth(6, 68)
        self._table.setColumnWidth(7, 74)
        table_card.body_layout.addWidget(self._table)
        root.addWidget(table_card, 3)

        # 底部：Fish 最终渲染文本预览 + 单句试听/重做
        preview_card = M3Card(subtle=True, padding=14)
        p_head = QHBoxLayout()
        self._preview_title = QLabel("Fish Audio 最终渲染文本预览（选中任意一行查看）")
        self._preview_title.setObjectName("SectionTitle")
        self._bytes_chip = M3Chip("0 字节", "neutral")
        self._listen_btn = M3Button("单句试听", variant="tonal", icon_name="play")
        self._listen_btn.clicked.connect(lambda: self._emit_preview(False))
        self._redo_btn = M3Button("换一遍重做", variant="outlined", icon_name="refresh")
        self._redo_btn.clicked.connect(lambda: self._emit_preview(True))
        p_head.addWidget(self._preview_title)
        p_head.addWidget(self._bytes_chip)
        p_head.addStretch()
        p_head.addWidget(self._redo_btn)
        p_head.addWidget(self._listen_btn)
        preview_card.body_layout.addLayout(p_head)

        self._render_box = QPlainTextEdit()
        self._render_box.setReadOnly(True)
        self._render_box.setMaximumHeight(68)
        self._render_box.setPlaceholderText("此处实时显示发送给 Fish Audio /v1/tts 的最终文本...")
        preview_card.body_layout.addWidget(self._render_box)
        root.addWidget(preview_card, 1)

    def apply_theme(self, tokens: M3Tokens) -> None:
        self._tokens = tokens
        for w in (self._reprocess_chapter_btn, self._mark_reviewed_btn, self._bytes_chip, self._listen_btn, self._redo_btn):
            w.apply_theme(tokens)

    def open_chapter(self, chapter_id: str) -> None:
        self._current_chapter_id = chapter_id
        self.refresh()

    def refresh(self) -> None:
        repo = self.ctx.current_repo
        if not repo:
            self._chapter_combo.clear()
            self._model.set_data([], [])
            return

        chapters = repo.list_chapters()
        self._chapter_combo.blockSignals(True)
        self._chapter_combo.clear()
        target_idx = 0
        for idx, ch in enumerate(chapters):
            self._chapter_combo.addItem(f"{ch.chapter_index:03d}. {ch.title} [{ch.status.value}]", ch.id)
            if ch.id == self._current_chapter_id:
                target_idx = idx
        if chapters:
            self._chapter_combo.setCurrentIndex(target_idx)
            self._current_chapter_id = str(self._chapter_combo.currentData())
        self._chapter_combo.blockSignals(False)
        self._load_chapter_segments()

    def _on_chapter_changed(self, _idx: int) -> None:
        cid = self._chapter_combo.currentData()
        if cid:
            self._current_chapter_id = str(cid)
            self._load_chapter_segments()

    def _load_chapter_segments(self) -> None:
        repo = self.ctx.current_repo
        if not repo or not self._current_chapter_id:
            self._all_segments = []
            self._model.set_data([], [])
            return
        self._all_segments = repo.list_segments(self._current_chapter_id)
        self._apply_filter()

    def _apply_filter(self) -> None:
        repo = self.ctx.current_repo
        if not repo:
            return
        mode = str(self._filter_combo.currentData() or "all")
        threshold = self.ctx.config.annotation.low_confidence_threshold
        if mode == "low_conf":
            filtered = [s for s in self._all_segments if s.confidence < threshold]
        elif mode == "fallback":
            filtered = [s for s in self._all_segments if s.validation_state in (ValidationState.FALLBACK, ValidationState.ERROR)]
        elif mode == "dialogue":
            filtered = [s for s in self._all_segments if s.seg_type == SegmentType.DIALOGUE]
        else:
            filtered = list(self._all_segments)

        self._model.set_data(filtered, repo.list_characters())
        if filtered:
            self._table.selectRow(0)
            self._update_render_preview(filtered[0])
        else:
            self._render_box.clear()
            self._bytes_chip.set_chip("0 字节", "neutral")

    def _on_segment_edited(self, seg: Segment) -> None:
        if self.ctx.current_repo:
            self.ctx.current_repo.update_segment(seg)
            self._update_render_preview(seg)
            self.notify_requested.emit(f"已保存片段 {seg.id}（下次导出仅重新合成这一句）")

    def _on_row_selected(self, current: QModelIndex, _prev: QModelIndex) -> None:
        seg = self._model.segment_at(current.row())
        if seg:
            self._update_render_preview(seg)

    def _update_render_preview(self, seg: Segment) -> None:
        book = self.ctx.current_book
        repo = self.ctx.current_repo
        if not book or not repo:
            return
        chars = {c.id: c for c in repo.list_characters()}
        ch = chars.get(seg.speaker_id) or chars.get("narrator")
        va = resolve_voice_for_character(ch, repo.list_voice_assignments(), self.ctx.config.voice_pool) if ch else None
        rendered = render_segment_for_fish(
            seg,
            fish_model=book.fish_model,
            catalog=self.ctx.catalog,
            voice_assignment=va,
            dict_entries=repo.list_dict_entries(),
            strip_dialogue_quotes=self.ctx.config.annotation.strip_dialogue_quotes,
            max_tags=self.ctx.config.annotation.max_tags_per_segment,
        )
        if not rendered.is_speakable:
            self._render_box.setPlainText("（此片段无朗读文字，导出时自动转为对应时长静音，不消耗 API 额度）")
            self._bytes_chip.set_chip("静音跳过", "neutral")
        else:
            self._render_box.setPlainText(rendered.text)
            voice_tag = va.reference_id[:10] + "..." if va and va.reference_id else "默认音色"
            self._bytes_chip.set_chip(f"{rendered.utf8_bytes} 字节 · {book.fish_model} · {voice_tag}", "info")

    def _emit_preview(self, bypass_cache: bool) -> None:
        idx = self._table.currentIndex()
        seg = self._model.segment_at(idx.row()) if idx.isValid() else None
        if not seg:
            QMessageBox.information(self, "未选择片段", "请先选中剧本中的任意一行。")
            return
        self.preview_segment_requested.emit(seg, bypass_cache)

    def _mark_reviewed_and_synth(self) -> None:
        repo = self.ctx.current_repo
        if not repo or not self._current_chapter_id:
            return
        if not self._all_segments:
            QMessageBox.information(self, "尚未标注", "该章节尚未进行 LLM 标注，请先在章节管理页运行标注。")
            return
        repo.update_chapter_status(self._current_chapter_id, ChapterStatus.REVIEWED, error_message="")
        self.synthesize_chapter_requested.emit(self._current_chapter_id)

    def _reprocess_current_chapter(self) -> None:
        if not self.ctx.current_repo or not self._current_chapter_id:
            return
        self.reprocess_chapter_requested.emit(self._current_chapter_id)
