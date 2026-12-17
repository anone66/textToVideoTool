"""角色抽取、LLM 单句批标注与 100% 原文零改动保真校验。"""

from __future__ import annotations

import asyncio
import json
import logging
import re
import uuid
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, Callable

from novelvoice.core.llm_client import LlmClient, LlmError

if TYPE_CHECKING:
    from novelvoice.app.control import TaskControlGate
from novelvoice.core.models import (
    AgeGroup,
    AnnotationSettings,
    Chapter,
    Character,
    Gender,
    Segment,
    SegmentType,
    UsageLog,
    ValidationState,
)
from novelvoice.infra.config import ResourceCatalog
from novelvoice.storage.repository import pick_role_color

logger = logging.getLogger(__name__)

_BRACKET_TAG_RE = re.compile(r"\[([^\]\n]{1,60})\]")
_SCOPED_TAG_RE = re.compile(r"</?([a-zA-Z_][a-zA-Z0-9_-]*)>")
_WHITESPACE_RE = re.compile(r"\s+")

_DENSITY_HINTS = {
    "low": "低（仅在极端情绪或关键转折时加标签，旁白几乎不加）",
    "medium": "中（旁白保持平稳讲述，台词按情境适度标注情绪或简短中文指令）",
    "high": "高（台词与关键旁白均精细刻画语气、停顿与重音，但仍不超过每句上限）",
}


def strip_allowed_inline_tags(text: str, catalog: ResourceCatalog) -> str:
    """从 annotated 中剥离合法内联标签（[break]/[long-break]/白名单方括号标签/成对作用域标签）。"""
    allowed_brackets = catalog.pauses | catalog.emotions | catalog.tones | catalog.sfx
    allowed_scoped = catalog.scoped_tags

    def _replace_bracket(match: re.Match[str]) -> str:
        inner = match.group(1).strip().lower()
        if inner in allowed_brackets:
            return ""
        return match.group(0)

    def _replace_scoped(match: re.Match[str]) -> str:
        tag = match.group(1).strip().lower()
        if tag in allowed_scoped:
            return ""
        return match.group(0)

    s = _BRACKET_TAG_RE.sub(_replace_bracket, text)
    s = _SCOPED_TAG_RE.sub(_replace_scoped, s)
    return s


def sanitize_inline_tags(text: str, catalog: ResourceCatalog, max_tags: int = 3) -> tuple[str, bool]:
    """清理 annotated 中不在白名单里的尖括号/方括号标签，并限制总标签数。返回 (清理后文本, 是否发生过修复)。"""
    allowed_brackets = catalog.pauses | catalog.emotions | catalog.tones | catalog.sfx
    allowed_scoped = catalog.scoped_tags
    repaired = False
    tag_count = 0

    def _filter_bracket(match: re.Match[str]) -> str:
        nonlocal repaired, tag_count
        inner = match.group(1).strip().lower()
        if inner not in allowed_brackets:
            repaired = True
            return ""
        if tag_count >= max_tags:
            repaired = True
            return ""
        tag_count += 1
        return f"[{inner}]"

    s = _BRACKET_TAG_RE.sub(_filter_bracket, text)

    # 验证成对作用域标签，过滤未配对或不在白名单中的标签
    tokens: list[tuple[int, int, str, bool]] = []
    for m in _SCOPED_TAG_RE.finditer(s):
        tag = m.group(1).strip().lower()
        is_close = m.group(0).startswith("</")
        tokens.append((m.start(), m.end(), tag, is_close))

    if tokens:
        keep_spans: set[tuple[int, int]] = set()
        open_stack: list[tuple[int, int, str]] = []
        for start, end, tag, is_close in tokens:
            if tag not in allowed_scoped:
                repaired = True
                continue
            if not is_close:
                open_stack.append((start, end, tag))
            else:
                # 找最近的匹配开标签
                matched_idx = None
                for idx in range(len(open_stack) - 1, -1, -1):
                    if open_stack[idx][2] == tag:
                        matched_idx = idx
                        break
                if matched_idx is not None and tag_count < max_tags:
                    o_start, o_end, _ = open_stack.pop(matched_idx)
                    keep_spans.add((o_start, o_end))
                    keep_spans.add((start, end))
                    tag_count += 1
                else:
                    repaired = True
        if open_stack:
            repaired = True

        # 重建字符串
        out: list[str] = []
        cursor = 0
        for start, end, _, _ in tokens:
            out.append(s[cursor:start])
            if (start, end) in keep_spans:
                out.append(s[start:end].lower())
            else:
                repaired = True
            cursor = end
        out.append(s[cursor:])
        s = "".join(out)

    return s, repaired


