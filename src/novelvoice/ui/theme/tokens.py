"""Google Material Design 3（Material You）浅色/深色 Token 与全局 QSS 样式表生成器。"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

from PySide6.QtGui import QColor, QPalette


@dataclass(frozen=True)
class M3Tokens:
    name: str
    canvas: str
    surface: str
    surface_variant: str
    input_fill: str
    primary: str
    primary_hover: str
    on_primary: str
    tonal_container: str
    tonal_hover: str
    on_tonal: str
    nav_active_pill: str
    nav_hover_pill: str
    nav_active_text: str
    text_primary: str
    text_secondary: str
    outline: str
    outline_strong: str
    success_bg: str
    success_fg: str
    warning_bg: str
    warning_fg: str
    error_bg: str
    error_fg: str
    info_bg: str
    info_fg: str
    neutral_bg: str
    neutral_fg: str
    scrollbar_thumb: str
    table_row_hover: str
    table_row_selected: str


LIGHT_TOKENS = M3Tokens(
    name="light",
    canvas="#F0F4F9",
    surface="#FFFFFF",
    surface_variant="#F8FAFD",
    input_fill="#E9EEF6",
    primary="#0B57D0",
    primary_hover="#0842A0",
    on_primary="#FFFFFF",
    tonal_container="#C2E7FF",
    tonal_hover="#B0DDFB",
    on_tonal="#001D35",
    nav_active_pill="#D3E3FD",
    nav_hover_pill="#E3EAF4",
    nav_active_text="#041E49",
    text_primary="#1F1F1F",
    text_secondary="#444746",
    outline="#DDE3EA",
    outline_strong="#747775",
    success_bg="#E6F4EA",
    success_fg="#137333",
    warning_bg="#FEF7E0",
    warning_fg="#B06000",
    error_bg="#FCE8E6",
    error_fg="#C5221F",
    info_bg="#E8F0FE",
    info_fg="#1967D2",
    neutral_bg="#EDF1F5",
    neutral_fg="#444746",
    scrollbar_thumb="#C4CDD5",
    table_row_hover="#F5F8FD",
    table_row_selected="#E8F0FE",
)

DARK_TOKENS = M3Tokens(
    name="dark",
    canvas="#131314",
    surface="#1E1F20",
    surface_variant="#282A2C",
    input_fill="#2D2F31",
    primary="#A8C7FA",
    primary_hover="#D3E3FD",
    on_primary="#062E6F",
    tonal_container="#004A77",
    tonal_hover="#005C94",
    on_tonal="#C2E7FF",
    nav_active_pill="#004A77",
    nav_hover_pill="#282A2C",
    nav_active_text="#D3E3FD",
    text_primary="#E3E3E3",
    text_secondary="#C4C7C5",
    outline="#3C4043",
    outline_strong="#8E918F",
    success_bg="#1E3A2A",
    success_fg="#81C995",
    warning_bg="#3F3219",
    warning_fg="#FDD663",
    error_bg="#412121",
    error_fg="#F28B82",
    info_bg="#1B3252",
    info_fg="#8AB4F8",
    neutral_bg="#303134",
    neutral_fg="#C4C7C5",
    scrollbar_thumb="#5F6368",
    table_row_hover="#282A2E",
    table_row_selected="#1B3252",
)


def get_tokens(theme_name: str) -> M3Tokens:
    return DARK_TOKENS if theme_name == "dark" else LIGHT_TOKENS


def build_palette(t: M3Tokens) -> QPalette:
    """构建完整 QPalette 覆盖 Windows 11 系统暗色主题渗漏，确保亮/暗模式下拉菜单、勾选框与系统弹窗一致。"""
    pal = QPalette()
    pal.setColor(QPalette.ColorRole.Window, QColor(t.canvas))
    pal.setColor(QPalette.ColorRole.WindowText, QColor(t.text_primary))
    pal.setColor(QPalette.ColorRole.Base, QColor(t.surface))
    pal.setColor(QPalette.ColorRole.AlternateBase, QColor(t.surface_variant))
    pal.setColor(QPalette.ColorRole.ToolTipBase, QColor(t.surface))
    pal.setColor(QPalette.ColorRole.ToolTipText, QColor(t.text_primary))
    pal.setColor(QPalette.ColorRole.Text, QColor(t.text_primary))
    pal.setColor(QPalette.ColorRole.Button, QColor(t.surface_variant))
    pal.setColor(QPalette.ColorRole.ButtonText, QColor(t.text_primary))
    pal.setColor(QPalette.ColorRole.BrightText, QColor(t.on_primary))
    pal.setColor(QPalette.ColorRole.Link, QColor(t.primary))
    pal.setColor(QPalette.ColorRole.Highlight, QColor(t.nav_active_pill))
    pal.setColor(QPalette.ColorRole.HighlightedText, QColor(t.nav_active_text))
    pal.setColor(QPalette.ColorRole.PlaceholderText, QColor(t.text_secondary))
    pal.setColor(QPalette.ColorRole.Mid, QColor(t.outline))
    pal.setColor(QPalette.ColorRole.Light, QColor(t.surface))
    pal.setColor(QPalette.ColorRole.Dark, QColor(t.outline_strong))
    return pal


def build_stylesheet(t: M3Tokens, icons_dir: Path | None = None) -> str:
    """生成高还原度 Google Material Design 3 风格全局 QSS。"""
    is_dark = t.name == "dark"
    check_svg_url = ""
    arrow_svg_url = ""
    if icons_dir is not None:
        check_file = icons_dir / ("check_dark.svg" if is_dark else "check_light.svg")
        arrow_file = icons_dir / ("arrow_down_dark.svg" if is_dark else "arrow_down_light.svg")
        if check_file.is_file():
            check_svg_url = check_file.resolve().as_posix()
        if arrow_file.is_file():
            arrow_svg_url = arrow_file.resolve().as_posix()

    check_image_css = f'image: url("{check_svg_url}");' if check_svg_url else ""
    arrow_image_css = f'image: url("{arrow_svg_url}");' if arrow_svg_url else ""

    return f"""
    QWidget {{
        font-family: "Microsoft YaHei UI", "Segoe UI", "Noto Sans SC", "PingFang SC", sans-serif;
        font-size: 13px;
        color: {t.text_primary};
    }}

    QMainWindow, QDialog {{
        background-color: {t.canvas};
    }}

    QWidget#CentralRoot, QWidget#TopBar, QWidget#NavRail {{
        background-color: {t.canvas};
    }}

    QWidget#ScrollCanvas {{
        background-color: transparent;
    }}

    QFrame#WorkspaceContainer {{
        background-color: {t.surface};
        border-radius: 20px;
        border: 1px solid {t.outline};
    }}

    QFrame#M3Card {{
        background-color: {t.surface};
        border: 1px solid {t.outline};
        border-radius: 16px;
    }}

    QFrame#M3SubCard {{
        background-color: {t.surface_variant};
        border: 1px solid {t.outline};
        border-radius: 14px;
    }}

    QLabel#PageTitle {{
        font-size: 22px;
        font-weight: 600;
        color: {t.text_primary};
    }}

    QLabel#SectionTitle {{
        font-size: 15px;
        font-weight: 600;
        color: {t.text_primary};
    }}

    QLabel#MutedText {{
        color: {t.text_secondary};
        font-size: 12px;
    }}

    /* 输入框与搜索胶囊 */
    QLineEdit, QTextEdit, QPlainTextEdit, QSpinBox, QDoubleSpinBox, QComboBox {{
        background-color: {t.surface_variant};
        border: 1px solid {t.outline};
        border-radius: 10px;
        padding: 7px 12px;
        color: {t.text_primary};
        selection-background-color: {t.nav_active_pill};
        selection-color: {t.nav_active_text};
    }}

    QLineEdit:focus, QTextEdit:focus, QPlainTextEdit:focus,
    QSpinBox:focus, QDoubleSpinBox:focus, QComboBox:focus {{
        border: 2px solid {t.primary};
        background-color: {t.surface};
    }}

    QLineEdit#GlobalSearch {{
        background-color: {t.input_fill};
        border: 1px solid transparent;
        border-radius: 20px;
        padding: 8px 16px;
        font-size: 13px;
    }}

    QLineEdit#GlobalSearch:focus {{
        background-color: {t.surface};
        border: 1px solid {t.outline};
    }}

    QComboBox {{
        padding-right: 28px;
    }}

    QComboBox::drop-down {{
        subcontrol-origin: padding;
        subcontrol-position: top right;
        border: none;
        width: 26px;
        background: transparent;
    }}

    QComboBox::down-arrow {{
        width: 14px;
        height: 14px;
        {arrow_image_css}
    }}

    QComboBox QAbstractItemView {{
        background-color: {t.surface};
        color: {t.text_primary};
        border: 1px solid {t.outline};
        border-radius: 10px;
        padding: 4px;
        outline: none;
        selection-background-color: {t.nav_active_pill};
        selection-color: {t.nav_active_text};
    }}

    QComboBox QAbstractItemView::item {{
        background-color: {t.surface};
        color: {t.text_primary};
        padding: 6px 10px;
        min-height: 24px;
        border-radius: 6px;
    }}

    QComboBox QAbstractItemView::item:hover,
    QComboBox QAbstractItemView::item:selected {{
        background-color: {t.nav_active_pill};
        color: {t.nav_active_text};
    }}

    /* Material 3 勾选框（明确绘制亮/暗模式边框、背景与 SVG 对钩） */
    QCheckBox {{
        spacing: 8px;
        color: {t.text_primary};
    }}

    QCheckBox::indicator {{
        width: 18px;
        height: 18px;
        border-radius: 5px;
        border: 2px solid {t.outline_strong};
        background-color: {t.surface};
    }}

    QCheckBox::indicator:hover {{
        border-color: {t.primary};
    }}

    QCheckBox::indicator:checked {{
        border: 2px solid {t.primary};
        background-color: {t.primary};
        {check_image_css}
    }}

    QCheckBox::indicator:disabled {{
        border-color: {t.outline};
        background-color: {t.surface_variant};
    }}

    /* 按钮变体 */
    QPushButton[variant="filled"] {{
        background-color: {t.primary};
        color: {t.on_primary};
        border: none;
        border-radius: 18px;
        padding: 8px 20px;
        font-weight: 600;
    }}
    QPushButton[variant="filled"]:hover {{
        background-color: {t.primary_hover};
    }}
    QPushButton[variant="filled"]:disabled {{
        background-color: {t.outline};
        color: {t.text_secondary};
    }}

    QPushButton[variant="tonal"] {{
        background-color: {t.tonal_container};
        color: {t.on_tonal};
        border: none;
        border-radius: 16px;
        padding: 10px 18px;
        font-weight: 600;
    }}
    QPushButton[variant="tonal"]:hover {{
        background-color: {t.tonal_hover};
    }}

    QPushButton[variant="outlined"] {{
        background-color: transparent;
        color: {t.primary};
        border: 1px solid {t.outline_strong};
        border-radius: 18px;
        padding: 7px 16px;
        font-weight: 500;
    }}
    QPushButton[variant="outlined"]:hover {{
        background-color: {t.info_bg};
    }}

    QPushButton[variant="text"] {{
        background-color: transparent;
        color: {t.primary};
        border: none;
        border-radius: 16px;
        padding: 6px 12px;
        font-weight: 500;
    }}
    QPushButton[variant="text"]:hover {{
        background-color: {t.nav_hover_pill};
    }}

    QPushButton[variant="danger"] {{
        background-color: {t.error_bg};
        color: {t.error_fg};
        border: none;
        border-radius: 18px;
        padding: 7px 16px;
        font-weight: 600;
    }}
    QPushButton[variant="danger"]:hover {{
        border: 1px solid {t.error_fg};
    }}

    QPushButton[variant="icon"] {{
        background-color: transparent;
        border: none;
        border-radius: 18px;
        padding: 6px;
    }}
    QPushButton[variant="icon"]:hover {{
        background-color: {t.nav_hover_pill};
    }}

    /* 表格行内与紧凑工具条按钮（防止被大 padding 裁切文字） */
    QPushButton[compact="true"] {{
        padding: 3px 12px;
        border-radius: 14px;
        font-size: 12px;
    }}

    /* 表格内嵌编辑器与输入控件（防止默认 7px 上下 padding 压扁文字导致无法输入） */
    QTableView QLineEdit, QTableWidget QLineEdit,
    QTableView QComboBox, QTableWidget QComboBox,
    QTableView QSpinBox, QTableWidget QSpinBox,
    QTableView QDoubleSpinBox, QTableWidget QDoubleSpinBox {{
        padding: 2px 8px;
        border-radius: 8px;
        min-height: 24px;
        font-size: 13px;
    }}
    QTableView QLineEdit:focus, QTableWidget QLineEdit:focus {{
        padding: 1px 7px;
        border: 2px solid {t.primary};
        background-color: {t.surface};
    }}

    /* 左侧导航胶囊按钮 */
    QPushButton#NavPill {{
        background-color: transparent;
        color: {t.text_secondary};
        border: none;
        border-radius: 20px;
        padding: 10px 16px;
        text-align: left;
        font-size: 13.5px;
        font-weight: 500;
    }}
    QPushButton#NavPill:hover {{
        background-color: {t.nav_hover_pill};
        color: {t.text_primary};
    }}
    QPushButton#NavPill[active="true"] {{
        background-color: {t.nav_active_pill};
        color: {t.nav_active_text};
        font-weight: 600;
    }}

    /* 表格与列表 */
    QTableView, QTableWidget, QListWidget {{
        background-color: {t.surface};
        border: 1px solid {t.outline};
        border-radius: 12px;
        gridline-color: {t.outline};
        outline: none;
    }}

    QHeaderView::section {{
        background-color: {t.surface_variant};
        color: {t.text_secondary};
        border: none;
        border-bottom: 1px solid {t.outline};
        padding: 8px 10px;
        font-weight: 600;
        font-size: 12px;
    }}

    QTableView::item, QTableWidget::item, QListWidget::item {{
        padding: 6px 8px;
        border-bottom: 1px solid {t.outline};
    }}

    QTableView::item:hover, QTableWidget::item:hover, QListWidget::item:hover {{
        background-color: {t.table_row_hover};
    }}

    QTableView::item:selected, QTableWidget::item:selected, QListWidget::item:selected {{
        background-color: {t.table_row_selected};
        color: {t.text_primary};
    }}

    /* 进度条 */
    QProgressBar {{
        background-color: {t.input_fill};
        border: none;
        border-radius: 4px;
        height: 8px;
        text-align: center;
    }}
    QProgressBar::chunk {{
        background-color: {t.primary};
        border-radius: 4px;
    }}

    /* 滑块 */
    QSlider::groove:horizontal {{
        height: 4px;
        background: {t.outline};
        border-radius: 2px;
    }}
    QSlider::sub-page:horizontal {{
        background: {t.primary};
        border-radius: 2px;
    }}
    QSlider::handle:horizontal {{
        background: {t.primary};
        width: 16px;
        height: 16px;
        margin: -6px 0;
        border-radius: 8px;
    }}

    /* 轻巧滚动条 */
    QScrollArea {{
        border: none;
        background-color: transparent;
    }}
    QScrollArea > QWidget > QWidget {{
        background-color: transparent;
    }}
    QScrollBar:vertical {{
        background: transparent;
        width: 8px;
        margin: 4px 2px;
    }}
    QScrollBar::handle:vertical {{
        background: {t.scrollbar_thumb};
        border-radius: 4px;
        min-height: 28px;
    }}
    QScrollBar::add-line:vertical, QScrollBar::sub-line:vertical,
    QScrollBar::add-line:horizontal, QScrollBar::sub-line:horizontal {{
        height: 0px;
        width: 0px;
    }}
    QScrollBar:horizontal {{
        background: transparent;
        height: 8px;
        margin: 2px 4px;
    }}
    QScrollBar::handle:horizontal {{
        background: {t.scrollbar_thumb};
        border-radius: 4px;
        min-width: 28px;
    }}

    /* Snackbar & 悬浮播放条 */
    QFrame#M3Snackbar {{
        background-color: #303134;
        color: #FFFFFF;
        border-radius: 10px;
        padding: 4px 12px;
    }}
    QFrame#M3Snackbar QLabel {{
        color: #FFFFFF;
    }}

    QFrame#MiniAudioPlayer {{
        background-color: {t.surface_variant};
        border: 1px solid {t.outline};
        border-radius: 14px;
    }}

    /* 可拖拽分屏手柄与胶囊分段切换条 */
    QSplitter::handle {{
        background-color: transparent;
    }}
    QSplitter::handle:vertical {{
        height: 6px;
        margin: 1px 220px;
        border-radius: 3px;
        background-color: {t.outline};
    }}
    QSplitter::handle:vertical:hover {{
        background-color: {t.primary};
    }}
    QPushButton#SegmentTab {{
        background-color: transparent;
        color: {t.text_secondary};
        border: 1px solid transparent;
        border-radius: 15px;
        padding: 4px 14px;
        font-size: 12.5px;
        font-weight: 500;
    }}
    QPushButton#SegmentTab:hover {{
        background-color: {t.nav_hover_pill};
        color: {t.text_primary};
    }}
    QPushButton#SegmentTab[active="true"] {{
        background-color: {t.nav_active_pill};
        color: {t.nav_active_text};
        border: 1px solid transparent;
        font-weight: 600;
    }}
    """
