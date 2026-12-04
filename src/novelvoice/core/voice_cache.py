"""Fish Audio 音色库 5 分钟本地缓存（内存 + 磁盘 JSON 持久化，避免重复搜索）。"""

from __future__ import annotations

import json
import logging
import time
from dataclasses import asdict
from pathlib import Path
from typing import Any

from novelvoice.core.fish_client import FishVoiceModel

logger = logging.getLogger(__name__)


class VoiceLibraryCache:
    """按 (关键词, 语言, 是否仅看我的) 缓存音色列表，默认有效期 300 秒（5 分钟）。"""

    def __init__(self, cache_file: Path | None = None, ttl_sec: float = 300.0) -> None:
        self.cache_file = cache_file
        self.ttl_sec = max(1.0, float(ttl_sec))
        self._entries: dict[str, dict[str, Any]] = {}
        self._load_disk()

    @staticmethod
    def _make_key(query: str, language: str, self_only: bool) -> str:
        return f"{query.strip().lower()}|{language.strip().lower()}|{int(self_only)}"

    def _load_disk(self) -> None:
        if not self.cache_file or not self.cache_file.is_file():
            return
        try:
            raw = json.loads(self.cache_file.read_text(encoding="utf-8"))
            if isinstance(raw, dict):
                now = time.time()
                self._entries = {
                    k: v
                    for k, v in raw.items()
                    if isinstance(v, dict) and now - float(v.get("ts", 0.0)) < self.ttl_sec
                }
        except Exception as exc:
            logger.debug("加载音色库缓存失败（忽略）：%s", exc)
            self._entries = {}

    def _save_disk(self) -> None:
        if not self.cache_file:
            return
        try:
            self.cache_file.parent.mkdir(parents=True, exist_ok=True)
            tmp = self.cache_file.with_suffix(".tmp")
            tmp.write_text(json.dumps(self._entries, ensure_ascii=False), encoding="utf-8")
            tmp.replace(self.cache_file)
        except Exception as exc:
            logger.debug("保存音色库缓存失败（忽略）：%s", exc)

    def get(
        self,
        query: str,
        *,
        language: str = "zh",
        self_only: bool = False,
        now: float | None = None,
    ) -> tuple[int, list[FishVoiceModel], float] | None:
        """命中且未过期时返回 (total, items, 剩余有效秒数)，否则返回 None。"""
        key = self._make_key(query, language, self_only)
        entry = self._entries.get(key)
        if not entry:
            return None
        cur = time.time() if now is None else now
        age = cur - float(entry.get("ts", 0.0))
        if age < 0 or age >= self.ttl_sec:
            self._entries.pop(key, None)
            return None
        items = [FishVoiceModel(**item) for item in entry.get("items") or []]
        return int(entry.get("total", len(items))), items, max(0.0, self.ttl_sec - age)

    def put(
        self,
        query: str,
        *,
        language: str = "zh",
        self_only: bool = False,
        total: int,
        items: list[FishVoiceModel],
        now: float | None = None,
    ) -> None:
        key = self._make_key(query, language, self_only)
        self._entries[key] = {
            "ts": time.time() if now is None else now,
            "total": int(total),
            "items": [asdict(v) for v in items],
        }
        self._save_disk()

    def clear(self) -> None:
        self._entries.clear()
        if self.cache_file and self.cache_file.exists():
            self.cache_file.unlink(missing_ok=True)
