"""已完成音频完全重新处理测试：清理旧分句/标注/独占缓存/旧导出并从头重跑，以及三页面 UI 交互。"""

from __future__ import annotations

import json
import math
import os
import struct
import wave
from pathlib import Path

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

import httpx
import pytest
from PySide6.QtWidgets import QApplication

from novelvoice.app.orchestrator import ChapterStageProgress, PipelineOrchestrator, PipelineProgressSnapshot
from novelvoice.core.audio_engine import AudioEngine
from novelvoice.core.fish_client import FishAudioClient
from novelvoice.core.llm_client import LlmClient
from novelvoice.core.models import (
    AnnotationSettings,
    AppConfig,
    AudioExportSettings,
    Chapter,
    ChapterStatus,
    Character,
    Clip,
    ClipStatus,
    FishSettings,
    LlmProfile,
    Segment,
    VoiceAssignment,
    WorkflowMode,
)
from novelvoice.infra.config import ResourceCatalog
from novelvoice.infra.paths import resolve_paths
from novelvoice.storage.cache import ClipCache
from novelvoice.storage.repository import ProjectManager
from novelvoice.ui.context import AppContext
from novelvoice.ui.main_window import MainWindow


def _get_app() -> QApplication:
    app = QApplication.instance()
    if app is None:
        app = QApplication([])
    assert isinstance(app, QApplication)
    return app


def _make_wav_bytes(path: Path, freq: float = 440.0, duration_sec: float = 0.12) -> bytes:
    sr = 44100
    n_frames = int(sr * duration_sec)
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        frames = bytearray()
        for i in range(n_frames):
            val = int(9000 * math.sin(2.0 * math.pi * freq * i / sr))
            frames.extend(struct.pack("<h", val))
        wf.writeframes(bytes(frames))
    return path.read_bytes()


def test_reset_chapters_for_reprocess_clears_exclusive_data_and_preserves_shared(tmp_path: Path) -> None:
    """重置章节时应清理本章节旧分句、独占缓存与导出文件，同时保留共享缓存、角色表与音色分配。"""
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    catalog = ResourceCatalog(paths)
    ffmpeg_bin = paths.resolve_ffmpeg()
    assert ffmpeg_bin is not None

    pm = ProjectManager(paths)
    book, repo = pm.create_project("重置保护测试", workflow_mode=WorkflowMode.AUTO)
    repo.upsert_character(Character(id="char_a", name="林渊"))
    repo.save_voice_assignment(VoiceAssignment(character_id="char_a", reference_id="ref_lin", voice_name="林渊音色"))

    exp1 = Path(book.export_dir) / "001_done.mp3"
    exp2 = Path(book.export_dir) / "002_keep.mp3"
    exp1.write_bytes(b"old-export-1")
    exp2.write_bytes(b"keep-export-2")

    ch1 = Chapter(
        id="c0001",
        chapter_index=1,
        title="第一章",
        raw_text="正文一。",
        clean_text="正文一。",
        char_count=4,
        status=ChapterStatus.DONE,
        summary="旧摘要",
        export_path=str(exp1),
        error_message="",
    )
    ch2 = Chapter(
        id="c0002",
        chapter_index=2,
        title="第二章",
        raw_text="正文二。",
        clean_text="正文二。",
        char_count=4,
        status=ChapterStatus.DONE,
        summary="二章摘要",
        export_path=str(exp2),
    )
    repo.upsert_chapters([ch1, ch2])

    seg1_a = Segment(id="c0001-p001-s001", chapter_id="c0001", seq_order=1, raw_text="独占句。", annotated_text="独占句。")
    seg1_b = Segment(id="c0001-p002-s001", chapter_id="c0001", seq_order=2, raw_text="共享句。", annotated_text="共享句。")
    seg2_a = Segment(id="c0002-p001-s001", chapter_id="c0002", seq_order=1, raw_text="共享句。", annotated_text="共享句。")
    repo.replace_chapter_segments("c0001", [seg1_a, seg1_b])
    repo.replace_chapter_segments("c0002", [seg2_a])

    cache = ClipCache(paths.project_dir(book.id) / "cache" / "clips")
    exclusive_key = "aa" + "1" * 62
    shared_key = "bb" + "2" * 62
    excl_path = cache.put_bytes(exclusive_key, b"audio-excl", ext="wav")
    shared_path = cache.put_bytes(shared_key, b"audio-shared", ext="wav")

    repo.upsert_clips(
        [
            Clip(
                id="clip_c0001-p001-s001",
                chapter_id="c0001",
                segment_id=seg1_a.id,
                rendered_text="独占句。",
                reference_id="ref_lin",
                fish_model="s3-pro-free",
                cache_key=exclusive_key,
                file_path=str(excl_path),
                status=ClipStatus.DONE,
            ),
            Clip(
                id="clip_c0001-p002-s001",
                chapter_id="c0001",
                segment_id=seg1_b.id,
                rendered_text="共享句。",
                reference_id="ref_lin",
                fish_model="s3-pro-free",
                cache_key=shared_key,
                file_path=str(shared_path),
                status=ClipStatus.DONE,
            ),
            Clip(
                id="clip_c0002-p001-s001",
                chapter_id="c0002",
                segment_id=seg2_a.id,
                rendered_text="共享句。",
                reference_id="ref_lin",
                fish_model="s3-pro-free",
                cache_key=shared_key,
                file_path=str(shared_path),
                status=ClipStatus.DONE,
            ),
        ]
    )

    cfg = AppConfig(fish=FishSettings(format="wav"))
    orch = PipelineOrchestrator(
        repo=repo,
        clip_cache=cache,
        catalog=catalog,
        config=cfg,
        llm_client=None,
        fish_client=None,
        audio_engine=AudioEngine(ffmpeg_bin),
    )

    stats = orch.reset_chapters_for_reprocess(["c0001"])
    assert stats["chapters_reset"] == 1
    assert stats["cache_files_removed"] == 1
    assert stats["exports_removed"] == 1

    # 第一章彻底归零
    refreshed_1 = repo.get_chapter("c0001")
    assert refreshed_1 is not None
    assert refreshed_1.status == ChapterStatus.RAW
    assert refreshed_1.summary == ""
    assert refreshed_1.export_path == ""
    assert repo.list_segments("c0001") == []
    assert repo.list_clips("c0001") == []
    assert not excl_path.exists()
    assert not exp1.exists()

    # 第二章与共享缓存、角色表、音色分配完好保留
    assert shared_path.is_file()
    assert exp2.is_file()
    assert len(repo.list_segments("c0002")) == 1
    assert len(repo.list_clips("c0002")) == 1
    assert repo.find_character_by_name_or_alias("林渊") is not None
    assert "char_a" in repo.list_voice_assignments()


