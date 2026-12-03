"""Phase 3 测试：Fish 渲染器、音色兜底解析、s3-pro-free 限流与 401/402、FFmpeg BGM 混音与双模式编排。"""

from __future__ import annotations

import json
import math
import struct
import wave
from pathlib import Path

import httpx
import pytest
from mutagen.id3 import ID3
from mutagen.mp3 import MP3

from novelvoice.app.orchestrator import PipelineOrchestrator
from novelvoice.app.scheduler import SynthesisScheduler
from novelvoice.core.audio_engine import AudioEngine, AudioMixPlan, probe_duration_fast
from novelvoice.core.fish_client import FishAudioClient
from novelvoice.core.llm_client import LlmClient
from novelvoice.core.models import (
    AgeGroup,
    AppConfig,
    AudioExportSettings,
    BgmMode,
    BgmTrack,
    Chapter,
    ChapterStatus,
    Character,
    DictEntry,
    FishSettings,
    Gender,
    LlmProfile,
    Segment,
    SegmentType,
    VoiceAssignment,
    VoicePoolConfig,
    WorkflowMode,
)
from novelvoice.core.renderer import render_segment_for_fish
from novelvoice.core.voice_resolver import extract_reference_id, resolve_voice_for_character
from novelvoice.infra.config import ResourceCatalog
from novelvoice.infra.paths import resolve_paths
from novelvoice.storage.cache import ClipCache
from novelvoice.storage.repository import ProjectManager


def _make_sine_wav(path: Path, freq: float = 440.0, duration_sec: float = 0.6, sample_rate: int = 44100) -> bytes:
    """生成真实可播放正弦波 WAV 文件供 FFmpeg 与 Mock Fish 使用。"""
    n_frames = int(sample_rate * duration_sec)
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        frames = bytearray()
        for i in range(n_frames):
            val = int(12000 * math.sin(2.0 * math.pi * freq * i / sample_rate))
            frames.extend(struct.pack("<h", val))
        wf.writeframes(bytes(frames))
    return path.read_bytes()


def test_renderer_and_voice_resolver(tmp_path: Path) -> None:
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    catalog = ResourceCatalog(paths)

    seg = Segment(
        id="c0001-p001-s01",
        chapter_id="c0001",
        seq_order=1,
        seg_type=SegmentType.DIALOGUE,
        speaker_id="char_1",
        raw_text="“重庆的天气真奇怪。”",
        annotated_text="“重庆的天气<emphasis>真奇怪</emphasis>。”",
        emotion="curious",
        direction="轻声嘀咕",
        sfx_before="sighing",
    )
    dicts = [DictEntry(key_text="重庆", entry_type="phoneme", value_text="chong2 qing4")]

    # s3-pro-free 保留作用域标签，去掉外层引号，匹配词典
    r_s3 = render_segment_for_fish(seg, fish_model="s3-pro-free", catalog=catalog, dict_entries=dicts)
    assert r_s3.is_speakable
    assert r_s3.text == "[sighing] [轻声嘀咕] 重庆的天气<emphasis>真奇怪</emphasis>。"
    assert len(r_s3.inline_dict_items) == 1 and r_s3.inline_dict_items[0]["key"] == "重庆"

    # s2.1-pro 自动降级作用域标签
    r_s2 = render_segment_for_fish(seg, fish_model="s2.1-pro", catalog=catalog)
    assert "<emphasis>" not in r_s2.text
    assert "[emphasis] 真奇怪" in r_s2.text

    # 纯标点片段跳过请求
    punct_seg = Segment(
        id="c0001-p001-s02",
        chapter_id="c0001",
        seq_order=2,
        seg_type=SegmentType.NARRATION,
        speaker_id="narrator",
        raw_text="……",
        annotated_text="……",
    )
    r_punct = render_segment_for_fish(punct_seg, fish_model="s3-pro-free", catalog=catalog)
    assert not r_punct.is_speakable

    # URL 提取与兜底池一致性
    assert extract_reference_id("https://fish.audio/app/text-to-speech/?modelId=9a9cf47702da476aa4629e2506d4a857") == "9a9cf47702da476aa4629e2506d4a857"
    pool = VoicePoolConfig(
        narrator_voice_id="narr_001",
        pools={"female_young": ["fy_001", "fy_002"]},
    )
    girl = Character(id="c1", name="苏璃", gender=Gender.FEMALE, age_group=AgeGroup.YOUNG)
    v1 = resolve_voice_for_character(girl, {}, pool)
    v2 = resolve_voice_for_character(girl, {}, pool)
    assert v1.reference_id == v2.reference_id
    assert v1.reference_id in ("fy_001", "fy_002")


