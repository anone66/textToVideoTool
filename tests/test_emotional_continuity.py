"""长音频情感连贯优化（B）测试：场景情绪延续、同角色连续合句、采样稳定度、首尾空白裁剪与 UI 配置。"""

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
from PySide6.QtWidgets import QApplication, QLineEdit

from novelvoice.app.scheduler import SynthesisScheduler
from novelvoice.core.audio_engine import AudioEngine
from novelvoice.core.fish_client import FishAudioClient
from novelvoice.core.models import (
    AppConfig,
    AudioExportSettings,
    Chapter,
    ChapterStatus,
    Character,
    Clip,
    ClipStatus,
    FishSettings,
    Segment,
    SegmentType,
    VoiceAssignment,
    WorkflowMode,
)
from novelvoice.core.renderer import compute_scene_carry_emotions, render_merged_segments_for_fish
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


def _make_padded_tone_wav(
    path: Path,
    *,
    head_sil_sec: float = 0.5,
    tone_sec: float = 0.4,
    tail_sil_sec: float = 0.5,
    freq: float = 440.0,
    sample_rate: int = 44100,
) -> bytes:
    """生成前后带有明显死寂空白的 WAV，用于验证 silenceremove 真实裁掉了多余空白。"""
    n_head = int(sample_rate * head_sil_sec)
    n_tone = int(sample_rate * tone_sec)
    n_tail = int(sample_rate * tail_sil_sec)
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        frames = bytearray(b"\x00\x00" * n_head)
        for i in range(n_tone):
            val = int(12000 * math.sin(2.0 * math.pi * freq * i / sample_rate))
            frames.extend(struct.pack("<h", val))
        frames.extend(b"\x00\x00" * n_tail)
        wf.writeframes(bytes(frames))
    return path.read_bytes()


def test_scene_emotion_carry_over_and_merged_rendering(tmp_path: Path) -> None:
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    catalog = ResourceCatalog(paths)

    segs = [
        Segment(id="s1", chapter_id="c1", seq_order=1, seg_type=SegmentType.DIALOGUE, speaker_id="char_a", raw_text="“你终究还是走了。”", emotion="sad"),
        # 紧接悲伤台词的空白旁白应自然继承 sad，防止情绪断崖归零
        Segment(id="s2", chapter_id="c1", seq_order=2, seg_type=SegmentType.NARRATION, speaker_id="narrator", raw_text="雨滴打在青石板上，溅起细碎的水花。", pause_after_ms=250),
        Segment(id="s3", chapter_id="c1", seq_order=3, seg_type=SegmentType.NARRATION, speaker_id="narrator", raw_text="他站在檐下久久没有回头。", pause_after_ms=600),
        Segment(id="s4", chapter_id="c1", seq_order=4, seg_type=SegmentType.SCENE_BREAK, speaker_id="narrator", raw_text="***", pause_after_ms=1500),
        # 场景分隔符之后不再延续上一个场景的悲伤情绪
        Segment(id="s5", chapter_id="c1", seq_order=5, seg_type=SegmentType.NARRATION, speaker_id="narrator", raw_text="次日清晨，阳光照进窗棂。"),
    ]

    carry = compute_scene_carry_emotions(segs, catalog)
    assert carry.get("s2") == "sad"
    assert carry.get("s3") == "sad"
    assert "s5" not in carry

    # s2 + s3 合并渲染：只在首句加一次基调，中间用 [break] 自然衔接，不重复打断韵律
    va = VoiceAssignment(character_id="narrator", reference_id="ref_n", default_direction="温和沉稳")
    merged = render_merged_segments_for_fish(
        [segs[1], segs[2]],
        fish_model="s3-pro-free",
        catalog=catalog,
        voice_assignment=va,
        carry_emotions=carry,
    )
    assert merged.is_speakable
    assert "[温和沉稳]" in merged.text
    assert "[break]" in merged.text
    assert merged.text.count("[温和沉稳]") == 1


