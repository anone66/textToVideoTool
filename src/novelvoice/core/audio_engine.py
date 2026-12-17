"""FFmpeg 音频拼接、静音插入、整章 BGM 混音（含 M2 自动闪避接口预留）与 MP3 导出。

性能优化架构（纯 CPU 极致提速）：
1. 零重编码流拷贝快路径（Tier 1）：全章片段为同规格 MP3/WAV、无 BGM 且无响度归一、输出格式与码率一致时，
   用 1 次 FFmpeg 生成少量静音片段 + 1 次 `concat` `-c:a copy` 直出，零代际音质损失，较逐句转 WAV 快数十倍。
2. 单轮合并管线（Tier 2）：同规格片段需要 BGM 混音、EBU R128 响度归一或跨格式导出时，
   通过硬链接零拷贝挂载到临时目录，1 次 FFmpeg 同步完成拼接、滤波、混音与编码，零整章 WAV 中间文件落盘。
3. 分批并发归一化回退（Tier 3）：混杂格式/不同采样率或 Opus 片段时，按每批最多 24 个片段合并调用 FFmpeg，
   并利用多核并发转换，再接入单轮管线直出，彻底消除逐句拉起数百个进程的系统开销。
"""

from __future__ import annotations

import array
import asyncio
import logging
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
import wave
from dataclasses import dataclass, field
from pathlib import Path
from typing import Literal

from mutagen import File as MutagenFile
from mutagen.id3 import ID3, TALB, TIT2, TPE1, TRCK
from mutagen.mp3 import MP3

from novelvoice.core.models import AudioExportSettings, BgmMode, Chapter, Clip, ClipStatus, Segment, SegmentType
from novelvoice.core.renderer import extract_paragraph_key

logger = logging.getLogger(__name__)

_INVALID_WIN_FILENAME_RE = re.compile(r'[\\/:*?"<>|\r\n\t]+')
_LEADIN_COLON_RE = re.compile(r"[：:]$")
_STRONG_END_PUNCT_RE = re.compile(r"[。！？!?…；;][”’」』》）\]】]*$")
_BATCH_CONVERT_SIZE = 24
_SILENCE_GEN_BATCH_SIZE = 32


def _resolve_effective_pause_ms(
    seg: Segment,
    next_seg: Segment | None,
    export_settings: AudioExportSettings,
) -> int:
    """结合导出停顿配置与段落/换人结构保底计算实际停顿时长，修正旧标注中被压扁的过短停顿。"""
    base = int(seg.pause_after_ms or 0)
    if seg.seg_type == SegmentType.SCENE_BREAK:
        return max(base, int(export_settings.pause_scene_break_ms))
    if seg.seg_type == SegmentType.TITLE:
        return max(base, int(export_settings.pause_paragraph_ms))
    if next_seg is None:
        return base

    cur_pk = extract_paragraph_key(seg.id)
    next_pk = extract_paragraph_key(next_seg.id)
    has_para_meta = cur_pk is not None and next_pk is not None

    if has_para_meta and cur_pk != next_pk:
        return max(base, int(export_settings.pause_paragraph_ms))

    speaker_changed = (seg.speaker_id != next_seg.speaker_id) or (seg.seg_type != next_seg.seg_type)
    if speaker_changed:
        raw_stripped = (seg.raw_text or "").strip()
        if seg.seg_type == SegmentType.NARRATION and _LEADIN_COLON_RE.search(raw_stripped):
            leadin_floor = max(240, int(export_settings.pause_speaker_switch_ms * 0.65))
            return max(base, leadin_floor)
        return max(base, int(export_settings.pause_speaker_switch_ms))

    if has_para_meta and _STRONG_END_PUNCT_RE.search((seg.raw_text or "").strip()):
        return max(base, int(export_settings.pause_sentence_ms))

    return base


class AudioEngineError(Exception):
    """音频处理或 FFmpeg 执行失败异常。"""


@dataclass(frozen=True)
class _AudioSpec:
    codec: Literal["mp3", "wav_s16le"]
    sample_rate: int
    channels: int
    duration_sec: float
    bitrate_kbps: int = 0


