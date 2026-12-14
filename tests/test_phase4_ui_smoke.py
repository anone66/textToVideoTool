"""Phase 4 测试：PySide6 Material 3 主窗口无头（offscreen）冒烟测试与页面切换验证。"""

from __future__ import annotations

import os
from pathlib import Path

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

from PySide6.QtWidgets import QApplication

from novelvoice.core.models import Chapter, Segment, SegmentType, WorkflowMode
from novelvoice.infra.paths import resolve_paths
from novelvoice.ui.context import AppContext
from novelvoice.ui.main_window import MainWindow


def _get_app() -> QApplication:
    app = QApplication.instance()
    if app is None:
        app = QApplication([])
    assert isinstance(app, QApplication)
    return app


def test_main_window_navigation_theme_and_pages(tmp_path: Path) -> None:
    _get_app()
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    ctx = AppContext(paths)

    # 创建一个测试项目并写入章节与片段
    book, repo = ctx.project_manager.create_project("UI 冒烟测试小说", workflow_mode=WorkflowMode.AUTO)
    repo.upsert_chapters(
        [
            Chapter(
                id="c0001",
                chapter_index=1,
                title="第一章 风起",
                raw_text="天边泛白。\n“走吧。”他说。",
                clean_text="天边泛白。\n“走吧。”他说。",
                char_count=12,
            )
        ]
    )
    repo.replace_chapter_segments(
        "c0001",
        [
            Segment(
                id="c0001-p001-s01",
                chapter_id="c0001",
                seq_order=1,
                seg_type=SegmentType.NARRATION,
                speaker_id="narrator",
                raw_text="天边泛白。",
                annotated_text="天边泛白。",
            ),
            Segment(
                id="c0001-p002-s01",
                chapter_id="c0001",
                seq_order=2,
                seg_type=SegmentType.DIALOGUE,
                speaker_id="unknown_male",
                raw_text="“走吧。”",
                annotated_text="“走吧。”",
                direction="低声催促",
            ),
        ],
    )

    win = MainWindow(ctx, show_disclaimer=False)
    win._open_project(book.id)

    # 验证 7 个页面均可无报错切换渲染
    for key in ("home", "chapters", "roles", "review", "bgm", "queue", "settings"):
        win.navigate_to(key)

    # 验证剧本虚拟滚动模型与 Fish 渲染预览
    win.review_page.open_chapter("c0001")
    assert win.review_page._model.rowCount() == 2

    # 验证浅/深主题切换无异常
    win.apply_theme("dark")
    assert win._tokens.name == "dark"
    win.apply_theme("light")
    assert win._tokens.name == "light"

    # 验证 s3-pro-free 禁用 low latency
    lat_values = [
        win.settings_page._fish_latency_combo.itemData(i)
        for i in range(win.settings_page._fish_latency_combo.count())
    ]
    assert "low" not in lat_values

    # 验证可选思考强度默认留空，选择后可正确保存与回显，重置为空后回到 None
    assert win.settings_page._llm_reasoning_combo.currentData() == ""
    assert ctx.config.get_active_llm_profile().reasoning_effort is None
    win.settings_page._llm_reasoning_combo.setCurrentIndex(
        win.settings_page._llm_reasoning_combo.findData("medium")
    )
    win.settings_page._save_all()
    assert ctx.config.get_active_llm_profile().reasoning_effort == "medium"
    win.settings_page.load_from_config()
    assert win.settings_page._llm_reasoning_combo.currentData() == "medium"

    win.settings_page._llm_reasoning_combo.setCurrentIndex(
        win.settings_page._llm_reasoning_combo.findData("")
    )
    win.settings_page._save_all()
    assert ctx.config.get_active_llm_profile().reasoning_effort is None

    # 验证 FFmpeg 线程上限（默认 0=自动 3/4）与低优先级开关可正确保存和回显
    assert win.settings_page._ffmpeg_threads_spin.value() == 0
    assert win.settings_page._ffmpeg_low_prio_cb.isChecked() is True
    win.settings_page._ffmpeg_threads_spin.setValue(min(2, win.settings_page._ffmpeg_threads_spin.maximum()))
    win.settings_page._ffmpeg_low_prio_cb.setChecked(False)
    win.settings_page._save_all()
    assert ctx.config.audio.ffmpeg_max_threads == min(2, win.settings_page._ffmpeg_threads_spin.maximum())
    assert ctx.config.audio.ffmpeg_low_priority is False
    win.settings_page.load_from_config()
    assert win.settings_page._ffmpeg_threads_spin.value() == ctx.config.audio.ffmpeg_max_threads
    assert win.settings_page._ffmpeg_low_prio_cb.isChecked() is False

    win.close()
