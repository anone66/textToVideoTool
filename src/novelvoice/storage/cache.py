"""单句音频内容寻址缓存（SHA-256），天然支持增量修改与断点续传。"""

from __future__ import annotations

import hashlib
import shutil
from pathlib import Path


def compute_clip_cache_key(
    *,
    rendered_text: str,
    reference_id: str,
    fish_model: str,
    speed: float,
    volume_db: float,
    latency: str,
    normalize: bool,
    audio_format: str,
    mp3_bitrate: int,
    sample_rate: int,
    dict_hash: str = "",
    temperature: float | None = None,
    top_p: float | None = None,
) -> str:
    parts = [
        rendered_text,
        reference_id,
        fish_model,
        f"{speed:.2f}:{volume_db:.1f}:{latency}:{int(normalize)}",
        f"{audio_format}:{mp3_bitrate}:{sample_rate}",
        dict_hash,
    ]
    if temperature is not None or top_p is not None:
        t_val = 0.65 if temperature is None else float(temperature)
        p_val = 0.70 if top_p is None else float(top_p)
        parts.append(f"t={t_val:.2f}:p={p_val:.2f}")
    raw = "|".join(parts)
    return hashlib.sha256(raw.encode("utf-8")).hexdigest()


class ClipCache:
    """按 SHA-256 分片目录管理单句合成缓存文件。"""

    def __init__(self, cache_root: Path) -> None:
        self.cache_root = cache_root
        self.cache_root.mkdir(parents=True, exist_ok=True)

    def path_for(self, cache_key: str, ext: str = "mp3") -> Path:
        subdir = self.cache_root / cache_key[:2]
        return subdir / f"{cache_key}.{ext.lstrip('.')}"

    def get(self, cache_key: str, ext: str = "mp3") -> Path | None:
        path = self.path_for(cache_key, ext)
        if path.is_file() and path.stat().st_size > 0:
            return path
        return None

    def put_bytes(self, cache_key: str, audio_bytes: bytes, ext: str = "mp3") -> Path:
        path = self.path_for(cache_key, ext)
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp = path.with_suffix(f".{ext}.tmp")
        tmp.write_bytes(audio_bytes)
        tmp.replace(path)
        return path

    def delete(self, cache_key: str, ext: str = "mp3") -> None:
        path = self.path_for(cache_key, ext)
        path.unlink(missing_ok=True)

    def total_size_bytes(self) -> int:
        if not self.cache_root.exists():
            return 0
        return sum(p.stat().st_size for p in self.cache_root.rglob("*") if p.is_file())

    def clear_all(self) -> None:
        if self.cache_root.exists():
            shutil.rmtree(self.cache_root)
        self.cache_root.mkdir(parents=True, exist_ok=True)
