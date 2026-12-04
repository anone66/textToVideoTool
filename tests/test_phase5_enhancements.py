"""Phase 5 测试：覆盖焦点与滚轮防误触、Windows ffmpeg.exe、结构化批量导出、循环播放列表与无损程序更新。"""

from __future__ import annotations

import hashlib
import os
import zipfile
from pathlib import Path

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

import httpx
import pytest
from PySide6.QtCore import QEvent, QPoint, QPointF, Qt
from PySide6.QtGui import QKeyEvent, QMouseEvent, QWheelEvent
from PySide6.QtWidgets import (
    QApplication,
    QComboBox,
    QLabel,
    QLineEdit,
    QScrollArea,
    QSlider,
    QSpinBox,
    QVBoxLayout,
    QWidget,
)

from novelvoice.core.audio_engine import batch_export_chapters_structured
from novelvoice.core.fish_client import FishAudioClient, FishVoiceModel
from novelvoice.core.models import Chapter, ChapterStatus, FishSettings
from novelvoice.core.voice_cache import VoiceLibraryCache
from novelvoice.infra.config import ResourceCatalog
from novelvoice.infra.paths import resolve_paths
from novelvoice.infra.updater import (
    UpdateError,
    apply_local_zip_update,
    check_remote_update,
    download_update_package,
    is_newer_version,
    launch_windows_deferred_update,
    stage_update_zip,
)
from novelvoice.ui.widgets.focus_guard import install_focus_guard
from novelvoice.ui.widgets.m3_widgets import MiniAudioPlayer, PlaylistItem


def _get_app() -> QApplication:
    app = QApplication.instance()
    if app is None:
        app = QApplication([])
    assert isinstance(app, QApplication)
    return app


def test_wheel_and_focus_guard_prevents_accidental_changes() -> None:
    app = _get_app()
    install_focus_guard(app)

    scroll = QScrollArea()
    host = QWidget()
    lay = QVBoxLayout(host)

    combo = QComboBox()
    combo.addItems(["A", "B", "C"])
    combo.setCurrentIndex(0)

    spin = QSpinBox()
    spin.setRange(0, 100)
    spin.setValue(10)

    slider = QSlider(Qt.Orientation.Horizontal)
    slider.setRange(0, 100)
    slider.setValue(50)

    edit = QLineEdit("hello")
    label = QLabel("空白区域")

    for w in (combo, spin, slider, edit, label):
        lay.addWidget(w)
    scroll.setWidget(host)
    scroll.show()
    app.processEvents()

    # 1. 在下拉框、数字框、滑块上滚动鼠标滚轮，数值绝对不能被意外修改
    for ctrl in (combo, spin, slider):
        we = QWheelEvent(
            QPointF(5, 5),
            QPointF(5, 5),
            QPoint(0, 0),
            QPoint(0, -120),
            Qt.MouseButton.NoButton,
            Qt.KeyboardModifier.NoModifier,
            Qt.ScrollPhase.NoScrollPhase,
            False,
        )
        QApplication.sendEvent(ctrl, we)

    assert combo.currentIndex() == 0
    assert spin.value() == 10
    assert slider.value() == 50

    # 2. 输入框按回车后自动释放焦点
    edit.setFocus()
    app.processEvents()
    assert edit.hasFocus()
    ke = QKeyEvent(QEvent.Type.KeyPress, Qt.Key.Key_Return, Qt.KeyboardModifier.NoModifier)
    QApplication.sendEvent(edit, ke)
    app.processEvents()
    assert not edit.hasFocus()

    # 3. 输入框聚焦时点击外部标签区域，自动失焦
    edit.setFocus()
    app.processEvents()
    assert edit.hasFocus()
    me = QMouseEvent(
        QEvent.Type.MouseButtonPress,
        QPointF(5, 5),
        QPointF(5, 5),
        Qt.MouseButton.LeftButton,
        Qt.MouseButton.LeftButton,
        Qt.KeyboardModifier.NoModifier,
    )
    QApplication.sendEvent(label, me)
    app.processEvents()
    assert not edit.hasFocus()

    scroll.close()


def test_bundled_windows_ffmpeg_exists_and_platform_resolver(tmp_path: Path) -> None:
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    win_ffmpeg = paths.app_root / "tools" / "ffmpeg.exe"
    if win_ffmpeg.is_file():
        assert win_ffmpeg.stat().st_size > 10 * 1024 * 1024
        # 验证 Windows PE 头 MZ
        assert win_ffmpeg.read_bytes()[:2] == b"MZ"

    # Linux 环境下 resolve_ffmpeg 不应返回 Windows .exe
    resolved = paths.resolve_ffmpeg()
    assert resolved is not None
    if os.name != "nt":
        assert not resolved.endswith(".exe")


