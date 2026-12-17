"""全自动 / 审校双模式章节流水线编排器（三阶段流式并发 + 实时进度快照）。

流水线并发架构：
1. 角色圣经准备（按需）：首轮批量抽取出场角色，为并发批注提供统一角色表。
2. 阶段 1 · 多章节多块并发批注：单章/多章共享 LLM 并发池，每块附带充分上文/下文/前章语境，
   任一章节所有块批注完成并去重落库后立即进入下一阶段，无需等待其他章节批注完成。
3. 阶段 2 · 已批注章节并发语音生成：所有已完整批注完成的章节并行提交 Fish Audio 语音生成，
   所有单句请求共享同一全局 AdaptiveRateLimiter，严格遵守允许最大并发与 429 退避策略。
4. 阶段 3 · 多核多线程音频合并导出：任一章节语音全部就绪后立即进入 FFmpeg 多核并发池合并混音，
   与后续章节的批注和语音生成同步并行，默认占用 CPU 逻辑线程数的 3/4。
"""

from __future__ import annotations

import asyncio
import logging
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable

from novelvoice.app.control import TaskControlGate
from novelvoice.app.rate_limiter import AdaptiveRateLimiter
from novelvoice.app.scheduler import SynthesisScheduler, SynthesisSummary
from novelvoice.core.annotator import NovelAnnotator
from novelvoice.core.audio_engine import AudioEngine, AudioMixPlan, resolve_ffmpeg_threads, sanitize_filename
from novelvoice.core.fish_client import FishAudioClient
from novelvoice.core.llm_client import LlmClient, LlmError
from novelvoice.core.models import (
    AppConfig,
    BgmMode,
    BgmTrack,
    Book,
    Chapter,
    ChapterStatus,
    Segment,
    WorkflowMode,
)
from novelvoice.core.segmenter import segment_chapter
from novelvoice.infra.config import ResourceCatalog
from novelvoice.storage.cache import ClipCache
from novelvoice.storage.repository import ProjectRepository

logger = logging.getLogger(__name__)


@dataclass
class ChapterRunOutcome:
    chapter_id: str
    status: ChapterStatus
    export_path: str = ""
    message: str = ""
    synthesis: SynthesisSummary | None = None


@dataclass(frozen=True)
class ChapterStageProgress:
    """单个章节在流水线中的实时阶段与进度。"""

    chapter_id: str
    chapter_index: int
    title: str
    stage: str  # queued | annotating | annotated | waiting_synth | synthesizing | waiting_export | exporting | done | pausing | paused | cancelling | cancelled | failed
    stage_label: str
    progress_done: int = 0
    progress_total: int = 0
    detail: str = ""
    control_state: str = "running"  # running | pausing | paused | cancelling | cancelled
    inflight_count: int = 0


@dataclass(frozen=True)
class PipelineProgressSnapshot:
    """整条多章节流水线的实时总览快照，供队列页与侧边栏直接渲染。"""

    total_chapters: int
    workflow_mode: str
    role_extract_status: str  # skipped | running | done | failed
    role_extract_detail: str
    annotate_total_chapters: int
    annotate_done_chapters: int
    annotate_active_chapters: int
    annotate_total_chunks: int
    annotate_done_chunks: int
    annotate_active_chunks: int
    annotate_max_concurrency: int
    synth_total_chapters: int
    synth_done_chapters: int
    synth_active_chapters: int
    synth_total_clips: int
    synth_done_clips: int
    synth_active_clips: int
    synth_max_concurrency: int
    export_total_chapters: int
    export_done_chapters: int
    export_active_chapters: int
    export_max_workers: int
    export_total_threads: int
    done_chapters: int
    failed_chapters: int
    paused_chapters: int
    review_waiting_chapters: int
    overall_percent: int
    summary_text: str
    chapters: list[ChapterStageProgress] = field(default_factory=list)
    queue_state: str = "running"  # idle | running | pausing | paused | cancelling | cancelled | done
    inflight_requests: int = 0
    cancelled_chapters: int = 0


_STAGE_LABELS: dict[str, str] = {
    "queued": "排队中",
    "annotating": "并发批注中",
    "annotated": "待人工审校",
    "waiting_synth": "等待语音生成",
    "synthesizing": "语音生成中",
    "waiting_export": "等待合并音频",
    "exporting": "多核合并中",
    "done": "已完成",
    "pausing": "等待暂停",
    "paused": "已暂停",
    "cancelling": "等待中止",
    "cancelled": "已中止",
    "failed": "执行失败",
}

_TERMINAL_STAGES = frozenset({"done", "annotated", "failed", "cancelled"})


