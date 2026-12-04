"""NovelVoice Studio 桌面程序主入口。"""

from __future__ import annotations

import sys

from PySide6.QtCore import Qt
from PySide6.QtWidgets import QApplication

from novelvoice import APP_NAME
from novelvoice.infra.logging_setup import setup_logging
from novelvoice.infra.paths import resolve_paths
from novelvoice.ui.context import AppContext
from novelvoice.ui.main_window import MainWindow
from novelvoice.ui.widgets.focus_guard import install_focus_guard


def main() -> int:
    QApplication.setHighDpiScaleFactorRoundingPolicy(
        Qt.HighDpiScaleFactorRoundingPolicy.PassThrough
    )
    app = QApplication(sys.argv)
    app.setApplicationName(APP_NAME)
    app.setStyle("Fusion")
    install_focus_guard(app)

    paths = resolve_paths()
    ctx = AppContext(paths)
    setup_logging(paths.logs_dir, secret_provider=ctx.secrets.all_values_for_masking)

    win = MainWindow(ctx)
    win.show()
    return app.exec()


if __name__ == "__main__":
    raise SystemExit(main())