@pytest.mark.asyncio
async def test_fish_scheduler_429_cache_and_401(tmp_path: Path) -> None:
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    catalog = ResourceCatalog(paths)
    pm = ProjectManager(paths)
    book, repo = pm.create_project("限流测试")
    repo.upsert_chapters([Chapter(id="c0001", chapter_index=1, title="第一章", raw_text="你好。", clean_text="你好。")])
    seg = Segment(
        id="c0001-p001-s01",
        chapter_id="c0001",
        seq_order=1,
        seg_type=SegmentType.NARRATION,
        speaker_id="narrator",
        raw_text="风吹过树梢。",
        annotated_text="风吹过树梢。",
    )
    repo.replace_chapter_segments("c0001", [seg])
    wav_bytes = _make_sine_wav(tmp_path / "sample.wav", duration_sec=0.3)

    cfg = AppConfig(fish=FishSettings(model="s3-pro-free", format="wav", latency="low", min_interval_ms=10))
    cache = ClipCache(paths.project_dir(book.id) / "cache" / "clips")

    calls = 0

    def handler(request: httpx.Request) -> httpx.Response:
        nonlocal calls
        calls += 1
        # 严格校验 model 头与 latency 约束（s3-pro-free 禁止 low）
        assert request.headers["model"] == "s3-pro-free"
        payload = json.loads(request.content.decode("utf-8"))
        assert payload["latency"] == "normal"
        assert payload["language"] == "zh"
        if calls == 1:
            return httpx.Response(429, text="rate limited")
        return httpx.Response(200, content=wav_bytes)

    fish = FishAudioClient("fish-test-key", cfg.fish, catalog, transport=httpx.MockTransport(handler))
    scheduler = SynthesisScheduler(repo, cache, catalog, cfg, fish)

    # 第一次：429 后自动退避重试成功
    summary1 = await scheduler.synthesize_chapter(book, repo.get_chapter("c0001"), [seg])  # type: ignore[arg-type]
    assert summary1.done_clips == 1 and summary1.failed_clips == 0 and calls == 2

    # 第二次（模拟断点续传）：100% 命中缓存，不再请求 Fish
    summary2 = await scheduler.synthesize_chapter(book, repo.get_chapter("c0001"), [seg])  # type: ignore[arg-type]
    assert summary2.cached_hits == 1 and calls == 2
    await fish.aclose()

    # 模拟 401 鉴权失败：立刻暂停队列
    cache.clear_all()

    def auth_fail_handler(request: httpx.Request) -> httpx.Response:
        return httpx.Response(401, text="invalid key")

    fish_401 = FishAudioClient("bad-key", cfg.fish, catalog, transport=httpx.MockTransport(auth_fail_handler))
    scheduler_401 = SynthesisScheduler(repo, cache, catalog, cfg, fish_401)
    summary_401 = await scheduler_401.synthesize_chapter(book, repo.get_chapter("c0001"), [seg])  # type: ignore[arg-type]
    assert summary_401.halted_kind == "auth"
    assert repo.get_chapter("c0001").status == ChapterStatus.PAUSED  # type: ignore[union-attr]
    await fish_401.aclose()


