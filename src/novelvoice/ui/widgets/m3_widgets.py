"""Google Material Design 3 风格自定义组件：M3Card、M3Button、M3Chip、M3Switch、Snackbar、悬浮试听条。"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from typing import Literal

from PySide6.QtCore import QRectF, QSize, Qt, QTimer, QUrl, Signal
from PySide6.QtGui import QColor, QPainter, QPaintEvent
from PySide6.QtMultimedia import QAudioOutput, QMediaPlayer
from PySide6.QtWidgets import (
    QAbstractButton,
    QDialog,
    QFrame,
    QHBoxLayout,
    QLabel,
    QListWidget,
    QListWidgetItem,
    QPushButton,
    QSizePolicy,
    QSlider,
    QVBoxLayout,
    QWidget,
)

from novelvoice.ui.theme.icons import render_svg_icon
from novelvoice.ui.theme.tokens import LIGHT_TOKENS, M3Tokens

ButtonVariant = Literal["filled", "tonal", "outlined", "text", "danger", "icon"]
ChipKind = Literal["success", "warning", "error", "info", "neutral"]


class M3Card(QFrame):
    """大圆角纯白/次级表面卡片。"""

    def __init__(self, parent: QWidget | None = None, *, subtle: bool = False, padding: int = 20) -> None:
        super().__init__(parent)
        self.setObjectName("M3SubCard" if subtle else "M3Card")
        self._layout = QVBoxLayout(self)
        self._layout.setContentsMargins(padding, padding, padding, padding)
        self._layout.setSpacing(12)

    @property
    def body_layout(self) -> QVBoxLayout:
        return self._layout


class M3Button(QPushButton):
    """支持 filled / tonal / outlined / text / danger / icon 变体的胶囊按钮。"""

    def __init__(
        self,
        text: str = "",
        *,
        variant: ButtonVariant = "filled",
        icon_name: str = "",
        compact: bool = False,
        parent: QWidget | None = None,
    ) -> None:
        super().__init__(text, parent)
        self._variant = variant
        self._icon_name = icon_name
        self._compact = compact
        self.setProperty("variant", variant)
        if compact:
            self.setProperty("compact", "true")
            self.setFixedHeight(30)
        else:
            self.setMinimumHeight(36)
        self.setCursor(Qt.CursorShape.PointingHandCursor)

    def apply_theme(self, tokens: M3Tokens) -> None:
        if not self._icon_name:
            return
        if self._variant == "filled":
            color = tokens.on_primary
        elif self._variant == "tonal":
            color = tokens.on_tonal
        elif self._variant == "danger":
            color = tokens.error_fg
        elif self._variant in ("outlined", "text"):
            color = tokens.primary
        else:
            color = tokens.text_secondary
        icon_sz = 15 if self._compact else 18
        self.setIcon(render_svg_icon(self._icon_name, color, icon_sz))
        self.setIconSize(QSize(icon_sz, icon_sz))


class M3Chip(QLabel):
    """Material 3 柔和底色状态胶囊徽章。"""

    def __init__(self, text: str = "", kind: ChipKind = "neutral", parent: QWidget | None = None) -> None:
        super().__init__(text, parent)
        self._kind: ChipKind = kind
        self._tokens: M3Tokens = LIGHT_TOKENS
        self.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self.setSizePolicy(QSizePolicy.Policy.Maximum, QSizePolicy.Policy.Fixed)
        self.setMinimumHeight(24)
        self._refresh_style()

    def set_chip(self, text: str, kind: ChipKind) -> None:
        self._kind = kind
        self.setText(text)
        self._refresh_style()

    def apply_theme(self, tokens: M3Tokens) -> None:
        self._tokens = tokens
        self._refresh_style()

    def _refresh_style(self) -> None:
        t = self._tokens
        mapping = {
            "success": (t.success_bg, t.success_fg),
            "warning": (t.warning_bg, t.warning_fg),
            "error": (t.error_bg, t.error_fg),
            "info": (t.info_bg, t.info_fg),
            "neutral": (t.neutral_bg, t.neutral_fg),
        }
        bg, fg = mapping[self._kind]
        self.setStyleSheet(
            f"background-color: {bg}; color: {fg}; border-radius: 10px; "
            f"padding: 3px 10px; font-size: 12px; font-weight: 600;"
        )


class M3Switch(QAbstractButton):
    """自绘 Google Material Design 3 胶囊开关控件。"""

    def __init__(self, checked: bool = False, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.setCheckable(True)
        self.setChecked(checked)
        self.setFixedSize(46, 26)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self._tokens: M3Tokens = LIGHT_TOKENS

    def apply_theme(self, tokens: M3Tokens) -> None:
        self._tokens = tokens
        self.update()

    def paintEvent(self, event: QPaintEvent) -> None:
        painter = QPainter(self)
        painter.setRenderHint(QPainter.RenderHint.Antialiasing)
        t = self._tokens

        rect = QRectF(1, 1, self.width() - 2, self.height() - 2)
        radius = rect.height() / 2.0

        if self.isChecked():
            painter.setPen(Qt.PenStyle.NoPen)
            painter.setBrush(QColor(t.primary))
            painter.drawRoundedRect(rect, radius, radius)

            thumb_d = 18.0
            thumb_x = self.width() - thumb_d - 4.0
            thumb_y = (self.height() - thumb_d) / 2.0
            painter.setBrush(QColor(t.on_primary))
            painter.drawEllipse(QRectF(thumb_x, thumb_y, thumb_d, thumb_d))
        else:
            painter.setPen(QColor(t.outline_strong))
            painter.setBrush(QColor(t.input_fill))
            painter.drawRoundedRect(rect, radius, radius)

            thumb_d = 14.0
            thumb_x = 6.0
            thumb_y = (self.height() - thumb_d) / 2.0
            painter.setPen(Qt.PenStyle.NoPen)
            painter.setBrush(QColor(t.outline_strong))
            painter.drawEllipse(QRectF(thumb_x, thumb_y, thumb_d, thumb_d))


class M3NavButton(QPushButton):
    """Google Workspace 左侧圆角胶囊导航项。"""

    def __init__(self, text: str, icon_name: str, parent: QWidget | None = None) -> None:
        super().__init__(f"  {text}", parent)
        self._icon_name = icon_name
        self._active = False
        self._tokens = LIGHT_TOKENS
        self.setObjectName("NavPill")
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.setMinimumHeight(42)

    def set_active(self, active: bool) -> None:
        self._active = active
        self.setProperty("active", "true" if active else "false")
        self.style().unpolish(self)
        self.style().polish(self)
        self._update_icon()

    def apply_theme(self, tokens: M3Tokens) -> None:
        self._tokens = tokens
        self._update_icon()

    def _update_icon(self) -> None:
        color = self._tokens.nav_active_text if self._active else self._tokens.text_secondary
        self.setIcon(render_svg_icon(self._icon_name, color, 20))
        self.setIconSize(QSize(20, 20))


class M3Snackbar(QFrame):
    """底部轻提示条（类似 Google Drive / Gmail Snackbar）。"""

    def __init__(self, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.setObjectName("M3Snackbar")
        self.hide()
        layout = QHBoxLayout(self)
        layout.setContentsMargins(16, 10, 16, 10)
        self._label = QLabel("")
        layout.addWidget(self._label)
        self._timer = QTimer(self)
        self._timer.setSingleShot(True)
        self._timer.timeout.connect(self.hide)

    def show_message(self, message: str, duration_ms: int = 3500) -> None:
        self._label.setText(message)
        self.adjustSize()
        self.show()
        self.raise_()
        self._timer.start(duration_ms)


@dataclass
class PlaylistItem:
    file_path: str
    title: str
    chapter_id: str = ""


LoopMode = Literal["list_loop", "single_loop", "sequential"]

_LOOP_LABELS: dict[LoopMode, tuple[str, str]] = {
    "list_loop": ("列表循环", "repeat"),
    "single_loop": ("单曲循环", "repeat_one"),
    "sequential": ("顺序播放", "playlist_play"),
}


class PlaylistDialog(QDialog):
    """查看与管理当前音频播放列表（支持双击切歌、移除、清空）。"""

    def __init__(self, player: "MiniAudioPlayer", parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self._player = player
        self.setWindowTitle("播放列表")
        self.resize(520, 420)

        root = QVBoxLayout(self)
        root.setContentsMargins(18, 18, 18, 18)
        root.setSpacing(12)

        head = QHBoxLayout()
        title = QLabel("当前播放列表（双击切换播放）")
        title.setObjectName("SectionTitle")
        self._count_lbl = QLabel("")
        self._count_lbl.setObjectName("MutedText")
        head.addWidget(title)
        head.addStretch()
        head.addWidget(self._count_lbl)
        root.addLayout(head)

        self._list = QListWidget()
        self._list.doubleClicked.connect(self._play_selected)
        root.addWidget(self._list, 1)

        foot = QHBoxLayout()
        play_btn = M3Button("播放选中", variant="tonal", icon_name="play")
        play_btn.clicked.connect(self._play_selected)
        rm_btn = M3Button("移除选中", variant="outlined", icon_name="delete")
        rm_btn.clicked.connect(self._remove_selected)
        clear_btn = M3Button("清空列表", variant="danger")
        clear_btn.clicked.connect(self._clear_all)
        close_btn = M3Button("关闭", variant="text")
        close_btn.clicked.connect(self.accept)

        foot.addWidget(play_btn)
        foot.addWidget(rm_btn)
        foot.addWidget(clear_btn)
        foot.addStretch()
        foot.addWidget(close_btn)
        root.addLayout(foot)

        self.refresh()

    def refresh(self) -> None:
        self._list.clear()
        items = self._player.playlist
        cur = self._player.current_index
        self._count_lbl.setText(f"共 {len(items)} 首")
        for idx, item in enumerate(items):
            prefix = "▶ " if idx == cur else f"{idx + 1:02d}. "
            self._list.addItem(QListWidgetItem(f"{prefix}{item.title}"))
        if 0 <= cur < len(items):
            self._list.setCurrentRow(cur)

    def _play_selected(self) -> None:
        row = self._list.currentRow()
        if row >= 0:
            self._player.play_at(row)
            self.refresh()

    def _remove_selected(self) -> None:
        row = self._list.currentRow()
        if row >= 0:
            self._player.remove_at(row)
            self.refresh()

    def _clear_all(self) -> None:
        self._player.clear_playlist()
        self.refresh()


class MiniAudioPlayer(QFrame):
    """内置悬浮音频播放器：支持单句试听、章节播放列表、上一首/下一首及列表/单曲循环播放。"""

    closed = Signal()
    playlist_changed = Signal(int)  # 曲目数

    def __init__(self, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.setObjectName("MiniAudioPlayer")
        self.setFixedHeight(58)
        self.hide()

        self._playlist: list[PlaylistItem] = []
        self._current_index: int = -1
        self._loop_mode: LoopMode = "list_loop"
        self._duration_ms = 0
        self._tokens = LIGHT_TOKENS

        self._audio_output = QAudioOutput(self)
        self._audio_output.setVolume(0.9)
        self._player = QMediaPlayer(self)
        self._player.setAudioOutput(self._audio_output)

        layout = QHBoxLayout(self)
        layout.setContentsMargins(14, 6, 14, 6)
        layout.setSpacing(8)

        self._prev_btn = M3Button("", variant="icon", icon_name="skip_previous")
        self._prev_btn.setToolTip("上一首")
        self._prev_btn.setFixedSize(32, 32)
        self._prev_btn.clicked.connect(self.prev_track)

        self._play_btn = M3Button("", variant="icon", icon_name="pause")
        self._play_btn.setToolTip("播放 / 暂停")
        self._play_btn.setFixedSize(34, 34)
        self._play_btn.clicked.connect(self._toggle_play)

        self._next_btn = M3Button("", variant="icon", icon_name="skip_next")
        self._next_btn.setToolTip("下一首")
        self._next_btn.setFixedSize(32, 32)
        self._next_btn.clicked.connect(self.next_track)

        self._title_lbl = QLabel("未播放")
        self._title_lbl.setMinimumWidth(140)
        self._title_lbl.setMaximumWidth(260)

        self._slider = QSlider(Qt.Orientation.Horizontal)
        self._slider.setRange(0, 1000)
        self._slider.sliderMoved.connect(self._seek)

        self._time_lbl = QLabel("00:00 / 00:00")
        self._time_lbl.setObjectName("MutedText")

        self._loop_btn = M3Button("列表循环", variant="text", icon_name="repeat")
        self._loop_btn.setMinimumHeight(30)
        self._loop_btn.setToolTip("点击切换：列表循环 / 单曲循环 / 顺序播放")
        self._loop_btn.clicked.connect(self.cycle_loop_mode)

        self._queue_btn = M3Button("列表 (0)", variant="outlined", icon_name="playlist_play")
        self._queue_btn.setFixedHeight(32)
        self._queue_btn.setStyleSheet("padding: 2px 12px; border-radius: 16px;")
        self._queue_btn.clicked.connect(self.open_playlist_dialog)

        self._close_btn = M3Button("关闭", variant="text")
        self._close_btn.setMinimumHeight(30)
        self._close_btn.clicked.connect(self.stop_and_hide)

        layout.addWidget(self._prev_btn)
        layout.addWidget(self._play_btn)
        layout.addWidget(self._next_btn)
        layout.addWidget(self._title_lbl)
        layout.addWidget(self._slider, 1)
        layout.addWidget(self._time_lbl)
        layout.addWidget(self._loop_btn)
        layout.addWidget(self._queue_btn)
        layout.addWidget(self._close_btn)

        self._player.positionChanged.connect(self._on_pos_changed)
        self._player.durationChanged.connect(self._on_dur_changed)
        self._player.playbackStateChanged.connect(self._on_state_changed)
        self._player.mediaStatusChanged.connect(self._on_media_status_changed)

    @property
    def playlist(self) -> list[PlaylistItem]:
        return list(self._playlist)

    @property
    def current_index(self) -> int:
        return self._current_index

    @property
    def loop_mode(self) -> LoopMode:
        return self._loop_mode

    def set_loop_mode(self, mode: LoopMode) -> None:
        self._loop_mode = mode
        label, icon = _LOOP_LABELS[mode]
        self._loop_btn.setText(label)
        self._loop_btn._icon_name = icon
        self._loop_btn.apply_theme(self._tokens)

    def cycle_loop_mode(self) -> None:
        order: list[LoopMode] = ["list_loop", "single_loop", "sequential"]
        nxt = order[(order.index(self._loop_mode) + 1) % len(order)]
        self.set_loop_mode(nxt)

    def apply_theme(self, tokens: M3Tokens) -> None:
        self._tokens = tokens
        for btn in (self._prev_btn, self._play_btn, self._next_btn, self._loop_btn, self._queue_btn, self._close_btn):
            btn.apply_theme(tokens)

    def _refresh_queue_badge(self) -> None:
        self._queue_btn.setText(f"列表 ({len(self._playlist)})")
        has_multi = len(self._playlist) > 1
        self._prev_btn.setEnabled(has_multi)
        self._next_btn.setEnabled(has_multi)
        self.playlist_changed.emit(len(self._playlist))

    def play_file(self, file_path: Path | str, title: str = "") -> None:
        p = Path(file_path)
        if not p.is_file():
            return
        resolved = str(p.resolve())
        for idx, item in enumerate(self._playlist):
            if item.file_path == resolved:
                self.play_at(idx)
                return
        self._playlist.append(PlaylistItem(file_path=resolved, title=title or p.name))
        self._refresh_queue_badge()
        self.play_at(len(self._playlist) - 1)

    def enqueue_tracks(
        self,
        items: list[PlaylistItem],
        *,
        play_immediately: bool = True,
        replace: bool = False,
    ) -> int:
        """批量加入播放列表（自动跳过不存在文件和重复项），返回实际新增数量。"""
        if replace:
            self._playlist.clear()
            self._current_index = -1

        existing = {it.file_path for it in self._playlist}
        added = 0
        first_added_idx: int | None = None
        for item in items:
            p = Path(item.file_path)
            if not p.is_file():
                continue
            resolved = str(p.resolve())
            if resolved in existing:
                continue
            self._playlist.append(PlaylistItem(file_path=resolved, title=item.title or p.name, chapter_id=item.chapter_id))
            existing.add(resolved)
            if first_added_idx is None:
                first_added_idx = len(self._playlist) - 1
            added += 1

        self._refresh_queue_badge()
        if self._playlist and play_immediately:
            if replace or self._current_index < 0:
                self.play_at(0)
            elif first_added_idx is not None and self._player.playbackState() != QMediaPlayer.PlaybackState.PlayingState:
                self.play_at(first_added_idx)
        return added

    def play_at(self, index: int) -> None:
        if not (0 <= index < len(self._playlist)):
            return
        item = self._playlist[index]
        p = Path(item.file_path)
        if not p.is_file():
            return
        self._current_index = index
        self._title_lbl.setText(f"[{index + 1}/{len(self._playlist)}] {item.title}")
        self._title_lbl.setToolTip(item.title)
        self._player.setSource(QUrl.fromLocalFile(str(p)))
        self._player.play()
        self.show()

    def next_track(self) -> None:
        if not self._playlist:
            return
        if self._current_index + 1 < len(self._playlist):
            self.play_at(self._current_index + 1)
        elif self._loop_mode == "list_loop":
            self.play_at(0)

    def prev_track(self) -> None:
        if not self._playlist:
            return
        if self._current_index > 0:
            self.play_at(self._current_index - 1)
        elif self._loop_mode == "list_loop":
            self.play_at(len(self._playlist) - 1)

    def remove_at(self, index: int) -> None:
        if not (0 <= index < len(self._playlist)):
            return
        self._playlist.pop(index)
        if not self._playlist:
            self._current_index = -1
            self._player.stop()
            self._title_lbl.setText("未播放")
        elif index < self._current_index:
            self._current_index -= 1
        elif index == self._current_index:
            self._current_index = min(index, len(self._playlist) - 1)
            self.play_at(self._current_index)
        self._refresh_queue_badge()

    def clear_playlist(self) -> None:
        self._playlist.clear()
        self._current_index = -1
        self._player.stop()
        self._player.setSource(QUrl())
        self._title_lbl.setText("未播放")
        self._refresh_queue_badge()

    def open_playlist_dialog(self) -> None:
        dlg = PlaylistDialog(self, self.window())
        dlg.exec()

    def stop_and_hide(self) -> None:
        self._player.stop()
        # 释放文件句柄，防止 Windows 下重新导出同名 MP3 报 PermissionError
        self._player.setSource(QUrl())
        self.hide()
        self.closed.emit()

    def _toggle_play(self) -> None:
        if self._player.playbackState() == QMediaPlayer.PlaybackState.PlayingState:
            self._player.pause()
        elif self._current_index >= 0:
            self._player.play()
        elif self._playlist:
            self.play_at(0)

    def _seek(self, val: int) -> None:
        if self._duration_ms > 0:
            self._player.setPosition(int(val / 1000.0 * self._duration_ms))

    def _on_dur_changed(self, dur: int) -> None:
        self._duration_ms = max(0, dur)
        self._update_time_label(self._player.position())

    def _on_pos_changed(self, pos: int) -> None:
        if self._duration_ms > 0 and not self._slider.isSliderDown():
            self._slider.setValue(int(pos / self._duration_ms * 1000))
        self._update_time_label(pos)

    def _on_state_changed(self, state: QMediaPlayer.PlaybackState) -> None:
        icon = "pause" if state == QMediaPlayer.PlaybackState.PlayingState else "play"
        self._play_btn._icon_name = icon
        self._play_btn.apply_theme(self._tokens)

    def _on_media_status_changed(self, status: QMediaPlayer.MediaStatus) -> None:
        if status != QMediaPlayer.MediaStatus.EndOfMedia or not self._playlist:
            return
        if self._loop_mode == "single_loop":
            self._player.setPosition(0)
            self._player.play()
        elif self._loop_mode == "list_loop":
            nxt = (self._current_index + 1) % len(self._playlist)
            self.play_at(nxt)
        elif self._current_index + 1 < len(self._playlist):
            self.play_at(self._current_index + 1)

    def _update_time_label(self, pos_ms: int) -> None:
        def fmt(ms: int) -> str:
            sec = max(0, ms // 1000)
            return f"{sec // 60:02d}:{sec % 60:02d}"

        self._time_lbl.setText(f"{fmt(pos_ms)} / {fmt(self._duration_ms)}")
