"""并发三阶段流水线、充分上下文多块批注、实时进度看板与 GitHub Actions 嵌套 ZIP 更新测试。"""

from __future__ import annotations

import asyncio
import hashlib
import json
import math
import os
import struct
import wave
import zipfile
from pathlib import Path

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

import httpx
import pytest
from PySide6.QtWidgets import QApplication

from novelvoice.app.orchestrator import PipelineOrchestrator, PipelineProgressSnapshot
from novelvoice.core.annotator import NovelAnnotator
from novelvoice.core.audio_engine import AudioEngine
from novelvoice.core.fish_client import FishAudioClient
from novelvoice.core.llm_client import LlmClient
from novelvoice.core.models import (
    AnnotationSettings,
    AppConfig,
    AudioExportSettings,
    Chapter,
    ChapterStatus,
    FishSettings,
    LlmProfile,
    WorkflowMode,
)
from novelvoice.core.segmenter import segment_chapter
from novelvoice.infra.config import ResourceCatalog
from novelvoice.infra.paths import resolve_paths
from novelvoice.infra.updater import (
    DEFAULT_UPDATE_MANIFEST_URL,
    UpdateError,
    apply_local_zip_update,
    check_remote_update,
    normalize_update_url,
)
from novelvoice.storage.cache import ClipCache
from novelvoice.storage.repository import BUILTIN_SPECIAL_CHARACTERS, ProjectManager
from novelvoice.ui.context import AppContext
from novelvoice.ui.main_window import MainWindow


def _get_app() -> QApplication:
    app = QApplication.instance()
    if app is None:
        app = QApplication([])
    assert isinstance(app, QApplication)
    return app


def _make_sine_wav(path: Path, duration_sec: float = 0.25) -> bytes:
    sr = 44100
    n_frames = int(sr * duration_sec)
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        frames = bytearray()
        for i in range(n_frames):
            val = int(10000 * math.sin(2.0 * math.pi * 440.0 * i / sr))
            frames.extend(struct.pack("<h", val))
        wf.writeframes(bytes(frames))
    return path.read_bytes()


