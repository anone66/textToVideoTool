"""单句/片段 Fish Audio 合成调度器（缓存复用、429 退避、401/402 停机、断点续传）。"""

from __future__ import annotations

import asyncio
import logging
import re
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Callable

from novelvoice.app.rate_limiter import AdaptiveRateLimiter

if TYPE_CHECKING:
    from novelvoice.app.control import TaskControlGate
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
    SegmentType,
    UsageLog,
)
from novelvoice.core.renderer import (
    compute_scene_carry_emotions,
    extract_paragraph_key,
    render_merged_segments_for_fish,
    render_segment_for_fish,
)
from novelvoice.core.voice_resolver import resolve_voice_for_character
from novelvoice.infra.config import ResourceCatalog
from novelvoice.storage.cache import ClipCache, compute_clip_cache_key
from novelvoice.storage.repository import ProjectRepository

logger = logging.getLogger(__name__)
_STRONG_END_PUNCT_RE = re.compile(r"[。！？!?…；;][”’」』》）\]】]*$")
_LEADIN_COLON_RE = re.compile(r"[：:]$")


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
        """解析生效的 Fish Audio 最大并发与最小请求间隔，严格遵循用户在设置中配置的值。

        注：各模型的默认推荐并发/间隔在设置页切换模型时自动预填；若免费层触发 429 限流，
        AdaptiveRateLimiter 会自动临时降并发退避并在恢复后逐步回升至用户设定上限。
        """
        _ = model_id
        concurrency = max(1, int(self.config.fish.concurrency))
        min_interval = max(0, int(self.config.fish.min_interval_ms))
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
        *,
        bypass_cache: bool = False,
    ) -> tuple[list[Clip], dict[str, list[dict[str, object]]], dict[str, tuple[float, float]]]:
        """为章节生成/更新单句或连续合句 Clip 计划；bypass_cache=True 时跳过缓存强制重新合成。"""
        chars_by_id = {c.id: c for c in self.repo.list_characters()}
        assignments = self.repo.list_voice_assignments()
        dict_entries = self.repo.list_dict_entries()
        existing_by_seg = {c.segment_id: c for c in self.repo.list_clips(chapter.id)}

        fish_cfg = self.config.fish
        model_id = book.fish_model or fish_cfg.model
        safe_latency = self.fish_client.resolve_safe_latency(model_id, fish_cfg.latency)
        carry_emotions = (
            compute_scene_carry_emotions(segments, self.catalog)
            if fish_cfg.carry_scene_emotion
            else {}
        )
        merge_enabled = bool(fish_cfg.merge_short_narration)
        merge_limit = max(120, int(fish_cfg.merge_max_chars or 320))

        # 1. 先解析每个片段的音色与可朗读性
        seg_meta: list[tuple[Segment, object, bool]] = []
        for seg in segments:
            character = chars_by_id.get(seg.speaker_id) or chars_by_id.get("narrator")
            assert character is not None
            va = resolve_voice_for_character(character, assignments, self.config.voice_pool)
            single = render_segment_for_fish(
                seg,
                fish_model=model_id,
                catalog=self.catalog,
                voice_assignment=va,
                dict_entries=dict_entries,
                strip_dialogue_quotes=self.config.annotation.strip_dialogue_quotes,
                max_tags=self.config.annotation.max_tags_per_segment,
                carry_emotion=carry_emotions.get(seg.id, ""),
            )
            seg_meta.append((seg, va, single.is_speakable))

        # 2. 按「同说话人 + 同音色/语速 + 情绪兼容 + 字数上限」将相邻可朗读片段合组连续合成
        def _can_merge(
            group_segs: list[Segment],
            group_va: object,
            group_chars: int,
            next_seg: Segment,
            next_va: object,
        ) -> bool:
            if not merge_enabled:
                return False
            prev_seg = group_segs[-1]
            if prev_seg.seg_type in (SegmentType.TITLE, SegmentType.SCENE_BREAK):
                return False
            if next_seg.seg_type in (SegmentType.TITLE, SegmentType.SCENE_BREAK):
                return False
            if prev_seg.pause_after_ms >= 1000:
                return False
            if prev_seg.speaker_id != next_seg.speaker_id:
                return False
            if (
                group_va.reference_id != next_va.reference_id  # type: ignore[attr-defined]
                or abs(group_va.speed - next_va.speed) > 1e-3  # type: ignore[attr-defined]
                or abs(group_va.volume_db - next_va.volume_db) > 1e-3  # type: ignore[attr-defined]
                or group_va.default_direction.strip() != next_va.default_direction.strip()  # type: ignore[attr-defined]
            ):
                return False
            if next_seg.sfx_before and next_seg.sfx_before in self.catalog.sfx:
                return False
            prev_em = (prev_seg.emotion or "").strip().lower()
            next_em = (next_seg.emotion or "").strip().lower()
            if prev_em and next_em and prev_em != next_em:
                return False

            prev_raw = (prev_seg.raw_text or "").strip()
            if _LEADIN_COLON_RE.search(prev_raw):
                return False

            prev_pk = extract_paragraph_key(prev_seg.id)
            next_pk = extract_paragraph_key(next_seg.id)
            is_cross_para = prev_pk is not None and next_pk is not None and prev_pk != next_pk
            prev_len = len((prev_seg.annotated_text or prev_seg.raw_text).strip())
            next_len = len((next_seg.annotated_text or next_seg.raw_text).strip())

            if is_cross_para:
                # 跨段落合并严格护栏：
                # 1. 独立对白段落绝不跨段合并，确保对白段落间停顿清晰；
                # 2. 前段必须以完整句末标点结尾，避免无标点条目/短标题粘连；
                # 3. 仅合并连续较短的旁白段（各 <= 110 字），长段落保持自然段落呼吸
                if prev_seg.seg_type == SegmentType.DIALOGUE or next_seg.seg_type == SegmentType.DIALOGUE:
                    return False
                if not _STRONG_END_PUNCT_RE.search(prev_raw):
                    return False
                if prev_len > 110 or next_len > 110:
                    return False

            return (group_chars + next_len) <= merge_limit

        groups: list[tuple[list[Segment], object, bool]] = []
        for seg, va, speakable in seg_meta:
            if not speakable:
                groups.append(([seg], va, False))
                continue
            seg_len = len((seg.annotated_text or seg.raw_text).strip())
            if groups and groups[-1][2]:
                prev_segs, prev_va, _ = groups[-1]
                prev_chars = sum(len((s.annotated_text or s.raw_text).strip()) for s in prev_segs)
                if _can_merge(prev_segs, prev_va, prev_chars, seg, va):
                    prev_segs.append(seg)
                    continue
            groups.append(([seg], va, True))

        # 3. 为每组生成 Leader Clip（实际合成）与 Follower SKIPPED Clip（标记 merged:<leader_id>）
        clips: list[Clip] = []
        dict_items_by_clip: dict[str, list[dict[str, object]]] = {}
        prosody_by_clip: dict[str, tuple[float, float]] = {}

        for group_segs, va, is_speakable in groups:
            leader = group_segs[0]
            leader_clip_id = f"clip_{leader.id}"
            prosody_by_clip[leader_clip_id] = (va.speed, va.volume_db)  # type: ignore[attr-defined]

            if not is_speakable:
                clips.append(
                    Clip(
                        id=leader_clip_id,
                        chapter_id=chapter.id,
                        segment_id=leader.id,
                        rendered_text="",
                        reference_id=va.reference_id,  # type: ignore[attr-defined]
                        fish_model=model_id,
                        cache_key="",
                        status=ClipStatus.SKIPPED,
                    )
                )
                continue

            rendered = render_merged_segments_for_fish(
                group_segs,
                fish_model=model_id,
                catalog=self.catalog,
                voice_assignment=va,  # type: ignore[arg-type]
                dict_entries=dict_entries,
                strip_dialogue_quotes=self.config.annotation.strip_dialogue_quotes,
                max_tags=self.config.annotation.max_tags_per_segment,
                carry_emotions=carry_emotions,
            )

            cache_key = compute_clip_cache_key(
                rendered_text=rendered.text,
                reference_id=va.reference_id,  # type: ignore[attr-defined]
                fish_model=model_id,
                speed=va.speed,  # type: ignore[attr-defined]
                volume_db=va.volume_db,  # type: ignore[attr-defined]
                latency=safe_latency,
                normalize=fish_cfg.normalize,
                audio_format=fish_cfg.format,
                mp3_bitrate=fish_cfg.mp3_bitrate,
                sample_rate=fish_cfg.sample_rate,
                dict_hash=rendered.dict_hash,
                temperature=fish_cfg.temperature,
                top_p=fish_cfg.top_p,
            )
            dict_items_by_clip[leader_clip_id] = rendered.inline_dict_items

            cached_path = None if bypass_cache else self.clip_cache.get(cache_key, ext=fish_cfg.format)
            if cached_path is not None:
                prev = existing_by_seg.get(leader.id)
                dur = (
                    prev.duration_sec
                    if (prev and prev.cache_key == cache_key and prev.duration_sec > 0)
                    else probe_duration_fast(cached_path)
                )
                clips.append(
                    Clip(
                        id=leader_clip_id,
                        chapter_id=chapter.id,
                        segment_id=leader.id,
                        rendered_text=rendered.text,
                        reference_id=va.reference_id,  # type: ignore[attr-defined]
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
                        id=leader_clip_id,
                        chapter_id=chapter.id,
                        segment_id=leader.id,
                        rendered_text=rendered.text,
                        reference_id=va.reference_id,  # type: ignore[attr-defined]
                        fish_model=model_id,
                        cache_key=cache_key,
                        utf8_bytes=rendered.utf8_bytes,
                        status=ClipStatus.PENDING,
                    )
                )

            for follower in group_segs[1:]:
                f_clip_id = f"clip_{follower.id}"
                prosody_by_clip[f_clip_id] = (va.speed, va.volume_db)  # type: ignore[attr-defined]
                clips.append(
                    Clip(
                        id=f_clip_id,
                        chapter_id=chapter.id,
                        segment_id=follower.id,
                        rendered_text="",
                        reference_id=va.reference_id,  # type: ignore[attr-defined]
                        fish_model=model_id,
                        cache_key=f"merged:{leader_clip_id}",
                        status=ClipStatus.SKIPPED,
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
        control_gate: TaskControlGate | None = None,
        bypass_cache: bool = False,
    ) -> SynthesisSummary:
        """并发合成整章未缓存的片段（支持跨章节共享全局限流器），并落盘进度以支持断点续传。"""
        clips, dict_items_by_clip, prosody_by_clip = self.prepare_chapter_clips(
            book, chapter, segments, bypass_cache=bypass_cache
        )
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
                while True:
                    await self._pause_event.wait()
                    if control_gate is not None:
                        if not await control_gate.wait_if_paused(chapter.id):
                            return
                    if self._cancel_requested or self._global_halted_kind:
                        return

                    await limiter.acquire()
                    # 排队等待限流器期间若触发了暂停，立即释放名额并重新等待，不阻塞其他章节
                    if (
                        not self._pause_event.is_set()
                        or (control_gate is not None and control_gate.is_chapter_paused(chapter.id))
                    ):
                        await limiter.release()
                        continue
                    if (
                        self._cancel_requested
                        or self._global_halted_kind
                        or (control_gate is not None and control_gate.is_cancelled(chapter.id))
                    ):
                        await limiter.release()
                        return
                    break

                if on_clip_active_delta:
                    on_clip_active_delta(1)
                try:
                    if self._cancel_requested or self._global_halted_kind:
                        return
                    if control_gate is not None and control_gate.is_cancelled(chapter.id):
                        return
                    self.repo.update_clip_result(clip.id, ClipStatus.RUNNING)

                    def _save_and_record(audio_bytes: bytes) -> None:
                        nonlocal completed_counter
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

                    if control_gate is not None:
                        with control_gate.inflight(chapter.id):
                            audio_bytes = await self.fish_client.synthesize(
                                text=clip.rendered_text,
                                reference_id=clip.reference_id,
                                model_id=model_id,
                                speed=speed,
                                volume_db=volume_db,
                                inline_dict_items=dict_items_by_clip.get(clip.id) or None,
                            )
                            await limiter.report_success()
                            _save_and_record(audio_bytes)
                    else:
                        audio_bytes = await self.fish_client.synthesize(
                            text=clip.rendered_text,
                            reference_id=clip.reference_id,
                            model_id=model_id,
                            speed=speed,
                            volume_db=volume_db,
                            inline_dict_items=dict_items_by_clip.get(clip.id) or None,
                        )
                        await limiter.report_success()
                        _save_and_record(audio_bytes)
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
        elif self._cancel_requested or (control_gate is not None and control_gate.is_cancelled(chapter.id)):
            summary.halted_kind = "cancelled"
            if control_gate is not None and control_gate.is_chapter_cancelled(chapter.id) and not control_gate.is_global_cancelled():
                summary.halted_reason = "该章节已中止（已完成片段已缓存）"
            else:
                summary.halted_reason = "任务已中止（已完成片段已缓存）"
            self.repo.update_chapter_status(chapter.id, ChapterStatus.PAUSED, error_message=summary.halted_reason)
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
            temperature=fish_cfg.temperature,
            top_p=fish_cfg.top_p,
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
