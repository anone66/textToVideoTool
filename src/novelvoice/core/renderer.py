"""IR → Fish Audio 语法渲染器（按模型特性输出与降级 + 发音词典子集匹配）。"""

from __future__ import annotations

import hashlib
import json
import re
from dataclasses import dataclass

from novelvoice.core.models import DictEntry, Segment, SegmentType, VoiceAssignment
from novelvoice.infra.config import ResourceCatalog

_OUTER_QUOTES_PAIRS = [("“", "”"), ("「", "」"), ("『", "』"), ('"', '"')]
_SPEAKABLE_CHAR_RE = re.compile(r"[\u4e00-\u9fffA-Za-z0-9]")
_SCOPED_PAIR_RE = re.compile(r"<(whisper|emphasis|soft|fast|slow|stress|forceful)>(.*?)</\1>", re.DOTALL | re.IGNORECASE)
_PARA_KEY_RE = re.compile(r"-(p\d+)-")
_STRONG_END_PUNCT_RE = re.compile(r"[。！？!?…；;][”’」』》）\]】]*$")


def extract_paragraph_key(segment_id: str) -> str | None:
    """从标准片段 ID（如 c0001-p002-s01）提取段落键（p002）；非标准 ID 返回 None。"""
    m = _PARA_KEY_RE.search(segment_id or "")
    return m.group(1) if m else None

_S2_SCOPED_DOWNGRADE = {
    "whisper": "[whispering]",
    "emphasis": "[emphasis]",
    "soft": "[soft tone]",
    "fast": "[in a hurry tone]",
    "slow": "[calm]",
    "stress": "[emphasis]",
    "forceful": "[confident]",
}


@dataclass
class RenderedPayload:
    text: str
    utf8_bytes: int
    inline_dict_items: list[dict[str, object]]
    dict_hash: str
    is_speakable: bool


def strip_outer_quotes(text: str) -> str:
    s = text.strip()
    for left, right in _OUTER_QUOTES_PAIRS:
        if len(s) >= 2 and s.startswith(left) and s.endswith(right):
            inner = s[len(left) : -len(right)].strip()
            if inner:
                return inner
    return s


def is_speakable_text(text: str) -> bool:
    """检查是否包含至少一个可朗读字符（汉字/字母/数字），纯标点返回 False。"""
    # 剥离可能存在的控制标签后再判断
    no_tags = re.sub(r"\[[^\]]*\]|</?[a-zA-Z_-]+>", "", text)
    return bool(_SPEAKABLE_CHAR_RE.search(no_tags))


def _downgrade_scoped_tags(text: str) -> str:
    def _rep(match: re.Match[str]) -> str:
        tag = match.group(1).lower()
        inner = match.group(2)
        prefix = _S2_SCOPED_DOWNGRADE.get(tag, "")
        return f"{prefix} {inner}".strip() if prefix else inner

    return _SCOPED_PAIR_RE.sub(_rep, text)


def match_pronunciation_dict(text: str, entries: list[DictEntry]) -> tuple[list[dict[str, object]], str]:
    """仅提取在当前片段中实际命中的发音词典条目，减小请求体并计算哈希。"""
    matched: list[dict[str, object]] = []
    for entry in entries:
        if entry.key_text and entry.key_text in text:
            matched.append(
                {
                    "key": entry.key_text,
                    "value": entry.value_text,
                    "type": entry.entry_type,
                    "case_sensitive": False,
                }
            )
    if not matched:
        return [], ""
    matched.sort(key=lambda x: str(x["key"]))
    digest = hashlib.sha256(json.dumps(matched, ensure_ascii=False).encode("utf-8")).hexdigest()[:16]
    return matched[:5000], digest