@pytest.mark.asyncio
async def test_updater_fixed_github_repo_and_actions_nested_zip(tmp_path: Path) -> None:
    # 1. URL 规范化：留空默认指向官方固定仓库；直接贴 GitHub Releases 网页地址自动转换为 API 地址
    assert normalize_update_url("") == DEFAULT_UPDATE_MANIFEST_URL
    assert (
        normalize_update_url("https://github.com/anone66/textToVideoTool/releases")
        == DEFAULT_UPDATE_MANIFEST_URL
    )
    assert (
        normalize_update_url("https://github.com/anone66/textToVideoTool/releases/tag/v1.0.3")
        == "https://api.github.com/repos/anone66/textToVideoTool/releases/tags/v1.0.3"
    )

    # 旧配置文件中为空字符串的 update_manifest_url 应自动回填官方仓库
    cfg_upgraded = AppConfig.model_validate({"update_manifest_url": ""})
    assert cfg_upgraded.update_manifest_url == DEFAULT_UPDATE_MANIFEST_URL

    # 2. 在线检查不传地址即自动请求官方仓库，且能自动拉取配套 .sha256
    fake_sha = "a" * 64

    def gh_handler(request: httpx.Request) -> httpx.Response:
        if str(request.url) == DEFAULT_UPDATE_MANIFEST_URL:
            return httpx.Response(
                200,
                json={
                    "tag_name": "v2.0.0",
                    "body": "新增并行三阶段流水线",
                    "html_url": "https://github.com/anone66/textToVideoTool/releases/tag/v2.0.0",
                    "assets": [
                        {
                            "name": "NovelVoice-win64-portable.zip",
                            "browser_download_url": "https://example.com/NovelVoice-win64-portable.zip",
                        },
                        {
                            "name": "NovelVoice-win64-portable.zip.sha256",
                            "browser_download_url": "https://example.com/NovelVoice-win64-portable.zip.sha256",
                        },
                    ],
                },
            )
        if str(request.url).endswith(".sha256"):
            return httpx.Response(200, text=f"{fake_sha}  NovelVoice-win64-portable.zip\n")
        return httpx.Response(404)

    info = await check_remote_update("", "1.0.3", transport=httpx.MockTransport(gh_handler))
    assert info.has_update
    assert info.latest_version == "2.0.0"
    assert info.sha256 == fake_sha

    # 3. 构造 GitHub Actions Artifact 双层 ZIP（外层 ZIP 内含便携包 ZIP + .sha256 文件）
    app_root = tmp_path / "installed"
    (app_root / "data" / "projects").mkdir(parents=True)
    (app_root / "data" / "config.json").write_text('{"keep":"yes"}', encoding="utf-8")
    (app_root / "NovelVoice.exe").write_bytes(b"OLD_EXE")

    inner_zip = tmp_path / "inner_build" / "NovelVoice-win64-portable.zip"
    inner_zip.parent.mkdir(parents=True)
    with zipfile.ZipFile(inner_zip, "w") as zf:
        zf.writestr("NovelVoice/NovelVoice.exe", b"ACTIONS_NEW_EXE_V2")
        zf.writestr("NovelVoice/resources/config/flag.json", '{"v": 2}')
        zf.writestr("NovelVoice/data/config.json", '{"overwrite":"forbidden"}')

    inner_sha = hashlib.sha256(inner_zip.read_bytes()).hexdigest()
    actions_artifact_zip = tmp_path / "NovelVoice-win64-portable-actions.zip"
    with zipfile.ZipFile(actions_artifact_zip, "w") as zf:
        zf.write(inner_zip, "NovelVoice-win64-portable.zip")
        zf.writestr("NovelVoice-win64-portable.zip.sha256", f"{inner_sha}  NovelVoice-win64-portable.zip\n")

    needs_exit, _ = apply_local_zip_update(actions_artifact_zip, app_root, force_in_place=True)
    assert not needs_exit
    assert (app_root / "NovelVoice.exe").read_bytes() == b"ACTIONS_NEW_EXE_V2"
    assert (app_root / "resources" / "config" / "flag.json").is_file()
    # 用户 data/ 数据 100% 保持原样
    assert (app_root / "data" / "config.json").read_text(encoding="utf-8") == '{"keep":"yes"}'

    # 4. 内层 ZIP 若与配套 .sha256 不一致，必须拒绝更新
    bad_actions_zip = tmp_path / "bad_actions.zip"
    with zipfile.ZipFile(bad_actions_zip, "w") as zf:
        zf.write(inner_zip, "NovelVoice-win64-portable.zip")
        zf.writestr("NovelVoice-win64-portable.zip.sha256", f"{'0' * 64}  NovelVoice-win64-portable.zip\n")
    with pytest.raises(UpdateError, match="SHA-256"):
        apply_local_zip_update(bad_actions_zip, app_root, force_in_place=True)