@pytest.mark.asyncio
async def test_e2e_auto_and_review_mode_with_real_ffmpeg_and_bgm(tmp_path: Path) -> None:
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    catalog = ResourceCatalog(paths)
    ffmpeg_bin = paths.resolve_ffmpeg()
    assert ffmpeg_bin is not None, "测试环境需要安装 ffmpeg"

    voice_wav = _make_sine_wav(tmp_path / "voice.wav", freq=440.0, duration_sec=0.5)
    bgm_wav = tmp_path / "bgm.wav"
    _make_sine_wav(bgm_wav, freq=220.0, duration_sec=2.0)

    bgm_track = BgmTrack(id="bgm_1", name="静夜钢琴", file_path=str(bgm_wav), moods=["calm"])

    # Mock DeepSeek：原样返回标注结果
    def llm_handler(request: httpx.Request) -> httpx.Response:
        body = json.loads(request.content.decode("utf-8"))
        user_msg = body["messages"][-1]["content"]
        if "【小说正文节选】" in user_msg:
            return httpx.Response(
                200,
                json={
                    "model": "deepseek-chat",
                    "choices": [
                        {
                            "message": {
                                "content": json.dumps(
                                    {"characters": [{"name": "陈平安", "gender": "male", "age_group": "young"}]},
                                    ensure_ascii=False,
                                )
                            }
                        }
                    ],
                },
            )
        # 提取待标注片段 JSON
        marker = "【待标注片段】\n"
        segs_in = json.loads(user_msg.split(marker, 1)[1])
        out_segs = [
            {
                "id": s["id"],
                "speaker": "陈平安" if s["type"] == "dialogue" else "narrator",
                "emotion": "calm",
                "direction": "",
                "sfx_before": "",
                "annotated": s["text"],
                "pause_after_ms": 300,
                "bgm_mood": "calm",
                "confidence": 0.95,
            }
            for s in segs_in
        ]
        return httpx.Response(
            200,
            json={
                "model": "deepseek-chat",
                "choices": [{"message": {"content": json.dumps({"segments": out_segs, "new_characters": [], "summary": "开篇。"}, ensure_ascii=False)}}],
            },
        )

    def fish_handler(request: httpx.Request) -> httpx.Response:
        return httpx.Response(200, content=voice_wav)

    cfg = AppConfig(
        fish=FishSettings(model="s3-pro-free", format="wav", min_interval_ms=10),
        audio=AudioExportSettings(format="mp3", mp3_bitrate_kbps=128, pause_chapter_head_ms=300, pause_chapter_tail_ms=300),
    )

    pm = ProjectManager(paths)
    book, repo = pm.create_project(
        "剑来测试",
        author="测试",
        workflow_mode=WorkflowMode.AUTO,
        bgm_mode=BgmMode.FIXED,
        default_bgm_id="bgm_1",
        bgm_volume_db=-18.0,
    )
    repo.upsert_chapters(
        [
            Chapter(
                id="c0001",
                chapter_index=1,
                title="第一章 惊蛰",
                raw_text="二月二，龙抬头。\n“天亮了。”陈平安说道。",
                clean_text="二月二，龙抬头。\n“天亮了。”陈平安说道。",
            )
        ]
    )

    llm = LlmClient(LlmProfile(), "sk-test", catalog, transport=httpx.MockTransport(llm_handler))
    fish = FishAudioClient("fish-key", cfg.fish, catalog, transport=httpx.MockTransport(fish_handler))
    cache = ClipCache(paths.project_dir(book.id) / "cache" / "clips")
    orch = PipelineOrchestrator(
        repo=repo,
        clip_cache=cache,
        catalog=catalog,
        config=cfg,
        llm_client=llm,
        fish_client=fish,
        audio_engine=AudioEngine(ffmpeg_bin),
        bgm_tracks=[bgm_track],
    )

    # 1. 全自动模式一键走到 MP3 + BGM 导出
    outcomes = await orch.run_chapters(book, ["c0001"])
    assert len(outcomes) == 1
    assert outcomes[0].status == ChapterStatus.DONE
    out_mp3 = Path(outcomes[0].export_path)
    assert out_mp3.is_file() and out_mp3.stat().st_size > 1000
    assert probe_duration_fast(out_mp3) > 1.5
    tags = ID3(str(out_mp3))
    assert str(tags["TIT2"]) == "第一章 惊蛰"
    assert str(tags["TALB"]) == "剑来测试"
    assert MP3(str(out_mp3)).info.bitrate > 0

    # 2. 审校模式：新章节标注完应停在 ANNOTATED 不自动合成
    book.workflow_mode = WorkflowMode.REVIEW
    repo.save_book(book)
    repo.upsert_chapters(
        [
            Chapter(
                id="c0002",
                chapter_index=2,
                title="第二章 春分",
                raw_text="春雨绵绵。",
                clean_text="春雨绵绵。",
            )
        ]
    )
    outcomes_review = await orch.run_chapters(book, ["c0002"])
    assert outcomes_review[0].status == ChapterStatus.ANNOTATED
    assert repo.get_chapter("c0002").status == ChapterStatus.ANNOTATED  # type: ignore[union-attr]

    await llm.aclose()
    await fish.aclose()