@pytest.mark.asyncio
async def test_continuous_merge_synthesis_and_silence_trim_audio_export(tmp_path: Path) -> None:
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    catalog = ResourceCatalog(paths)
    ffmpeg_bin = paths.resolve_ffmpeg()
    assert ffmpeg_bin is not None

    pm = ProjectManager(paths)
    book, repo = pm.create_project("情感连贯合成测试", workflow_mode=WorkflowMode.AUTO, fish_model="s3-pro")
    repo.upsert_character(Character(id="char_su", name="苏璃"))
    ch = Chapter(id="c0001", chapter_index=1, title="第一章 细雨", raw_text="x", clean_text="x", status=ChapterStatus.REVIEWED)
    repo.upsert_chapters([ch])

    # 3 句连续旁白（合为 1 次 Fish 请求） + 1 句苏璃悲伤台词（独立请求） + 1 句情绪反转愤怒台词（独立请求）
    segs = [
        Segment(id="c1-s1", chapter_id="c0001", seq_order=1, seg_type=SegmentType.NARRATION, speaker_id="narrator", raw_text="暮色四合，长街渐暗。", pause_after_ms=250),
        Segment(id="c1-s2", chapter_id="c0001", seq_order=2, seg_type=SegmentType.NARRATION, speaker_id="narrator", raw_text="微风拂过古槐的枝叶。", pause_after_ms=550),
        Segment(id="c1-s3", chapter_id="c0001", seq_order=3, seg_type=SegmentType.NARRATION, speaker_id="narrator", raw_text="远处传来稀疏的更鼓声。", pause_after_ms=350),
        Segment(id="c1-s4", chapter_id="c0001", seq_order=4, seg_type=SegmentType.DIALOGUE, speaker_id="char_su", raw_text="“你真的要走吗？”", emotion="sad", pause_after_ms=250),
        Segment(id="c1-s5", chapter_id="c0001", seq_order=5, seg_type=SegmentType.DIALOGUE, speaker_id="char_su", raw_text="“那便再也别回来了！”", emotion="angry", pause_after_ms=400),
    ]
    repo.replace_chapter_segments("c0001", segs)

    # 每个假音频带 0.5s 头部空白 + 0.4s 声音 + 0.5s 尾部空白 = 1.4s
    padded_wav = _make_padded_tone_wav(tmp_path / "padded.wav", head_sil_sec=0.5, tone_sec=0.4, tail_sil_sec=0.5)
    received_payloads: list[dict[str, object]] = []

    def fish_handler(request: httpx.Request) -> httpx.Response:
        received_payloads.append(json.loads(request.content.decode("utf-8")))
        return httpx.Response(200, content=padded_wav)

    fish_cfg = FishSettings(
        model="s3-pro",
        format="wav",
        concurrency=1,
        min_interval_ms=0,
        merge_short_narration=True,
        merge_max_chars=320,
        carry_scene_emotion=True,
        temperature=0.60,
        top_p=0.72,
    )
    cfg = AppConfig(
        fish=fish_cfg,
        audio=AudioExportSettings(
            format="mp3",
            mp3_bitrate_kbps=128,
            pause_chapter_head_ms=100,
            pause_chapter_tail_ms=100,
            trim_clip_silence=True,
            smooth_fade_ms=12,
        ),
    )
    fish = FishAudioClient("fish-key", fish_cfg, catalog, transport=httpx.MockTransport(fish_handler))
    cache = ClipCache(paths.project_dir(book.id) / "cache" / "clips")
    scheduler = SynthesisScheduler(repo, cache, catalog, cfg, fish)

    summary = await scheduler.synthesize_chapter(book, ch, segs)
    await fish.aclose()

    assert summary.failed_clips == 0
    # 5 个片段合并为 3 次 Fish 请求（3 句旁白合为 1 次，sad 与 angry 因情绪反转拆为 2 次）
    assert len(received_payloads) == 3
    assert "[break]" in str(received_payloads[0]["text"])
    assert "[long-break]" in str(received_payloads[0]["text"])
    assert received_payloads[0]["temperature"] == 0.6
    assert received_payloads[0]["top_p"] == 0.72

    # 校验从属片段被正确标记为 merged:<leader_id>
    clips_by_seg = {c.segment_id: c for c in repo.list_clips("c0001")}
    assert clips_by_seg["c1-s1"].status == ClipStatus.DONE
    assert clips_by_seg["c1-s2"].status == ClipStatus.SKIPPED and clips_by_seg["c1-s2"].cache_key == "merged:clip_c1-s1"
    assert clips_by_seg["c1-s3"].status == ClipStatus.SKIPPED and clips_by_seg["c1-s3"].cache_key == "merged:clip_c1-s1"

    # 导出音频：3 个 1.4s 带前后 0.5s 空白的片段，经温和裁剪（保留 60ms 头 + 110ms 尾）后每段约 0.57s
    engine = AudioEngine(ffmpeg_bin)
    out_mp3 = tmp_path / "001_细雨.mp3"
    final_path, dur = await engine.assemble_chapter(
        segments=segs,
        clips_by_segment=clips_by_seg,
        output_path=out_mp3,
        export_settings=cfg.audio,
        chapter_title="第一章 细雨",
    )
    assert final_path.is_file()
    # 3*(~0.57s) + 0.48s(换人保底) + 0.25s + 0.4s + 0.2s(头尾) ≈ 3.04s（远低于未裁剪的 ~5.6s）
    assert 2.2 <= dur <= 3.9, f"期望温和裁剪死寂空白且跳过合并内停顿，实测时长={dur:.2f}s"