@pytest.mark.asyncio
async def test_parallel_multichunk_annotation_with_rich_context(tmp_path: Path) -> None:
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    catalog = ResourceCatalog(paths)

    # 构造足够长的一章文本，在 batch_char_limit=600 下拆分为至少 3 块
    paras = [
        f"第{i}段夜风呼啸，青石长街上灯火摇曳，行人匆匆走过。"
        f"“这是第{i}段对白，请务必听清前因后果。”林渊沉声说道。"
        for i in range(1, 25)
    ]
    body = "\n".join(paras)
    chapter = Chapter(id="c0001", chapter_index=1, title="第一章 风雨欲来", raw_text=body, clean_text=body)
    segs = segment_chapter(chapter.id, body, max_segment_chars=120)

    in_flight = 0
    max_in_flight = 0
    captured_prompts: list[str] = []

    async def async_llm_handler(request: httpx.Request) -> httpx.Response:
        nonlocal in_flight, max_in_flight
        in_flight += 1
        max_in_flight = max(max_in_flight, in_flight)
        try:
            body_json = json.loads(request.content.decode("utf-8"))
            user_msg = body_json["messages"][-1]["content"]
            captured_prompts.append(user_msg)
            await asyncio.sleep(0.05)

            marker = "【待标注片段】\n"
            segs_in = json.loads(user_msg.split(marker, 1)[1])
            out_segs = [
                {
                    "id": s["id"],
                    "speaker": "林渊" if s["type"] == "dialogue" else "narrator",
                    "emotion": "calm",
                    "direction": "",
                    "sfx_before": "",
                    "annotated": s["text"],
                    "pause_after_ms": 250,
                    "bgm_mood": "",
                    "confidence": 0.95,
                }
                for s in segs_in
            ]
            return httpx.Response(
                200,
                json={
                    "model": "deepseek-chat",
                    "choices": [
                        {
                            "message": {
                                "content": json.dumps(
                                    {
                                        "segments": out_segs,
                                        "new_characters": [{"name": "林渊", "gender": "male", "age_group": "young"}],
                                        "summary": "夜风中林渊在长街低语。",
                                    },
                                    ensure_ascii=False,
                                )
                            }
                        }
                    ],
                },
            )
        finally:
            in_flight -= 1

    client = LlmClient(
        profile=LlmProfile(concurrency=3),
        api_key="sk-test",
        catalog=catalog,
        transport=httpx.MockTransport(async_llm_handler),
    )
    annotator = NovelAnnotator(catalog, AnnotationSettings(batch_char_limit=600))
    result = await annotator.annotate_chapter(
        chapter,
        segs,
        BUILTIN_SPECIAL_CHARACTERS,
        client,
        prev_summary="前章主角初入长安城。",
        prev_chapter_tail="上一章结尾：城门缓缓合拢，雨滴敲打青砖。",
    )
    await client.aclose()

    assert len(captured_prompts) >= 3
    assert max_in_flight >= 2, f"单章多块应并发批注，实际最大并发={max_in_flight}"
    assert max_in_flight <= 3
    # 中间分块同时携带前章结尾、上文语境与下文语境
    assert any("上一章结尾" in p for p in captured_prompts)
    assert any("【上文语境" in p for p in captured_prompts)
    assert any("【下文语境" in p for p in captured_prompts)
    # 多块并发发现的同一角色「林渊」自动去重为 1 个角色
    assert len(result.new_characters) == 1
    assert result.new_characters[0].name == "林渊"
    dialogue_ids = {s.speaker_id for s in result.segments if s.seg_type == "dialogue"}
    assert dialogue_ids == {result.new_characters[0].id}


