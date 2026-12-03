"""Google Material Design 3 风格自定义组件：M3Card、M3Button、M3Chip、M3Switch、Snackbar、悬浮试听条。"""

from __future__ import annotations

from pathlib import Path
from typing import Literal

from PySide6.QtCore import QRectF, QSize, Qt, QTimer, QUrl, Signal
from PySide6.QtGui import QColor, QPainter, QPaintEvent
from PySide6.QtMultimedia import QAudioOutput, QMediaPlayer
from PySide6.QtWidgets import (
    QAbstractButton,
    QFrame,
    QHBoxLayout,
    QLabel,
    QPushButton,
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
        parent: QWidget | None = None,
    ) -> None:
        super().__init__(text, parent)
        self._variant = variant
        self._icon_name = icon_name
        self.setProperty("variant", variant)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.setMinimumHeight(36)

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
        self.setIcon(render_svg_icon(self._icon_name, color, 18))
        self.setIconSize(QSize(18, 18))


class M3Chip(QLabel):
    """Material 3 柔和底色状态胶囊徽章。"""

    def __init__(self, text: str = "", kind: ChipKind = "neutral", parent: QWidget | None = None) -> None:
        super().__init__(text, parent)
        self._kind: ChipKind = kind
        self._tokens: M3Tokens = LIGHT_TOKENS
        self.setAlignment(Qt.AlignmentFlag.AlignCenter)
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


class MiniAudioPlayer(QFrame):
    """内置悬浮音频试听条（支持单句试听、BGM 试听、章节成品 MP3 播放）。"""

    closed = Signal()

    def __init__(self, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.setObjectName("MiniAudioPlayer")
        self.setFixedHeight(54)
        self.hide()

        self._audio_output = QAudioOutput(self)
        self._audio_output.setVolume(0.9)
        self._player = QMediaPlayer(self)
        self._player.setAudioOutput(self._audio_output)

        layout = QHBoxLayout(self)
        layout.setContentsMargins(14, 6, 14, 6)
        layout.setSpacing(10)

        self._play_btn = M3Button("", variant="icon", icon_name="pause")
        self._play_btn.setFixedSize(34, 34)
        self._play_btn.clicked.connect(self._toggle_play)

        self._title_lbl = QLabel("未播放")
        self._title_lbl.setMinimumWidth(140)
        self._title_lbl.setMaximumWidth(280)

        self._slider = QSlider(Qt.Orientation.Horizontal)
        self._slider.setRange(0, 1000)
        self._slider.sliderMoved.connect(self._seek)

        self._time_lbl = QLabel("00:00 / 00:00")
        self._time_lbl.setObjectName("MutedText")

        self._close_btn = M3Button("关闭", variant="text")
        self._close_btn.clicked.connect(self.stop_and_hide)

        layout.addWidget(self._play_btn)
        layout.addWidget(self._title_lbl)
        layout.addWidget(self._slider, 1)
        layout.addWidget(self._time_lbl)
        layout.addWidget(self._close_btn)

        self._player.positionChanged.connect(self._on_pos_changed)
        self._player.durationChanged.connect(self._on_dur_changed)
        self._player.playbackStateChanged.connect(self._on_state_changed)
        self._duration_ms = 0
        self._tokens = LIGHT_TOKENS

    def apply_theme(self, tokens: M3Tokens) -> None:
        self._tokens = tokens
        self._play_btn.apply_theme(tokens)

    def play_file(self, file_path: Path | str, title: str = "") -> None:
        p = Path(file_path)
        if not p.is_file():
            return
        self._title_lbl.setText(title or p.name)
        self._player.setSource(QUrl.fromLocalFile(str(p.resolve())))
        self._player.play()
        self.show()

    def stop_and_hide(self) -> None:
        self._player.stop()
        self.hide()
        self.closed.emit()

    def _toggle_play(self) -> None:
        if self._player.playbackState() == QMediaPlayer.PlaybackState.PlayingState:
            self._player.pause()
        else:
            self._player.play()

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

    def _update_time_label(self, pos_ms: int) -> None:
        def fmt(ms: int) -> str:
            sec = max(0, ms // 1000)
            return f"{sec // 60:02d}:{sec % 60:02d}"

        self._time_lbl.setText(f"{fmt(pos_ms)} / {fmt(self._duration_ms)}")