@pytest.mark.asyncio
async def test_force_reprocess_reruns_llm_fish_and_export_for_done_chapter(tmp_path: Path) -> None:
    """对已完成章节执行 force_reprocess=True 时，必须重新调用 LLM、绕过音频缓存重新合成并产出新音频。"""
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    catalog = ResourceCatalog(paths)
    ffmpeg_bin = paths.resolve_ffmpeg()
    assert ffmpeg_bin is not None

    pm = ProjectManager(paths)
    book, repo = pm.create_project("完全重处理端到端测试", workflow_mode=WorkflowMode.AUTO)
    repo.upsert_character(Character(id="char_lin", name="林渊"))

    ch = Chapter(
        id="c0001",
        chapter_index=1,
        title="第一章 重生",
        raw_text="夜风吹过长街。\n“我们重新来过。”林渊说道。",
        clean_text="夜风吹过长街。\n“我们重新来过。”林渊说道。",
        char_count=20,
    )
    repo.upsert_chapters([ch])

    llm_calls = 0
    fish_calls = 0
    wav_v1 = _make_wav_bytes(tmp_path / "v1.wav", freq=440.0, duration_sec=0.12)
    wav_v2 = _make_wav_bytes(tmp_path / "v2.wav", freq=660.0, duration_sec=0.16)

    async def llm_handler(request: httpx.Request) -> httpx.Response:
        nonlocal llm_calls
        llm_calls += 1
        req_body = json.loads(request.content.decode("utf-8"))
        user_msg = req_body["messages"][-1]["content"]
        segs_in = json.loads(user_msg.split("【待标注片段】\n", 1)[1])
        emotion = "calm" if llm_calls == 1 else "determined"
        out_segs = [
            {
                "id": s["id"],
                "speaker": "旁白",
                "emotion": emotion,
                "direction": "",
                "annotated_text": s["text"],
                "sfx_before": "",
                "pause_after_ms": 0,
                "bgm_mood": "",
                "polyphones": [],
                "confidence": 0.96,
            }
            for s in segs_in
        ]
        payload = {"new_characters": [], "segments": out_segs, "summary": f"第{llm_calls}轮摘要"}
        return httpx.Response(
            200,
            json={
                "choices": [{"message": {"content": json.dumps(payload, ensure_ascii=False)}}],
                "usage": {"prompt_tokens": 120, "completion_tokens": 80},
            },
        )

    async def fish_handler(request: httpx.Request) -> httpx.Response:
        nonlocal fish_calls
        fish_calls += 1
        return httpx.Response(200, content=wav_v1 if llm_calls == 1 else wav_v2)

    cfg = AppConfig(
        annotation=AnnotationSettings(batch_max_chars=2000),
        fish=FishSettings(
            format="wav",
            concurrency=2,
            min_interval_ms=0,
            merge_short_narration=False,
            read_chapter_title=False,
        ),
        audio=AudioExportSettings(
            format="mp3",
            normalize_lufs=False,
            trim_clip_silence=False,
            level_clip_loudness=False,
            ffmpeg_max_threads=1,
        ),
    )
    llm_client = LlmClient(
        LlmProfile(id="mock", name="Mock", base_url="https://mock.llm/v1", model="mock", concurrency=1),
        "k",
        catalog,
        transport=httpx.MockTransport(llm_handler),
    )
    fish_client = FishAudioClient(
        "f",
        cfg.fish,
        catalog,
        transport=httpx.MockTransport(fish_handler),
    )
    cache = ClipCache(paths.project_dir(book.id) / "cache" / "clips")
    orch = PipelineOrchestrator(
        repo=repo,
        clip_cache=cache,
        catalog=catalog,
        config=cfg,
        llm_client=llm_client,
        fish_client=fish_client,
        audio_engine=AudioEngine(ffmpeg_bin),
    )

    try:
        # 第 1 次正常运行 -> DONE
        out1 = await orch.run_chapters(book, ["c0001"])
        assert len(out1) == 1 and out1[0].status == ChapterStatus.DONE
        assert llm_calls == 1
        first_fish_calls = fish_calls
        assert first_fish_calls >= 2
        assert Path(out1[0].export_path).is_file()
        assert repo.get_chapter("c0001").summary == "第1轮摘要"  # type: ignore[union-attr]

        # 普通再次运行（force_reprocess=False）：复用旧标注与音频缓存，不再调用 LLM 与 Fish
        out_cached = await orch.run_chapters(book, ["c0001"], force_reprocess=False)
        assert out_cached[0].status == ChapterStatus.DONE
        assert llm_calls == 1
        assert fish_calls == first_fish_calls
        assert out_cached[0].synthesis is not None
        assert out_cached[0].synthesis.cached_hits == first_fish_calls

        # 完全重新处理（force_reprocess=True）：必须重新调用 LLM + 绕过缓存重新调用 Fish + 更新导出
        out2 = await orch.run_chapters(book, ["c0001"], force_reprocess=True)
        assert len(out2) == 1 and out2[0].status == ChapterStatus.DONE
        assert llm_calls == 2
        assert fish_calls == first_fish_calls * 2
        assert out2[0].synthesis is not None
        assert out2[0].synthesis.cached_hits == 0
        assert Path(out2[0].export_path).is_file()
        refreshed = repo.get_chapter("c0001")
        assert refreshed is not None and refreshed.summary == "第2轮摘要"
        new_segs = repo.list_segments("c0001")
        assert all(s.emotion == "determined" for s in new_segs)
    finally:
        await llm_client.aclose()
        await fish_client.aclose()