def test_batch_export_structured_project_chapter_audio(tmp_path: Path) -> None:
    src1 = tmp_path / "c1.mp3"
    src2 = tmp_path / "c2.mp3"
    src1.write_bytes(b"MP3_DATA_CH1")
    src2.write_bytes(b"MP3_DATA_CH2")

    chapters = [
        Chapter(
            id="c0001",
            chapter_index=1,
            title="第一章：风雪夜归人",
            raw_text="大雪纷飞。",
            clean_text="大雪纷飞。",
            status=ChapterStatus.DONE,
            export_path=str(src1),
        ),
        Chapter(
            id="c0002",
            chapter_index=2,
            title="第二章 剑来",
            raw_text="剑气冲霄。",
            clean_text="剑气冲霄。",
            status=ChapterStatus.DONE,
            export_path=str(src2),
        ),
    ]

    dest = tmp_path / "out_root"
    prj_dir, exported = batch_export_chapters_structured(
        book_title="雪中/剑来?",
        chapters=chapters,
        destination_root=dest,
        nested_chapter_dirs=True,
        include_text_file=True,
    )
    assert len(exported) == 2
    assert prj_dir == dest / "雪中_剑来_"
    # 校验三级结构：项目 / 章节目录 / 音频文件 + 文本
    ch1_dir = prj_dir / "001_第一章：风雪夜归人"
    assert (ch1_dir / "001_第一章：风雪夜归人.mp3").read_bytes() == b"MP3_DATA_CH1"
    assert "大雪纷飞" in (ch1_dir / "001_第一章：风雪夜归人.txt").read_text(encoding="utf-8")
    ch2_dir = prj_dir / "002_第二章 剑来"
    assert (ch2_dir / "002_第二章 剑来.mp3").read_bytes() == b"MP3_DATA_CH2"


def test_playlist_loop_controls(tmp_path: Path) -> None:
    _get_app()
    f1 = tmp_path / "01.mp3"
    f2 = tmp_path / "02.mp3"
    f3 = tmp_path / "03.mp3"
    for f in (f1, f2, f3):
        f.write_bytes(b"ID3fake")

    player = MiniAudioPlayer()
    added = player.enqueue_tracks(
        [
            PlaylistItem(str(f1), "第一章"),
            PlaylistItem(str(f2), "第二章"),
            PlaylistItem(str(f3), "第三章"),
            PlaylistItem(str(f2), "重复章节应去重"),
        ],
        play_immediately=True,
        replace=True,
    )
    assert added == 3
    assert len(player.playlist) == 3
    assert player.loop_mode == "list_loop"
    assert player.current_index == 0

    # 列表循环向前、向后环绕
    player.prev_track()
    assert player.current_index == 2
    player.next_track()
    assert player.current_index == 0
    player.next_track()
    assert player.current_index == 1

    # 循环模式切换
    player.cycle_loop_mode()
    assert player.loop_mode == "single_loop"
    player.cycle_loop_mode()
    assert player.loop_mode == "sequential"
    player.cycle_loop_mode()
    assert player.loop_mode == "list_loop"

    player.remove_at(1)
    assert len(player.playlist) == 2
    player.clear_playlist()
    assert len(player.playlist) == 0
    player.stop_and_hide()