def default_ffmpeg_threads(cpu_count: int | None = None) -> int:
    """默认分配主机逻辑线程数的 3/4（至少 1，例如 24 线程 -> 18，16 线程 -> 12，8 线程 -> 6）。"""
    total = max(1, int(cpu_count if cpu_count is not None else (os.cpu_count() or 4)))
    return max(1, (total * 3) // 4)


def resolve_ffmpeg_threads(configured_max_threads: int = 0, *, cpu_count: int | None = None) -> int:
    """解析生效的 FFmpeg 线程预算：0/负数使用默认 3/4，正数按用户配置并限制不超过主机逻辑线程数。"""
    total = max(1, int(cpu_count if cpu_count is not None else (os.cpu_count() or 4)))
    if configured_max_threads is None or int(configured_max_threads) <= 0:
        return default_ffmpeg_threads(total)
    return max(1, min(int(configured_max_threads), total))


def sanitize_filename(name: str, max_len: int = 100) -> str:
    cleaned = _INVALID_WIN_FILENAME_RE.sub("_", name).strip(" .")
    return (cleaned or "chapter")[:max_len]


def write_silence_wav(path: Path, duration_ms: int, sample_rate: int = 44100, channels: int = 2) -> None:
    """纯 Python 生成标准 PCM 静音 WAV，速度快且免多次拉起 FFmpeg。"""
    num_frames = max(1, int(sample_rate * max(0, duration_ms) / 1000.0))
    frame_bytes = b"\x00\x00" * channels
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(channels)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        # 分块写入防止大静音占内存
        chunk_frames = 44100
        remaining = num_frames
        while remaining > 0:
            take = min(remaining, chunk_frames)
            wf.writeframes(frame_bytes * take)
            remaining -= take


def _probe_audio_spec(file_path: Path) -> _AudioSpec | None:
    """纯 Python 快速探测 WAV / MP3 规格与时长，避免逐文件启动 ffprobe。"""
    suffix = file_path.suffix.lower()
    try:
        if suffix == ".wav":
            with wave.open(str(file_path), "rb") as wf:
                if wf.getcomptype() != "NONE" or wf.getsampwidth() != 2:
                    return None
                sr = int(wf.getframerate())
                ch = int(wf.getnchannels())
                nframes = int(wf.getnframes())
                if sr <= 0 or ch not in (1, 2) or nframes <= 0:
                    return None
                return _AudioSpec(
                    codec="wav_s16le",
                    sample_rate=sr,
                    channels=ch,
                    duration_sec=nframes / float(sr),
                )
        if suffix == ".mp3":
            audio = MP3(str(file_path))
            info = audio.info
            sr = int(getattr(info, "sample_rate", 0) or 0)
            ch = int(getattr(info, "channels", 0) or 0)
            dur = float(getattr(info, "length", 0.0) or 0.0)
            bitrate = int(getattr(info, "bitrate", 0) or 0)
            if sr <= 0 or ch not in (1, 2) or dur <= 0.0:
                return None
            return _AudioSpec(
                codec="mp3",
                sample_rate=sr,
                channels=ch,
                duration_sec=dur,
                bitrate_kbps=bitrate // 1000,
            )
    except Exception:
        return None
    return None


def probe_duration_fast(file_path: Path) -> float:
    """使用 mutagen / wave 快速读取 MP3/WAV/Opus 时长，避免频繁启动 ffprobe 进程。"""
    spec = _probe_audio_spec(file_path)
    if spec is not None:
        return spec.duration_sec
    try:
        audio = MutagenFile(str(file_path))
        if audio is not None and getattr(audio, "info", None) is not None:
            length = getattr(audio.info, "length", 0.0)
            if length:
                return float(length)
    except Exception:
        pass
    return 0.0


@dataclass
class BgmCue:
    """为 M2 按情节情绪自动配乐预留的区间数据结构。"""

    start_sec: float
    end_sec: float
    track_path: Path
    mood: str = ""


@dataclass
class AudioMixPlan:
    bgm_mode: BgmMode = BgmMode.OFF
    fixed_bgm_path: Path | None = None
    bgm_volume_db: float = -18.0
    fade_in_sec: float = 2.0
    fade_out_sec: float = 3.0
    tail_hold_sec: float = 1.5
    enable_auto_ducking: bool = False  # M2 sidechaincompress 预留开关
    mood_cues: list[BgmCue] = field(default_factory=list)


async def _run_ffmpeg(
    ffmpeg_bin: str,
    args: list[str],
    *,
    cwd: Path | None = None,
    low_priority: bool = False,
) -> None:
    cmd = [ffmpeg_bin, "-y", "-hide_banner", "-loglevel", "error", *args]
    kwargs: dict[str, object] = {
        "stdout": asyncio.subprocess.PIPE,
        "stderr": asyncio.subprocess.PIPE,
    }
    if cwd is not None:
        kwargs["cwd"] = str(cwd)
    if sys.platform == "win32":
        # 彻底禁止 Windows 11 下子进程弹出黑色控制台窗口，并按需设为低优先级防前台卡顿
        flags = getattr(subprocess, "CREATE_NO_WINDOW", 0x08000000)
        if low_priority:
            flags |= getattr(subprocess, "BELOW_NORMAL_PRIORITY_CLASS", 0x00004000)
        kwargs["creationflags"] = flags

    proc = await asyncio.create_subprocess_exec(*cmd, **kwargs)  # type: ignore[arg-type]
    if low_priority and sys.platform != "win32" and proc.pid and hasattr(os, "setpriority"):
        try:
            os.setpriority(os.PRIO_PROCESS, proc.pid, 10)
        except OSError:
            pass
    _, stderr = await proc.communicate()
    if proc.returncode != 0:
        err_text = stderr.decode("utf-8", errors="replace").strip()
        raise AudioEngineError(f"FFmpeg 执行失败（退出码 {proc.returncode}）：{err_text}")


def _stage_file_for_concat(src: Path, tmp_dir: Path, staged_name: str) -> str:
    """优先使用零拷贝硬链接在 tmp_dir 内生成纯 ASCII 相对文件名；跨盘回退到转义路径或短拷贝。"""
    dst = tmp_dir / staged_name
    try:
        os.link(src, dst)
        return staged_name
    except OSError:
        pass
    posix = src.resolve().as_posix()
    if posix.isascii() and "'" not in posix:
        return posix
    shutil.copyfile(src, dst)
    return staged_name


def _format_concat_line(entry_path: str) -> str:
    escaped = entry_path.replace("\\", "/").replace("'", "'\\''")
    return f"file '{escaped}'"


def _global_thread_args(threads: int) -> list[str]:
    t = str(max(1, int(threads)))
    return ["-filter_threads", t, "-filter_complex_threads", t]


async def _generate_silence_mp3s(
    ffmpeg: str,
    tmp_dir: Path,
    durations_ms: list[int],
    *,
    sample_rate: int,
    channels: int,
    bitrate_kbps: int,
    threads: int = 1,
    low_priority: bool = False,
) -> dict[int, str]:
    """用极少次 FFmpeg 调用（通常仅 1 次）批量生成所有去重后的静音 MP3。"""
    result: dict[int, str] = {}
    if not durations_ms:
        return result

    cl = "mono" if channels == 1 else "stereo"
    target_br = max(32, int(bitrate_kbps or 192))
    t_str = str(max(1, int(threads)))
    # 补偿 LAME MP3 约 1 帧（1152 samples）的编码器填充延迟，确保拼接后总时长精准
    frame_ms = (1152.0 / float(sample_rate)) * 1000.0

    for offset in range(0, len(durations_ms), _SILENCE_GEN_BATCH_SIZE):
        batch = durations_ms[offset : offset + _SILENCE_GEN_BATCH_SIZE]
        args = [*_global_thread_args(threads), "-f", "lavfi", "-i", f"anullsrc=r={sample_rate}:cl={cl}"]
        for ms in batch:
            gen_sec = max(frame_ms / 1000.0, (ms - frame_ms) / 1000.0)
            name = f"sil_{ms}.mp3"
            args.extend(
                [
                    "-t",
                    f"{gen_sec:.3f}",
                    "-threads",
                    t_str,
                    "-c:a",
                    "libmp3lame",
                    "-b:a",
                    f"{target_br}k",
                    "-write_xing",
                    "0",
                    name,
                ]
            )
            result[ms] = name
        await _run_ffmpeg(ffmpeg, args, cwd=tmp_dir, low_priority=low_priority)
    return result


def _codec_output_args(export_settings: AudioExportSettings, *, threads: int = 1) -> list[str]:
    fmt = export_settings.format.lower()
    t_str = str(max(1, int(threads)))
    if fmt == "mp3":
        return [
            "-threads",
            t_str,
            "-ar",
            "44100",
            "-ac",
            "2",
            "-c:a",
            "libmp3lame",
            "-b:a",
            f"{export_settings.mp3_bitrate_kbps}k",
            "-compression_level",
            "5",
        ]
    if fmt == "opus":
        # libopus 原生支持 48kHz，不强制 -ar 44100 避免编码器拒绝
        return ["-threads", t_str, "-ac", "2", "-c:a", "libopus", "-b:a", "96k"]
    return ["-threads", t_str, "-ar", "44100", "-ac", "2", "-c:a", "pcm_s16le"]


def _measure_and_level_wav_in_place(
    wav_path: Path,
    *,
    target_dbfs: float = -19.0,
    pull_ratio: float = 0.80,
    min_gain_db: float = -8.0,
    max_gain_db: float = 10.0,
) -> float:
    """对 16-bit PCM WAV 执行片段级有效语音段 RMS 温和响度均衡（含软拐点防削波），返回施加的增益 dB。

    核心优势：
    1. 仅统计有效人声帧（> -45 dBFS），不受前后静音长短干扰；
    2. 每个片段采用单一恒定增益，彻底杜绝动态压缩器在气口处的「抽吸式」忽大忽小；
    3. 80% 温和拉齐 + [-8, +10] dB 限幅，既消除异常低声/炸耳与跨角色音色电平差，又保留耳语略轻、激昂略强的自然动态。
    """
    try:
        with wave.open(str(wav_path), "rb") as wf:
            nchannels = wf.getnchannels()
            sampwidth = wf.getsampwidth()
            framerate = wf.getframerate()
            nframes = wf.getnframes()
            if sampwidth != 2 or nframes <= 0 or framerate <= 0:
                return 0.0
            raw = wf.readframes(nframes)
    except Exception:
        return 0.0

    arr = array.array("h")
    arr.frombytes(raw)
    if sys.byteorder == "big":
        arr.byteswap()
    total_samples = len(arr)
    if total_samples == 0:
        return 0.0

    # 按 20ms 窗口、步长 16 采样计算有效人声帧均方根能量（极快，5 秒音频约 2ms）
    win_samples = max(64, int(framerate * nchannels * 0.02))
    step = 16
    active_sq: list[float] = []
    for start in range(0, total_samples, win_samples):
        chunk = arr[start : start + win_samples : step]
        if not chunk:
            continue
        sq = sum(x * x for x in chunk) / len(chunk)
        if sq >= 180.0 * 180.0:  # > -45 dBFS 视为有效人声帧
            active_sq.append(sq)

    if not active_sq:
        return 0.0

    active_rms = math.sqrt(sum(active_sq) / len(active_sq))
    measured_dbfs = 20.0 * math.log10(max(active_rms, 1.0) / 32768.0)
    delta_db = target_dbfs - measured_dbfs
    applied_db = max(min_gain_db, min(max_gain_db, delta_db * pull_ratio))
    if abs(applied_db) < 1.2:
        return 0.0

    gain = 10.0 ** (applied_db / 20.0)
    # 构造 65536 点查表（含 0.85 以上 tanh 软限幅至 0.96，杜绝削波失真）
    knee = 0.85
    headroom = 0.11  # 0.85 + 0.11 = 0.96 最大峰值
    lut = array.array("h", [0] * 65536)
    for idx in range(65536):
        norm = ((idx - 32768) / 32768.0) * gain
        an = abs(norm)
        if an > knee:
            shaped = knee + headroom * math.tanh((an - knee) / headroom)
            norm = shaped if norm >= 0.0 else -shaped
        val = int(round(norm * 32767.0))
        if val > 32767:
            val = 32767
        elif val < -32768:
            val = -32768
        lut[idx] = val

    out_arr = array.array("h", (lut[x + 32768] for x in arr))
    if sys.byteorder == "big":
        out_arr.byteswap()

    tmp_path = wav_path.with_suffix(".lvl.wav")
    with wave.open(str(tmp_path), "wb") as wf:
        wf.setnchannels(nchannels)
        wf.setsampwidth(2)
        wf.setframerate(framerate)
        wf.writeframes(out_arr.tobytes())
    tmp_path.replace(wav_path)
    return applied_db


def _build_bgm_filter_complex(
    *,
    voice_duration: float,
    plan: AudioMixPlan,
    normalize_loudness: bool,
) -> str:
    tail_hold = max(0.0, float(plan.tail_hold_sec))
    total_dur = voice_duration + tail_hold
    fade_in = min(max(0.0, float(plan.fade_in_sec)), total_dur * 0.25)
    fade_out = min(max(0.0, float(plan.fade_out_sec)), total_dur * 0.3)
    fade_out_start = max(0.0, total_dur - fade_out)
    # 留出 1s 余量，由 duration=first 在人声+尾音精确结束处截断，杜绝截断尾字或静音突兀
    bgm_trim_dur = total_dur + 1.0

    voice_base = "aresample=44100,aformat=channel_layouts=stereo"
    if normalize_loudness:
        # loudnorm 内部会升采样到 192kHz，立即重采回 44.1kHz 避免后续混音做 4 倍无效计算
        voice_base += ",loudnorm=I=-16:TP=-1.5:LRA=11,aresample=44100"
    voice_pad = f"[0:a]{voice_base},apad=pad_dur={tail_hold:.3f}[vpad]"

    bgm_parts = [
        "[1:a]aresample=44100",
        "aformat=channel_layouts=stereo",
        f"atrim=0:{bgm_trim_dur:.3f}",
        "asetpts=N/SR/TB",
        f"volume={plan.bgm_volume_db:.1f}dB",
    ]
    if fade_in > 0.01:
        bgm_parts.append(f"afade=t=in:st=0:d={fade_in:.2f}")
    if fade_out > 0.01:
        bgm_parts.append(f"afade=t=out:st={fade_out_start:.3f}:d={fade_out:.2f}")
    bgm_chain = ",".join(bgm_parts) + "[bgm]"

    if plan.enable_auto_ducking:
        return (
            f"{voice_pad};{bgm_chain};"
            f"[vpad]asplit=2[vmain][vsc];"
            f"[bgm][vsc]sidechaincompress=threshold=0.02:ratio=6:attack=20:release=350[bgmd];"
            f"[vmain][bgmd]amix=inputs=2:duration=first:dropout_transition=0:normalize=0,"
            f"alimiter=limit=0.95[out]"
        )
    return (
        f"{voice_pad};{bgm_chain};"
        f"[vpad][bgm]amix=inputs=2:duration=first:dropout_transition=0:normalize=0,"
        f"alimiter=limit=0.95[out]"
    )


def batch_export_chapters_structured(
    *,
    book_title: str,
    chapters: list[Chapter],
    destination_root: Path,
    nested_chapter_dirs: bool = True,
    include_text_file: bool = False,
) -> tuple[Path, list[Path]]:
    """将已合并完成的章节音频批量导出到目标目录，默认形成「项目 / 章节 / 音频」三级结构。"""
    project_dir = destination_root / sanitize_filename(book_title, max_len=80)
    project_dir.mkdir(parents=True, exist_ok=True)
    exported: list[Path] = []

    for ch in chapters:
        if not ch.export_path:
            continue
        src = Path(ch.export_path)
        if not src.is_file():
            continue

        chapter_folder_name = sanitize_filename(f"{ch.chapter_index:03d}_{ch.title}", max_len=80)
        ext = src.suffix or ".mp3"
        audio_filename = f"{chapter_folder_name}{ext}"

        if nested_chapter_dirs:
            target_dir = project_dir / chapter_folder_name
            target_dir.mkdir(parents=True, exist_ok=True)
        else:
            target_dir = project_dir

        dst = target_dir / audio_filename
        shutil.copy2(src, dst)
        exported.append(dst)

        if include_text_file and (ch.clean_text or ch.raw_text):
            txt_dst = target_dir / f"{chapter_folder_name}.txt"
            txt_dst.write_text(f"{ch.title}\n\n{ch.clean_text or ch.raw_text}", encoding="utf-8")

    return project_dir, exported


def _write_mp3_tags(mp3_path: Path, *, book_title: str, author: str, chapter_title: str, track_no: int) -> None:
    try:
        try:
            tags = ID3(str(mp3_path))
        except Exception:
            tags = ID3()
        tags.add(TIT2(encoding=3, text=chapter_title))
        if book_title:
            tags.add(TALB(encoding=3, text=book_title))
        if author:
            tags.add(TPE1(encoding=3, text=author))
        tags.add(TRCK(encoding=3, text=str(track_no)))
        tags.save(str(mp3_path))
    except Exception as exc:
        logger.warning("写入 MP3 ID3 标签失败（不影响播放）：%s", exc)


class AudioEngine:
    """基于 FFmpeg 的章节人声拼接、BGM 混音与导出引擎。"""

    def __init__(self, ffmpeg_path: str | None) -> None:
        self.ffmpeg_path = ffmpeg_path

    def ensure_ffmpeg(self) -> str:
        if not self.ffmpeg_path:
            raise AudioEngineError("未找到 ffmpeg，请确认 tools/ffmpeg.exe 存在或系统 PATH 已安装 FFmpeg。")
        return self.ffmpeg_path

    async def _batch_convert_to_wav(
        self,
        ffmpeg: str,
        tmp_dir: Path,
        jobs: list[tuple[Path, str, float]],
        *,
        thread_budget: int,
        low_priority: bool = False,
        trim_silence: bool = False,
        fade_ms: int = 12,
    ) -> None:
        """将片段按批合并为少量 FFmpeg 进程，按 thread_budget 并发转码（可选裁剪首尾多余空白与微淡入淡出）。"""
        if not jobs:
            return
        batches = [jobs[i : i + _BATCH_CONVERT_SIZE] for i in range(0, len(jobs), _BATCH_CONVERT_SIZE)]
        max_workers = max(1, min(len(batches), int(thread_budget)))
        per_proc_threads = max(1, int(thread_budget) // max_workers)
        sem = asyncio.Semaphore(max_workers)
        t_str = str(per_proc_threads)
        fade_in_sec = max(0.0, min(0.04, float(fade_ms) / 1000.0))
        fade_out_sec = max(0.0, min(0.05, float(fade_ms + 2) / 1000.0))

        async def _run_batch(batch: list[tuple[Path, str, float]]) -> None:
            args: list[str] = [*_global_thread_args(per_proc_threads)]
            for src, _, _ in batch:
                args.extend(["-i", str(src)])
            for idx, (_, dst_name, est_dur) in enumerate(batch):
                out_args = [
                    "-map",
                    f"{idx}:a",
                    "-vn",
                    "-threads",
                    t_str,
                ]
                if trim_silence:
                    filters: list[str] = []
                    # 温和裁剪首尾超过 -52dB RMS 的纯死寂空白：头部留 60ms，尾部留 110ms 完整保护尾音与自然气息
                    if est_dur <= 0.0 or est_dur >= 0.25:
                        filters.append(
                            "silenceremove=start_periods=1:start_silence=0.06:start_threshold=-52dB:detection=rms,"
                            "areverse,"
                            "silenceremove=start_periods=1:start_silence=0.11:start_threshold=-52dB:detection=rms,"
                            "areverse"
                        )
                    if fade_in_sec > 0.001:
                        filters.append(
                            f"afade=t=in:d={fade_in_sec:.3f},areverse,afade=t=in:d={fade_out_sec:.3f},areverse"
                        )
                    if filters:
                        out_args.extend(["-af", ",".join(filters)])
                out_args.extend(
                    [
                        "-ar",
                        "44100",
                        "-ac",
                        "2",
                        "-c:a",
                        "pcm_s16le",
                        dst_name,
                    ]
                )
                args.extend(out_args)
            async with sem:
                await _run_ffmpeg(ffmpeg, args, cwd=tmp_dir, low_priority=low_priority)

        await asyncio.gather(*(_run_batch(b) for b in batches))

    async def assemble_chapter(
        self,
        *,
        segments: list[Segment],
        clips_by_segment: dict[str, Clip],
        output_path: Path,
        export_settings: AudioExportSettings,
        mix_plan: AudioMixPlan | None = None,
        book_title: str = "",
        author: str = "",
        chapter_title: str = "",
        chapter_index: int = 1,
        thread_budget: int | None = None,
    ) -> tuple[Path, float]:
        """按片段顺序拼接人声、插入静音、可选混入 BGM 并导出最终音频，返回 (输出路径, 时长秒)。"""
        ffmpeg = self.ensure_ffmpeg()
        output_path.parent.mkdir(parents=True, exist_ok=True)
        plan = mix_plan or AudioMixPlan()
        fmt = export_settings.format.lower()
        effective_threads = (
            max(1, int(thread_budget))
            if thread_budget is not None
            else resolve_ffmpeg_threads(export_settings.ffmpeg_max_threads)
        )
        low_priority = bool(export_settings.ffmpeg_low_priority)

        # 1. 收集章节序列（片段 + 静音），纯 Python 完成零进程开销
        ordered_items: list[tuple[Literal["clip", "sil"], Path | int]] = []
        unique_clips: list[Path] = []
        seen_clips: set[Path] = set()

        if export_settings.pause_chapter_head_ms > 0:
            ordered_items.append(("sil", max(50, int(export_settings.pause_chapter_head_ms))))

        active_merged_leader = ""
        for idx, seg in enumerate(segments):
            clip = clips_by_segment.get(seg.id)
            if clip and clip.status == ClipStatus.DONE and clip.file_path:
                src_clip = Path(clip.file_path)
                if src_clip.is_file() and src_clip.stat().st_size > 0:
                    resolved = src_clip.resolve()
                    ordered_items.append(("clip", resolved))
                    if resolved not in seen_clips:
                        seen_clips.add(resolved)
                        unique_clips.append(resolved)
                    active_merged_leader = clip.id
            elif clip and clip.status == ClipStatus.SKIPPED and clip.cache_key.startswith("merged:"):
                # 被合并进前一个连续合成片段的从属句子，不重复输出音频
                pass
            else:
                active_merged_leader = ""

            # 若下一句属于同一连续合并组（其停顿已由 Fish 内部 [break]/[long-break] 演绎），则跳过中间硬静音
            next_is_same_group = False
            if active_merged_leader and idx + 1 < len(segments):
                next_clip = clips_by_segment.get(segments[idx + 1].id)
                if (
                    next_clip is not None
                    and next_clip.status == ClipStatus.SKIPPED
                    and next_clip.cache_key == f"merged:{active_merged_leader}"
                ):
                    next_is_same_group = True

            next_seg = segments[idx + 1] if idx + 1 < len(segments) else None
            eff_pause_ms = _resolve_effective_pause_ms(seg, next_seg, export_settings)
            if eff_pause_ms > 0 and not next_is_same_group:
                ordered_items.append(("sil", max(50, eff_pause_ms)))
            if not next_is_same_group:
                active_merged_leader = ""

        if export_settings.pause_chapter_tail_ms > 0:
            ordered_items.append(("sil", max(50, int(export_settings.pause_chapter_tail_ms))))

        if not ordered_items:
            raise AudioEngineError("本章没有任何可拼接的音频片段。")

        # 2. 纯 Python 快速探测全部去重片段规格，判断是否满足同构快路径
        specs_by_path: dict[Path, _AudioSpec | None] = {p: _probe_audio_spec(p) for p in unique_clips}
        all_specs = [specs_by_path[p] for p in unique_clips]
        trim_silence = bool(export_settings.trim_clip_silence)
        level_loudness = bool(export_settings.level_clip_loudness)
        needs_per_clip_dsp = trim_silence or level_loudness
        is_homogeneous = (not needs_per_clip_dsp) and bool(unique_clips) and all(s is not None for s in all_specs)
        homo_sig: tuple[Literal["mp3", "wav_s16le"], int, int] | None = None
        if is_homogeneous:
            sigs = {(s.codec, s.sample_rate, s.channels) for s in all_specs if s is not None}
            if len(sigs) == 1:
                homo_sig = next(iter(sigs))
            else:
                is_homogeneous = False

        unique_silences = sorted({val for kind, val in ordered_items if kind == "sil" and isinstance(val, int)})

        # 将临时目录置于目标输出同级目录：同盘硬链接零拷贝 + 最终原子替换
        with tempfile.TemporaryDirectory(prefix=".nv_mix_", dir=output_path.parent) as tmp_str:
            tmp_dir = Path(tmp_str)
            clip_entries: dict[Path, str] = {}
            clip_durations: dict[Path, float] = {}
            silence_entries: dict[int, str] = {}

            if is_homogeneous and homo_sig is not None:
                codec, sr, ch = homo_sig
                ext = ".mp3" if codec == "mp3" else ".wav"
                for idx, src in enumerate(unique_clips, start=1):
                    clip_entries[src] = _stage_file_for_concat(src, tmp_dir, f"c_{idx:05d}{ext}")
                    spec = specs_by_path[src]
                    assert spec is not None
                    clip_durations[src] = spec.duration_sec

                if codec == "wav_s16le":
                    for ms in unique_silences:
                        sil_name = f"sil_{ms}.wav"
                        write_silence_wav(tmp_dir / sil_name, ms, sample_rate=sr, channels=ch)
                        silence_entries[ms] = sil_name
                else:
                    # 匹配片段码率（通常全部为 Fish Audio 192kbps）
                    bitrates = [s.bitrate_kbps for s in all_specs if s is not None and s.bitrate_kbps > 0]
                    sil_br = bitrates[0] if bitrates else export_settings.mp3_bitrate_kbps
                    silence_entries = await _generate_silence_mp3s(
                        ffmpeg,
                        tmp_dir,
                        unique_silences,
                        sample_rate=sr,
                        channels=ch,
                        bitrate_kbps=sil_br,
                        threads=effective_threads,
                        low_priority=low_priority,
                    )
            else:
                # 异构/Opus/启用首尾静音裁剪路径：并发分批转为统一 44.1kHz stereo WAV（可选裁剪首尾多余空白+微淡入淡出）
                convert_jobs: list[tuple[Path, str, float]] = []
                converted_wavs: list[tuple[Path, Path]] = []
                for idx, src in enumerate(unique_clips, start=1):
                    spec = specs_by_path[src]
                    est_dur = spec.duration_sec if spec is not None else 0.0
                    if (
                        not needs_per_clip_dsp
                        and spec is not None
                        and spec.codec == "wav_s16le"
                        and spec.sample_rate == 44100
                        and spec.channels == 2
                    ):
                        clip_entries[src] = _stage_file_for_concat(src, tmp_dir, f"c_{idx:05d}.wav")
                        clip_durations[src] = spec.duration_sec
                    else:
                        dst_name = f"seg_{idx:05d}.wav"
                        convert_jobs.append((src, dst_name, est_dur))
                        clip_entries[src] = dst_name
                        converted_wavs.append((src, tmp_dir / dst_name))

                await self._batch_convert_to_wav(
                    ffmpeg,
                    tmp_dir,
                    convert_jobs,
                    thread_budget=effective_threads,
                    low_priority=low_priority,
                    trim_silence=trim_silence,
                    fade_ms=export_settings.smooth_fade_ms,
                )
                if level_loudness and converted_wavs:
                    def _level_all() -> None:
                        for _, wav_path in converted_wavs:
                            _measure_and_level_wav_in_place(wav_path)

                    await asyncio.to_thread(_level_all)
                for src, wav_path in converted_wavs:
                    clip_durations[src] = probe_duration_fast(wav_path)

                for ms in unique_silences:
                    sil_name = f"sil_{ms}.wav"
                    write_silence_wav(tmp_dir / sil_name, ms, sample_rate=44100, channels=2)
                    silence_entries[ms] = sil_name

            # 3. 写入 concat.txt 并纯 Python 汇总人声总时长
            concat_lines: list[str] = []
            voice_duration = 0.0
            for kind, val in ordered_items:
                if kind == "clip":
                    assert isinstance(val, Path)
                    concat_lines.append(_format_concat_line(clip_entries[val]))
                    voice_duration += clip_durations.get(val, 0.0)
                else:
                    assert isinstance(val, int)
                    concat_lines.append(_format_concat_line(silence_entries[val]))
                    voice_duration += val / 1000.0

            (tmp_dir / "concat.txt").write_text("\n".join(concat_lines) + "\n", encoding="utf-8")

            use_bgm = (
                plan.bgm_mode == BgmMode.FIXED
                and plan.fixed_bgm_path is not None
                and plan.fixed_bgm_path.is_file()
                and voice_duration > 0.5
            )

            # 4. 判断是否命中 Tier 1 零重编码流拷贝快路径
            can_stream_copy = False
            if is_homogeneous and homo_sig is not None and not export_settings.normalize_loudness and not use_bgm:
                codec, sr, ch = homo_sig
                if codec == "mp3" and fmt == "mp3":
                    target_br = export_settings.mp3_bitrate_kbps
                    bitrates = [s.bitrate_kbps for s in all_specs if s is not None]
                    # 所有 MP3 片段码率均接近目标导出码率时直接无损流拷贝
                    if bitrates and all(abs(br - target_br) <= 16 for br in bitrates):
                        can_stream_copy = True
                elif codec == "wav_s16le" and fmt == "wav" and sr == 44100 and ch == 2:
                    can_stream_copy = True

            tmp_out_name = f"final.{fmt}"
            tmp_out = tmp_dir / tmp_out_name

            # 5. 单轮 FFmpeg 直接产出最终目标音频（无整章 WAV 中间文件）
            if can_stream_copy:
                logger.debug("AudioEngine 命中零重编码流拷贝快路径（%d 个片段）", len(unique_clips))
                await _run_ffmpeg(
                    ffmpeg,
                    [
                        *_global_thread_args(effective_threads),
                        "-f",
                        "concat",
                        "-safe",
                        "0",
                        "-i",
                        "concat.txt",
                        "-map_metadata",
                        "-1",
                        "-threads",
                        str(effective_threads),
                        "-c:a",
                        "copy",
                        tmp_out_name,
                    ],
                    cwd=tmp_dir,
                    low_priority=low_priority,
                )
            elif use_bgm:
                assert plan.fixed_bgm_path is not None
                filter_complex = _build_bgm_filter_complex(
                    voice_duration=voice_duration,
                    plan=plan,
                    normalize_loudness=export_settings.normalize_loudness,
                )
                await _run_ffmpeg(
                    ffmpeg,
                    [
                        *_global_thread_args(effective_threads),
                        "-f",
                        "concat",
                        "-safe",
                        "0",
                        "-i",
                        "concat.txt",
                        "-stream_loop",
                        "-1",
                        "-i",
                        str(plan.fixed_bgm_path.resolve()),
                        "-filter_complex",
                        filter_complex,
                        "-map",
                        "[out]",
                        *_codec_output_args(export_settings, threads=effective_threads),
                        tmp_out_name,
                    ],
                    cwd=tmp_dir,
                    low_priority=low_priority,
                )
            else:
                args = [*_global_thread_args(effective_threads), "-f", "concat", "-safe", "0", "-i", "concat.txt"]
                if export_settings.normalize_loudness:
                    args.extend(
                        [
                            "-af",
                            "aresample=44100,aformat=channel_layouts=stereo,loudnorm=I=-16:TP=-1.5:LRA=11,aresample=44100",
                        ]
                    )
                args.extend([*_codec_output_args(export_settings, threads=effective_threads), tmp_out_name])
                await _run_ffmpeg(ffmpeg, args, cwd=tmp_dir, low_priority=low_priority)

            # 6. 原子移动到最终路径（同目录 O(1) 重命名）
            try:
                os.replace(tmp_out, output_path)
            except PermissionError as exc:
                raise AudioEngineError(
                    f"目标音频文件被占用无法写入：{output_path.name}（请先暂停播放器后再导出）"
                ) from exc
            except OSError:
                try:
                    shutil.copyfile(tmp_out, output_path)
                except PermissionError as exc:
                    raise AudioEngineError(
                        f"目标音频文件被占用无法写入：{output_path.name}（请先暂停播放器后再导出）"
                    ) from exc

        if fmt == "mp3":
            _write_mp3_tags(
                output_path,
                book_title=book_title,
                author=author,
                chapter_title=chapter_title,
                track_no=chapter_index,
            )

        final_duration = probe_duration_fast(output_path) or voice_duration
        return output_path, final_duration
