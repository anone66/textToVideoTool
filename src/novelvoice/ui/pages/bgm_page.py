"""背景音乐管理页：本地 BGM 素材库、整章固定配乐策略、音量/淡入淡出调节与试听。"""

from __future__ import annotations

import shutil
import uuid
from pathlib import Path

from PySide6.QtCore import Qt, Signal
from PySide6.QtWidgets import (
    QComboBox,
    QDoubleSpinBox,
    QFileDialog,
    QHBoxLayout,
    QHeaderView,
    QLabel,
    QMessageBox,
    QSlider,
    QTableWidget,
    QTableWidgetItem,
    QVBoxLayout,
    QWidget,
)

from novelvoice.core.audio_engine import probe_duration_fast
from novelvoice.core.models import BgmMode, BgmTrack
from novelvoice.ui.context import AppContext
from novelvoice.ui.theme.tokens import LIGHT_TOKENS, M3Tokens
from novelvoice.ui.widgets.m3_widgets import M3Button, M3Card, M3Chip


class BgmPage(QWidget):
    play_audio_requested = Signal(str, str)
    notify_requested = Signal(str)

    def __init__(self, ctx: AppContext, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.ctx = ctx
        self._tokens = LIGHT_TOKENS
        self._tracks: list[BgmTrack] = []

        root = QVBoxLayout(self)
        root.setContentsMargins(24, 20, 24, 20)
        root.setSpacing(14)

        head = QHBoxLayout()
        t_col = QVBoxLayout()
        title = QLabel("背景音乐与混音")
        title.setObjectName("PageTitle")
        sub = QLabel("导入免版税或已授权的本地纯音乐素材，自动循环铺底并添加片头淡入与片尾淡出（人声清晰优先）")
        sub.setObjectName("MutedText")
        t_col.addWidget(title)
        t_col.addWidget(sub)
        head.addLayout(t_col)
        head.addStretch()

        self._import_btn = M3Button("导入本地音乐", variant="filled", icon_name="add")
        self._import_btn.clicked.connect(self._import_bgm)
        head.addWidget(self._import_btn)
        root.addLayout(head)

        # 项目配乐策略卡
        cfg_card = M3Card(subtle=True, padding=16)
        cfg_row1 = QHBoxLayout()
        self._mode_combo = QComboBox()
        self._mode_combo.addItem("关闭背景音乐（纯人声）", BgmMode.OFF.value)
        self._mode_combo.addItem("整章固定 BGM 循环铺底", BgmMode.FIXED.value)

        self._default_track_combo = QComboBox()
        self._default_track_combo.setMinimumWidth(220)

        self._vol_slider = QSlider(Qt.Orientation.Horizontal)
        self._vol_slider.setRange(-30, -6)
        self._vol_slider.setValue(-18)
        self._vol_val_lbl = QLabel("-18 dB")
        self._vol_slider.valueChanged.connect(lambda v: self._vol_val_lbl.setText(f"{v} dB"))

        self._fade_in_spin = QDoubleSpinBox()
        self._fade_in_spin.setRange(0.0, 10.0)
        self._fade_in_spin.setSingleStep(0.5)
        self._fade_in_spin.setSuffix(" 秒")
        self._fade_out_spin = QDoubleSpinBox()
        self._fade_out_spin.setRange(0.0, 10.0)
        self._fade_out_spin.setSingleStep(0.5)
        self._fade_out_spin.setSuffix(" 秒")

        self._save_btn = M3Button("保存配乐设置", variant="tonal", icon_name="check")
        self._save_btn.clicked.connect(self._save_project_bgm)

        cfg_row1.addWidget(QLabel("配乐策略："))
        cfg_row1.addWidget(self._mode_combo)
        cfg_row1.addSpacing(8)
        cfg_row1.addWidget(QLabel("默认曲目："))
        cfg_row1.addWidget(self._default_track_combo, 1)
        cfg_row1.addWidget(self._save_btn)
        cfg_card.body_layout.addLayout(cfg_row1)

        cfg_row2 = QHBoxLayout()
        cfg_row2.addWidget(QLabel("BGM 压低音量："))
        cfg_row2.addWidget(self._vol_slider, 1)
        cfg_row2.addWidget(self._vol_val_lbl)
        cfg_row2.addSpacing(16)
        cfg_row2.addWidget(QLabel("片头淡入："))
        cfg_row2.addWidget(self._fade_in_spin)
        cfg_row2.addSpacing(10)
        cfg_row2.addWidget(QLabel("片尾淡出："))
        cfg_row2.addWidget(self._fade_out_spin)
        cfg_card.body_layout.addLayout(cfg_row2)

        tip = M3Chip("版权提示：程序不内置受版权保护的商业音乐，请使用免版税（CC0）或拥有合法授权的本地音频。", "info")
        self._tip_chip = tip
        cfg_card.body_layout.addWidget(tip, 0, Qt.AlignmentFlag.AlignLeft)
        root.addWidget(cfg_card)

        # 素材库表格
        lib_card = M3Card(padding=14)
        lib_title = QLabel("本地 BGM 素材库（存储在便携目录 data/bgm/）")
        lib_title.setObjectName("SectionTitle")
        lib_card.body_layout.addWidget(lib_title)

        self._table = QTableWidget(0, 4)
        self._table.setHorizontalHeaderLabels(["曲目名称", "文件路径", "时长", "操作"])
        self._table.verticalHeader().setVisible(False)
        self._table.setEditTriggers(QTableWidget.EditTrigger.NoEditTriggers)
        h = self._table.horizontalHeader()
        h.setSectionResizeMode(0, QHeaderView.ResizeMode.Interactive)
        h.setSectionResizeMode(1, QHeaderView.ResizeMode.Stretch)
        h.setSectionResizeMode(2, QHeaderView.ResizeMode.Fixed)
        h.setSectionResizeMode(3, QHeaderView.ResizeMode.Fixed)
        self._table.setColumnWidth(0, 200)
        self._table.setColumnWidth(2, 85)
        self._table.setColumnWidth(3, 180)
        lib_card.body_layout.addWidget(self._table)
        root.addWidget(lib_card, 1)

    def apply_theme(self, tokens: M3Tokens) -> None:
        self._tokens = tokens
        for w in (self._import_btn, self._save_btn, self._tip_chip):
            w.apply_theme(tokens)
        self.refresh()

    def refresh(self) -> None:
        self._tracks = self.ctx.load_bgm_tracks()
        self._default_track_combo.clear()
        self._default_track_combo.addItem("（未选择）", "")
        for t in self._tracks:
            self._default_track_combo.addItem(t.name, t.id)

        self._fade_in_spin.setValue(self.ctx.config.audio.bgm_fade_in_sec)
        self._fade_out_spin.setValue(self.ctx.config.audio.bgm_fade_out_sec)

        book = self.ctx.current_book
        if book:
            idx = self._mode_combo.findData(book.bgm_mode.value)
            if idx >= 0:
                self._mode_combo.setCurrentIndex(idx)
            t_idx = self._default_track_combo.findData(book.default_bgm_id)
            if t_idx >= 0:
                self._default_track_combo.setCurrentIndex(t_idx)
            self._vol_slider.setValue(int(book.bgm_volume_db))
            self._vol_val_lbl.setText(f"{int(book.bgm_volume_db)} dB")

        self._table.setRowCount(len(self._tracks))
        for row, track in enumerate(self._tracks):
            self._table.setRowHeight(row, 44)
            self._table.setItem(row, 0, QTableWidgetItem(track.name))
            self._table.setItem(row, 1, QTableWidgetItem(track.file_path))
            dur_str = f"{int(track.duration_sec // 60):02d}:{int(track.duration_sec % 60):02d}" if track.duration_sec > 0 else "--:--"
            self._table.setItem(row, 2, QTableWidgetItem(dur_str))

            act = QWidget()
            al = QHBoxLayout(act)
            al.setContentsMargins(4, 4, 4, 4)
            al.setSpacing(6)
            play_btn = M3Button("试听", variant="tonal")
            play_btn.setMinimumHeight(28)
            play_btn.apply_theme(self._tokens)
            play_btn.clicked.connect(lambda _=False, p=track.file_path, n=track.name: self.play_audio_requested.emit(p, f"BGM · {n}"))

            del_btn = M3Button("移除", variant="text")
            del_btn.setMinimumHeight(28)
            del_btn.apply_theme(self._tokens)
            del_btn.clicked.connect(lambda _=False, tid=track.id: self._delete_track(tid))

            al.addWidget(play_btn)
            al.addWidget(del_btn)
            al.addStretch()
            self._table.setCellWidget(row, 3, act)

    def _import_bgm(self) -> None:
        files, _ = QFileDialog.getOpenFileNames(
            self,
            "导入背景音乐",
            "",
            "音频文件 (*.mp3 *.wav *.flac *.ogg *.m4a);;所有文件 (*.*)",
        )
        if not files:
            return
        self.ctx.paths.bgm_dir.mkdir(parents=True, exist_ok=True)
        tracks = self.ctx.load_bgm_tracks()
        added = 0
        for fstr in files:
            src = Path(fstr)
            if not src.is_file():
                continue
            tid = f"bgm_{uuid.uuid4().hex[:8]}"
            dst = self.ctx.paths.bgm_dir / f"{tid}{src.suffix.lower()}"
            shutil.copy2(src, dst)
            dur = probe_duration_fast(dst)
            tracks.append(
                BgmTrack(
                    id=tid,
                    name=src.stem,
                    file_path=str(dst),
                    moods=["calm"],
                    duration_sec=dur,
                )
            )
            added += 1
        self.ctx.save_bgm_tracks(tracks)
        self.refresh()
        self.notify_requested.emit(f"已导入 {added} 首本地背景音乐")

    def _delete_track(self, track_id: str) -> None:
        tracks = self.ctx.load_bgm_tracks()
        target = next((t for t in tracks if t.id == track_id), None)
        if not target:
            return
        reply = QMessageBox.question(self, "移除背景音乐", f"确定移除「{target.name}」吗？")
        if reply != QMessageBox.StandardButton.Yes:
            return
        Path(target.file_path).unlink(missing_ok=True)
        self.ctx.save_bgm_tracks([t for t in tracks if t.id != track_id])
        self.refresh()

    def _save_project_bgm(self) -> None:
        self.ctx.config.audio.bgm_fade_in_sec = float(self._fade_in_spin.value())
        self.ctx.config.audio.bgm_fade_out_sec = float(self._fade_out_spin.value())
        self.ctx.config.audio.bgm_default_volume_db = float(self._vol_slider.value())
        self.ctx.save_config()

        if self.ctx.current_book and self.ctx.current_repo:
            self.ctx.current_book.bgm_mode = BgmMode(self._mode_combo.currentData())
            self.ctx.current_book.default_bgm_id = str(self._default_track_combo.currentData() or "")
            self.ctx.current_book.bgm_volume_db = float(self._vol_slider.value())
            self.ctx.current_repo.save_book(self.ctx.current_book)
        self.notify_requested.emit("背景音乐配置已保存")
