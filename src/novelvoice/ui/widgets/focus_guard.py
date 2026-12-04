"""全局焦点与鼠标滚轮防误触守护器。

解决 PySide6/Qt 中常见的两类桌面交互痛点：
1. 鼠标在滚动页面时经过下拉框（QComboBox）、数字框（QSpinBox/QDoubleSpinBox）或滑块（QSlider），
   滚轮会意外篡改控件值——现拦截此类滚轮事件并转发给最近的父级滚动区（QAbstractScrollArea），
   同时保留下拉菜单展开时菜单列表本身的正常滚动。
2. 选择框选完、输入框回车或点击空白区域后焦点不释放——现自动 clearFocus，避免残留焦点受后续按键/滚轮影响。
"""

from __future__ import annotations

from PySide6.QtCore import QEvent, QObject, Qt, QTimer
from PySide6.QtGui import QKeyEvent, QWheelEvent
from PySide6.QtWidgets import (
    QAbstractItemView,
    QAbstractScrollArea,
    QAbstractSpinBox,
    QApplication,
    QComboBox,
    QLineEdit,
    QPlainTextEdit,
    QSlider,
    QTextEdit,
    QWidget,
)

_WHEEL_PROTECTED_TYPES = (QComboBox, QAbstractSpinBox, QSlider)
_FOCUS_BLUR_TYPES = (QLineEdit, QAbstractSpinBox, QComboBox, QSlider, QPlainTextEdit, QTextEdit)


def _find_parent_scroll_area(widget: QWidget) -> QAbstractScrollArea | None:
    cur = widget.parentWidget()
    while cur is not None:
        if isinstance(cur, QAbstractScrollArea) and not isinstance(cur, QAbstractItemView):
            return cur
        cur = cur.parentWidget()
    return None


def _is_inside_input_control(widget: QWidget | None) -> bool:
    cur = widget
    while cur is not None:
        if isinstance(cur, _FOCUS_BLUR_TYPES):
            return True
        if isinstance(cur, QAbstractItemView):
            # 允许表格或下拉弹窗本身接收点击，不抢表格编辑焦点
            return True
        cur = cur.parentWidget()
    return False


def _safe_clear_focus(widget: QWidget) -> None:
    try:
        widget.clearFocus()
    except RuntimeError:
        # 表格内嵌 delegate 编辑器在回车提交后可能已被 Qt 销毁
        pass


class WheelAndFocusGuard(QObject):
    """安装于 QApplication 的全局事件过滤器。"""

    def __init__(self, parent: QObject | None = None) -> None:
        super().__init__(parent)
        self._forwarding_wheel = False
        self._hooked_combos: set[int] = set()

    def _ensure_combo_hook(self, combo: QComboBox) -> None:
        key = id(combo)
        if key in self._hooked_combos:
            return
        self._hooked_combos.add(key)

        def _clear_later(_idx: int = 0) -> None:
            QTimer.singleShot(0, lambda: _safe_clear_focus(combo))

        combo.activated.connect(_clear_later)
        combo.destroyed.connect(lambda _=None, k=key: self._hooked_combos.discard(k))

    def eventFilter(self, watched: QObject, event: QEvent) -> bool:
        etype = event.type()

        # 1. 下拉框获得焦点时挂载选后自动失焦钩子
        if etype == QEvent.Type.FocusIn and isinstance(watched, QComboBox):
            self._ensure_combo_hook(watched)

        # 2. 拦截 QComboBox / QSpinBox / QDoubleSpinBox / QSlider 上的滚轮事件，改为滚动外层页面
        if etype == QEvent.Type.Wheel and not self._forwarding_wheel and isinstance(watched, QWidget):
            target_ctrl: QWidget | None = None
            if isinstance(watched, _WHEEL_PROTECTED_TYPES):
                target_ctrl = watched
            elif isinstance(watched, QLineEdit) and isinstance(watched.parentWidget(), (QComboBox, QAbstractSpinBox)):
                target_ctrl = watched.parentWidget()

            if target_ctrl is not None:
                scroll_area = _find_parent_scroll_area(target_ctrl)
                if scroll_area is not None and isinstance(event, QWheelEvent):
                    self._forwarding_wheel = True
                    try:
                        QApplication.sendEvent(scroll_area.viewport(), event)
                    finally:
                        self._forwarding_wheel = False
                event.ignore()
                return True

        # 3. 回车 / Esc 后自动释放输入框与下拉框焦点
        if etype == QEvent.Type.KeyPress and isinstance(event, QKeyEvent) and isinstance(watched, QWidget):
            if event.key() in (Qt.Key.Key_Return, Qt.Key.Key_Enter, Qt.Key.Key_Escape):
                if isinstance(watched, (QLineEdit, QAbstractSpinBox, QComboBox)):
                    # 使用 singleShot(0) 确保 returnPressed / editingFinished 信号先正常触发，再释放焦点
                    QTimer.singleShot(0, lambda w=watched: _safe_clear_focus(w))
                    parent_w = watched.parentWidget()
                    if isinstance(parent_w, (QComboBox, QAbstractSpinBox)):
                        QTimer.singleShot(0, lambda p=parent_w: _safe_clear_focus(p))

        # 4. 点击非输入区域（卡片、标签、空白背景、按钮）时自动让当前输入框/选择框失焦
        if etype == QEvent.Type.MouseButtonPress and isinstance(watched, QWidget):
            focused = QApplication.focusWidget()
            if focused is not None and isinstance(focused, _FOCUS_BLUR_TYPES):
                if not _is_inside_input_control(watched):
                    focused.clearFocus()

        return super().eventFilter(watched, event)


def install_focus_guard(app: QApplication) -> WheelAndFocusGuard:
    """确保同一 QApplication 只安装一个全局 WheelAndFocusGuard 实例。"""
    existing = app.findChild(WheelAndFocusGuard, "GlobalWheelAndFocusGuard")
    if existing is not None:
        return existing
    guard = WheelAndFocusGuard(app)
    guard.setObjectName("GlobalWheelAndFocusGuard")
    app.installEventFilter(guard)
    return guard