def compute_scene_carry_emotions(
    segments: list[Segment],
    catalog: ResourceCatalog,
    *,
    max_neutral_span: int = 2,
) -> dict[str, str]:
    """为同一场景内被情绪片段包围的「空白旁白/续句」推算温和的情绪延续锚点，防止情感断崖式归零。"""
    valid_emotions = catalog.emotions
    carry: dict[str, str] = {}
    active_emotion = ""
    neutral_run = 0

    for seg in segments:
        if seg.seg_type in (SegmentType.SCENE_BREAK, SegmentType.TITLE):
            active_emotion = ""
            neutral_run = 0
            continue

        em = (seg.emotion or "").strip().lower()
        has_dir = bool((seg.direction or "").strip())

        if em in valid_emotions:
            active_emotion = "" if em in ("calm", "relaxed", "indifferent") else em
            neutral_run = 0
            continue

        if has_dir:
            # 已有显式中文 direction 时不覆盖，但重置中性计数避免切断场景情绪
            neutral_run = 0
            continue

        if active_emotion and neutral_run < max_neutral_span:
            carry[seg.id] = active_emotion
            neutral_run += 1
        else:
            active_emotion = ""
            neutral_run = 0

    return carry


def render_segment_for_fish(
    segment: Segment,
    *,
    fish_model: str,
    catalog: ResourceCatalog,
    voice_assignment: VoiceAssignment | None = None,
    dict_entries: list[DictEntry] | None = None,
    strip_dialogue_quotes: bool = True,
    max_tags: int = 3,
    carry_emotion: str = "",
) -> RenderedPayload:
    """将单个 IR Segment 渲染为指定 Fish 模型可执行的最终文本与内联词典。"""
    if segment.seg_type == SegmentType.SCENE_BREAK:
        return RenderedPayload(text="", utf8_bytes=0, inline_dict_items=[], dict_hash="", is_speakable=False)

    body = (segment.annotated_text or segment.raw_text).strip()
    if strip_dialogue_quotes and segment.seg_type == SegmentType.DIALOGUE:
        body = strip_outer_quotes(body)

    if not is_speakable_text(body):
        return RenderedPayload(text="", utf8_bytes=0, inline_dict_items=[], dict_hash="", is_speakable=False)

    model_info = catalog.get_fish_model_info(fish_model)
    if not model_info.get("supports_scoped_tags", True):
        body = _downgrade_scoped_tags(body)

    # 拼装前置控制标签（受 max_tags 上限约束）
    prefix_tags: list[str] = []

    if segment.sfx_before and segment.sfx_before in catalog.sfx:
        prefix_tags.append(f"[{segment.sfx_before}]")

    # 优先使用 direction；无 direction 时使用显式 emotion，其次使用场景延续 carry_emotion；可叠加角色默认风格
    direction_parts: list[str] = []
    if voice_assignment and voice_assignment.default_direction.strip():
        direction_parts.append(voice_assignment.default_direction.strip())
    if segment.direction.strip():
        direction_parts.append(segment.direction.strip())

    eff_emotion = (segment.emotion or "").strip().lower()
    if eff_emotion not in catalog.emotions:
        eff_emotion = ""
    fallback_carry = carry_emotion.strip().lower()
    if fallback_carry not in catalog.emotions:
        fallback_carry = ""

    if direction_parts:
        combined_dir = "，".join(direction_parts).replace("[", "").replace("]", "")
        prefix_tags.append(f"[{combined_dir}]")
    elif eff_emotion:
        prefix_tags.append(f"[{eff_emotion}]")
    elif fallback_carry:
        prefix_tags.append(f"[{fallback_carry}]")

    prefix_tags = prefix_tags[:max_tags]
    rendered = f"{' '.join(prefix_tags)} {body}".strip() if prefix_tags else body

    # 词典匹配（包含项目词典与片段级 polyphones）
    all_dict: list[DictEntry] = list(dict_entries or [])
    for poly in segment.polyphones:
        if poly.word and poly.pinyin:
            all_dict.append(DictEntry(key_text=poly.word, entry_type="phoneme", value_text=poly.pinyin))

    inline_items, dict_hash = match_pronunciation_dict(rendered, all_dict)
    return RenderedPayload(
        text=rendered,
        utf8_bytes=len(rendered.encode("utf-8")),
        inline_dict_items=inline_items,
        dict_hash=dict_hash,
        is_speakable=True,
    )