def validate_verbatim(
    raw_text: str,
    annotated_text: str,
    catalog: ResourceCatalog,
    max_tags: int = 3,
) -> tuple[str, ValidationState, str]:
    """校验标注文本是否严格保留原文零改动。"""
    if not annotated_text.strip():
        return raw_text, ValidationState.REPAIRED, "annotated 为空，回填原文"

    cleaned, repaired = sanitize_inline_tags(annotated_text, catalog, max_tags=max_tags)
    plain = strip_allowed_inline_tags(cleaned, catalog)

    norm_raw = _WHITESPACE_RE.sub("", raw_text)
    norm_plain = _WHITESPACE_RE.sub("", plain)
    if norm_raw == norm_plain:
        state = ValidationState.REPAIRED if repaired else ValidationState.OK
        return cleaned, state, ""

    return raw_text, ValidationState.ERROR, f"原文不一致：期望「{raw_text[:40]}」，实际剥离标签后为「{plain[:40]}」"


def _parse_gender(val: str) -> Gender:
    v = (val or "").strip().lower()
    if v in ("male", "男"):
        return Gender.MALE
    if v in ("female", "女"):
        return Gender.FEMALE
    return Gender.UNKNOWN


def _parse_age_group(val: str) -> AgeGroup:
    v = (val or "").strip().lower()
    mapping = {
        "child": AgeGroup.CHILD,
        "儿童": AgeGroup.CHILD,
        "teen": AgeGroup.TEEN,
        "少年": AgeGroup.TEEN,
        "young": AgeGroup.YOUNG,
        "青年": AgeGroup.YOUNG,
        "middle": AgeGroup.MIDDLE,
        "中年": AgeGroup.MIDDLE,
        "elder": AgeGroup.ELDER,
        "老年": AgeGroup.ELDER,
    }
    return mapping.get(v, AgeGroup.YOUNG)


def _format_role_bible(characters: list[Character]) -> str:
    """稳定排序输出角色圣经，利于 DeepSeek Context Caching 命中。"""
    sorted_chars = sorted(characters, key=lambda c: (not c.is_special, c.id))
    rows = [
        {
            "id": c.id,
            "name": c.name,
            "aliases": c.aliases,
            "gender": str(c.gender),
            "age_group": str(c.age_group),
            "speech_style": c.speech_style,
        }
        for c in sorted_chars
    ]
    return json.dumps(rows, ensure_ascii=False)


def _resolve_speaker_id(
    raw_speaker: str,
    characters: list[Character],
    default_type: SegmentType,
) -> tuple[str, str | None]:
    """将 LLM 返回的 speaker 映射到已有 character.id；若为未收录新名返回 (temp_name, new_name)。"""
    label = (raw_speaker or "").strip()
    if label.startswith("NEW:"):
        label = label[4:].strip()
    if not label:
        return ("narrator" if default_type == SegmentType.NARRATION else "unknown"), None

    lower = label.lower()
    for ch in characters:
        if ch.id.lower() == lower or ch.name == label or label in ch.aliases:
            return ch.id, None

    # 常见特殊同义词兜底
    if label in ("旁白", "叙述", "叙述者", "narrator"):
        return "narrator", None
    if label in ("系统", "系统提示", "system"):
        return "system", None
    if label in ("群众", "众人", "crowd"):
        return "crowd", None

    return "", label


