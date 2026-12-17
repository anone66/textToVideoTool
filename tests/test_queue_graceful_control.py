"""两级优雅队列控制测试：在途请求自然收尾后立即暂停/中止、单章独立控制与单状态机按钮 UI。"""

from __future__ import annotations

import asyncio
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
    FishSettings,
    LlmProfile,
    Segment,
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


def _make_wav(path: Path, duration_sec: float = 0.15) -> bytes:
    sr = 44100
    n_frames = int(sr * duration_sec)
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        frames = bytearray()
        for i in range(n_frames):
            val = int(8000 * math.sin(2.0 * math.pi * 440.0 * i / sr))
            frames.extend(struct.pack("<h", val))
        wf.writeframes(bytes(frames))
    return path.read_bytes()


@pytest.mark.asyncio
async def test_graceful_pause_and_resume_during_llm_annotation(tmp_path: Path) -> None:
    """在 LLM 分块请求进行中点击暂停：必须等当前请求完成后立刻暂停，期间不发新块，继续后无缝完成。"""
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    catalog = ResourceCatalog(paths)
    ffmpeg_bin = paths.resolve_ffmpeg()
    assert ffmpeg_bin is not None

    pm = ProjectManager(paths)
    book, repo = pm.create_project("LLM 优雅暂停测试", workflow_mode=WorkflowMode.REVIEW)
    # 预先写入 1 个非特殊角色，跳过角色抽取阶段直接测多块批注
    from novelvoice.core.models import Character

    repo.upsert_character(Character(id="char_lin", name="林渊"))

    body = "\n".join(
        [f"第{i}段夜色微凉，青石长街风声呼啸。“请等一等第{i}句。”林渊低声说道。" for i in range(1, 22)]
    )
    ch = Chapter(id="c0001", chapter_index=1, title="第一章 优雅暂停", raw_text=body, clean_text=body, char_count=len(body))
    repo.upsert_chapters([ch])

    first_started = asyncio.Event()
    allow_first_finish = asyncio.Event()
    call_count = 0

    async def llm_handler(request: httpx.Request) -> httpx.Response:
        nonlocal call_count
        call_count += 1
        my_call = call_count
        req_body = json.loads(request.content.decode("utf-8"))
        user_msg = req_body["messages"][-1]["content"]
        segs_in = json.loads(user_msg.split("【待标注片段】\n", 1)[1])

        if my_call == 1:
            first_started.set()
            await allow_first_finish.wait()

        out_segs = [
            {
                "id": s["id"],
                "speaker": "林渊" if s["type"] == "dialogue" else "narrator",
                "emotion": "calm",
                "direction": "",
                "sfx_before": "",
                "annotated": s["text"],
                "pause_after_ms": 200,
                "bgm_mood": "",
                "confidence": 0.95,
            }
            for s in segs_in
        ]
        return httpx.Response(
            200,
            json={
                "model": "deepseek-chat",
                "choices": [{"message": {"content": json.dumps({"segments": out_segs, "new_characters": [], "summary": "ok"}, ensure_ascii=False)}}],
            },
        )

    profile = LlmProfile(concurrency=1)
    cfg = AppConfig(
        llm_profiles=[profile],
        annotation=AnnotationSettings(batch_char_limit=600),
    )
    llm = LlmClient(profile, "sk-test", catalog, transport=httpx.MockTransport(llm_handler))
    orch = PipelineOrchestrator(
        repo=repo,
        clip_cache=ClipCache(paths.project_dir(book.id) / "cache" / "clips"),
        catalog=catalog,
        config=cfg,
        llm_client=llm,
        fish_client=None,
        audio_engine=AudioEngine(ffmpeg_bin),
    )

    snaps: list[PipelineProgressSnapshot] = []
    run_task = asyncio.create_task(orch.run_chapters(book, ["c0001"], on_pipeline_progress=snaps.append))

    # 1. 等第 1 块请求进入在途状态后立刻请求暂停
    await asyncio.wait_for(first_started.wait(), timeout=3.0)
    orch.pause_all()
    await asyncio.sleep(0.02)

    assert snaps[-1].queue_state == "pausing"
    assert snaps[-1].inflight_requests == 1
    assert snaps[-1].chapters[0].stage == "pausing"

    # 2. 放行第 1 块请求完成 -> 必须立刻进入 paused，且不会发起第 2 块请求
    allow_first_finish.set()
    await asyncio.sleep(0.08)

    assert call_count == 1, f"暂停期间不应发起第 2 块请求，实际发起了 {call_count} 次"
    assert snaps[-1].queue_state == "paused"
    assert snaps[-1].inflight_requests == 0
    assert snaps[-1].chapters[0].stage == "paused"

    # 3. 点击继续 -> 立即恢复并完成剩余所有分块
    orch.resume_all()
    outcomes = await asyncio.wait_for(run_task, timeout=5.0)
    await llm.aclose()

    assert call_count >= 2
    assert outcomes[0].status == ChapterStatus.ANNOTATED
    assert snaps[-1].queue_state == "done"


