"""FFmpeg 音频拼接、静音插入、整章 BGM 混音（含 M2 自动闪避接口预留）与 MP3 导出。"""

from __future__ import annotations

import asyncio
import logging
import re
import tempfile
import wave
from dataclasses import dataclass, field
from pathlib import Path

from mutagen.id3 import ID3, TALB, TIT2, TPE1, TRCK
from mutagen.mp3 import MP3

from novelvoice.core.models import AudioExportSettings, BgmMode, Clip, ClipStatus, Segment

logger = logging.getLogger(__name__)

_INVALID_WIN_FILENAME_RE = re.compile(r'[\\/:*?"<>|\r\n\t]+')


class AudioEngineError(Exception):
    """音频处理或 FFmpeg 执行失败异常。"""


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


def probe_duration_fast(file_path: Path) -> float:
    """使用 mutagen / wave 快速读取 MP3/WAV 时长，避免频繁启动 ffprobe 进程。"""
    suffix = file_path.suffix.lower()
    try:
        if suffix == ".wav":
            with wave.open(str(file_path), "rb") as wf:
                return wf.getnframes() / float(wf.getframerate() or 44100)
        if suffix == ".mp3":
            audio = MP3(str(file_path))
            return float(audio.info.length)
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


async def _run_ffmpeg(ffmpeg_bin: str, args: list[str]) -> None:
    cmd = [ffmpeg_bin, "-y", "-hide_banner", "-loglevel", "error", *args]
    proc = await asyncio.create_subprocess_exec(
        *cmd,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
    )
    _, stderr = await proc.communicate()
    if proc.returncode != 0:
        err_text = stderr.decode("utf-8", errors="replace").strip()
        raise AudioEngineError(f"FFmpeg 执行失败（退出码 {proc.returncode}）：{err_text}")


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
    ) -> tuple[Path, float]:
        """按片段顺序拼接人声、插入静音、可选混入 BGM 并导出最终音频，返回 (输出路径, 时长秒)。"""
        ffmpeg = self.ensure_ffmpeg()
        output_path.parent.mkdir(parents=True, exist_ok=True)
        plan = mix_plan or AudioMixPlan()

        with tempfile.TemporaryDirectory(prefix="nv_mix_") as tmp_str:
            tmp_dir = Path(tmp_str)
            concat_files: list[Path] = []
            silence_cache: dict[int, Path] = {}

            def get_silence(ms: int) -> Path:
                clamped = max(50, int(ms))
                if clamped not in silence_cache:
                    sp = tmp_dir / f"sil_{clamped}.wav"
                    write_silence_wav(sp, clamped)
                    silence_cache[clamped] = sp
                return silence_cache[clamped]

            # 1. 章首静音
            if export_settings.pause_chapter_head_ms > 0:
                concat_files.append(get_silence(export_settings.pause_chapter_head_ms))

            # 2. 将每个已完成 clip 统一转为 44.1kHz stereo WAV 以确保 concat 零爆音、零格式冲突
            converted_idx = 0
            for seg in segments:
                clip = clips_by_segment.get(seg.id)
                if clip and clip.status == ClipStatus.DONE and clip.file_path and Path(clip.file_path).is_file():
                    converted_idx += 1
                    norm_wav = tmp_dir / f"seg_{converted_idx:05d}.wav"
                    await _run_ffmpeg(
                        ffmpeg,
                        [
                            "-i",
                            clip.file_path,
                            "-ar",
                            "44100",
                            "-ac",
                            "2",
                            "-c:a",
                            "pcm_s16le",
                            str(norm_wav),
                        ],
                    )
                    concat_files.append(norm_wav)
                # 插入段后停顿（含场景切换长静音与纯标点静音）
                if seg.pause_after_ms > 0:
                    concat_files.append(get_silence(seg.pause_after_ms))

            # 3. 章尾静音
            if export_settings.pause_chapter_tail_ms > 0:
                concat_files.append(get_silence(export_settings.pause_chapter_tail_ms))

            if not concat_files:
                raise AudioEngineError("本章没有任何可拼接的音频片段。")

            list_file = tmp_dir / "concat.txt"
            list_lines = []
            for p in concat_files:
                escaped = str(p.resolve()).replace("'", "'\\''")
                list_lines.append(f"file '{escaped}'")
            list_file.write_text("\n".join(list_lines), encoding="utf-8")

            voice_wav = tmp_dir / "voice_track.wav"
            await _run_ffmpeg(
                ffmpeg,
                ["-f", "concat", "-safe", "0", "-i", str(list_file), "-c:a", "pcm_s16le", str(voice_wav)],
            )

            # 可选人声响度归一（EBU R128）
            if export_settings.normalize_loudness:
                norm_voice_wav = tmp_dir / "voice_norm.wav"
                await _run_ffmpeg(
                    ffmpeg,
                    [
                        "-i",
                        str(voice_wav),
                        "-af",
                        "loudnorm=I=-16:TP=-1.5:LRA=11",
                        "-ar",
                        "44100",
                        "-ac",
                        "2",
                        "-c:a",
                        "pcm_s16le",
                        str(norm_voice_wav),
                    ],
                )
                voice_wav = norm_voice_wav

            voice_duration = probe_duration_fast(voice_wav)
            final_wav = voice_wav

            # 4. 整章固定 BGM 混音（M1 核心；同时支持 M2 侧链自动闪避开关）
            if (
                plan.bgm_mode == BgmMode.FIXED
                and plan.fixed_bgm_path is not None
                and plan.fixed_bgm_path.is_file()
                and voice_duration > 0.5
            ):
                mixed_wav = tmp_dir / "mixed_track.wav"
                total_dur = voice_duration + max(0.0, plan.tail_hold_sec)
                fade_in = min(plan.fade_in_sec, total_dur * 0.25)
                fade_out = min(plan.fade_out_sec, total_dur * 0.3)
                fade_out_start = max(0.0, total_dur - fade_out)

                bgm_chain = (
                    f"[1:a]aresample=44100,aformat=channel_layouts=stereo,"
                    f"atrim=0:{total_dur:.3f},asetpts=N/SR/TB,"
                    f"volume={plan.bgm_volume_db:.1f}dB,"
                    f"afade=t=in:st=0:d={fade_in:.2f},"
                    f"afade=t=out:st={fade_out_start:.3f}:d={fade_out:.2f}[bgm]"
                )
                voice_pad = f"[0:a]apad=whole_dur={total_dur:.3f}[vpad]"

                if plan.enable_auto_ducking:
                    # M2 预留：使用人声作侧链动态压低 BGM
                    filter_complex = (
                        f"{voice_pad};{bgm_chain};"
                        f"[vpad]asplit=2[vmain][vsc];"
                        f"[bgm][vsc]sidechaincompress=threshold=0.02:ratio=6:attack=20:release=350[bgmd];"
                        f"[vmain][bgmd]amix=inputs=2:duration=first:dropout_transition=0:normalize=0,"
                        f"alimiter=limit=0.95[out]"
                    )
                else:
                    filter_complex = (
                        f"{voice_pad};{bgm_chain};"
                        f"[vpad][bgm]amix=inputs=2:duration=first:dropout_transition=0:normalize=0,"
                        f"alimiter=limit=0.95[out]"
                    )

                await _run_ffmpeg(
                    ffmpeg,
                    [
                        "-i",
                        str(voice_wav),
                        "-stream_loop",
                        "-1",
                        "-i",
                        str(plan.fixed_bgm_path),
                        "-filter_complex",
                        filter_complex,
                        "-map",
                        "[out]",
                        "-ar",
                        "44100",
                        "-ac",
                        "2",
                        "-c:a",
                        "pcm_s16le",
                        str(mixed_wav),
                    ],
                )
                final_wav = mixed_wav

            # 5. 编码导出最终格式
            fmt = export_settings.format.lower()
            tmp_out = tmp_dir / f"final.{fmt}"
            if fmt == "mp3":
                await _run_ffmpeg(
                    ffmpeg,
                    [
                        "-i",
                        str(final_wav),
                        "-c:a",
                        "libmp3lame",
                        "-b:a",
                        f"{export_settings.mp3_bitrate_kbps}k",
                        str(tmp_out),
                    ],
                )
            elif fmt == "opus":
                await _run_ffmpeg(
                    ffmpeg,
                    ["-i", str(final_wav), "-c:a", "libopus", "-b:a", "96k", str(tmp_out)],
                )
            else:
                await _run_ffmpeg(ffmpeg, ["-i", str(final_wav), "-c:a", "pcm_s16le", str(tmp_out)])

            output_path.write_bytes(tmp_out.read_bytes())

        if export_settings.format.lower() == "mp3":
            _write_mp3_tags(
                output_path,
                book_title=book_title,
                author=author,
                chapter_title=chapter_title,
                track_no=chapter_index,
            )

        final_duration = probe_duration_fast(output_path) or voice_duration
        return output_path, final_duration
