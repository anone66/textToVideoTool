"""全自动 / 审校双模式章节流水线编排器。"""

from __future__ import annotations

import asyncio
import logging
from dataclasses import dataclass
from pathlib import Path
from typing import Callable

from novelvoice.app.scheduler import SynthesisScheduler, SynthesisSummary
from novelvoice.core.annotator import NovelAnnotator
from novelvoice.core.audio_engine import AudioEngine, AudioMixPlan, resolve_ffmpeg_threads, sanitize_filename
from novelvoice.core.fish_client import FishAudioClient
from novelvoice.core.llm_client import LlmClient
from novelvoice.core.models import (
    AppConfig,
    BgmMode,
    BgmTrack,
    Book,
    Chapter,
    ChapterStatus,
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


class PipelineOrchestrator:
    """统一编排：导入后角色抽取 -> 切分 -> DeepSeek 标注 -> 审校门禁 -> Fish 单句合成 -> BGM 混音导出。"""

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

    async def extract_initial_roles(self, chapter_ids: list[str] | None = None) -> int:
        """从指定章节（默认前 3 章）抽取初始角色圣经。"""
        if self.llm_client is None:
            raise ValueError("尚未初始化 LLM 客户端。")
        chapters = self.repo.list_chapters()
        if chapter_ids:
            id_set = set(chapter_ids)
            selected = [c for c in chapters if c.id in id_set]
        else:
            selected = chapters[:3]
        if not selected:
            return 0

        existing = self.repo.list_characters()
        new_chars, logs = await self.annotator.extract_characters(selected, existing, self.llm_client)
        for ch in new_chars:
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
        force_resegment: bool = False,
        on_progress: Callable[[str], None] | None = None,
    ) -> ChapterRunOutcome:
        """步骤 1：预切分 + DeepSeek 批标注 + 保真校验，完成后置为 ANNOTATED。"""
        if self.llm_client is None:
            raise ValueError("尚未配置 LLM 客户端，无法执行标注。")

        self.repo.update_chapter_status(chapter.id, ChapterStatus.ANNOTATING, error_message="")
        if on_progress:
            on_progress(f"正在切分并标注：{chapter.title}")

        existing_segs = self.repo.list_segments(chapter.id)
        if not existing_segs or force_resegment:
            segs = segment_chapter(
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
            self.repo.replace_chapter_segments(chapter.id, segs)
        else:
            segs = existing_segs

        characters = self.repo.list_characters()
        auto_confirm = book.workflow_mode == WorkflowMode.AUTO

        def _batch_cb(done_b: int, total_b: int) -> None:
            if on_progress:
                on_progress(f"DeepSeek 标注 {chapter.title}（批次 {done_b}/{total_b}）")

        try:
            result = await self.annotator.annotate_chapter(
                chapter,
                segs,
                characters,
                self.llm_client,
                prev_summary=prev_summary,
                auto_confirm_new_roles=auto_confirm,
                on_progress=_batch_cb,
            )
        except Exception as exc:
            self.repo.update_chapter_status(chapter.id, ChapterStatus.FAILED, error_message=str(exc))
            return ChapterRunOutcome(chapter_id=chapter.id, status=ChapterStatus.FAILED, message=str(exc))

        for new_char in result.new_characters:
            self.repo.upsert_character(new_char, preserve_existing=True)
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
            message=f"标注完成（共 {len(result.segments)} 句，新发现 {len(result.new_characters)} 个角色）",
        )

    async def _export_synthesized_chapter(
        self,
        book: Book,
        chapter: Chapter,
        segments: list,
        *,
        synth: SynthesisSummary | None = None,
        on_progress: Callable[[str], None] | None = None,
        thread_budget: int | None = None,
    ) -> ChapterRunOutcome:
        """执行 FFmpeg 拼接、BGM 混音导出并更新章节最终状态。"""
        self.repo.update_chapter_status(chapter.id, ChapterStatus.EXPORTING, error_message="")
        if on_progress:
            on_progress(f"正在拼接并混音导出：{chapter.title}")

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
        thread_budget: int | None = None,
    ) -> ChapterRunOutcome:
        """步骤 2：Fish 单句合成 + FFmpeg 拼接与 BGM 混音导出。"""
        if self.scheduler is None:
            raise ValueError("尚未配置 Fish Audio 客户端，无法执行合成。")

        segments = self.repo.list_segments(chapter.id)
        if not segments:
            return ChapterRunOutcome(
                chapter_id=chapter.id,
                status=ChapterStatus.FAILED,
                message="该章节尚未切分或标注，无法合成。",
            )

        if on_progress:
            on_progress(f"正在合成语音：{chapter.title}")

        synth = await self.scheduler.synthesize_chapter(
            book,
            chapter,
            segments,
            on_clip_progress=on_clip_progress,
            on_rate_limit=on_rate_limit,
        )
        if synth.halted_kind:
            return ChapterRunOutcome(
                chapter_id=chapter.id,
                status=ChapterStatus.PAUSED,
                message=synth.halted_reason,
                synthesis=synth,
            )
        if synth.failed_clips > 0:
            return ChapterRunOutcome(
                chapter_id=chapter.id,
                status=ChapterStatus.FAILED,
                message=f"有 {synth.failed_clips} 个片段合成失败",
                synthesis=synth,
            )

        return await self._export_synthesized_chapter(
            book,
            chapter,
            segments,
            synth=synth,
            on_progress=on_progress,
            thread_budget=thread_budget,
        )

    async def run_chapters(
        self,
        book: Book,
        chapter_ids: list[str],
        *,
        on_progress: Callable[[str], None] | None = None,
        on_clip_progress: Callable[[int, int, str], None] | None = None,
        on_rate_limit: Callable[[str], None] | None = None,
        on_chapter_done: Callable[[ChapterRunOutcome], None] | None = None,
    ) -> list[ChapterRunOutcome]:
        """按当前工作流模式批量运行选定章节（多章 FFmpeg 导出按设定线程预算并发执行）。"""
        all_chapters = self.repo.list_chapters()
        by_id = {c.id: c for c in all_chapters}
        ordered_targets = [by_id[cid] for cid in chapter_ids if cid in by_id]
        outcome_by_idx: dict[int, ChapterRunOutcome] = {}

        if self.scheduler:
            self.scheduler.reset_controls()

        # 若尚未抽取过任何非特殊角色，先用选定前 3 章快速建角色圣经
        non_special = [c for c in self.repo.list_characters() if not c.is_special]
        if not non_special and self.llm_client is not None and ordered_targets:
            if on_progress:
                on_progress("正在抽取初始角色圣经...")
            try:
                await self.extract_initial_roles([c.id for c in ordered_targets[:3]])
            except Exception as exc:
                logger.warning("初始角色抽取失败，将在逐章标注时动态发现角色：%s", exc)

        # 按用户设定的 FFmpeg 线程预算（默认主机逻辑线程数的 3/4）规划多章并发导出池
        total_threads = resolve_ffmpeg_threads(self.config.audio.ffmpeg_max_threads)
        max_parallel_exports = 1 if total_threads <= 1 else max(1, (total_threads + 1) // 2)
        active_slots = max(1, min(len(ordered_targets), max_parallel_exports))
        per_chapter_threads = max(1, total_threads // active_slots)
        export_sem = asyncio.Semaphore(active_slots)
        pending_exports: list[asyncio.Task[None]] = []

        async def _export_in_pool(
            idx: int,
            chapter_obj: Chapter,
            segs_list: list,
            synth_summary: SynthesisSummary,
        ) -> None:
            async with export_sem:
                out = await self._export_synthesized_chapter(
                    book,
                    chapter_obj,
                    segs_list,
                    synth=synth_summary,
                    on_progress=on_progress,
                    thread_budget=per_chapter_threads,
                )
            outcome_by_idx[idx] = out
            if on_chapter_done:
                on_chapter_done(out)

        prev_summary = ""
        try:
            for idx, ch in enumerate(ordered_targets):
                # 查找前一章摘要作为上下文
                if not prev_summary and ch.chapter_index > 1:
                    for prev_c in all_chapters:
                        if prev_c.chapter_index == ch.chapter_index - 1 and prev_c.summary:
                            prev_summary = prev_c.summary
                            break

                # 阶段 A：尚未标注的章节执行标注
                if ch.status in (ChapterStatus.RAW, ChapterStatus.FAILED) and not self.repo.list_segments(ch.id):
                    ann_out = await self.annotate_chapter(book, ch, prev_summary=prev_summary, on_progress=on_progress)
                    if ann_out.status != ChapterStatus.ANNOTATED:
                        outcome_by_idx[idx] = ann_out
                        if on_chapter_done:
                            on_chapter_done(ann_out)
                        continue
                    refreshed = self.repo.get_chapter(ch.id)
                    if refreshed:
                        ch = refreshed
                        prev_summary = refreshed.summary or prev_summary

                    # 审校模式：标注后停在 ANNOTATED 等待人工审校
                    if book.workflow_mode == WorkflowMode.REVIEW:
                        outcome_by_idx[idx] = ann_out
                        if on_chapter_done:
                            on_chapter_done(ann_out)
                        continue

                # 审校模式下，如果章节停在 ANNOTATED 且未人工确认 REVIEWED，跳过合成
                if book.workflow_mode == WorkflowMode.REVIEW and ch.status == ChapterStatus.ANNOTATED:
                    skip_out = ChapterRunOutcome(
                        chapter_id=ch.id,
                        status=ChapterStatus.ANNOTATED,
                        message="等待人工审校确认后再合成",
                    )
                    outcome_by_idx[idx] = skip_out
                    if on_chapter_done:
                        on_chapter_done(skip_out)
                    continue

                # 阶段 B1：Fish 单句合成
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
                    if on_chapter_done:
                        on_chapter_done(fail_out)
                    continue

                if on_progress:
                    on_progress(f"正在合成语音：{ch.title}")
                synth = await self.scheduler.synthesize_chapter(
                    book,
                    ch,
                    segments,
                    on_clip_progress=on_clip_progress,
                    on_rate_limit=on_rate_limit,
                )
                if synth.halted_kind:
                    halt_out = ChapterRunOutcome(
                        chapter_id=ch.id,
                        status=ChapterStatus.PAUSED,
                        message=synth.halted_reason,
                        synthesis=synth,
                    )
                    outcome_by_idx[idx] = halt_out
                    if on_chapter_done:
                        on_chapter_done(halt_out)
                    if synth.halted_kind in ("auth", "insufficient_balance", "cancelled"):
                        break
                    continue
                if synth.failed_clips > 0:
                    fail_out = ChapterRunOutcome(
                        chapter_id=ch.id,
                        status=ChapterStatus.FAILED,
                        message=f"有 {synth.failed_clips} 个片段合成失败",
                        synthesis=synth,
                    )
                    outcome_by_idx[idx] = fail_out
                    if on_chapter_done:
                        on_chapter_done(fail_out)
                    continue

                # 阶段 B2：FFmpeg 拼接与 BGM 混音导出（多章模式下投递至后台并发池，与下一章合成并行）
                if active_slots <= 1:
                    out = await self._export_synthesized_chapter(
                        book,
                        ch,
                        segments,
                        synth=synth,
                        on_progress=on_progress,
                        thread_budget=total_threads,
                    )
                    outcome_by_idx[idx] = out
                    if on_chapter_done:
                        on_chapter_done(out)
                else:
                    pending_exports.append(asyncio.create_task(_export_in_pool(idx, ch, segments, synth)))

            if pending_exports:
                await asyncio.gather(*pending_exports)
        except asyncio.CancelledError:
            for t in pending_exports:
                if not t.done():
                    t.cancel()
            if pending_exports:
                await asyncio.gather(*pending_exports, return_exceptions=True)
            raise

        return [outcome_by_idx[i] for i in sorted(outcome_by_idx)]