class _PipelineTracker:
    """汇总各阶段实时进度并计算平滑整体百分比。"""

    def __init__(
        self,
        *,
        chapters: list[Chapter],
        workflow_mode: WorkflowMode,
        needs_annot_ids: set[str],
        will_synth_ids: set[str],
        chunk_counts: dict[str, int],
        llm_concurrency: int,
        fish_concurrency: int,
        export_workers: int,
        export_threads: int,
        on_snapshot: Callable[[PipelineProgressSnapshot], None] | None,
        control_gate: TaskControlGate | None = None,
    ) -> None:
        self._chapters = list(chapters)
        self._workflow_mode = workflow_mode.value
        self._needs_annot = set(needs_annot_ids)
        self._will_synth = set(will_synth_ids)
        self._on_snapshot = on_snapshot
        self._control_gate = control_gate

        self.role_extract_status = "skipped"
        self.role_extract_detail = "已有角色表，直接开始"

        self.llm_concurrency = max(1, llm_concurrency)
        self.fish_concurrency = max(1, fish_concurrency)
        self.export_workers = max(1, export_workers)
        self.export_threads = max(1, export_threads)

        self._chunk_total: dict[str, int] = dict(chunk_counts)
        self._chunk_done: dict[str, int] = {cid: 0 for cid in needs_annot_ids}
        self._active_chunks = 0

        self._clip_total: dict[str, int] = {}
        self._clip_done: dict[str, int] = {}
        self._active_clips = 0

        self._annot_done_ids: set[str] = set()
        self._synth_done_ids: set[str] = set()
        self._export_done_ids: set[str] = set()

        self._chapter_stage: dict[str, str] = {}
        self._chapter_prog: dict[str, tuple[int, int]] = {}
        self._chapter_detail: dict[str, str] = {}
        for ch in chapters:
            self._chapter_stage[ch.id] = "queued"
            if ch.id in needs_annot_ids:
                c_tot = chunk_counts.get(ch.id, 1)
                self._chapter_prog[ch.id] = (0, c_tot)
                self._chapter_detail[ch.id] = f"待批注（共 {c_tot} 块）"
            elif ch.id in will_synth_ids:
                self._chapter_prog[ch.id] = (0, 1)
                self._chapter_detail[ch.id] = "已标注，等待语音生成"
            else:
                self._chapter_prog[ch.id] = (1, 1)
                self._chapter_detail[ch.id] = "等待人工审校"

    def set_role_extract(self, status: str, detail: str) -> None:
        self.role_extract_status = status
        self.role_extract_detail = detail
        self.emit()

    def set_chapter_stage(
        self,
        chapter_id: str,
        stage: str,
        *,
        done: int | None = None,
        total: int | None = None,
        detail: str | None = None,
    ) -> None:
        self._chapter_stage[chapter_id] = stage
        if done is not None and total is not None:
            self._chapter_prog[chapter_id] = (done, total)
        if detail is not None:
            self._chapter_detail[chapter_id] = detail
        if stage == "annotated":
            self._annot_done_ids.add(chapter_id)
        elif stage == "done":
            self._export_done_ids.add(chapter_id)
        self.emit()

    def set_chapter_chunks(self, chapter_id: str, total_chunks: int) -> None:
        self._chunk_total[chapter_id] = max(0, total_chunks)
        self._chunk_done.setdefault(chapter_id, 0)

    def on_chunk_state(self, chapter_id: str, done_count: int | None, total_count: int, active_delta: int = 0) -> None:
        self._active_chunks = max(0, self._active_chunks + active_delta)
        self._chunk_total[chapter_id] = max(self._chunk_total.get(chapter_id, 0), total_count)
        if done_count is not None:
            self._chunk_done[chapter_id] = max(self._chunk_done.get(chapter_id, 0), done_count)
            self._chapter_prog[chapter_id] = (self._chunk_done[chapter_id], max(1, total_count))
            self._chapter_detail[chapter_id] = f"批注 {self._chunk_done[chapter_id]}/{total_count} 块"
        self.emit()

    def mark_annotated(self, chapter_id: str, seg_count: int, new_roles: int, stop_for_review: bool) -> None:
        self._annot_done_ids.add(chapter_id)
        tot = self._chunk_total.get(chapter_id, 1)
        self._chunk_done[chapter_id] = tot
        if stop_for_review:
            self._chapter_stage[chapter_id] = "annotated"
            self._chapter_prog[chapter_id] = (tot, max(1, tot))
            self._chapter_detail[chapter_id] = f"批注完成（{seg_count} 句，新角色 {new_roles}），待审校"
        else:
            self._chapter_stage[chapter_id] = "waiting_synth"
            self._chapter_prog[chapter_id] = (0, max(1, seg_count))
            self._chapter_detail[chapter_id] = f"批注完成（{seg_count} 句），进入语音生成"
        self.emit()

    def on_clip_progress(self, chapter_id: str, done: int, total: int, desc: str) -> tuple[int, int]:
        self._clip_total[chapter_id] = max(1, total)
        self._clip_done[chapter_id] = max(0, min(done, max(1, total)))
        self._chapter_stage[chapter_id] = "synthesizing"
        self._chapter_prog[chapter_id] = (self._clip_done[chapter_id], self._clip_total[chapter_id])
        self._chapter_detail[chapter_id] = f"语音 {self._clip_done[chapter_id]}/{self._clip_total[chapter_id]} 句 · {desc}"
        self.emit()
        return sum(self._clip_done.values()), sum(self._clip_total.values())

    def on_clip_active_delta(self, delta: int) -> None:
        self._active_clips = max(0, self._active_clips + delta)
        self.emit()

    def mark_synthesized(self, chapter_id: str, summary: SynthesisSummary) -> None:
        self._synth_done_ids.add(chapter_id)
        tot = max(1, summary.total_clips)
        self._clip_total[chapter_id] = tot
        self._clip_done[chapter_id] = tot
        self._chapter_stage[chapter_id] = "waiting_export"
        self._chapter_prog[chapter_id] = (tot, tot)
        cache_hint = f"（缓存命中 {summary.cached_hits}）" if summary.cached_hits else ""
        self._chapter_detail[chapter_id] = f"语音已就绪{cache_hint}，等待多核合并"
        self.emit()

    def _chapter_fraction(self, cid: str) -> float:
        stage = self._chapter_stage.get(cid, "queued")
        if stage in ("done", "failed", "cancelled"):
            return 1.0
        if stage == "annotated":
            return 1.0 if cid not in self._will_synth else 0.30
        if stage in ("paused", "pausing", "cancelling"):
            # 停在合成阶段时保留已合成比例
            c_tot = self._clip_total.get(cid, 0)
            c_done = self._clip_done.get(cid, 0)
            base = 0.30 if cid in self._needs_annot else 0.0
            span = 0.55 if cid in self._needs_annot else 0.75
            return base + (span * (c_done / c_tot) if c_tot > 0 else 0.0)

        needs_a = cid in self._needs_annot
        will_s = cid in self._will_synth

        if needs_a and not will_s:
            # 审校模式只做批注
            tot = max(1, self._chunk_total.get(cid, 1))
            done = self._chunk_done.get(cid, 0)
            return min(0.95, done / tot) if stage == "annotating" else 0.0

        w_annot = 0.30 if needs_a else 0.0
        w_synth = 0.55 if needs_a else 0.78
        w_export = 1.0 - w_annot - w_synth

        if stage == "queued":
            return 0.0
        if stage == "annotating":
            tot = max(1, self._chunk_total.get(cid, 1))
            done = self._chunk_done.get(cid, 0)
            return w_annot * min(1.0, done / tot)
        if stage == "waiting_synth":
            return w_annot
        if stage == "synthesizing":
            tot = max(1, self._clip_total.get(cid, 1))
            done = self._clip_done.get(cid, 0)
            return w_annot + w_synth * min(1.0, done / tot)
        if stage == "waiting_export":
            return w_annot + w_synth
        if stage == "exporting":
            return w_annot + w_synth + w_export * 0.5
        return 0.0

    def snapshot(self) -> PipelineProgressSnapshot:
        rows: list[ChapterStageProgress] = []
        annot_active = 0
        synth_active = 0
        export_active = 0
        done_n = 0
        failed_n = 0
        paused_n = 0
        cancelled_n = 0
        review_n = 0
        non_terminal_cids: list[str] = []

        gate = self._control_gate

        for ch in self._chapters:
            raw_st = self._chapter_stage.get(ch.id, "queued")
            p_done, p_tot = self._chapter_prog.get(ch.id, (0, 1))
            detail = self._chapter_detail.get(ch.id, "")
            c_state = "running"
            c_inflight = 0

            if raw_st in _TERMINAL_STAGES:
                eff_st = raw_st
                c_state = "cancelled" if raw_st == "cancelled" else "running"
            elif raw_st == "paused":
                eff_st = "paused"
                c_state = "paused"
            else:
                non_terminal_cids.append(ch.id)
                if gate is not None:
                    c_state = gate.chapter_state(ch.id)
                    c_inflight = gate.chapter_inflight(ch.id)
                if c_state == "cancelling":
                    eff_st = "cancelling"
                    detail = f"等待 {c_inflight} 项请求结束后中止 · {detail}" if c_inflight else f"正在中止 · {detail}"
                elif c_state == "cancelled":
                    eff_st = "cancelled"
                elif c_state == "pausing":
                    eff_st = "pausing"
                    detail = f"等待 {c_inflight} 项请求结束后暂停 · {detail}" if c_inflight else f"等待暂停 · {detail}"
                elif c_state == "paused":
                    eff_st = "paused"
                    detail = f"已暂停 · {detail}" if detail and not detail.startswith("已暂停") else (detail or "已暂停")
                else:
                    eff_st = raw_st

            if eff_st == "annotating":
                annot_active += 1
            elif eff_st == "synthesizing":
                synth_active += 1
            elif eff_st == "exporting":
                export_active += 1
            elif eff_st == "done":
                done_n += 1
            elif eff_st == "failed":
                failed_n += 1
            elif eff_st in ("paused", "pausing"):
                paused_n += 1
            elif eff_st in ("cancelled", "cancelling"):
                cancelled_n += 1
            elif eff_st == "annotated":
                review_n += 1

            rows.append(
                ChapterStageProgress(
                    chapter_id=ch.id,
                    chapter_index=ch.chapter_index,
                    title=ch.title,
                    stage=eff_st,
                    stage_label=_STAGE_LABELS.get(eff_st, eff_st),
                    progress_done=p_done,
                    progress_total=max(1, p_tot),
                    detail=detail,
                    control_state=c_state,
                    inflight_count=c_inflight,
                )
            )

        total_ch = len(self._chapters)
        if total_ch > 0:
            avg_frac = sum(self._chapter_fraction(ch.id) for ch in self._chapters) / total_ch
            overall_pct = max(0, min(100, int(round(avg_frac * 100))))
        else:
            overall_pct = 100

        inflight_all = gate.global_inflight if gate is not None else 0
        if not non_terminal_cids:
            if gate is not None and gate.is_global_cancelled():
                q_state = "cancelled"
            elif cancelled_n > 0 and done_n == 0 and review_n == 0:
                q_state = "cancelled"
            else:
                q_state = "done"
        elif gate is not None:
            g_st = gate.global_state()
            if g_st != "running":
                q_state = g_st
            else:
                # 若剩余未结束章节全部被单章暂停/等待暂停，则整体队列也体现为 pausing/paused
                ch_states = [gate.chapter_state(cid) for cid in non_terminal_cids]
                if ch_states and all(s in ("paused", "pausing") for s in ch_states):
                    q_state = "pausing" if any(s == "pausing" for s in ch_states) else "paused"
                else:
                    q_state = "running"
        else:
            q_state = "running"

        parts: list[str] = []
        if q_state == "cancelling":
            parts.append(f"正在中止队列，等待 {inflight_all} 项进行中请求收尾...")
        elif q_state == "pausing":
            parts.append(f"正在暂停队列，等待 {inflight_all} 项进行中请求结束后暂停...")
        elif q_state == "paused":
            parts.append("队列已暂停（点击「继续队列」可从当前断点续传）")
        elif q_state == "cancelled":
            parts.append(f"队列已中止（完成 {done_n} / 已中止 {cancelled_n} / 失败 {failed_n}）")
        else:
            if self.role_extract_status == "running":
                parts.append("正在抽取角色圣经")
            if annot_active > 0:
                parts.append(f"批注中 {annot_active} 章（并发请求 {self._active_chunks}/{self.llm_concurrency}）")
            if synth_active > 0:
                parts.append(f"语音生成中 {synth_active} 章（并发请求 {self._active_clips}/{self.fish_concurrency}）")
            if export_active > 0:
                parts.append(f"多核合并中 {export_active} 章（并发槽 {export_active}/{self.export_workers}）")
            if not parts:
                if done_n + review_n + failed_n + paused_n + cancelled_n >= total_ch and total_ch > 0:
                    parts.append(f"全部处理结束（完成 {done_n} / 待审校 {review_n} / 中止 {cancelled_n} / 失败 {failed_n}）")
                else:
                    parts.append(f"准备处理 {total_ch} 个章节...")

        return PipelineProgressSnapshot(
            total_chapters=total_ch,
            workflow_mode=self._workflow_mode,
            role_extract_status=self.role_extract_status,
            role_extract_detail=self.role_extract_detail,
            annotate_total_chapters=len(self._needs_annot),
            annotate_done_chapters=len(self._annot_done_ids & self._needs_annot),
            annotate_active_chapters=annot_active,
            annotate_total_chunks=sum(self._chunk_total.get(cid, 0) for cid in self._needs_annot),
            annotate_done_chunks=sum(self._chunk_done.get(cid, 0) for cid in self._needs_annot),
            annotate_active_chunks=self._active_chunks,
            annotate_max_concurrency=self.llm_concurrency,
            synth_total_chapters=len(self._will_synth),
            synth_done_chapters=len(self._synth_done_ids & self._will_synth),
            synth_active_chapters=synth_active,
            synth_total_clips=sum(self._clip_total.values()),
            synth_done_clips=sum(self._clip_done.values()),
            synth_active_clips=self._active_clips,
            synth_max_concurrency=self.fish_concurrency,
            export_total_chapters=len(self._will_synth),
            export_done_chapters=len(self._export_done_ids & self._will_synth),
            export_active_chapters=export_active,
            export_max_workers=self.export_workers,
            export_total_threads=self.export_threads,
            done_chapters=done_n,
            failed_chapters=failed_n,
            paused_chapters=paused_n,
            review_waiting_chapters=review_n,
            overall_percent=overall_pct,
            summary_text=" · ".join(parts),
            chapters=rows,
            queue_state=q_state,
            inflight_requests=inflight_all,
            cancelled_chapters=cancelled_n,
        )

    def emit(self) -> None:
        if self._on_snapshot is not None:
            self._on_snapshot(self.snapshot())


