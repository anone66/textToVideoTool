"""简体中文小说导入、编码自动识别、分章与文本清洗（含 Fish 冲突符转义）。"""

from __future__ import annotations

import re
from dataclasses import dataclass
from pathlib import Path

from charset_normalizer import from_bytes

from novelvoice.core.models import Chapter, ChapterStatus

DEFAULT_CHAPTER_PATTERN = (
    r"^\s*(?:第[零一二三四五六七八九十百千万两0-9]+[章节回](?:[\s\u3000:：、.\-—].*)?|"
    r"(?:序章|序幕|楔子|引子|尾声|番外|后记|完本感言)(?:[\s\u3000:：、.\-—].*)?)$"
)
DEFAULT_VOLUME_PATTERN = (
    r"^\s*(?:第[零一二三四五六七八九十百千万两0-9]+[卷部集篇](?:[\s\u3000:：、.\-—].*)?)$"
)

_ZERO_WIDTH_RE = re.compile(r"[\u200b\u200c\u200d\u2060\ufeff]")
_MD_BOLD_RE = re.compile(r"\*\*(.+?)\*\*|__(.+?)__")
_MD_LINE_PREFIX_RE = re.compile(r"^(?:#{1,6}\s+|>\s+|[-*+]\s+)")
_RESERVED_TOKEN_RE = re.compile(r"<\|[^|>]*\|>|<\||\|>")
_MULTI_BLANK_RE = re.compile(r"\n{3,}")


@dataclass
class ChapterDraft:
    index: int
    volume_name: str
    title: str
    raw_text: str
    clean_text: str
    char_count: int


def detect_and_decode(raw_bytes: bytes, encoding_override: str | None = None) -> tuple[str, str]:
    """检测并解码简体中文小说文本，返回 (文本内容, 使用的编码名)。"""
    if encoding_override:
        return raw_bytes.decode(encoding_override, errors="replace"), encoding_override

    if raw_bytes.startswith(b"\xef\xbb\xbf"):
        return raw_bytes.decode("utf-8-sig"), "utf-8-sig"
    if raw_bytes.startswith((b"\xff\xfe", b"\xfe\xff")):
        return raw_bytes.decode("utf-16"), "utf-16"

    # 优先严格尝试 UTF-8
    try:
        return raw_bytes.decode("utf-8"), "utf-8"
    except UnicodeDecodeError:
        pass

    # 简中 TXT 最常见的 GB18030（严格超集，兼容 GBK/GB2312）
    try:
        return raw_bytes.decode("gb18030"), "gb18030"
    except UnicodeDecodeError:
        pass

    best = from_bytes(raw_bytes).best()
    if best is not None:
        return str(best), best.encoding

    return raw_bytes.decode("utf-8", errors="replace"), "utf-8-replace"


def escape_fish_conflicts(text: str) -> str:
    """转义原文中会被 Fish Audio 误识别为指令/保留符/Markdown 的字符。"""
    s = _RESERVED_TOKEN_RE.sub("", text)
    s = s.replace("[", "【").replace("]", "】")
    s = s.replace("<", "〈").replace(">", "〉")
    s = _MD_BOLD_RE.sub(lambda m: m.group(1) or m.group(2) or "", s)
    lines = [_MD_LINE_PREFIX_RE.sub("", line) for line in s.split("\n")]
    return "\n".join(lines)


def clean_novel_text(
    text: str,
    *,
    ad_patterns: list[str] | None = None,
    remove_ads: bool = True,
) -> tuple[str, list[str]]:
    """清洗文本并返回 (清洗后文本, 被过滤的广告行列表)。"""
    normalized = text.replace("\r\n", "\n").replace("\r", "\n")
    normalized = _ZERO_WIDTH_RE.sub("", normalized)

    compiled_ads = [re.compile(p, re.IGNORECASE) for p in (ad_patterns or [])] if remove_ads else []
    kept_lines: list[str] = []
    removed_lines: list[str] = []

    for raw_line in normalized.split("\n"):
        line = raw_line.strip().strip("\u3000")
        if not line:
            kept_lines.append("")
            continue
        if compiled_ads and any(rx.search(line) for rx in compiled_ads):
            removed_lines.append(line)
            continue
        kept_lines.append(line)

    joined = "\n".join(kept_lines)
    joined = _MULTI_BLANK_RE.sub("\n\n", joined).strip()
    cleaned = escape_fish_conflicts(joined)
    return cleaned, removed_lines


