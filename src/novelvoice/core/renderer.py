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


def render_segment_for_fish(
    segment: Segment,
    *,
    fish_model: str,
    catalog: ResourceCatalog,
    voice_assignment: VoiceAssignment | None = None,
    dict_entries: list[DictEntry] | None = None,
    strip_dialogue_quotes: bool = True,
    max_tags: int = 3,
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

    # 优先使用 direction；无 direction 时使用 emotion；可叠加角色默认风格
    direction_parts: list[str] = []
    if voice_assignment and voice_assignment.default_direction.strip():
        direction_parts.append(voice_assignment.default_direction.strip())
    if segment.direction.strip():
        direction_parts.append(segment.direction.strip())

    if direction_parts:
        combined_dir = "，".join(direction_parts).replace("[", "").replace("]", "")
        prefix_tags.append(f"[{combined_dir}]")
    elif segment.emotion and segment.emotion in catalog.emotions:
        prefix_tags.append(f"[{segment.emotion}]")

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