class PipelineOrchestrator:
    """统一编排：角色抽取 -> 多章多块并发批注 -> 审校门禁 -> 并发受限 Fish 语音生成 -> 多核 BGM 混音导出。"""

    def __init__(
        self,
        *,
        repo: ProjectRepository,
        clip_cache: ClipCache,
        catalog: ResourceCatalog,
        config: AppConfig,
        llm_client: LlmClient | None,
        fish_client: FishAudioClient | None,
        audio_engine: AudioEngine,
        bgm_tracks: list[BgmTrack] | None = None,
    ) -> None:
        self.repo = repo
        self.clip_cache = clip_cache
        self.catalog = catalog
        self.config = config
        self.llm_client = llm_client
        self.fish_client = fish_client
        self.audio_engine = audio_engine
        self.bgm_tracks = {t.id: t for t in (bgm_tracks or [])}
        self.annotator = NovelAnnotator(catalog, config.annotation)
        self.scheduler = (
            SynthesisScheduler(repo, clip_cache, catalog, config, fish_client) if fish_client is not None else None
        )
        self.control_gate = TaskControlGate()
        self._char_sync_lock = asyncio.Lock()

    def pause_all(self) -> None:
        self.control_gate.pause_all()

    def resume_all(self) -> None:
        self.control_gate.resume_all()
        if self.scheduler is not None:
            self.scheduler.resume()

    def cancel_all(self) -> None:
        self.control_gate.cancel_all()

    def pause_chapter(self, chapter_id: str) -> None:
        self.control_gate.pause_chapter(chapter_id)

    def resume_chapter(self, chapter_id: str) -> None:
        self.control_gate.resume_chapter(chapter_id)

    def cancel_chapter(self, chapter_id: str) -> None:
        self.control_gate.cancel_chapter(chapter_id)

    def _resolve_mix_plan(self, book: Book, chapter: Chapter) -> AudioMixPlan:
        raw_mode = chapter.bgm_mode_override or str(book.bgm_mode)
        try:
            mode = BgmMode(raw_mode)
        except ValueError:
            mode = BgmMode.OFF

        track_id = chapter.bgm_track_override or book.default_bgm_id
        bgm_path: Path | None = None
        vol_db = book.bgm_volume_db
        if mode != BgmMode.OFF and track_id and track_id in self.bgm_tracks:
            track = self.bgm_tracks[track_id]
            candidate = Path(track.file_path)
            if candidate.is_file():
                bgm_path = candidate
                vol_db = book.bgm_volume_db + track.volume_offset_db

        return AudioMixPlan(
            bgm_mode=mode if bgm_path else BgmMode.OFF,
            fixed_bgm_path=bgm_path,
            bgm_volume_db=vol_db,
            fade_in_sec=self.config.audio.bgm_fade_in_sec,
            fade_out_sec=self.config.audio.bgm_fade_out_sec,
            tail_hold_sec=self.config.audio.bgm_tail_hold_sec,
        )

    def _build_export_path(self, book: Book, chapter: Chapter) -> Path:
        export_root = Path(book.export_dir) if book.export_dir else (self.clip_cache.cache_root.parent.parent / "exports")
        if chapter.volume_name:
            export_root = export_root / sanitize_filename(chapter.volume_name, max_len=40)
        export_root.mkdir(parents=True, exist_ok=True)

        ext = self.config.audio.format.lower()
        safe_title = sanitize_filename(chapter.title, max_len=60)
        try:
            filename = self.config.audio.filename_template.format(index=chapter.chapter_index, title=safe_title)
        except Exception:
            filename = f"{chapter.chapter_index:03d}_{safe_title}.{ext}"
        if not filename.lower().endswith(f".{ext}"):
            filename = f"{Path(filename).stem}.{ext}"
        return export_root / sanitize_filename(filename, max_len=110)

    def _build_chapter_segments(self, chapter: Chapter) -> list[Segment]:
        return segment_chapter(
            chapter.id,
            chapter.clean_text or chapter.raw_text,
            chapter_title=chapter.title,
            include_title=self.config.fish.read_chapter_title,
            max_segment_chars=self.config.annotation.max_segment_chars,
            pause_sentence_ms=self.config.audio.pause_sentence_ms,
            pause_speaker_switch_ms=self.config.audio.pause_speaker_switch_ms,
            pause_paragraph_ms=self.config.audio.pause_paragraph_ms,
            pause_scene_break_ms=self.config.audio.pause_scene_break_ms,
        )

    def _ensure_chapter_segments(self, chapter: Chapter, *, force_resegment: bool = False) -> list[Segment]:
        existing_segs = self.repo.list_segments(chapter.id)
        if not existing_segs or force_resegment:
            return self._build_chapter_segments(chapter)
        return existing_segs

    async def extract_initial_roles(self, chapter_ids: list[str] | None = None) -> int:
        """从指定章节（默认前 5 章）抽取初始角色圣经。"""
        if self.llm_client is None:
            raise ValueError("尚未初始化 LLM 客户端。")
        chapters = self.repo.list_chapters()
        if chapter_ids:
            id_set = set(chapter_ids)
            selected = [c for c in chapters if c.id in id_set]
        else:
            selected = chapters[:5]
        if not selected:
            return 0

        existing = self.repo.list_characters()
        new_chars, logs = await self.annotator.extract_characters(
            selected, existing, self.llm_client, max_chars_input=18000
        )
        async with self._char_sync_lock:
            for ch in new_chars:
                if self.repo.find_character_by_name_or_alias(ch.name) is None:
                    self.repo.upsert_character(ch, preserve_existing=True)
        for log in logs:
            self.repo.add_usage_log(log)
        return len(new_chars)

    async def annotate_chapter(
        self,
        book: Book,
        chapter: Chapter,
        *,
        prev_summary: str = "",
        prev_chapter_tail: str = "",
        force_resegment: bool = False,
        presegmented: list[Segment] | None = None,
        llm_semaphore: asyncio.Semaphore | None = None,
        control_gate: TaskControlGate | None = None,
        on_progress: Callable[[str], None] | None = None,
        on_chunk_state: Callable[[int, int, str], None] | None = None,
        on_batch_progress: Callable[[int, int], None] | None = None,
    ) -> ChapterRunOutcome:
        """步骤 1：预切分 + 并行多块 LLM 批标注（含充分上下文）+ 角色去重落库，完成后置为 ANNOTATED。"""
        if self.llm_client is None:
            raise ValueError("尚未配置 LLM 客户端，无法执行标注。")

        self.repo.update_chapter_status(chapter.id, ChapterStatus.ANNOTATING, error_message="")
        if on_progress:
            on_progress(f"正在并发切分并标注：{chapter.title}")

        segs = presegmented if presegmented is not None else self._ensure_chapter_segments(
            chapter, force_resegment=force_resegment
        )
        characters = self.repo.list_characters()
        auto_confirm = book.workflow_mode == WorkflowMode.AUTO

        def _batch_cb(done_b: int, total_b: int) -> None:
            if on_batch_progress:
                on_batch_progress(done_b, total_b)
            if on_progress:
                on_progress(f"LLM 批注 {chapter.title}（已完成 {done_b}/{total_b} 块）")

        try:
            result = await self.annotator.annotate_chapter(
                chapter,
                segs,
                characters,
                self.llm_client,
                prev_summary=prev_summary,
                prev_chapter_tail=prev_chapter_tail,
                auto_confirm_new_roles=auto_confirm,
                llm_semaphore=llm_semaphore,
                control_gate=control_gate,
                on_progress=_batch_cb,
                on_chunk_state=on_chunk_state,
            )
        except Exception as exc:
            self.repo.update_chapter_status(chapter.id, ChapterStatus.FAILED, error_message=str(exc))
            return ChapterRunOutcome(chapter_id=chapter.id, status=ChapterStatus.FAILED, message=str(exc))

        if result.cancelled:
            for log in result.usage_logs:
                self.repo.add_usage_log(log)
            msg = "批注已中止（可随时重新运行该章节）"
            self.repo.update_chapter_status(chapter.id, ChapterStatus.PAUSED, error_message=msg)
            return ChapterRunOutcome(chapter_id=chapter.id, status=ChapterStatus.PAUSED, message=msg)

        # 多章节并发发现同名新角色时，加锁统一映射至已存在的 character.id，防止外键冲突
        async with self._char_sync_lock:
            id_remap: dict[str, str] = {}
            actually_new = 0
            for new_char in result.new_characters:
                existing = self.repo.find_character_by_name_or_alias(new_char.name)
                if existing is not None:
                    id_remap[new_char.id] = existing.id
                else:
                    self.repo.upsert_character(new_char, preserve_existing=True)
                    actually_new += 1
            if id_remap:
                for seg in result.segments:
                    if seg.speaker_id in id_remap:
                        seg.speaker_id = id_remap[seg.speaker_id]
            self.repo.replace_chapter_segments(chapter.id, result.segments)

        for log in result.usage_logs:
            self.repo.add_usage_log(log)

        self.repo.update_chapter_status(
            chapter.id,
            ChapterStatus.ANNOTATED,
            summary=result.summary,
            error_message="",
        )
        return ChapterRunOutcome(
            chapter_id=chapter.id,
            status=ChapterStatus.ANNOTATED,
            message=f"标注完成（共 {len(result.segments)} 句，新发现 {actually_new} 个角色）",
        )

    async def _export_synthesized_chapter(
        self,
        book: Book,
        chapter: Chapter,
        segments: list[Segment],
        *,
        synth: SynthesisSummary | None = None,
        on_progress: Callable[[str], None] | None = None,
        thread_budget: int | None = None,
    ) -> ChapterRunOutcome:
        """执行 FFmpeg 拼接、BGM 混音导出并更新章节最终状态。"""
        self.repo.update_chapter_status(chapter.id, ChapterStatus.EXPORTING, error_message="")
        if on_progress:
            on_progress(f"正在多核合并并混音导出：{chapter.title}")

        clips_by_seg = {c.segment_id: c for c in self.repo.list_clips(chapter.id)}
        out_path = self._build_export_path(book, chapter)
        mix_plan = self._resolve_mix_plan(book, chapter)

        try:
            final_path, dur = await self.audio_engine.assemble_chapter(
                segments=segments,
                clips_by_segment=clips_by_seg,
                output_path=out_path,
                export_settings=self.config.audio,
                mix_plan=mix_plan,
                book_title=book.title,
                author=book.author,
                chapter_title=chapter.title,
                chapter_index=chapter.chapter_index,
                thread_budget=thread_budget,
            )
        except Exception as exc:
            self.repo.update_chapter_status(chapter.id, ChapterStatus.FAILED, error_message=str(exc))
            return ChapterRunOutcome(
                chapter_id=chapter.id,
                status=ChapterStatus.FAILED,
                message=f"音频导出失败：{exc}",
                synthesis=synth,
            )

        self.repo.update_chapter_status(
            chapter.id,
            ChapterStatus.DONE,
            export_path=str(final_path),
            error_message="",
        )
        return ChapterRunOutcome(
            chapter_id=chapter.id,
            status=ChapterStatus.DONE,
            export_path=str(final_path),
            message=f"导出成功（{dur:.1f} 秒）：{final_path.name}",
            synthesis=synth,
        )

    async def synthesize_and_export_chapter(
        self,
        book: Book,
        chapter: Chapter,
        *,
        on_progress: Callable[[str], None] | None = None,
        on_clip_progress: Callable[[int, int, str], None] | None = None,
        on_rate_limit: Callable[[str], None] | None = None,
        on_pipeline_progress: Callable[[PipelineProgressSnapshot], None] | None = None,
        thread_budget: int | None = None,
    ) -> ChapterRunOutcome:
        """步骤 2+3：单章 Fish 并发语音合成 + FFmpeg 多核合并导出。"""
        if self.scheduler is None:
            raise ValueError("尚未配置 Fish Audio 客户端，无法执行合成。")

        segments = self.repo.list_segments(chapter.id)
        if not segments:
            return ChapterRunOutcome(
                chapter_id=chapter.id,
                status=ChapterStatus.FAILED,
                message="该章节尚未切分或标注，无法合成。",
            )

        self.scheduler.reset_controls()
        self.control_gate.reset()
        self.control_gate.bind_loop()
        self.control_gate.register_chapters([chapter.id])
        model_id = book.fish_model or self.config.fish.model
        fish_conc, _ = self.scheduler.resolve_effective_limits(model_id)
        eff_threads = thread_budget or resolve_ffmpeg_threads(self.config.audio.ffmpeg_max_threads)

        tracker = _PipelineTracker(
            chapters=[chapter],
            workflow_mode=book.workflow_mode,
            needs_annot_ids=set(),
            will_synth_ids={chapter.id},
            chunk_counts={},
            llm_concurrency=max(1, int(self.config.get_active_llm_profile().concurrency)),
            fish_concurrency=fish_conc,
            export_workers=1,
            export_threads=eff_threads,
            on_snapshot=on_pipeline_progress,
            control_gate=self.control_gate,
        )
        self.control_gate.set_on_state_change(tracker.emit)
        try:
            tracker.set_chapter_stage(chapter.id, "synthesizing", done=0, total=len(segments), detail="正在准备语音合成")

            if on_progress:
                on_progress(f"正在合成语音：{chapter.title}")

            def _clip_cb(d: int, t: int, desc: str) -> None:
                tracker.on_clip_progress(chapter.id, d, t, desc)
                if on_clip_progress:
                    on_clip_progress(d, t, desc)

            synth = await self.scheduler.synthesize_chapter(
                book,
                chapter,
                segments,
                on_clip_progress=_clip_cb,
                on_rate_limit=on_rate_limit,
                on_clip_active_delta=tracker.on_clip_active_delta,
                control_gate=self.control_gate,
            )
            if synth.halted_kind:
                stage_end = "cancelled" if synth.halted_kind == "cancelled" else "paused"
                tracker.set_chapter_stage(chapter.id, stage_end, detail=synth.halted_reason)
                return ChapterRunOutcome(
                    chapter_id=chapter.id,
                    status=ChapterStatus.PAUSED,
                    message=synth.halted_reason,
                    synthesis=synth,
                )
            if synth.failed_clips > 0:
                msg = f"有 {synth.failed_clips} 个片段合成失败"
                tracker.set_chapter_stage(chapter.id, "failed", detail=msg)
                return ChapterRunOutcome(
                    chapter_id=chapter.id,
                    status=ChapterStatus.FAILED,
                    message=msg,
                    synthesis=synth,
                )

            tracker.mark_synthesized(chapter.id, synth)
            if not await self.control_gate.wait_if_paused(chapter.id):
                msg = "导出前已中止（语音片段已缓存）"
                self.repo.update_chapter_status(chapter.id, ChapterStatus.PAUSED, error_message=msg)
                tracker.set_chapter_stage(chapter.id, "cancelled", detail=msg)
                return ChapterRunOutcome(chapter_id=chapter.id, status=ChapterStatus.PAUSED, message=msg, synthesis=synth)

            tracker.set_chapter_stage(chapter.id, "exporting", done=0, total=1, detail=f"FFmpeg {eff_threads} 线程合并中")
            with self.control_gate.inflight(chapter.id):
                out = await self._export_synthesized_chapter(
                    book,
                    chapter,
                    segments,
                    synth=synth,
                    on_progress=on_progress,
                    thread_budget=eff_threads,
                )
            if out.status == ChapterStatus.DONE:
                tracker.set_chapter_stage(chapter.id, "done", done=1, total=1, detail=out.message)
            else:
                tracker.set_chapter_stage(chapter.id, "failed", detail=out.message)
            return out
        finally:
            self.control_gate.set_on_state_change(None)

    def reset_chapters_for_reprocess(
        self,
        chapter_ids: list[str],
        *,
        remove_export_files: bool = True,
    ) -> dict[str, int]:
        """彻底清理指定章节的旧分句、LLM 标注、独占音频缓存与旧导出文件，使其回退至 RAW 状态。"""
        cache_root = self.clip_cache.cache_root.resolve()
        chapters_reset = 0
        cache_files_removed = 0
        exports_removed = 0

        for cid in chapter_ids:
            unreferenced_clips, old_export_path = self.repo.reset_chapter_for_reprocess(cid)
            chapters_reset += 1

            seen_paths: set[Path] = set()
            for cache_key, file_path in unreferenced_clips:
                if file_path:
                    try:
                        p = Path(file_path).resolve()
                        if cache_root in p.parents and p not in seen_paths and p.is_file():
                            p.unlink(missing_ok=True)
                            seen_paths.add(p)
                            cache_files_removed += 1
                    except OSError as exc:
                        logger.warning("删除旧音频缓存失败 %s: %s", file_path, exc)

                if len(cache_key) >= 2:
                    for ext in (self.config.fish.format, "mp3", "wav", "pcm", "opus"):
                        try:
                            cand = self.clip_cache.path_for(cache_key, ext).resolve()
                            if cand not in seen_paths and cand.is_file():
                                cand.unlink(missing_ok=True)
                                seen_paths.add(cand)
                                cache_files_removed += 1
                        except OSError as exc:
                            logger.warning("删除旧缓存键 %s.%s 失败: %s", cache_key[:12], ext, exc)

            if remove_export_files and old_export_path:
                try:
                    exp_p = Path(old_export_path)
                    if exp_p.is_file():
                        exp_p.unlink(missing_ok=True)
                        exports_removed += 1
                except OSError as exc:
                    logger.warning("删除旧导出文件失败 %s: %s", old_export_path, exc)

        return {
            "chapters_reset": chapters_reset,
            "cache_files_removed": cache_files_removed,
            "exports_removed": exports_removed,
        }

    async def run_chapters(
        self,
        book: Book,
        chapter_ids: list[str],
        *,
        force_reprocess: bool = False,
        on_progress: Callable[[str], None] | None = None,
        on_clip_progress: Callable[[int, int, str], None] | None = None,
        on_rate_limit: Callable[[str], None] | None = None,
        on_chapter_done: Callable[[ChapterRunOutcome], None] | None = None,
        on_pipeline_progress: Callable[[PipelineProgressSnapshot], None] | None = None,
    ) -> list[ChapterRunOutcome]:
        """三阶段流式并发流水线：多章多块并发批注 -> 已完结章节受限并发语音合成 -> 多核多线程音频合并导出。

        当 force_reprocess=True 时，会先清空目标章节的旧分句、LLM 标注、独占音频缓存与旧导出文件，
        并跳过 Fish 音频缓存，从切分与批注阶段完全重新执行。
        """
        all_chapters = self.repo.list_chapters()
        by_id = {c.id: c for c in all_chapters}
        unique_ids = list(dict.fromkeys(chapter_ids))
        ordered_targets = [by_id[cid] for cid in unique_ids if cid in by_id]
        if not ordered_targets:
            return []

        if force_reprocess:
            stats = self.reset_chapters_for_reprocess([c.id for c in ordered_targets])
            if on_progress:
                on_progress(
                    f"已清空 {stats['chapters_reset']} 章旧记录"
                    f"（清理音频缓存 {stats['cache_files_removed']} 项、旧导出 {stats['exports_removed']} 项），准备完全重新处理..."
                )
            all_chapters = self.repo.list_chapters()
            by_id = {c.id: c for c in all_chapters}
            ordered_targets = [by_id[cid] for cid in unique_ids if cid in by_id]

        by_index = {c.chapter_index: c for c in all_chapters}

        outcome_by_idx: dict[int, ChapterRunOutcome] = {}

        if self.scheduler:
            self.scheduler.reset_controls()
        self.control_gate.reset()
        self.control_gate.bind_loop()
        self.control_gate.register_chapters([c.id for c in ordered_targets])

        # 预先识别每个章节需要经历的阶段，并对待批注章节完成纯本地高速预切分，第一时间给出精确分块总数
        needs_annot_ids: set[str] = set()
        will_synth_ids: set[str] = set()
        presegmented_map: dict[str, list[Segment]] = {}
        chunk_counts: dict[str, int] = {}

        for ch in ordered_targets:
            existing_segs = self.repo.list_segments(ch.id)
            needs_annot = (
                ch.status in (ChapterStatus.RAW, ChapterStatus.ANNOTATING, ChapterStatus.FAILED, ChapterStatus.PAUSED)
                and not existing_segs
            )
            if needs_annot:
                needs_annot_ids.add(ch.id)
                segs = self._build_chapter_segments(ch)
                presegmented_map[ch.id] = segs
                chunk_counts[ch.id] = len(self.annotator._batch_segments(segs))
                if book.workflow_mode == WorkflowMode.AUTO:
                    will_synth_ids.add(ch.id)
            else:
                if not (book.workflow_mode == WorkflowMode.REVIEW and ch.status == ChapterStatus.ANNOTATED):
                    will_synth_ids.add(ch.id)

        # 计算三个并发池的精确上限
        llm_concurrency = (
            max(1, int(self.llm_client.profile.concurrency))
            if self.llm_client is not None
            else max(1, int(self.config.get_active_llm_profile().concurrency))
        )
        model_id = book.fish_model or self.config.fish.model
        if self.scheduler is not None:
            fish_concurrency, _ = self.scheduler.resolve_effective_limits(model_id)
            shared_fish_limiter: AdaptiveRateLimiter | None = self.scheduler.create_rate_limiter(model_id)
        else:
            fish_concurrency = max(1, int(self.config.fish.concurrency))
            shared_fish_limiter = None

        total_threads = resolve_ffmpeg_threads(self.config.audio.ffmpeg_max_threads)
        max_parallel_exports = 1 if total_threads <= 1 else max(1, (total_threads + 1) // 2)
        export_target_count = max(1, len(will_synth_ids))
        active_export_slots = max(1, min(export_target_count, max_parallel_exports))
        per_chapter_threads = max(1, total_threads // active_export_slots)

        tracker = _PipelineTracker(
            chapters=ordered_targets,
            workflow_mode=book.workflow_mode,
            needs_annot_ids=needs_annot_ids,
            will_synth_ids=will_synth_ids,
            chunk_counts=chunk_counts,
            llm_concurrency=llm_concurrency,
            fish_concurrency=fish_concurrency,
            export_workers=active_export_slots,
            export_threads=total_threads,
            on_snapshot=on_pipeline_progress,
            control_gate=self.control_gate,
        )
        self.control_gate.set_on_state_change(tracker.emit)
        tracker.emit()

        try:
            # 阶段 0：若尚未抽取过非特殊角色且存在待批注章节，先快速构建初始角色圣经
            non_special = [c for c in self.repo.list_characters() if not c.is_special]
            if not non_special and self.llm_client is not None and needs_annot_ids:
                if not await self.control_gate.wait_if_paused(None):
                    for idx, ch in enumerate(ordered_targets):
                        out_c = ChapterRunOutcome(chapter_id=ch.id, status=ChapterStatus.PAUSED, message="任务已中止")
                        outcome_by_idx[idx] = out_c
                        tracker.set_chapter_stage(ch.id, "cancelled", detail=out_c.message)
                    tracker.emit()
                    return [outcome_by_idx[i] for i in sorted(outcome_by_idx)]
                tracker.set_role_extract("running", "正在从前几章抽取初始角色圣经...")
                if on_progress:
                    on_progress("正在抽取初始角色圣经...")
                try:
                    sample_ids = [c.id for c in ordered_targets[:5]]
                    with self.control_gate.inflight(None):
                        added = await self.extract_initial_roles(sample_ids)
                    tracker.set_role_extract("done", f"已抽取 {added} 个初始角色")
                    if on_progress:
                        on_progress(f"角色圣经准备完成（新增 {added} 个角色）")
                except Exception as exc:
                    logger.warning("初始角色抽取失败，将在并发批注时动态发现角色：%s", exc)
                    tracker.set_role_extract("failed", "跳过预抽取，将在批注中自动发现角色")
            else:
                role_cnt = len(non_special)
                tracker.set_role_extract(
                    "skipped",
                    f"复用已有角色表（{role_cnt} 个角色）" if role_cnt else "无需角色抽取",
                )

            # 三级共享并发控制原语
            llm_sem = asyncio.Semaphore(llm_concurrency)
            # 限制同时活跃批注章节数，使排在前面的章节优先完成批注并立刻流入语音生成与音频合并
            annot_chapter_sem = asyncio.Semaphore(max(1, llm_concurrency))
            export_sem = asyncio.Semaphore(active_export_slots)
            llm_fatal_error: str | None = None

            async def _process_chapter_pipeline(idx: int, ch: Chapter) -> None:
                nonlocal llm_fatal_error

                def _finish_cancelled(reason: str = "该章节任务已中止（已生成结果已缓存）") -> None:
                    self.repo.update_chapter_status(ch.id, ChapterStatus.PAUSED, error_message=reason)
                    cancel_out = ChapterRunOutcome(
                        chapter_id=ch.id,
                        status=ChapterStatus.PAUSED,
                        message=reason,
                    )
                    outcome_by_idx[idx] = cancel_out
                    tracker.set_chapter_stage(ch.id, "cancelled", detail=reason)
                    if on_chapter_done:
                        on_chapter_done(cancel_out)

                if not await self.control_gate.wait_if_paused(ch.id):
                    _finish_cancelled()
                    return

                # 为当前章节准备充分的前章上下文（前章摘要 + 前章结尾节选，无需阻塞等待前章批注结束）
                prev_ch = by_index.get(ch.chapter_index - 1)
                prev_summary = (prev_ch.summary or "") if prev_ch else ""
                prev_tail = ""
                if prev_ch:
                    refreshed_prev = self.repo.get_chapter(prev_ch.id)
                    if refreshed_prev and refreshed_prev.summary:
                        prev_summary = refreshed_prev.summary
                    prev_body = (prev_ch.clean_text or prev_ch.raw_text or "").strip()
                    if prev_body:
                        prev_tail = prev_body[-480:]

                # ---------- 阶段 1：并发多块批注 ----------
                if ch.id in needs_annot_ids:
                    if llm_fatal_error:
                        fail_out = ChapterRunOutcome(
                            chapter_id=ch.id,
                            status=ChapterStatus.FAILED,
                            message=llm_fatal_error,
                        )
                        outcome_by_idx[idx] = fail_out
                        tracker.set_chapter_stage(ch.id, "failed", detail=llm_fatal_error)
                        if on_chapter_done:
                            on_chapter_done(fail_out)
                        return

                    while True:
                        if not await self.control_gate.wait_if_paused(ch.id):
                            _finish_cancelled("批注已中止（可随时重试）")
                            return
                        async with annot_chapter_sem:
                            if self.control_gate.is_cancelled(ch.id):
                                _finish_cancelled("批注已中止（可随时重试）")
                                return
                            if self.control_gate.is_chapter_paused(ch.id):
                                continue
                            if llm_fatal_error:
                                fail_out = ChapterRunOutcome(
                                    chapter_id=ch.id,
                                    status=ChapterStatus.FAILED,
                                    message=llm_fatal_error,
                                )
                                outcome_by_idx[idx] = fail_out
                                tracker.set_chapter_stage(ch.id, "failed", detail=llm_fatal_error)
                                if on_chapter_done:
                                    on_chapter_done(fail_out)
                                return

                            # 若前章此刻刚完成批注，刷新拿取最新前章摘要
                            if prev_ch:
                                latest_prev = self.repo.get_chapter(prev_ch.id)
                                if latest_prev and latest_prev.summary:
                                    prev_summary = latest_prev.summary

                            c_tot = max(1, chunk_counts.get(ch.id, 1))
                            tracker.set_chapter_stage(ch.id, "annotating", done=0, total=c_tot, detail=f"批注 0/{c_tot} 块")

                            def _chunk_state_cb(_b_idx: int, total_b: int, state: str) -> None:
                                if state == "running":
                                    tracker.on_chunk_state(ch.id, None, total_b, active_delta=1)
                                elif state == "idle":
                                    tracker.on_chunk_state(ch.id, None, total_b, active_delta=-1)

                            def _batch_prog_cb(done_b: int, total_b: int) -> None:
                                tracker.on_chunk_state(ch.id, done_b, total_b, active_delta=0)

                            ann_out = await self.annotate_chapter(
                                book,
                                ch,
                                prev_summary=prev_summary,
                                prev_chapter_tail=prev_tail,
                                presegmented=presegmented_map.get(ch.id),
                                llm_semaphore=llm_sem,
                                control_gate=self.control_gate,
                                on_progress=on_progress,
                                on_chunk_state=_chunk_state_cb,
                                on_batch_progress=_batch_prog_cb,
                            )
                            break

                    if self.control_gate.is_cancelled(ch.id) or ann_out.status == ChapterStatus.PAUSED:
                        _finish_cancelled(ann_out.message or "批注已中止")
                        return

                    if ann_out.status != ChapterStatus.ANNOTATED:
                        if "401" in ann_out.message or "402" in ann_out.message:
                            llm_fatal_error = ann_out.message
                        outcome_by_idx[idx] = ann_out
                        tracker.set_chapter_stage(ch.id, "failed", detail=ann_out.message)
                        if on_chapter_done:
                            on_chapter_done(ann_out)
                        return

                    refreshed = self.repo.get_chapter(ch.id)
                    if refreshed:
                        ch = refreshed

                    segs_after = self.repo.list_segments(ch.id)
                    stop_review = book.workflow_mode == WorkflowMode.REVIEW
                    tracker.mark_annotated(ch.id, len(segs_after), 0, stop_for_review=stop_review)

                    if stop_review:
                        outcome_by_idx[idx] = ann_out
                        if on_chapter_done:
                            on_chapter_done(ann_out)
                        return

                # 审校模式下，停在 ANNOTATED 且未人工确认 REVIEWED 的章节不进入合成
                if book.workflow_mode == WorkflowMode.REVIEW and ch.status == ChapterStatus.ANNOTATED:
                    skip_out = ChapterRunOutcome(
                        chapter_id=ch.id,
                        status=ChapterStatus.ANNOTATED,
                        message="等待人工审校确认后再合成",
                    )
                    outcome_by_idx[idx] = skip_out
                    tracker.set_chapter_stage(ch.id, "annotated", done=1, total=1, detail=skip_out.message)
                    if on_chapter_done:
                        on_chapter_done(skip_out)
                    return

                if not await self.control_gate.wait_if_paused(ch.id):
                    _finish_cancelled("语音生成前已中止（文本批注已保存）")
                    return

                # ---------- 阶段 2：并发受限 Fish Audio 语音生成 ----------
                if self.scheduler is None:
                    raise ValueError("尚未配置 Fish Audio 客户端，无法执行合成。")

                segments = self.repo.list_segments(ch.id)
                if not segments:
                    fail_out = ChapterRunOutcome(
                        chapter_id=ch.id,
                        status=ChapterStatus.FAILED,
                        message="该章节尚未切分或标注，无法合成。",
                    )
                    outcome_by_idx[idx] = fail_out
                    tracker.set_chapter_stage(ch.id, "failed", detail=fail_out.message)
                    if on_chapter_done:
                        on_chapter_done(fail_out)
                    return

                tracker.set_chapter_stage(ch.id, "synthesizing", done=0, total=len(segments), detail="准备并发生成语音")
                if on_progress:
                    on_progress(f"开始语音生成：{ch.title}（共 {len(segments)} 句）")

                def _clip_cb(done_c: int, total_c: int, desc: str) -> None:
                    g_done, g_total = tracker.on_clip_progress(ch.id, done_c, total_c, desc)
                    if on_clip_progress:
                        on_clip_progress(g_done, max(1, g_total), f"{ch.title} · {desc}")

                synth = await self.scheduler.synthesize_chapter(
                    book,
                    ch,
                    segments,
                    on_clip_progress=_clip_cb,
                    on_rate_limit=on_rate_limit,
                    rate_limiter=shared_fish_limiter,
                    on_clip_active_delta=tracker.on_clip_active_delta,
                    control_gate=self.control_gate,
                    bypass_cache=force_reprocess,
                )
                if synth.halted_kind:
                    halt_out = ChapterRunOutcome(
                        chapter_id=ch.id,
                        status=ChapterStatus.PAUSED,
                        message=synth.halted_reason,
                        synthesis=synth,
                    )
                    outcome_by_idx[idx] = halt_out
                    stage_end = "cancelled" if synth.halted_kind == "cancelled" else "paused"
                    tracker.set_chapter_stage(ch.id, stage_end, detail=synth.halted_reason)
                    if on_chapter_done:
                        on_chapter_done(halt_out)
                    return
                if synth.failed_clips > 0:
                    fail_out = ChapterRunOutcome(
                        chapter_id=ch.id,
                        status=ChapterStatus.FAILED,
                        message=f"有 {synth.failed_clips} 个片段合成失败",
                        synthesis=synth,
                    )
                    outcome_by_idx[idx] = fail_out
                    tracker.set_chapter_stage(ch.id, "failed", detail=fail_out.message)
                    if on_chapter_done:
                        on_chapter_done(fail_out)
                    return

                tracker.mark_synthesized(ch.id, synth)

                # ---------- 阶段 3：多核多线程 FFmpeg 合并与混音导出 ----------
                while True:
                    if not await self.control_gate.wait_if_paused(ch.id):
                        _finish_cancelled("音频合并前已中止（语音片段已缓存）")
                        return
                    async with export_sem:
                        if self.control_gate.is_cancelled(ch.id):
                            _finish_cancelled("音频合并前已中止（语音片段已缓存）")
                            return
                        if self.control_gate.is_chapter_paused(ch.id):
                            continue
                        tracker.set_chapter_stage(
                            ch.id,
                            "exporting",
                            done=0,
                            total=1,
                            detail=f"多核合并中（分配 {per_chapter_threads} 线程）",
                        )
                        with self.control_gate.inflight(ch.id):
                            out = await self._export_synthesized_chapter(
                                book,
                                ch,
                                segments,
                                synth=synth,
                                on_progress=on_progress,
                                thread_budget=per_chapter_threads if active_export_slots > 1 else total_threads,
                            )
                        break

                outcome_by_idx[idx] = out
                if out.status == ChapterStatus.DONE:
                    tracker.set_chapter_stage(ch.id, "done", done=1, total=1, detail=out.message)
                else:
                    tracker.set_chapter_stage(ch.id, "failed", detail=out.message)
                if on_chapter_done:
                    on_chapter_done(out)

            chapter_tasks = [
                asyncio.create_task(_process_chapter_pipeline(idx, ch))
                for idx, ch in enumerate(ordered_targets)
            ]
            try:
                await asyncio.gather(*chapter_tasks)
            except BaseException:
                for t in chapter_tasks:
                    if not t.done():
                        t.cancel()
                await asyncio.gather(*chapter_tasks, return_exceptions=True)
                raise

            tracker.emit()
            return [outcome_by_idx[i] for i in sorted(outcome_by_idx)]
        finally:
            self.control_gate.set_on_state_change(None)
