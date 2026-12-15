"""单句/片段 Fish Audio 合成调度器（缓存复用、429 退避、401/402 停机、断点续传）。"""

from __future__ import annotations

import asyncio
import logging
from dataclasses import dataclass
from pathlib import Path
from typing import Callable

from novelvoice.app.rate_limiter import AdaptiveRateLimiter
from novelvoice.core.audio_engine import probe_duration_fast
from novelvoice.core.fish_client import FishAudioClient, FishError
from novelvoice.core.models import (
    AppConfig,
    Book,
    Chapter,
    ChapterStatus,
    Clip,
    ClipStatus,
    Segment,
    UsageLog,
)
from novelvoice.core.renderer import render_segment_for_fish
from novelvoice.core.voice_resolver import resolve_voice_for_character
from novelvoice.infra.config import ResourceCatalog
from novelvoice.storage.cache import ClipCache, compute_clip_cache_key
from novelvoice.storage.repository import ProjectRepository

logger = logging.getLogger(__name__)


@dataclass
class SynthesisSummary:
    total_clips: int = 0
    done_clips: int = 0
    cached_hits: int = 0
    skipped_clips: int = 0
    failed_clips: int = 0
    total_bytes: int = 0
    estimated_cost_usd: float = 0.0
    halted_reason: str = ""
    halted_kind: str = ""  # "auth" | "insufficient_balance" | "cancelled" | "paused"


