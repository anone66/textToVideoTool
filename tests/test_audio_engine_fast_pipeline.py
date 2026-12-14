"""AudioEngine 重构后的三层高速管线测试：流拷贝、单轮混音/响度归一、异构分批转码、特殊路径与进程调用次数验证。"""

from __future__ import annotations

import math
import struct
import subprocess
import wave
from pathlib import Path

import pytest
from mutagen.id3 import ID3
from mutagen.mp3 import MP3

import novelvoice.core.audio_engine as audio_engine_mod
from novelvoice.core.audio_engine import AudioEngine, AudioMixPlan, probe_duration_fast
from novelvoice.core.models import AudioExportSettings, BgmMode, Clip, ClipStatus, Segment
from novelvoice.infra.paths import resolve_paths


def _make_tone_wav(
    path: Path,
    *,
    freq: float = 440.0,
    duration_sec: float = 0.4,
    sample_rate: int = 44100,
    channels: int = 1,
) -> Path:
    n_frames = int(sample_rate * duration_sec)
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(channels)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        frames = bytearray()
        for i in range(n_frames):
            val = int(10000 * math.sin(2.0 * math.pi * freq * i / sample_rate))
            sample = struct.pack("<h", val)
            frames.extend(sample * channels)
        wf.writeframes(bytes(frames))
    return path


def _make_tone_mp3(
    ffmpeg_bin: str,
    path: Path,
    *,
    freq: float = 440.0,
    duration_sec: float = 0.5,
    sample_rate: int = 44100,
    channels: int = 1,
    bitrate_kbps: int = 192,
) -> Path:
    subprocess.run(
        [
            ffmpeg_bin,
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            f"sine=frequency={freq}:sample_rate={sample_rate}:duration={duration_sec}",
            "-ac",
            str(channels),
            "-c:a",
            "libmp3lame",
            "-b:a",
            f"{bitrate_kbps}k",
            str(path),
        ],
        check=True,
    )
    return path


