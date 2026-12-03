"""简体中文小说规则预切分器：按段落、引号与长句切分为单句/片段。"""

from __future__ import annotations

import re

from novelvoice.core.models import Segment, SegmentType, ValidationState

_SCENE_BREAK_RE = re.compile(r"^[\s*＊\-—_=＝~～☆★·•●◆◇■□#]{3,}$")
# 支持中文双引号 “...” / 「...」 / 『...』 以及配对英文双引号 "..."
_QUOTE_RE = re.compile(r"(“[^”\n]+”|「[^」\n]+」|『[^』\n]+』|\"[^\"\n]+\")")
_SENTENCE_SPLIT_RE = re.compile(r"(?<=[。！？!?……；;])")
_SOFT_SPLIT_RE = re.compile(r"(?<=[，,、：:])")


def is_scene_break(line: str) -> bool:
    s = line.strip()
    return bool(s) and bool(_SCENE_BREAK_RE.match(s))


def _split_long_piece(text: str, max_chars: int) -> list[str]:
    """把超长文本按句末标点安全切分，确保单句不超过 max_chars 且不丢字符。"""
    s = text.strip()
    if not s or len(s) <= max_chars:
        return [s] if s else []

    # 先按句末标点切
    sentences = [part for part in _SENTENCE_SPLIT_RE.split(s) if part]
    chunks: list[str] = []
    current = ""

    def flush() -> None:
        nonlocal current
        if current.strip():
            chunks.append(current.strip())
        current = ""

    for sent in sentences:
        if len(sent) > max_chars:
            flush()
            # 进一步按逗号切
            sub_parts = [p for p in _SOFT_SPLIT_RE.split(sent) if p]
            sub_cur = ""
            for sp in sub_parts:
                if len(sp) > max_chars:
                    if sub_cur.strip():
                        chunks.append(sub_cur.strip())
                        sub_cur = ""
                    # 极端无标点长句硬切
                    for i in range(0, len(sp), max_chars):
                        piece = sp[i : i + max_chars].strip()
                        if piece:
                            chunks.append(piece)
                elif len(sub_cur) + len(sp) > max_chars:
                    if sub_cur.strip():
                        chunks.append(sub_cur.strip())
                    sub_cur = sp
                else:
                    sub_cur += sp
            if sub_cur.strip():
                chunks.append(sub_cur.strip())
        elif len(current) + len(sent) > max_chars:
            flush()
            current = sent
        else:
            current += sent

    flush()
    return chunks


def _split_paragraph_by_quotes(paragraph: str) -> list[tuple[SegmentType, str]]:
    """按引号拆分叙述与对白，保留 100% 原始字符（仅去除切分边界处多余空格）。"""
    pieces: list[tuple[SegmentType, str]] = []
    last_end = 0

    for match in _QUOTE_RE.finditer(paragraph):
        start, end = match.span()
        if start > last_end:
            before = paragraph[last_end:start].strip()
            if before:
                pieces.append((SegmentType.NARRATION, before))
        quoted = match.group(0).strip()
        if quoted:
            pieces.append((SegmentType.DIALOGUE, quoted))
        last_end = end

    if last_end < len(paragraph):
        tail = paragraph[last_end:].strip()
        if tail:
            pieces.append((SegmentType.NARRATION, tail))

    if not pieces and paragraph.strip():
        pieces.append((SegmentType.NARRATION, paragraph.strip()))

    return pieces


def segment_chapter(
    chapter_id: str,
    clean_text: str,
    *,
    chapter_title: str = "",
    include_title: bool = False,
    max_segment_chars: int = 180,
    pause_sentence_ms: int = 250,
    pause_speaker_switch_ms: int = 350,
    pause_paragraph_ms: int = 600,
    pause_scene_break_ms: int = 1500,
) -> list[Segment]:
    """将清洗后的章节正文预切分为带稳定 ID 的单句/片段列表。"""
    segments: list[Segment] = []
    seq = 1

    if include_title and chapter_title.strip():
        segments.append(
            Segment(
                id=f"{chapter_id}-p000-s01",
                chapter_id=chapter_id,
                seq_order=seq,
                seg_type=SegmentType.TITLE,
                speaker_id="narrator",
                raw_text=chapter_title.strip(),
                annotated_text=chapter_title.strip(),
                pause_after_ms=pause_paragraph_ms,
                confidence=1.0,
                validation_state=ValidationState.OK,
            )
        )
        seq += 1

    paragraphs = [p.strip() for p in clean_text.split("\n") if p.strip()]
    for p_idx, para in enumerate(paragraphs, start=1):
        if is_scene_break(para):
            segments.append(
                Segment(
                    id=f"{chapter_id}-p{p_idx:03d}-s01",
                    chapter_id=chapter_id,
                    seq_order=seq,
                    seg_type=SegmentType.SCENE_BREAK,
                    speaker_id="narrator",
                    raw_text=para,
                    annotated_text="",
                    pause_after_ms=pause_scene_break_ms,
                    confidence=1.0,
                    validation_state=ValidationState.OK,
                )
            )
            seq += 1
            continue

        raw_pieces = _split_paragraph_by_quotes(para)
        sub_idx = 1
        para_segs: list[Segment] = []

        for seg_type, piece_text in raw_pieces:
            # 检测引号不配对提示（如段落里只有半边引号）
            has_unmatched_quote = (
                seg_type == SegmentType.NARRATION
                and (piece_text.count("“") != piece_text.count("”") or piece_text.count("「") != piece_text.count("」"))
            )
            chunks = _split_long_piece(piece_text, max_segment_chars)
            for chunk in chunks:
                speaker = "narrator" if seg_type == SegmentType.NARRATION else "unknown"
                para_segs.append(
                    Segment(
                        id=f"{chapter_id}-p{p_idx:03d}-s{sub_idx:02d}",
                        chapter_id=chapter_id,
                        seq_order=seq,
                        seg_type=seg_type,
                        speaker_id=speaker,
                        raw_text=chunk,
                        annotated_text=chunk,
                        pause_after_ms=pause_sentence_ms,
                        confidence=0.5 if has_unmatched_quote else 1.0,
                        validation_state=ValidationState.OK,
                    )
                )
                seq += 1
                sub_idx += 1

        # 调整段内与段尾停顿
        for i, seg in enumerate(para_segs):
            if i == len(para_segs) - 1:
                seg.pause_after_ms = pause_paragraph_ms
            else:
                next_seg = para_segs[i + 1]
                if seg.seg_type != next_seg.seg_type:
                    seg.pause_after_ms = pause_speaker_switch_ms
                else:
                    seg.pause_after_ms = pause_sentence_ms

        segments.extend(para_segs)

    return segments