class SynthesisScheduler:
    """管理单章及单句的 Fish TTS 合成，天然支持内容缓存与断点续传。"""

    def __init__(
        self,
        repo: ProjectRepository,
        clip_cache: ClipCache,
        catalog: ResourceCatalog,
        config: AppConfig,
        fish_client: FishAudioClient,
    ) -> None:
        self.repo = repo
        self.clip_cache = clip_cache
        self.catalog = catalog
        self.config = config
        self.fish_client = fish_client
        self._pause_event = asyncio.Event()
        self._pause_event.set()
        self._cancel_requested = False
        self._global_halted_kind = ""
        self._global_halted_reason = ""
        self._global_halt_lock = asyncio.Lock()

    def pause(self) -> None:
        self._pause_event.clear()

    def resume(self) -> None:
        self._pause_event.set()

    def cancel(self) -> None:
        self._cancel_requested = True
        self._pause_event.set()

    def reset_controls(self) -> None:
        self._cancel_requested = False
        self._global_halted_kind = ""
        self._global_halted_reason = ""
        self._pause_event.set()

    def resolve_effective_limits(self, model_id: str) -> tuple[int, int]:
        """解析生效的 Fish Audio 最大并发与最小请求间隔（免费层保守限流，付费层尊重配置）。"""
        model_info = self.catalog.get_fish_model_info(model_id)
        concurrency = max(1, int(self.config.fish.concurrency))
        min_interval = max(0, int(self.config.fish.min_interval_ms))
        if model_info.get("is_free", False):
            concurrency = min(concurrency, max(1, int(model_info.get("default_concurrency", 2))))
            min_interval = max(min_interval, int(model_info.get("default_min_interval_ms", 300)))
        return concurrency, min_interval

    def create_rate_limiter(self, model_id: str) -> AdaptiveRateLimiter:
        """创建可供多章节并发共享的全局 Fish Audio 自适应并发限流器。"""
        concurrency, min_interval = self.resolve_effective_limits(model_id)
        return AdaptiveRateLimiter(max_concurrency=concurrency, min_interval_ms=min_interval)

    def prepare_chapter_clips(
        self,
        book: Book,
        chapter: Chapter,
        segments: list[Segment],
    ) -> tuple[list[Clip], dict[str, list[dict[str, object]]], dict[str, tuple[float, float]]]:
        """为章节生成/更新单句 Clip 计划，保留命中缓存的已完成结果。"""
        chars_by_id = {c.id: c for c in self.repo.list_characters()}
        assignments = self.repo.list_voice_assignments()
        dict_entries = self.repo.list_dict_entries()
        existing_by_seg = {c.segment_id: c for c in self.repo.list_clips(chapter.id)}

        fish_cfg = self.config.fish
        model_id = book.fish_model or fish_cfg.model
        safe_latency = self.fish_client.resolve_safe_latency(model_id, fish_cfg.latency)

        clips: list[Clip] = []
        dict_items_by_clip: dict[str, list[dict[str, object]]] = {}
        prosody_by_clip: dict[str, tuple[float, float]] = {}

        for seg in segments:
            character = chars_by_id.get(seg.speaker_id) or chars_by_id.get("narrator")
            assert character is not None
            va = resolve_voice_for_character(character, assignments, self.config.voice_pool)
            rendered = render_segment_for_fish(
                seg,
                fish_model=model_id,
                catalog=self.catalog,
                voice_assignment=va,
                dict_entries=dict_entries,
                strip_dialogue_quotes=self.config.annotation.strip_dialogue_quotes,
                max_tags=self.config.annotation.max_tags_per_segment,
            )

            clip_id = f"clip_{seg.id}"
            prosody_by_clip[clip_id] = (va.speed, va.volume_db)

            if not rendered.is_speakable:
                clips.append(
                    Clip(
                        id=clip_id,
                        chapter_id=chapter.id,
                        segment_id=seg.id,
                        rendered_text="",
                        reference_id=va.reference_id,
                        fish_model=model_id,
                        cache_key="",
                        status=ClipStatus.SKIPPED,
                    )
                )
                continue

            cache_key = compute_clip_cache_key(
                rendered_text=rendered.text,
                reference_id=va.reference_id,
                fish_model=model_id,
                speed=va.speed,
                volume_db=va.volume_db,
                latency=safe_latency,
                normalize=fish_cfg.normalize,
                audio_format=fish_cfg.format,
                mp3_bitrate=fish_cfg.mp3_bitrate,
                sample_rate=fish_cfg.sample_rate,
                dict_hash=rendered.dict_hash,
            )
            dict_items_by_clip[clip_id] = rendered.inline_dict_items

            cached_path = self.clip_cache.get(cache_key, ext=fish_cfg.format)
            if cached_path is not None:
                prev = existing_by_seg.get(seg.id)
                dur = prev.duration_sec if (prev and prev.cache_key == cache_key and prev.duration_sec > 0) else probe_duration_fast(cached_path)
                clips.append(
                    Clip(
                        id=clip_id,
                        chapter_id=chapter.id,
                        segment_id=seg.id,
                        rendered_text=rendered.text,
                        reference_id=va.reference_id,
                        fish_model=model_id,
                        cache_key=cache_key,
                        file_path=str(cached_path),
                        duration_sec=dur,
                        utf8_bytes=rendered.utf8_bytes,
                        status=ClipStatus.DONE,
                    )
                )
            else:
                clips.append(
                    Clip(
                        id=clip_id,
                        chapter_id=chapter.id,
                        segment_id=seg.id,
                        rendered_text=rendered.text,
                        reference_id=va.reference_id,
                        fish_model=model_id,
                        cache_key=cache_key,
                        utf8_bytes=rendered.utf8_bytes,
                        status=ClipStatus.PENDING,
                    )
                )

        self.repo.delete_chapter_clips(chapter.id)
        self.repo.upsert_clips(clips)
        return clips, dict_items_by_clip, prosody_by_clip

    def estimate_chapter_cost(self, clips: list[Clip], fish_model: str) -> tuple[int, int, float]:
        """估算待合成（未命中缓存）片段数、UTF-8 字节数与美元费用。"""
        pending = [c for c in clips if c.status in (ClipStatus.PENDING, ClipStatus.FAILED)]
        total_bytes = sum(c.utf8_bytes for c in pending)
        info = self.catalog.get_fish_model_info(fish_model)
        price_per_m = float(info.get("price_per_m_bytes_usd", 0.0))
        cost = (total_bytes / 1_000_000.0) * price_per_m
        return len(pending), total_bytes, cost

    async def synthesize_chapter(
        self,
        book: Book,
        chapter: Chapter,
        segments: list[Segment],
        *,
        on_clip_progress: Callable[[int, int, str], None] | None = None,
        on_rate_limit: Callable[[str], None] | None = None,
        rate_limiter: AdaptiveRateLimiter | None = None,
        on_clip_active_delta: Callable[[int], None] | None = None,
    ) -> SynthesisSummary:
        """并发合成整章未缓存的片段（支持跨章节共享全局限流器），并落盘进度以支持断点续传。"""
        clips, dict_items_by_clip, prosody_by_clip = self.prepare_chapter_clips(book, chapter, segments)
        model_id = book.fish_model or self.config.fish.model
        model_info = self.catalog.get_fish_model_info(model_id)
        price_per_m = float(model_info.get("price_per_m_bytes_usd", 0.0))

        limiter = rate_limiter or self.create_rate_limiter(model_id)

        summary = SynthesisSummary(total_clips=len(clips))
        pending_clips: list[Clip] = []
        for c in clips:
            if c.status == ClipStatus.DONE:
                summary.done_clips += 1
                summary.cached_hits += 1
            elif c.status == ClipStatus.SKIPPED:
                summary.skipped_clips += 1
            else:
                pending_clips.append(c)

        if on_clip_progress:
            on_clip_progress(summary.done_clips + summary.skipped_clips, summary.total_clips, "已加载缓存")

        if not pending_clips:
            self.repo.update_chapter_status(chapter.id, ChapterStatus.SYNTHESIZED, error_message="")
            return summary

        if self._global_halted_kind:
            summary.halted_kind = self._global_halted_kind
            summary.halted_reason = self._global_halted_reason
            self.repo.update_chapter_status(chapter.id, ChapterStatus.PAUSED, error_message=self._global_halted_reason)
            return summary

        self.repo.update_chapter_status(chapter.id, ChapterStatus.SYNTHESIZING, error_message="")

        halt_lock = self._global_halt_lock
        completed_counter = summary.done_clips + summary.skipped_clips

        async def _worker(clip: Clip) -> None:
            nonlocal completed_counter
            speed, volume_db = prosody_by_clip.get(clip.id, (1.0, 0.0))
            max_attempts = 5

            for attempt in range(max_attempts):
                await self._pause_event.wait()
                if self._cancel_requested or self._global_halted_kind:
                    return

                await limiter.acquire()
                if on_clip_active_delta:
                    on_clip_active_delta(1)
                try:
                    if self._cancel_requested or self._global_halted_kind:
                        return
                    self.repo.update_clip_result(clip.id, ClipStatus.RUNNING)
                    audio_bytes = await self.fish_client.synthesize(
                        text=clip.rendered_text,
                        reference_id=clip.reference_id,
                        model_id=model_id,
                        speed=speed,
                        volume_db=volume_db,
                        inline_dict_items=dict_items_by_clip.get(clip.id) or None,
                    )
                    await limiter.report_success()

                    saved_path = self.clip_cache.put_bytes(clip.cache_key, audio_bytes, ext=self.config.fish.format)
                    dur = probe_duration_fast(saved_path)
                    self.repo.update_clip_result(
                        clip.id,
                        ClipStatus.DONE,
                        file_path=str(saved_path),
                        duration_sec=dur,
                        retry_count=attempt,
                        error_message="",
                    )
                    clip_cost = (clip.utf8_bytes / 1_000_000.0) * price_per_m
                    self.repo.add_usage_log(
                        UsageLog(
                            provider="fish",
                            model=model_id,
                            chapter_id=chapter.id,
                            input_units=clip.utf8_bytes,
                            estimated_cost=clip_cost,
                        )
                    )
                    summary.done_clips += 1
                    summary.total_bytes += clip.utf8_bytes
                    summary.estimated_cost_usd += clip_cost
                    completed_counter += 1
                    if on_clip_progress:
                        on_clip_progress(completed_counter, summary.total_clips, f"完成片段 {clip.segment_id}")
                    return

                except FishError as exc:
                    if exc.kind in ("auth", "insufficient_balance"):
                        async with halt_lock:
                            if not self._global_halted_kind:
                                self._global_halted_kind = exc.kind
                                self._global_halted_reason = str(exc)
                        self.repo.update_clip_result(clip.id, ClipStatus.PENDING, error_message=str(exc))
                        return

                    if exc.kind == "rate_limit":
                        wait_s = await limiter.report_rate_limit(attempt)
                        msg = f"触发 Fish 限流（429），降并发并退避 {wait_s:.1f}s（第 {attempt + 1}/{max_attempts} 次）"
                        logger.warning("%s - clip=%s", msg, clip.id)
                        if on_rate_limit:
                            on_rate_limit(msg)
                        if attempt < max_attempts - 1:
                            continue

                    elif exc.kind in ("server", "network") and attempt < 3:
                        await asyncio.sleep(2.0 ** attempt)
                        continue

                    # 400 或重试耗尽 -> 标记该片段失败，不影响其他片段继续
                    self.repo.update_clip_result(
                        clip.id,
                        ClipStatus.FAILED,
                        retry_count=attempt + 1,
                        error_message=str(exc),
                    )
                    summary.failed_clips += 1
                    completed_counter += 1
                    if on_clip_progress:
                        on_clip_progress(completed_counter, summary.total_clips, f"片段失败：{clip.segment_id}")
                    return
                finally:
                    if on_clip_active_delta:
                        on_clip_active_delta(-1)
                    await limiter.release()

        tasks = [asyncio.create_task(_worker(c)) for c in pending_clips]
        try:
            await asyncio.gather(*tasks, return_exceptions=False)
        except BaseException:
            for t in tasks:
                if not t.done():
                    t.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)
            raise

        if self._global_halted_kind:
            summary.halted_kind = self._global_halted_kind
            summary.halted_reason = self._global_halted_reason
            self.repo.update_chapter_status(chapter.id, ChapterStatus.PAUSED, error_message=self._global_halted_reason)
        elif self._cancel_requested:
            summary.halted_kind = "cancelled"
            summary.halted_reason = "任务已由用户取消"
            self.repo.update_chapter_status(chapter.id, ChapterStatus.PAUSED, error_message="已取消")
        elif summary.failed_clips > 0:
            self.repo.update_chapter_status(
                chapter.id,
                ChapterStatus.FAILED,
                error_message=f"有 {summary.failed_clips} 个片段合成失败，可在审校页或队列中重试",
            )
        else:
            self.repo.update_chapter_status(chapter.id, ChapterStatus.SYNTHESIZED, error_message="")

        return summary

    async def preview_single_segment(
        self,
        book: Book,
        segment: Segment,
        *,
        bypass_cache: bool = False,
        model_override: str | None = None,
    ) -> Path:
        """单句试听或单句强制重做，返回音频文件路径。"""
        chars_by_id = {c.id: c for c in self.repo.list_characters()}
        character = chars_by_id.get(segment.speaker_id) or chars_by_id["narrator"]
        assignments = self.repo.list_voice_assignments()
        va = resolve_voice_for_character(character, assignments, self.config.voice_pool)
        dict_entries = self.repo.list_dict_entries()

        model_id = model_override or book.fish_model or self.config.fish.model
        rendered = render_segment_for_fish(
            segment,
            fish_model=model_id,
            catalog=self.catalog,
            voice_assignment=va,
            dict_entries=dict_entries,
            strip_dialogue_quotes=self.config.annotation.strip_dialogue_quotes,
            max_tags=self.config.annotation.max_tags_per_segment,
        )
        if not rendered.is_speakable:
            raise ValueError("该片段没有可朗读的文字内容（仅含标点或分隔符）。")

        fish_cfg = self.config.fish
        safe_latency = self.fish_client.resolve_safe_latency(model_id, fish_cfg.latency)
        cache_key = compute_clip_cache_key(
            rendered_text=rendered.text,
            reference_id=va.reference_id,
            fish_model=model_id,
            speed=va.speed,
            volume_db=va.volume_db,
            latency=safe_latency,
            normalize=fish_cfg.normalize,
            audio_format=fish_cfg.format,
            mp3_bitrate=fish_cfg.mp3_bitrate,
            sample_rate=fish_cfg.sample_rate,
            dict_hash=rendered.dict_hash,
        )

        if not bypass_cache:
            cached = self.clip_cache.get(cache_key, ext=fish_cfg.format)
            if cached is not None:
                return cached

        audio_bytes = await self.fish_client.synthesize(
            text=rendered.text,
            reference_id=va.reference_id,
            model_id=model_id,
            speed=va.speed,
            volume_db=va.volume_db,
            inline_dict_items=rendered.inline_dict_items or None,
        )
        saved = self.clip_cache.put_bytes(cache_key, audio_bytes, ext=fish_cfg.format)
        dur = probe_duration_fast(saved)

        # 如果该片段已有 clip 记录则同步更新
        clip_id = f"clip_{segment.id}"
        self.repo.upsert_clips(
            [
                Clip(
                    id=clip_id,
                    chapter_id=segment.chapter_id,
                    segment_id=segment.id,
                    rendered_text=rendered.text,
                    reference_id=va.reference_id,
                    fish_model=model_id,
                    cache_key=cache_key,
                    file_path=str(saved),
                    duration_sec=dur,
                    utf8_bytes=rendered.utf8_bytes,
                    status=ClipStatus.DONE,
                )
            ]
        )
        return saved