def split_chapters(
    text: str,
    *,
    pattern: str = DEFAULT_CHAPTER_PATTERN,
    volume_pattern: str = DEFAULT_VOLUME_PATTERN,
    ad_patterns: list[str] | None = None,
    remove_ads: bool = True,
) -> list[ChapterDraft]:
    """按正则识别卷/章标题，返回待导入的章节草稿列表。"""
    normalized = text.replace("\r\n", "\n").replace("\r", "\n")
    chapter_rx = re.compile(pattern)
    volume_rx = re.compile(volume_pattern) if volume_pattern else None

    raw_sections: list[tuple[str, str, list[str]]] = []
    current_volume = ""
    current_title: str | None = None
    buffer: list[str] = []

    for line in normalized.split("\n"):
        stripped = line.strip().strip("\u3000")
        if volume_rx and stripped and len(stripped) <= 45 and volume_rx.match(stripped):
            # 如果前面已有章节正文，先封存
            if current_title is not None and any(x.strip() for x in buffer):
                raw_sections.append((current_volume, current_title, buffer))
                buffer = []
                current_title = None
            current_volume = stripped
            continue

        if stripped and len(stripped) <= 50 and chapter_rx.match(stripped):
            if current_title is not None:
                raw_sections.append((current_volume, current_title, buffer))
            elif any(x.strip() for x in buffer):
                raw_sections.append((current_volume, "序言", buffer))
            current_title = stripped
            buffer = []
        else:
            buffer.append(line)

    if current_title is not None:
        raw_sections.append((current_volume, current_title, buffer))
    elif any(x.strip() for x in buffer):
        raw_sections.append((current_volume, "第1章 正文", buffer))

    drafts: list[ChapterDraft] = []
    idx = 1
    for vol, title, lines in raw_sections:
        raw_body = "\n".join(lines).strip()
        if not raw_body:
            continue
        clean_body, _ = clean_novel_text(raw_body, ad_patterns=ad_patterns, remove_ads=remove_ads)
        if not clean_body:
            continue
        clean_title = escape_fish_conflicts(title.strip())
        drafts.append(
            ChapterDraft(
                index=idx,
                volume_name=vol,
                title=clean_title,
                raw_text=raw_body,
                clean_text=clean_body,
                char_count=len(clean_body.replace("\n", "")),
            )
        )
        idx += 1

    return drafts


def import_txt_file(
    file_path: Path,
    *,
    encoding_override: str | None = None,
    pattern: str = DEFAULT_CHAPTER_PATTERN,
    volume_pattern: str = DEFAULT_VOLUME_PATTERN,
    ad_patterns: list[str] | None = None,
) -> tuple[str, list[ChapterDraft]]:
    """读取 TXT 文件并自动分章，返回 (检测编码, 章节草稿列表)。"""
    raw_bytes = file_path.read_bytes()
    text, enc = detect_and_decode(raw_bytes, encoding_override=encoding_override)
    drafts = split_chapters(
        text,
        pattern=pattern,
        volume_pattern=volume_pattern,
        ad_patterns=ad_patterns,
    )
    return enc, drafts


def drafts_to_chapters(drafts: list[ChapterDraft], start_index: int = 1) -> list[Chapter]:
    chapters: list[Chapter] = []
    for offset, d in enumerate(drafts):
        idx = start_index + offset
        chapters.append(
            Chapter(
                id=f"c{idx:04d}",
                volume_name=d.volume_name,
                chapter_index=idx,
                title=d.title,
                raw_text=d.raw_text,
                clean_text=d.clean_text,
                char_count=d.char_count,
                status=ChapterStatus.RAW,
            )
        )
    return chapters