@pytest.mark.asyncio
async def test_data_safe_updater_online_and_local_zip(tmp_path: Path) -> None:
    assert is_newer_version("0.2.0", "0.1.0")
    assert is_newer_version("v1.0.0", "0.9.9")
    assert not is_newer_version("0.2.0", "0.2.0")

    # 1. 测试自定义 JSON 清单与 GitHub Releases API 检查
    def gh_handler(request: httpx.Request) -> httpx.Response:
        return httpx.Response(
            200,
            json={
                "tag_name": "v0.3.0",
                "body": "修复若干问题",
                "assets": [
                    {
                        "name": "NovelVoice-win64-portable.zip",
                        "browser_download_url": "https://example.com/NovelVoice-win64-portable.zip",
                    }
                ],
            },
        )

    info = await check_remote_update(
        "https://api.github.com/repos/demo/novelvoice/releases/latest",
        "0.2.0",
        transport=httpx.MockTransport(gh_handler),
    )
    assert info.has_update
    assert info.latest_version == "0.3.0"
    assert info.download_url.endswith(".zip")

    # 2. 构造现有安装目录（含重要用户数据 data/）
    app_root = tmp_path / "install_dir"
    (app_root / "data" / "projects" / "p1").mkdir(parents=True)
    (app_root / "data" / "config.json").write_text('{"theme":"dark","user_keep":true}', encoding="utf-8")
    (app_root / "data" / "secrets.bin").write_bytes(b"PROTECTED_DPAPI_SECRET")
    (app_root / "data" / "projects" / "p1" / "project.db").write_bytes(b"SQLITE_USER_NOVEL")
    (app_root / "NovelVoice.exe").write_bytes(b"OLD_EXE_V1")

    # 3. 构造新版便携更新 ZIP（即便 ZIP 里不小心带了 data/config.json，也绝不能覆盖用户数据！）
    update_zip = tmp_path / "NovelVoice-0.3.0.zip"
    with zipfile.ZipFile(update_zip, "w") as zf:
        zf.writestr("NovelVoice/NovelVoice.exe", b"NEW_EXE_V3")
        zf.writestr("NovelVoice/resources/config/new_flag.json", '{"v": 3}')
        zf.writestr("NovelVoice/data/config.json", '{"should_never_overwrite": true}')

    # 测试下载与 SHA-256 校验
    zip_bytes = update_zip.read_bytes()
    good_sha = hashlib.sha256(zip_bytes).hexdigest()

    def dl_handler(request: httpx.Request) -> httpx.Response:
        return httpx.Response(200, content=zip_bytes)

    dl_path = await download_update_package(
        "https://example.com/update.zip",
        tmp_path / "dl.zip",
        expected_sha256=good_sha,
        transport=httpx.MockTransport(dl_handler),
    )
    assert dl_path.is_file()

    with pytest.raises(UpdateError, match="SHA-256"):
        await download_update_package(
            "https://example.com/update.zip",
            tmp_path / "dl_bad.zip",
            expected_sha256="0" * 64,
            transport=httpx.MockTransport(dl_handler),
        )

    # 4. 执行就地无损更新并断言：程序文件已更新，data/ 100% 未受任何影响（跨平台一致）
    needs_exit, _ = apply_local_zip_update(dl_path, app_root, force_in_place=True)
    assert not needs_exit
    assert (app_root / "NovelVoice.exe").read_bytes() == b"NEW_EXE_V3"
    assert (app_root / "resources" / "config" / "new_flag.json").is_file()
    assert (app_root / "data" / "config.json").read_text(encoding="utf-8") == '{"theme":"dark","user_keep":true}'
    assert (app_root / "data" / "secrets.bin").read_bytes() == b"PROTECTED_DPAPI_SECRET"
    assert (app_root / "data" / "projects" / "p1" / "project.db").read_bytes() == b"SQLITE_USER_NOVEL"

    # 5. 验证 Zip Slip 防护
    bad_zip = tmp_path / "evil.zip"
    with zipfile.ZipFile(bad_zip, "w") as zf:
        zf.writestr("../escape.txt", b"evil")
    with pytest.raises(UpdateError, match="非法路径"):
        stage_update_zip(bad_zip, tmp_path / "evil_stage")

    # 6. 验证 Windows 延迟替换脚本生成包含 /XD data 保护参数（execute=False 避免测试期间拉起 cmd.exe）
    stage_ok = stage_update_zip(update_zip, tmp_path / "win_stage")
    bat = launch_windows_deferred_update(stage_ok, app_root, current_pid=99999, execute=False)
    bat_text = bat.read_text(encoding="utf-8")
    assert "/XD data" in bat_text
    assert "robocopy" in bat_text
    bat.unlink(missing_ok=True)


@pytest.mark.asyncio
async def test_voice_library_5min_cache_and_sample_download(tmp_path: Path) -> None:
    cache_file = tmp_path / "voice_cache.json"
    cache = VoiceLibraryCache(cache_file, ttl_sec=300.0)
    sample_voices = [
        FishVoiceModel(
            id="9a9cf47702da476aa4629e2506d4a857",
            title="沉稳旁白男声",
            tags=["旁白", "男声"],
            task_count=12345,
            sample_audio_url="https://example.com/sample.mp3",
        )
    ]

    import time

    t0 = time.time()
    cache.put("旁白", language="zh", self_only=False, total=50, items=sample_voices, now=t0)

    # 2 分钟后命中缓存
    hit = cache.get("旁白", language="zh", self_only=False, now=t0 + 120.0)
    assert hit is not None
    total, items, remain = hit
    assert total == 50 and len(items) == 1 and items[0].title == "沉稳旁白男声"
    assert abs(remain - 180.0) < 1.0

    # 重启后重新从磁盘加载仍在有效期内
    reloaded = VoiceLibraryCache(cache_file, ttl_sec=300.0)
    assert reloaded.get("旁白", language="zh", self_only=False, now=t0 + 60.0) is not None

    # 超过 5 分钟（300 秒）后自动过期
    assert cache.get("旁白", language="zh", self_only=False, now=t0 + 301.0) is None

    # 测试官方示例音频下载与本地磁盘复用（仅请求一次网络）
    calls = 0

    def sample_handler(request: httpx.Request) -> httpx.Response:
        nonlocal calls
        calls += 1
        return httpx.Response(200, content=b"ID3" + b"\x00" * 400)

    paths = resolve_paths(force_data_dir=tmp_path / "data")
    catalog = ResourceCatalog(paths)
    client = FishAudioClient(
        "fish-key",
        FishSettings(),
        catalog,
        transport=httpx.MockTransport(sample_handler),
    )
    dest = tmp_path / "samples" / "v1.mp3"
    p1 = await client.download_sample_audio("https://example.com/sample.mp3", dest)
    p2 = await client.download_sample_audio("https://example.com/sample.mp3", dest)
    await client.aclose()
    assert p1 == p2 and dest.is_file() and calls == 1