def test_ui_reprocess_controls_across_chapters_queue_and_review_pages(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """章节管理页、队列页与审校页均提供完全重新处理入口，并走统一确认与 force_reprocess 派发。"""
    from PySide6.QtWidgets import QMessageBox

    _get_app()
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    ctx = AppContext(paths)
    win = MainWindow(ctx, show_disclaimer=False)
    try:
        book, repo = ctx.project_manager.create_project("UI 重处理测试", workflow_mode=WorkflowMode.AUTO)
        exp_done = Path(book.export_dir) / "001_done.mp3"
        exp_done.write_bytes(b"fake-mp3")
        repo.upsert_chapters(
            [
                Chapter(
                    id="c0001",
                    chapter_index=1,
                    title="已完成章节",
                    raw_text="内容一。",
                    clean_text="内容一。",
                    char_count=4,
                    status=ChapterStatus.DONE,
                    export_path=str(exp_done),
                ),
                Chapter(
                    id="c0002",
                    chapter_index=2,
                    title="未处理章节",
                    raw_text="内容二。",
                    clean_text="内容二。",
                    char_count=4,
                    status=ChapterStatus.RAW,
                ),
            ]
        )
        ctx.open_project(book.id)
        win._refresh_all_pages()

        # 拦截确认弹窗与实际后台提交，避免离屏测试阻塞
        dispatched: list[tuple[list[str], bool]] = []
        monkeypatch.setattr(win, "_ensure_keys_ready", lambda **_: True)
        monkeypatch.setattr(
            win,
            "_run_chapters",
            lambda ids, *, force_reprocess=False: dispatched.append((list(ids), bool(force_reprocess))),
        )
        confirm_answer = QMessageBox.StandardButton.Yes
        monkeypatch.setattr(QMessageBox, "question", lambda *args, **kwargs: confirm_answer)

        # 1. ChaptersPage: 「仅选已完成」+ 工具栏「完全重新处理」+ 行内「重处理」
        cp = win.chapters_page
        cp._select_done()
        assert cp._selected_chapter_ids() == ["c0001"]

        batch_emitted: list[list[str]] = []
        cp.reprocess_chapters_requested.connect(batch_emitted.append)
        cp._reprocess_btn.click()
        assert batch_emitted == [["c0001"]]
        assert dispatched == [(["c0001"], True)]

        # 弹窗点 No 时不应派发
        confirm_answer = QMessageBox.StandardButton.No
        cp._reprocess_btn.click()
        assert len(dispatched) == 1
        confirm_answer = QMessageBox.StandardButton.Yes

        # 第一行（DONE）有「重处理」按钮，第二行（RAW）没有
        row0_btns = [b.text() for b in cp._table.cellWidget(0, 5).findChildren(type(cp._reprocess_btn))]
        row1_btns = [b.text() for b in cp._table.cellWidget(1, 5).findChildren(type(cp._reprocess_btn))]
        assert "重处理" in row0_btns
        assert "重处理" not in row1_btns

        # 2. QueuePage: done 行运行中禁用「完全重做」，队列结束后可点击并触发 force_reprocess
        qp = win.queue_page
        q_emitted: list[str] = []
        qp.chapter_reprocess_requested.connect(q_emitted.append)

        snap_live = PipelineProgressSnapshot(
            total_chapters=2,
            workflow_mode="auto",
            role_extract_status="skipped",
            role_extract_detail="就绪",
            annotate_total_chapters=0,
            annotate_done_chapters=0,
            annotate_active_chapters=0,
            annotate_total_chunks=0,
            annotate_done_chunks=0,
            annotate_active_chunks=0,
            annotate_max_concurrency=2,
            synth_total_chapters=2,
            synth_done_chapters=1,
            synth_active_chapters=1,
            synth_total_clips=10,
            synth_done_clips=5,
            synth_active_clips=1,
            synth_max_concurrency=2,
            export_total_chapters=2,
            export_done_chapters=1,
            export_active_chapters=0,
            export_max_workers=1,
            export_total_threads=2,
            done_chapters=1,
            failed_chapters=0,
            paused_chapters=0,
            review_waiting_chapters=0,
            overall_percent=50,
            summary_text="运行中",
            chapters=[
                ChapterStageProgress("c0001", 1, "已完成章节", "done", "已完成", 1, 1, "导出成功"),
                ChapterStageProgress("c0002", 2, "未处理章节", "synthesizing", "语音生成中", 1, 5, "合成中"),
            ],
            queue_state="running",
            inflight_requests=1,
        )
        qp.apply_pipeline_snapshot(snap_live)
        btn1_r0, _, _ = qp._row_actions[0]
        assert btn1_r0.text() == "完全重做"
        assert not btn1_r0.isEnabled()

        qp.set_running_state("任务已完成", False, "success")
        assert btn1_r0.isEnabled()
        btn1_r0.click()
        assert q_emitted == ["c0001"]
        assert dispatched[-1] == (["c0001"], True)

        # 3. ReviewPage: 「完全重处理本章」触发 force_reprocess
        rp = win.review_page
        r_emitted: list[str] = []
        rp.reprocess_chapter_requested.connect(r_emitted.append)
        rp.open_chapter("c0001")
        rp._reprocess_chapter_btn.click()
        assert r_emitted == ["c0001"]
        assert dispatched[-1] == (["c0001"], True)
    finally:
        win.close()
        ctx.shutdown()