@pytest.mark.asyncio
async def test_per_chapter_cancel_finishes_inflight_and_keeps_other_chapters_running(tmp_path: Path) -> None:
    """单章软中止：中止 c1 时先等 c1 当前片段写缓存再停，且不影响 c2 正常合成导出。"""
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    catalog = ResourceCatalog(paths)
    ffmpeg_bin = paths.resolve_ffmpeg()
    assert ffmpeg_bin is not None

    pm = ProjectManager(paths)
    book, repo = pm.create_project("单章独立中止测试", workflow_mode=WorkflowMode.AUTO, fish_model="s3-pro")

    for idx in (1, 2):
        cid = f"c000{idx}"
        repo.upsert_chapters(
            [
                Chapter(
                    id=cid,
                    chapter_index=idx,
                    title=f"第{idx}章",
                    raw_text="测试",
                    clean_text="测试",
                    status=ChapterStatus.REVIEWED,
                )
            ]
        )
        repo.replace_chapter_segments(
            cid,
            [
                Segment(id=f"{cid}-s{j}", chapter_id=cid, seq_order=j, raw_text=f"第{idx}章第{j}句。", annotated_text=f"第{idx}章第{j}句。")
                for j in range(1, 5)
            ],
        )

    wav_bytes = _make_wav(tmp_path / "tone.wav")
    c1_first_started = asyncio.Event()
    allow_c1_first_finish = asyncio.Event()
    c1_calls = 0
    c2_calls = 0

    async def fish_handler(request: httpx.Request) -> httpx.Response:
        nonlocal c1_calls, c2_calls
        text = json.loads(request.content.decode("utf-8"))["text"]
        if "第1章" in text:
            c1_calls += 1
            if c1_calls == 1:
                c1_first_started.set()
                await allow_c1_first_finish.wait()
        else:
            c2_calls += 1
            await asyncio.sleep(0.02)
        return httpx.Response(200, content=wav_bytes)

    fish_cfg = FishSettings(
        model="s3-pro",
        format="wav",
        concurrency=1,
        min_interval_ms=0,
        read_chapter_title=False,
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
    run_task = asyncio.create_task(orch.run_chapters(book, ["c0001", "c0002"], on_pipeline_progress=snaps.append))

    await asyncio.wait_for(c1_first_started.wait(), timeout=3.0)
    orch.cancel_chapter("c0001")
    await asyncio.sleep(0.02)

    c1_snap = next(c for c in snaps[-1].chapters if c.chapter_id == "c0001")
    assert c1_snap.stage == "cancelling"

    allow_c1_first_finish.set()
    outcomes = await asyncio.wait_for(run_task, timeout=10.0)
    await fish.aclose()

    out_by_id = {o.chapter_id: o for o in outcomes}
    assert out_by_id["c0001"].status == ChapterStatus.PAUSED
    assert out_by_id["c0002"].status == ChapterStatus.DONE
    assert Path(out_by_id["c0002"].export_path).is_file()
    # c1 只执行了正在进行中的那 1 句并落盘缓存，未继续发送剩余 3 句
    assert c1_calls == 1
    assert c2_calls == 4
    done_c1_clips = [c for c in repo.list_clips("c0001") if c.status.value == "done"]
    assert len(done_c1_clips) == 1


def test_queue_page_single_state_machine_and_row_actions_ui(tmp_path: Path) -> None:
    """验证队列页顶栏单一状态机按钮切换与每行分章节独立操作按钮。"""
    _get_app()
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    ctx = AppContext(paths)
    win = MainWindow(ctx, show_disclaimer=False)
    qp = win.queue_page

    # 1. 空闲态隐藏暂停/中止按钮
    assert qp._pause_resume_btn.isHidden()
    assert qp._cancel_btn.isHidden()

    def _make_snap(q_state: str, inflight: int, chapters: list[ChapterStageProgress]) -> PipelineProgressSnapshot:
        return PipelineProgressSnapshot(
            total_chapters=len(chapters),
            workflow_mode="auto",
            role_extract_status="done",
            role_extract_detail="ok",
            annotate_total_chapters=len(chapters),
            annotate_done_chapters=1,
            annotate_active_chapters=1,
            annotate_total_chunks=4,
            annotate_done_chunks=2,
            annotate_active_chunks=1,
            annotate_max_concurrency=3,
            synth_total_chapters=len(chapters),
            synth_done_chapters=0,
            synth_active_chapters=1,
            synth_total_clips=10,
            synth_done_clips=4,
            synth_active_clips=1,
            synth_max_concurrency=2,
            export_total_chapters=len(chapters),
            export_done_chapters=0,
            export_active_chapters=0,
            export_max_workers=2,
            export_total_threads=4,
            done_chapters=sum(1 for c in chapters if c.stage == "done"),
            failed_chapters=sum(1 for c in chapters if c.stage == "failed"),
            paused_chapters=sum(1 for c in chapters if c.stage in ("paused", "pausing")),
            review_waiting_chapters=0,
            overall_percent=40,
            summary_text="test",
            chapters=chapters,
            queue_state=q_state,
            inflight_requests=inflight,
            cancelled_chapters=sum(1 for c in chapters if c.stage in ("cancelled", "cancelling")),
        )

    rows = [
        ChapterStageProgress("c1", 1, "第一章", "done", "已完成", 1, 1, "完成"),
        ChapterStageProgress("c2", 2, "第二章", "synthesizing", "语音生成中", 2, 5, "语音 2/5"),
        ChapterStageProgress("c3", 3, "第三章", "paused", "已暂停", 1, 3, "已暂停"),
        ChapterStageProgress("c4", 4, "第四章", "cancelled", "已中止", 0, 3, "已中止"),
    ]

    # 2. 运行态：顶栏显示「暂停队列」+「中止队列」（互斥，不再同时显示继续）
    qp.apply_pipeline_snapshot(_make_snap("running", 1, rows))
    assert not qp._pause_resume_btn.isHidden()
    assert qp._pause_resume_btn.text() == "暂停队列"
    assert qp._pause_resume_btn.isEnabled()
    assert qp._cancel_btn.text() == "中止队列"

    # 验证各行独立按钮
    assert qp._chapter_table.columnCount() == 6
    # c1 done -> 显示「完全重做」（队列运行中暂禁用）
    assert qp._row_actions[0][0].text() == "完全重做"
    assert not qp._row_actions[0][0].isHidden()
    assert not qp._row_actions[0][0].isEnabled()
    assert qp._row_actions[0][1].isHidden()
    # c2 synthesizing -> 暂停 / 中止
    assert qp._row_actions[1][0].text() == "暂停"
    assert qp._row_actions[1][1].text() == "中止"
    # c3 paused -> 继续 / 中止
    assert qp._row_actions[2][0].text() == "继续"
    assert not qp._row_actions[2][1].isHidden()
    # c4 cancelled -> 重试（队列运行中暂禁用）
    assert qp._row_actions[3][0].text() == "重试"
    assert not qp._row_actions[3][0].isEnabled()

    # 验证点击单章按钮发射正确的单章信号
    got_events: list[tuple[str, str]] = []
    qp.chapter_pause_requested.connect(lambda cid: got_events.append(("pause", cid)))
    qp.chapter_resume_requested.connect(lambda cid: got_events.append(("resume", cid)))
    qp.chapter_cancel_requested.connect(lambda cid: got_events.append(("cancel", cid)))
    qp._row_actions[1][0].click()
    qp._row_actions[2][0].click()
    qp._row_actions[1][1].click()
    assert got_events == [("pause", "c2"), ("resume", "c3"), ("cancel", "c2")]

    # 3. 等待暂停态 -> 按钮提示等待当前请求
    qp.apply_pipeline_snapshot(_make_snap("pausing", 2, rows))
    assert "等待暂停 (2)" in qp._pause_resume_btn.text()
    assert not qp._pause_resume_btn.isEnabled()

    # 4. 已暂停态 -> 主按钮切换为「继续队列」
    qp.apply_pipeline_snapshot(_make_snap("paused", 0, rows))
    assert qp._pause_resume_btn.text() == "继续队列"
    assert qp._pause_resume_btn.isEnabled()

    # 5. 等待中止态 -> 中止按钮切换为「强制立即中断」
    qp.apply_pipeline_snapshot(_make_snap("cancelling", 1, rows))
    assert qp._cancel_btn.text() == "强制立即中断"

    # 6. 队列完成后 -> 隐藏全局控制按钮，已完成章的「完全重做」与已中止章的「重试」变为可点击
    qp.apply_pipeline_snapshot(_make_snap("done", 0, rows))
    assert qp._pause_resume_btn.isHidden()
    assert qp._cancel_btn.isHidden()
    assert qp._row_actions[0][0].isEnabled()
    assert qp._row_actions[3][0].isEnabled()

    win.close()
    ctx.shutdown()