def test_segmenter_keeps_compound_punctuation_and_export_enforces_pause_floor() -> None:
    from novelvoice.core.audio_engine import _resolve_effective_pause_ms
    from novelvoice.core.segmenter import segment_chapter

    # 1. 连续标点 …… 与 ？！ 绝不被拆成两半
    long_text = (
        "他愣住了……这到底是怎么回事？！"
        + "夜风吹过长街，灯火摇曳不定，远处的钟声缓缓响起。" * 4
    )
    segs = segment_chapter("c0001", long_text, max_segment_chars=60)
    assert all(not s.raw_text.startswith(("…", "！", "？")) for s in segs)
    assert any("……" in s.raw_text for s in segs)
    assert any("？！" in s.raw_text for s in segs)

    # 2. 旧标注中段落停顿被压扁到 250ms 时，导出阶段自动按段落/换人保底恢复自然停顿
    exp = AudioExportSettings(pause_sentence_ms=350, pause_speaker_switch_ms=480, pause_paragraph_ms=750)
    p1 = Segment(id="c0001-p001-s01", chapter_id="c0001", seq_order=1, speaker_id="narrator", raw_text="第一段结束。", pause_after_ms=250)
    p2_lead = Segment(id="c0001-p002-s01", chapter_id="c0001", seq_order=2, seg_type=SegmentType.NARRATION, speaker_id="narrator", raw_text="他冷笑道：", pause_after_ms=200)
    p2_dlg = Segment(id="c0001-p002-s02", chapter_id="c0001", seq_order=3, seg_type=SegmentType.DIALOGUE, speaker_id="char_a", raw_text="“别走。”", pause_after_ms=200)
    p2_tail = Segment(id="c0001-p002-s03", chapter_id="c0001", seq_order=4, seg_type=SegmentType.NARRATION, speaker_id="narrator", raw_text="她说。", pause_after_ms=200)

    assert _resolve_effective_pause_ms(p1, p2_lead, exp) == 750
    assert 300 <= _resolve_effective_pause_ms(p2_lead, p2_dlg, exp) < 480
    assert _resolve_effective_pause_ms(p2_dlg, p2_tail, exp) == 480