@dataclass
class AnnotationResult:
    segments: list[Segment]
    new_characters: list[Character]
    summary: str
    usage_logs: list[UsageLog]
    cancelled: bool = False


class NovelAnnotator:
    """封装角色抽取与单句批标注核心业务流程。"""

    def __init__(self, catalog: ResourceCatalog, settings: AnnotationSettings | None = None) -> None:
        self.catalog = catalog
        self.settings = settings or AnnotationSettings()

    async def extract_characters(
        self,
        chapters: list[Chapter],
        existing_characters: list[Character],
        llm_client: LlmClient,
        *,
        max_chars_input: int = 12000,
    ) -> tuple[list[Character], list[UsageLog]]:
        """从若干章节抽取出新角色资料。"""
        excerpt_parts: list[str] = []
        used = 0
        for ch in chapters:
            body = ch.clean_text or ch.raw_text
            remain = max_chars_input - used
            if remain <= 0:
                break
            excerpt_parts.append(f"【{ch.title}】\n{body[:remain]}")
            used += min(len(body), remain)

        if not excerpt_parts:
            return [], []

        system_prompt = self.catalog.load_prompt("role_extract")
        user_prompt = (
            f"【已有角色表】\n{_format_role_bible(existing_characters)}\n\n"
            f"【小说正文节选】\n" + "\n\n".join(excerpt_parts)
        )
        messages = [
            {"role": "system", "content": system_prompt},
            {"role": "user", "content": user_prompt},
        ]

        data, resp = await llm_client.chat_json(
            messages,
            step_label=f"角色圣经抽取（{len(excerpt_parts)} 章节选）",
            stage="role_extract",
        )
        usage = UsageLog(
            provider="llm",
            model=resp.model,
            chapter_id=chapters[0].id if chapters else "",
            input_units=resp.prompt_tokens,
            cached_units=resp.cached_tokens,
            output_units=resp.completion_tokens,
        )

        existing_names = {c.name for c in existing_characters}
        for c in existing_characters:
            existing_names.update(c.aliases)

        new_chars: list[Character] = []
        for item in data.get("characters") or []:
            if not isinstance(item, dict):
                continue
            name = str(item.get("name") or "").strip()
            if not name or name in existing_names:
                continue
            aliases = [str(a).strip() for a in (item.get("aliases") or []) if str(a).strip() and str(a).strip() != name]
            importance = str(item.get("importance") or "minor").strip().lower()
            if importance not in ("main", "supporting", "minor"):
                importance = "minor"
            ch_obj = Character(
                id=f"char_{uuid.uuid4().hex[:8]}",
                name=name,
                aliases=aliases,
                gender=_parse_gender(str(item.get("gender") or "")),
                age_group=_parse_age_group(str(item.get("age_group") or "")),
                personality=str(item.get("personality") or "")[:40],
                speech_style=str(item.get("speech_style") or "")[:40],
                importance=importance,  # type: ignore[arg-type]
                is_special=False,
                is_confirmed=True,
                color_hex=pick_role_color(name),
            )
            new_chars.append(ch_obj)
            existing_names.add(name)

        return new_chars, [usage]

    def _build_annotate_system_prompt(self) -> str:
        template = self.catalog.load_prompt("segment_annotate")
        return (
            template.replace("{DENSITY_HINT}", _DENSITY_HINTS.get(self.settings.density, _DENSITY_HINTS["medium"]))
            .replace("{EMOTIONS}", ", ".join(sorted(self.catalog.emotions)))
            .replace("{SFX}", ", ".join(sorted(self.catalog.sfx)))
            .replace("{SCOPED_TAGS}", ", ".join(f"<{t}>...</{t}>" for t in sorted(self.catalog.scoped_tags)))
            .replace("{BGM_MOODS}", ", ".join(sorted(self.catalog.bgm_moods)))
        )

    def _batch_segments(self, segments: list[Segment]) -> list[list[Segment]]:
        return [batch for batch, _, _ in self._batch_segments_with_spans(segments)]

    def _batch_segments_with_spans(
        self, segments: list[Segment]
    ) -> list[tuple[list[Segment], list[Segment], list[Segment]]]:
        """将可标注片段分块，并为每块预构造充分的上文/下文滑动窗口（支持块级高并发且不丢语境）。"""
        speakable = [s for s in segments if s.seg_type not in (SegmentType.SCENE_BREAK, SegmentType.TITLE)]
        if not speakable:
            return []

        raw_spans: list[tuple[int, int]] = []
        start_idx = 0
        cur_chars = 0
        limit = max(600, self.settings.batch_char_limit)

        for idx, seg in enumerate(speakable):
            seg_len = len(seg.raw_text)
            if idx > start_idx and cur_chars + seg_len > limit:
                raw_spans.append((start_idx, idx))
                start_idx = idx
                cur_chars = 0
            cur_chars += seg_len
        raw_spans.append((start_idx, len(speakable)))

        def _take_before(pos: int, max_items: int = 8, max_chars: int = 650) -> list[Segment]:
            picked: list[Segment] = []
            total = 0
            for i in range(pos - 1, max(-1, pos - 1 - max_items), -1):
                s = speakable[i]
                if picked and total + len(s.raw_text) > max_chars:
                    break
                picked.append(s)
                total += len(s.raw_text)
            picked.reverse()
            return picked

        def _take_after(pos: int, max_items: int = 5, max_chars: int = 400) -> list[Segment]:
            picked: list[Segment] = []
            total = 0
            for i in range(pos, min(len(speakable), pos + max_items)):
                s = speakable[i]
                if picked and total + len(s.raw_text) > max_chars:
                    break
                picked.append(s)
                total += len(s.raw_text)
            return picked

        return [
            (speakable[s_idx:e_idx], _take_before(s_idx), _take_after(e_idx))
            for s_idx, e_idx in raw_spans
        ]

    async def annotate_chapter(
        self,
        chapter: Chapter,
        segments: list[Segment],
        characters: list[Character],
        llm_client: LlmClient,
        *,
        prev_summary: str = "",
        prev_chapter_tail: str = "",
        auto_confirm_new_roles: bool = True,
        llm_semaphore: asyncio.Semaphore | None = None,
        control_gate: TaskControlGate | None = None,
        on_progress: Callable[[int, int], None] | None = None,
        on_chunk_state: Callable[[int, int, str], None] | None = None,
    ) -> AnnotationResult:
        """对整章已切分片段执行并行多块 LLM 批标注 + 充分上下文窗口 + 100% 原文保真校验。"""
        working_chars = list(characters)
        new_characters: list[Character] = []
        usage_logs: list[UsageLog] = []
        summary_parts: list[str] = []

        seg_map = {s.id: s.model_copy(deep=True) for s in segments}
        batch_specs = self._batch_segments_with_spans(segments)
        total_batches = len(batch_specs)
        if total_batches == 0:
            return AnnotationResult(
                segments=[seg_map[s.id] for s in segments],
                new_characters=[],
                summary="",
                usage_logs=[],
            )

        system_prompt = self._build_annotate_system_prompt()
        role_bible_prefix = _format_role_bible(working_chars)
        sem = llm_semaphore or asyncio.Semaphore(max(1, int(llm_client.profile.concurrency)))

        prev_block_lines: list[str] = []
        if prev_summary.strip():
            prev_block_lines.append(f"前章剧情摘要：{prev_summary.strip()}")
        if prev_chapter_tail.strip():
            prev_block_lines.append(f"上一章结尾节选：\n{prev_chapter_tail.strip()[-480:]}")
        prev_context_text = "\n".join(prev_block_lines) if prev_block_lines else "（本章为开篇或无前章信息）"

        completed_batches = 0

        async def _annotate_single_batch(
            b_idx: int,
            batch: list[Segment],
            before_ctx: list[Segment],
            after_ctx: list[Segment],
        ) -> tuple[int, dict[str, dict[str, Any]], list[UsageLog], str, bool]:
            nonlocal completed_batches
            batch_result_map: dict[str, dict[str, Any]] = {}
            batch_usage: list[UsageLog] = []
            batch_summary = ""
            pending_segs = list(batch)
            error_feedback = ""

            before_payload = [{"type": str(s.seg_type), "text": s.raw_text} for s in before_ctx]
            after_payload = [{"type": str(s.seg_type), "text": s.raw_text} for s in after_ctx]

            for attempt in range(3):
                if not pending_segs:
                    break
                if control_gate is not None:
                    if not await control_gate.wait_if_paused(chapter.id):
                        return b_idx, batch_result_map, batch_usage, batch_summary, True

                input_payload = [
                    {"id": s.id, "type": str(s.seg_type), "text": s.raw_text}
                    for s in pending_segs
                ]
                user_parts = [
                    f"【角色表】\n{role_bible_prefix}",
                    f"【章节位置】\n章节：《{chapter.title}》 · 第 {b_idx}/{total_batches} 块",
                    f"【前情摘要】\n{prev_context_text}",
                ]
                if before_payload:
                    user_parts.append(
                        "【上文语境（仅供理解说话人与剧情，请勿输出到 segments）】\n"
                        + json.dumps(before_payload, ensure_ascii=False)
                    )
                if after_payload:
                    user_parts.append(
                        "【下文语境（仅供判断对白归属与情绪转折，请勿输出到 segments）】\n"
                        + json.dumps(after_payload, ensure_ascii=False)
                    )
                if error_feedback:
                    user_parts.append(f"【上次输出校验失败，请严格修正】\n{error_feedback}")
                # 保持【待标注片段】为最后一段，便于模型聚焦与下游兼容
                user_parts.append(f"【待标注片段】\n{json.dumps(input_payload, ensure_ascii=False)}")

                messages = [
                    {"role": "system", "content": system_prompt},
                    {"role": "user", "content": "\n\n".join(user_parts)},
                ]

                step_suffix = f"（校验重试 {attempt + 1}/3）" if attempt > 0 else ""
                step_label = f"{chapter.chapter_index:03d} {chapter.title} · 块 {b_idx}/{total_batches}{step_suffix}"

                try:
                    data = None
                    resp = None
                    while True:
                        if control_gate is not None:
                            if not await control_gate.wait_if_paused(chapter.id):
                                return b_idx, batch_result_map, batch_usage, batch_summary, True
                        async with sem:
                            if control_gate is not None:
                                if control_gate.is_cancelled(chapter.id):
                                    return b_idx, batch_result_map, batch_usage, batch_summary, True
                                if control_gate.is_chapter_paused(chapter.id):
                                    # 排队拿锁期间被暂停，先释放并发槽再挂起等待，不占其他章节名额
                                    continue
                            if on_chunk_state:
                                on_chunk_state(b_idx, total_batches, "running")
                            try:
                                if control_gate is not None:
                                    with control_gate.inflight(chapter.id):
                                        data, resp = await llm_client.chat_json(
                                            messages,
                                            step_label=step_label,
                                            stage="annotate",
                                            chapter_id=chapter.id,
                                            chunk_index=b_idx,
                                            chunk_total=total_batches,
                                        )
                                else:
                                    data, resp = await llm_client.chat_json(
                                        messages,
                                        step_label=step_label,
                                        stage="annotate",
                                        chapter_id=chapter.id,
                                        chunk_index=b_idx,
                                        chunk_total=total_batches,
                                    )
                            finally:
                                if on_chunk_state:
                                    on_chunk_state(b_idx, total_batches, "idle")
                            break
                    assert data is not None and resp is not None
                    batch_usage.append(
                        UsageLog(
                            provider="llm",
                            model=resp.model,
                            chapter_id=chapter.id,
                            input_units=resp.prompt_tokens,
                            cached_units=resp.cached_tokens,
                            output_units=resp.completion_tokens,
                        )
                    )
                except (LlmError, ValueError) as exc:
                    logger.warning("章节 %s 第 %d 批标注失败（尝试 %d/3）：%s", chapter.id, b_idx, attempt + 1, exc)
                    if isinstance(exc, LlmError) and exc.status_code in (401, 402):
                        raise
                    error_feedback = f"上次响应格式错误：{exc}。请只输出合法 JSON。"
                    continue

                # 吸收新角色资料
                new_char_meta: dict[str, dict[str, Any]] = {}
                for nc in data.get("new_characters") or []:
                    if isinstance(nc, dict) and str(nc.get("name") or "").strip():
                        new_char_meta[str(nc["name"]).strip()] = nc

                if attempt == 0 and str(data.get("summary") or "").strip():
                    batch_summary = str(data["summary"]).strip()

                returned_by_id: dict[str, dict[str, Any]] = {}
                for item in data.get("segments") or []:
                    if isinstance(item, dict) and str(item.get("id") or "").strip():
                        returned_by_id[str(item["id"]).strip()] = item

                retry_segs: list[Segment] = []
                retry_reasons: list[str] = []

                for seg in pending_segs:
                    item = returned_by_id.get(seg.id)
                    if item is None:
                        retry_segs.append(seg)
                        retry_reasons.append(f"遗漏片段 id={seg.id}")
                        continue

                    annotated_raw = str(item.get("annotated") or seg.raw_text)
                    cleaned_annotated, state, reason = validate_verbatim(
                        seg.raw_text,
                        annotated_raw,
                        self.catalog,
                        max_tags=self.settings.max_tags_per_segment,
                    )
                    if state == ValidationState.ERROR:
                        retry_segs.append(seg)
                        retry_reasons.append(f"片段 {seg.id} {reason}")
                        continue

                    # 校验通过，写入结果
                    item["_cleaned_annotated"] = cleaned_annotated
                    item["_validation_state"] = state
                    item["_new_char_meta"] = new_char_meta
                    batch_result_map[seg.id] = item

                pending_segs = retry_segs
                error_feedback = "\n".join(retry_reasons[:10])

            completed_batches += 1
            if on_chunk_state:
                on_chunk_state(b_idx, total_batches, "done")
            if on_progress:
                on_progress(completed_batches, total_batches)
            return b_idx, batch_result_map, batch_usage, batch_summary, False

        tasks = [
            asyncio.create_task(_annotate_single_batch(b_idx, batch, before_ctx, after_ctx))
            for b_idx, (batch, before_ctx, after_ctx) in enumerate(batch_specs, start=1)
        ]
        try:
            batch_outputs = await asyncio.gather(*tasks)
        except BaseException:
            for t in tasks:
                if not t.done():
                    t.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)
            raise

        # 按块序确定性合并结果与新角色，避免同章多块并发产生重复角色
        batch_outputs_sorted = sorted(batch_outputs, key=lambda x: x[0])
        any_cancelled = any(x[4] for x in batch_outputs_sorted) or (
            control_gate is not None and control_gate.is_cancelled(chapter.id)
        )
        if any_cancelled:
            for _, _, batch_usage, _, _ in batch_outputs_sorted:
                usage_logs.extend(batch_usage)
            return AnnotationResult(
                segments=[],
                new_characters=[],
                summary="",
                usage_logs=usage_logs,
                cancelled=True,
            )

        for (b_idx, batch_result_map, batch_usage, batch_summary, _), (batch, _, _) in zip(
            batch_outputs_sorted, batch_specs
        ):
            usage_logs.extend(batch_usage)
            if batch_summary:
                summary_parts.append(batch_summary)

            for seg in batch:
                target = seg_map[seg.id]
                item = batch_result_map.get(seg.id)
                if item is None:
                    # 3 次仍失败，安全降级保留原文
                    target.annotated_text = target.raw_text
                    target.validation_state = ValidationState.FALLBACK
                    target.confidence = min(target.confidence, 0.4)
                    continue

                raw_speaker = str(item.get("speaker") or "")
                speaker_id, new_name = _resolve_speaker_id(raw_speaker, working_chars, target.seg_type)
                if not speaker_id and new_name:
                    meta = (item.get("_new_char_meta") or {}).get(new_name, {})
                    new_char = Character(
                        id=f"char_{uuid.uuid4().hex[:8]}",
                        name=new_name,
                        aliases=[str(a).strip() for a in (meta.get("aliases") or []) if str(a).strip()],
                        gender=_parse_gender(str(meta.get("gender") or "")),
                        age_group=_parse_age_group(str(meta.get("age_group") or "")),
                        personality=str(meta.get("personality") or "")[:40],
                        speech_style=str(meta.get("speech_style") or "")[:40],
                        importance="minor",
                        is_special=False,
                        is_confirmed=auto_confirm_new_roles,
                        color_hex=pick_role_color(new_name),
                    )
                    working_chars.append(new_char)
                    new_characters.append(new_char)
                    speaker_id = new_char.id

                target.speaker_id = speaker_id or ("narrator" if target.seg_type == SegmentType.NARRATION else "unknown")
                target.annotated_text = item["_cleaned_annotated"]
                target.validation_state = item["_validation_state"]

                emotion = str(item.get("emotion") or "").strip().lower()
                target.emotion = emotion if emotion in self.catalog.emotions else ""

                direction = str(item.get("direction") or "").strip()
                # 清理 direction 中意外带入的方括号
                direction = direction.replace("[", "").replace("]", "").strip()[:30]
                target.direction = direction

                sfx_before = str(item.get("sfx_before") or "").strip().lower()
                target.sfx_before = sfx_before if sfx_before in self.catalog.sfx else ""

                bgm_mood = str(item.get("bgm_mood") or "").strip().lower()
                target.bgm_mood = bgm_mood if bgm_mood in self.catalog.bgm_moods else ""

                try:
                    conf = float(item.get("confidence", 0.9))
                    target.confidence = max(0.0, min(1.0, conf))
                except (TypeError, ValueError):
                    target.confidence = 0.8

                try:
                    raw_pause = item.get("pause_after_ms", None)
                    if raw_pause is not None:
                        pause_val = int(raw_pause)
                        # 保护 segmenter 计算好的结构停顿下限（尤其段尾 600~750ms 与换人 350~480ms），
                        # 避免模型套用默认 250ms 将段落和换人停顿压扁导致衔接过快；允许模型按戏剧需要适当拉长
                        if pause_val > 0:
                            structural_floor = int(target.pause_after_ms or 0)
                            if structural_floor >= 550:
                                min_allowed = structural_floor
                            elif structural_floor >= 320:
                                min_allowed = max(320, int(structural_floor * 0.9))
                            else:
                                min_allowed = max(180, int(structural_floor * 0.85))
                            clamped = max(min_allowed, min(3000, pause_val))
                            target.pause_after_ms = clamped
                except (TypeError, ValueError):
                    pass

        ordered_segments = [seg_map[s.id] for s in segments]
        chapter_summary = " ".join(summary_parts)[:160]
        return AnnotationResult(
            segments=ordered_segments,
            new_characters=new_characters,
            summary=chapter_summary,
            usage_logs=usage_logs,
        )