@pytest.mark.asyncio
async def test_three_stage_streaming_parallel_pipeline_and_live_progress_ui(tmp_path: Path) -> None:
    _get_app()
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    catalog = ResourceCatalog(paths)
    ffmpeg_bin = paths.resolve_ffmpeg()
    assert ffmpeg_bin is not None

    pm = ProjectManager(paths)
    book, repo = pm.create_project("三阶段并行测试", workflow_mode=WorkflowMode.AUTO, fish_model="s3-pro")

    chapters = []
    for i in range(1, 4):
        text = "\n".join(
            [
                f"第{i}章第{j}段长夜微凉，风吹过庭院里的老槐树。"
                f"“我们立刻出发，不要耽误第{i}章第{j}段行程。”苏璃说道。"
                for j in range(1, 6)
            ]
        )
        chapters.append(
            Chapter(
                id=f"c{i:04d}",
                chapter_index=i,
                title=f"第{i}章 并发测试",
                raw_text=text,
                clean_text=text,
                char_count=len(text),
            )
        )
    repo.upsert_chapters(chapters)

    wav_bytes = _make_sine_wav(tmp_path / "clip.wav", duration_sec=0.18)

    llm_in_flight = 0
    llm_max_in_flight = 0
    fish_in_flight = 0
    fish_max_in_flight = 0
    active_fish_chapters: set[str] = set()
    saw_parallel_fish_chapters = False

    async def llm_handler(request: httpx.Request) -> httpx.Response:
        nonlocal llm_in_flight, llm_max_in_flight
        body = json.loads(request.content.decode("utf-8"))
        user_msg = body["messages"][-1]["content"]
        if "【小说正文节选】" in user_msg:
            return httpx.Response(
                200,
                json={
                    "model": "deepseek-chat",
                    "choices": [{"message": {"content": json.dumps({"characters": []}, ensure_ascii=False)}}],
                },
            )
        llm_in_flight += 1
        llm_max_in_flight = max(llm_max_in_flight, llm_in_flight)
        try:
            await asyncio.sleep(0.05)
            segs_in = json.loads(user_msg.split("【待标注片段】\n", 1)[1])
            out_segs = [
                {
                    "id": s["id"],
                    "speaker": "苏璃" if s["type"] == "dialogue" else "narrator",
                    "emotion": "calm",
                    "direction": "",
                    "sfx_before": "",
                    "annotated": s["text"],
                    "pause_after_ms": 150,
                    "bgm_mood": "",
                    "confidence": 0.96,
                }
                for s in segs_in
            ]
            # 故意让 3 章同时发现同一个新角色「苏璃」，验证跨章并发角色去重不触发 SQLite 外键/唯一约束错误
            return httpx.Response(
                200,
                json={
                    "model": "deepseek-chat",
                    "choices": [
                        {
                            "message": {
                                "content": json.dumps(
                                    {
                                        "segments": out_segs,
                                        "new_characters": [{"name": "苏璃", "gender": "female", "age_group": "young"}],
                                        "summary": "苏璃准备出发。",
                                    },
                                    ensure_ascii=False,
                                )
                            }
                        }
                    ],
                },
            )
        finally:
            llm_in_flight -= 1

    async def fish_handler(request: httpx.Request) -> httpx.Response:
        nonlocal fish_in_flight, fish_max_in_flight, saw_parallel_fish_chapters
        payload = json.loads(request.content.decode("utf-8"))
        text = str(payload.get("text") or "")
        tag = "ch1" if "第1章" in text else ("ch2" if "第2章" in text else "ch3")
        fish_in_flight += 1
        fish_max_in_flight = max(fish_max_in_flight, fish_in_flight)
        active_fish_chapters.add(tag)
        if len(active_fish_chapters) >= 2:
            saw_parallel_fish_chapters = True
        try:
            await asyncio.sleep(0.04)
            return httpx.Response(200, content=wav_bytes)
        finally:
            fish_in_flight -= 1
            active_fish_chapters.discard(tag)

    llm_profile = LlmProfile(concurrency=3)
    fish_cfg = FishSettings(model="s3-pro", format="wav", concurrency=2, min_interval_ms=0, read_chapter_title=False)
    cfg = AppConfig(
        llm_profiles=[llm_profile],
        fish=fish_cfg,
        audio=AudioExportSettings(format="mp3", mp3_bitrate_kbps=128, ffmpeg_max_threads=4, pause_chapter_head_ms=100, pause_chapter_tail_ms=100),
        annotation=AnnotationSettings(batch_char_limit=600),
    )

    llm = LlmClient(llm_profile, "sk-test", catalog, transport=httpx.MockTransport(llm_handler))
    fish = FishAudioClient("fish-key", fish_cfg, catalog, transport=httpx.MockTransport(fish_handler))
    cache = ClipCache(paths.project_dir(book.id) / "cache" / "clips")
    orch = PipelineOrchestrator(
        repo=repo,
        clip_cache=cache,
        catalog=catalog,
        config=cfg,
        llm_client=llm,
        fish_client=fish,
        audio_engine=AudioEngine(ffmpeg_bin),
    )

    snapshots: list[PipelineProgressSnapshot] = []
    outcomes = await orch.run_chapters(
        book,
        [c.id for c in chapters],
        on_pipeline_progress=snapshots.append,
    )
    await llm.aclose()
    await fish.aclose()

    assert [o.chapter_id for o in outcomes] == ["c0001", "c0002", "c0003"]
    assert all(o.status == ChapterStatus.DONE for o in outcomes)
    assert all(Path(o.export_path).is_file() for o in outcomes)

    # 1. 验证多章多块并发批注生效且受 LLM 并发上限约束
    assert llm_max_in_flight >= 2
    assert llm_max_in_flight <= 3
    # 2. 验证多章同时发现「苏璃」后角色表去重为唯一角色
    suli_chars = [c for c in repo.list_characters() if c.name == "苏璃"]
    assert len(suli_chars) == 1
    # 3. 验证已批注完成章节并行语音生成且严格受限于 Fish 最大并发(2)
    assert fish_max_in_flight == 2
    assert saw_parallel_fish_chapters, "预期多个已批注章节并行执行语音生成"
    # 4. 验证实时进度快照完整清晰，且可在 QueuePage 与 SettingsPage 正确渲染
    assert len(snapshots) >= 10
    assert snapshots[-1].overall_percent == 100
    assert snapshots[-1].done_chapters == 3
    assert snapshots[-1].annotate_done_chapters == 3
    assert snapshots[-1].synth_done_chapters == 3
    assert snapshots[-1].export_done_chapters == 3

    ctx = AppContext(paths)
    win = MainWindow(ctx, show_disclaimer=False)
    win.queue_page.apply_pipeline_snapshot(snapshots[len(snapshots) // 2])
    win.queue_page.apply_pipeline_snapshot(snapshots[-1])
    assert win.queue_page._chapter_table.rowCount() == 3
    assert win.queue_page._bar.value() == 100
    # 验证设置页新增 LLM 并发请求数且无需手动填写更新地址，并发上下限与设置严格一致
    assert not hasattr(win.settings_page, "_update_url_edit")
    assert win.settings_page._llm_conc_spin.maximum() == 100
    assert win.settings_page._fish_conc_spin.maximum() == 100
    win.settings_page._llm_conc_spin.setValue(25)
    win.settings_page._fish_conc_spin.setValue(8)
    win.settings_page._save_all()
    assert ctx.config.get_active_llm_profile().concurrency == 25
    assert ctx.config.fish.concurrency == 8
    win.close()


@pytest.mark.asyncio
async def test_free_fish_model_respects_user_configured_concurrency(tmp_path: Path) -> None:
    """即使使用 s3-pro-free，也必须严格以用户在设置中配置的并发与间隔为准，不再静默强制压回 2。"""
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    catalog = ResourceCatalog(paths)
    ffmpeg_bin = paths.resolve_ffmpeg()
    assert ffmpeg_bin is not None

    pm = ProjectManager(paths)
    book, repo = pm.create_project("免费模型并发验证", workflow_mode=WorkflowMode.AUTO, fish_model="s3-pro-free")
    ch = Chapter(
        id="c0001",
        chapter_index=1,
        title="第一章",
        raw_text="测试。",
        clean_text="测试。",
        status=ChapterStatus.REVIEWED,
    )
    repo.upsert_chapters([ch])
    from novelvoice.core.models import Segment

    segs = [
        Segment(id=f"c0001-s{i}", chapter_id="c0001", seq_order=i, raw_text=f"第{i}句台词。", annotated_text=f"第{i}句台词。")
        for i in range(1, 9)
    ]
    repo.replace_chapter_segments("c0001", segs)

    wav_bytes = _make_sine_wav(tmp_path / "f.wav", duration_sec=0.12)
    in_flight = 0
    max_in_flight = 0

    async def fish_handler(request: httpx.Request) -> httpx.Response:
        nonlocal in_flight, max_in_flight
        in_flight += 1
        max_in_flight = max(max_in_flight, in_flight)
        try:
            await asyncio.sleep(0.04)
            return httpx.Response(200, content=wav_bytes)
        finally:
            in_flight -= 1

    fish_cfg = FishSettings(
        model="s3-pro-free",
        format="wav",
        concurrency=6,
        min_interval_ms=0,
        merge_short_narration=False,
    )
    cfg = AppConfig(fish=fish_cfg, audio=AudioExportSettings(format="mp3", mp3_bitrate_kbps=128))
    fish = FishAudioClient("fish-key", fish_cfg, catalog, transport=httpx.MockTransport(fish_handler))
    cache = ClipCache(paths.project_dir(book.id) / "cache" / "clips")
    orch = PipelineOrchestrator(
        repo=repo,
        clip_cache=cache,
        catalog=catalog,
        config=cfg,
        llm_client=None,
        fish_client=fish,
        audio_engine=AudioEngine(ffmpeg_bin),
    )

    snaps: list[PipelineProgressSnapshot] = []
    outcomes = await orch.run_chapters(book, ["c0001"], on_pipeline_progress=snaps.append)
    await fish.aclose()

    assert outcomes[0].status == ChapterStatus.DONE
    assert snaps[-1].synth_max_concurrency == 6
    assert max_in_flight >= 4, f"s3-pro-free 应尊重用户设置的并发 6，实际最大并发={max_in_flight}"
    assert max_in_flight <= 6