def test_per_clip_loudness_leveling_balances_quiet_and_loud_clips(tmp_path: Path) -> None:
    import array
    from novelvoice.core.audio_engine import _measure_and_level_wav_in_place

    def _write_amp_wav(p: Path, amp: int) -> None:
        sr = 44100
        samples = array.array("h", [int(amp * math.sin(2.0 * math.pi * 440.0 * i / sr)) for i in range(sr // 2)])
        with wave.open(str(p), "wb") as wf:
            wf.setnchannels(1)
            wf.setsampwidth(2)
            wf.setframerate(sr)
            wf.writeframes(samples.tobytes())

    def _rms_dbfs(p: Path) -> float:
        with wave.open(str(p), "rb") as wf:
            arr = array.array("h")
            arr.frombytes(wf.readframes(wf.getnframes()))
        rms = math.sqrt(sum(x * x for x in arr) / len(arr))
        return 20.0 * math.log10(max(rms, 1.0) / 32768.0)

    quiet_wav = tmp_path / "quiet.wav"
    loud_wav = tmp_path / "loud.wav"
    _write_amp_wav(quiet_wav, 1100)   # 约 -32.5 dBFS（异常偏小）
    _write_amp_wav(loud_wav, 26000)   # 约 -5.0 dBFS（异常偏大）

    before_gap = _rms_dbfs(loud_wav) - _rms_dbfs(quiet_wav)
    assert before_gap > 24.0

    gain_q = _measure_and_level_wav_in_place(quiet_wav)
    gain_l = _measure_and_level_wav_in_place(loud_wav)
    assert gain_q > 6.0   # 极轻片段被温和提亮
    assert gain_l < -5.0  # 极响片段被温和压回

    after_gap = _rms_dbfs(loud_wav) - _rms_dbfs(quiet_wav)
    assert after_gap < before_gap - 14.0  # 巨大音量落差被显著拉平，同时仍保留自然轻重层次
    assert after_gap > 2.0


def test_settings_and_roles_ui_emotional_continuity_roundtrip(tmp_path: Path) -> None:
    _get_app()
    paths = resolve_paths(force_data_dir=tmp_path / "data")
    ctx = AppContext(paths)
    book, repo = ctx.project_manager.create_project("连贯性设置UI测试", workflow_mode=WorkflowMode.AUTO)
    win = MainWindow(ctx, show_disclaimer=False)
    win._open_project(book.id)

    sp = win.settings_page
    assert sp._merge_narration_cb.isChecked() is True
    assert sp._carry_emotion_cb.isChecked() is True
    assert sp._trim_silence_cb.isChecked() is True

    sp._fish_temp_spin.setValue(0.55)
    sp._merge_max_chars_spin.setValue(360)
    sp._merge_narration_cb.setChecked(False)
    sp._carry_emotion_cb.setChecked(False)
    sp._trim_silence_cb.setChecked(False)
    sp._save_all()

    assert ctx.config.fish.temperature == 0.55
    assert ctx.config.fish.merge_max_chars == 360
    assert ctx.config.fish.merge_short_narration is False
    assert ctx.config.fish.carry_scene_emotion is False
    assert ctx.config.audio.trim_clip_silence is False

    sp.load_from_config()
    assert sp._fish_temp_spin.value() == 0.55
    assert sp._merge_max_chars_spin.value() == 360
    assert sp._merge_narration_cb.isChecked() is False

    # 验证角色页第 4 列「默认表演基调」保存与回显
    win.navigate_to("roles")
    assert win.roles_page._table.columnCount() == 8
    dir_edit = win.roles_page._table.cellWidget(0, 4)
    assert isinstance(dir_edit, QLineEdit)
    dir_edit.setText("温和沉稳地讲故事")
    win.roles_page._save_row_assignment(0, win.roles_page._characters[0])
    saved_va = repo.list_voice_assignments().get(win.roles_page._characters[0].id)
    assert saved_va is not None and saved_va.default_direction == "温和沉稳地讲故事"

    win.close()