def render_merged_segments_for_fish(
    segments: list[Segment],
    *,
    fish_model: str,
    catalog: ResourceCatalog,
    voice_assignment: VoiceAssignment | None = None,
    dict_entries: list[DictEntry] | None = None,
    strip_dialogue_quotes: bool = True,
    max_tags: int = 3,
    carry_emotions: dict[str, str] | None = None,
) -> RenderedPayload:
    """将一组相邻同角色片段渲染为单次连续 Fish Audio 请求文本（保留呼吸停顿与连续韵律）。"""
    if not segments:
        return RenderedPayload(text="", utf8_bytes=0, inline_dict_items=[], dict_hash="", is_speakable=False)
    if len(segments) == 1:
        seg = segments[0]
        return render_segment_for_fish(
            seg,
            fish_model=fish_model,
            catalog=catalog,
            voice_assignment=voice_assignment,
            dict_entries=dict_entries,
            strip_dialogue_quotes=strip_dialogue_quotes,
            max_tags=max_tags,
            carry_emotion=(carry_emotions or {}).get(seg.id, ""),
        )

    model_info = catalog.get_fish_model_info(fish_model)
    supports_scoped = bool(model_info.get("supports_scoped_tags", True))
    default_dir = (voice_assignment.default_direction.strip() if voice_assignment else "")

    pieces: list[str] = []
    prev_cue = ""
    all_dict: list[DictEntry] = list(dict_entries or [])

    for idx, seg in enumerate(segments):
        body = (seg.annotated_text or seg.raw_text).strip()
        if strip_dialogue_quotes and seg.seg_type == SegmentType.DIALOGUE:
            body = strip_outer_quotes(body)
        if not is_speakable_text(body):
            continue
        if not supports_scoped:
            body = _downgrade_scoped_tags(body)

        for poly in seg.polyphones:
            if poly.word and poly.pinyin:
                all_dict.append(DictEntry(key_text=poly.word, entry_type="phoneme", value_text=poly.pinyin))

        seg_tags: list[str] = []
        if seg.sfx_before and seg.sfx_before in catalog.sfx:
            seg_tags.append(f"[{seg.sfx_before}]")

        seg_dir = seg.direction.strip()
        seg_em = (seg.emotion or "").strip().lower()
        if seg_em not in catalog.emotions:
            seg_em = ""
        carry_em = ((carry_emotions or {}).get(seg.id, "")).strip().lower()
        if carry_em not in catalog.emotions:
            carry_em = ""

        # 首句带入角色默认表演基调；后续句仅在表演指令/情绪发生变化时再补充，避免重复打断韵律
        dir_parts: list[str] = []
        if idx == 0 and default_dir:
            dir_parts.append(default_dir)
        if seg_dir:
            dir_parts.append(seg_dir)

        cue = ""
        if dir_parts:
            cue = "，".join(dir_parts).replace("[", "").replace("]", "")
        elif seg_em:
            cue = seg_em
        elif idx == 0 and carry_em:
            cue = carry_em

        if cue and cue != prev_cue:
            seg_tags.append(f"[{cue}]")
            prev_cue = cue

        seg_tags = seg_tags[:max_tags]
        seg_text = f"{' '.join(seg_tags)} {body}".strip() if seg_tags else body

        if pieces:
            prev_seg = segments[idx - 1]
            prev_pk = extract_paragraph_key(prev_seg.id)
            cur_pk = extract_paragraph_key(seg.id)
            cross_para = (
                (prev_pk is not None and cur_pk is not None and prev_pk != cur_pk)
                or prev_seg.pause_after_ms >= 500
            )
            if cross_para:
                pieces.append("\n[long-break]\n")
            elif _STRONG_END_PUNCT_RE.search((prev_seg.raw_text or "").strip()):
                pieces.append(" [break] ")
            else:
                # 同一超长句在逗号处拆开的两半合并时不再硬插 [break]，恢复自然连读
                pieces.append("")
        pieces.append(seg_text)

    if not pieces:
        return RenderedPayload(text="", utf8_bytes=0, inline_dict_items=[], dict_hash="", is_speakable=False)

    rendered = "".join(pieces).strip()
    inline_items, dict_hash = match_pronunciation_dict(rendered, all_dict)
    return RenderedPayload(
        text=rendered,
        utf8_bytes=len(rendered.encode("utf-8")),
        inline_dict_items=inline_items,
        dict_hash=dict_hash,
        is_speakable=True,
    )