def _verify_audio_decodes_cleanly(ffmpeg_bin: str, audio_path: Path) -> None:
    """用 FFmpeg 完整解码输出文件，确认无损坏帧或解码报错。"""
    proc = subprocess.run(
        [ffmpeg_bin, "-v", "error", "-i", str(audio_path), "-f", "null", "-"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )
    assert proc.returncode == 0, f"解码失败：{proc.stderr}"
    assert proc.stderr.strip() == "", f"输出音频存在 FFmpeg 解码错误：{proc.stderr}"


def _build_segments_and_clips(paths: list[Path], pause_ms: int = 250) -> tuple[list[Segment], dict[str, Clip]]:
    segs: list[Segment] = []
    clips: dict[str, Clip] = {}
    for idx, p in enumerate(paths, start=1):
        sid = f"seg_{idx:03d}"
        segs.append(Segment(id=sid, chapter_id="c1", seq_order=idx, raw_text=f"句子{idx}", pause_after_ms=pause_ms))
        clips[sid] = Clip(
            id=f"clip_{idx:03d}",
            chapter_id="c1",
            segment_id=sid,
            rendered_text=f"句子{idx}",
            reference_id="ref_1",
            fish_model="s3-pro-free",
            cache_key=f"k_{idx}",
            file_path=str(p),
            status=ClipStatus.DONE,
        )
    return segs, clips


@pytest.mark.asyncio
async def test_tier1_homogeneous_mp3_stream_copy_uses_minimal_ffmpeg_calls(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    ffmpeg_bin = resolve_paths(force_data_dir=tmp_path / "data").resolve_ffmpeg()
    assert ffmpeg_bin is not None

    # 模拟 Fish Audio 默认 44.1kHz mono 192kbps MP3，包含中文与单引号目录名
    clip_dir = tmp_path / "缓存 目录'测试"
    clip_dir.mkdir(parents=True)
    clip_a = _make_tone_mp3(ffmpeg_bin, clip_dir / "第1句.mp3", freq=440.0, duration_sec=0.5, channels=1)
    clip_b = _make_tone_mp3(ffmpeg_bin, clip_dir / "第2句.mp3", freq=520.0, duration_sec=0.6, channels=1)
    # 故意重复复用 clip_a，构造 12 个片段
    clip_list = [clip_a, clip_b] * 6
    segs, clips = _build_segments_and_clips(clip_list, pause_ms=250)

    calls: list[list[str]] = []
    orig_run = audio_engine_mod._run_ffmpeg

    async def spy_run(bin_path: str, args: list[str], *, cwd: Path | None = None) -> None:
        calls.append(list(args))
        await orig_run(bin_path, args, cwd=cwd)

    monkeypatch.setattr(audio_engine_mod, "_run_ffmpeg", spy_run)

    engine = AudioEngine(ffmpeg_bin)
    out_mp3 = tmp_path / "导出 目录" / "001_流拷贝测试.mp3"
    settings = AudioExportSettings(
        format="mp3",
        mp3_bitrate_kbps=192,
        pause_chapter_head_ms=300,
        pause_chapter_tail_ms=300,
        normalize_loudness=False,
    )
    final_path, dur = await engine.assemble_chapter(
        segments=segs,
        clips_by_segment=clips,
        output_path=out_mp3,
        export_settings=settings,
        book_title="测试书名",
        author="测试作者",
        chapter_title="第一章 流拷贝",
        chapter_index=1,
    )

    assert final_path == out_mp3 and out_mp3.is_file()
    # 12 个片段仅需 2 次 FFmpeg（1 次批量生成静音 MP3 + 1 次 -c:a copy 拼接），而非旧版的 14 次
    assert len(calls) == 2
    assert "-c:a" in calls[-1] and "copy" in calls[-1]

    # 预期时长 ≈ 6*(0.5+0.6) + 12*0.25 + 0.6 = 10.2s
    assert 9.5 <= dur <= 11.2
    _verify_audio_decodes_cleanly(ffmpeg_bin, out_mp3)

    tags = ID3(str(out_mp3))
    assert str(tags["TIT2"]) == "第一章 流拷贝"
    assert str(tags["TALB"]) == "测试书名"
    assert MP3(str(out_mp3)).info.bitrate > 0


@pytest.mark.asyncio
async def test_tier2_single_pass_bgm_loudnorm_and_ducking(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    ffmpeg_bin = resolve_paths(force_data_dir=tmp_path / "data").resolve_ffmpeg()
    assert ffmpeg_bin is not None

    # 同构 WAV 片段 + BGM + loudnorm + auto_ducking -> 只需 1 次 FFmpeg 调用！
    wav1 = _make_tone_wav(tmp_path / "v1.wav", freq=440.0, duration_sec=0.6, channels=1)
    wav2 = _make_tone_wav(tmp_path / "v2.wav", freq=660.0, duration_sec=0.6, channels=1)
    bgm = _make_tone_wav(tmp_path / "背景音乐.wav", freq=220.0, duration_sec=1.5, channels=2)
    segs, clips = _build_segments_and_clips([wav1, wav2, wav1, wav2], pause_ms=200)

    calls: list[list[str]] = []
    orig_run = audio_engine_mod._run_ffmpeg

    async def spy_run(bin_path: str, args: list[str], *, cwd: Path | None = None) -> None:
        calls.append(list(args))
        await orig_run(bin_path, args, cwd=cwd)

    monkeypatch.setattr(audio_engine_mod, "_run_ffmpeg", spy_run)

    engine = AudioEngine(ffmpeg_bin)
    out_mp3 = tmp_path / "out_bgm_duck.mp3"
    settings = AudioExportSettings(
        format="mp3",
        mp3_bitrate_kbps=128,
        pause_chapter_head_ms=200,
        pause_chapter_tail_ms=200,
        normalize_loudness=True,
    )
    plan = AudioMixPlan(
        bgm_mode=BgmMode.FIXED,
        fixed_bgm_path=bgm,
        bgm_volume_db=-16.0,
        fade_in_sec=0.5,
        fade_out_sec=0.8,
        tail_hold_sec=1.0,
        enable_auto_ducking=True,
    )
    final_path, dur = await engine.assemble_chapter(
        segments=segs,
        clips_by_segment=clips,
        output_path=out_mp3,
        export_settings=settings,
        mix_plan=plan,
        chapter_title="第二章 混音归一",
        chapter_index=2,
    )

    assert final_path.is_file()
    # 同构 WAV 静音由纯 Python 生成，拼接 + loudnorm + 侧链闪避 BGM + MP3 编码全在 1 次 FFmpeg 内完成
    assert len(calls) == 1
    # 预期时长 ≈ 4*0.6 + 4*0.2 + 0.4 + 1.0(tail_hold) = 4.6s
    assert 4.1 <= dur <= 5.2
    _verify_audio_decodes_cleanly(ffmpeg_bin, out_mp3)


@pytest.mark.asyncio
async def test_tier3_heterogeneous_mixed_formats_and_opus_export(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    ffmpeg_bin = resolve_paths(force_data_dir=tmp_path / "data").resolve_ffmpeg()
    assert ffmpeg_bin is not None

    # 故意混杂：44.1k mono MP3 + 22.05k mono WAV + 44.1k stereo WAV
    c_mp3 = _make_tone_mp3(ffmpeg_bin, tmp_path / "a.mp3", duration_sec=0.5, sample_rate=44100, channels=1)
    c_wav_low = _make_tone_wav(tmp_path / "b.wav", duration_sec=0.5, sample_rate=22050, channels=1)
    c_wav_stereo = _make_tone_wav(tmp_path / "c.wav", duration_sec=0.5, sample_rate=44100, channels=2)
    segs, clips = _build_segments_and_clips([c_mp3, c_wav_low, c_wav_stereo], pause_ms=200)

    calls: list[list[str]] = []
    orig_run = audio_engine_mod._run_ffmpeg

    async def spy_run(bin_path: str, args: list[str], *, cwd: Path | None = None) -> None:
        calls.append(list(args))
        await orig_run(bin_path, args, cwd=cwd)

    monkeypatch.setattr(audio_engine_mod, "_run_ffmpeg", spy_run)

    engine = AudioEngine(ffmpeg_bin)
    out_opus = tmp_path / "mixed_out.opus"
    settings = AudioExportSettings(
        format="opus",
        pause_chapter_head_ms=100,
        pause_chapter_tail_ms=100,
        normalize_loudness=False,
    )
    final_path, dur = await engine.assemble_chapter(
        segments=segs,
        clips_by_segment=clips,
        output_path=out_opus,
        export_settings=settings,
    )

    assert final_path.is_file() and final_path.stat().st_size > 500
    # 1 次批转换（c_mp3 + c_wav_low，c_wav_stereo 免转直链）+ 1 次单轮拼接编码 Opus = 2 次调用
    assert len(calls) == 2
    assert 1.9 <= dur <= 2.7
    assert probe_duration_fast(out_opus) > 1.8
    _verify_audio_decodes_cleanly(ffmpeg_bin, out_opus)
