"""全局配置持久化与资源目录（模型列表/标签白名单/预设/提示词）加载。"""

from __future__ import annotations

import json
import logging
from pathlib import Path
from typing import Any

from novelvoice.core.models import AppConfig, BgmTrack, VoiceBookmark
from novelvoice.infra.paths import PortablePaths

logger = logging.getLogger(__name__)


class ResourceCatalog:
    """加载 resources/config 与 resources/prompts 中的可更新静态配置。"""

    def __init__(self, paths: PortablePaths) -> None:
        self.paths = paths
        self.fish_models_data = self._load_json("fish_models.json")
        self.fish_tags_data = self._load_json("fish_tags.json")
        self.llm_presets_data = self._load_json("llm_presets.json")
        self.chapter_patterns_data = self._load_json("chapter_patterns.json")

    def _load_json(self, filename: str) -> dict[str, Any]:
        target = self.paths.resources_dir / "config" / filename
        with target.open("r", encoding="utf-8") as f:
            return json.load(f)

    @property
    def fish_models(self) -> list[dict[str, Any]]:
        return list(self.fish_models_data.get("models", []))

    def get_fish_model_info(self, model_id: str) -> dict[str, Any]:
        for m in self.fish_models:
            if m["id"] == model_id:
                return m
        # 绝不静默回退到付费模型，兜底使用 s3-pro-free
        for m in self.fish_models:
            if m["id"] == "s3-pro-free":
                return m
        return self.fish_models[0]

    def valid_fish_model_ids(self) -> set[str]:
        return {m["id"] for m in self.fish_models}

    @property
    def emotions(self) -> set[str]:
        return set(self.fish_tags_data.get("emotions", []))

    @property
    def tones(self) -> set[str]:
        return set(self.fish_tags_data.get("tones", []))

    @property
    def sfx(self) -> set[str]:
        return set(self.fish_tags_data.get("sfx", []))

    @property
    def pauses(self) -> set[str]:
        return set(self.fish_tags_data.get("pauses", []))

    @property
    def scoped_tags(self) -> set[str]:
        return set(self.fish_tags_data.get("scoped_tags", []))

    @property
    def bgm_moods(self) -> set[str]:
        return set(self.fish_tags_data.get("bgm_moods", []))

    @property
    def llm_presets(self) -> list[dict[str, Any]]:
        return list(self.llm_presets_data.get("presets", []))

    def is_reasoning_model(self, model_name: str) -> bool:
        lower = model_name.lower()
        if "reasoner" in lower or lower.startswith(("o1", "o3")):
            return True
        for preset in self.llm_presets:
            if model_name in preset.get("reasoning_models", []):
                return True
        return False

    def load_prompt(self, name: str) -> str:
        """优先加载用户自定义 data/prompts/<name>.txt，否则加载内置默认模板。"""
        custom = self.paths.prompts_dir / f"{name}.txt"
        if custom.is_file():
            return custom.read_text(encoding="utf-8")
        builtin = self.paths.resources_dir / "prompts" / f"{name}.txt"
        return builtin.read_text(encoding="utf-8")


class ConfigStore:
    """读写全局 config.json、voices.json 与 bgm_index.json。"""

    def __init__(self, paths: PortablePaths) -> None:
        self.paths = paths

    def load_config(self) -> AppConfig:
        if not self.paths.config_file.is_file():
            cfg = AppConfig()
            self.save_config(cfg)
            return cfg
        try:
            raw = json.loads(self.paths.config_file.read_text(encoding="utf-8"))
            return AppConfig.model_validate(raw)
        except Exception as exc:
            logger.warning("配置文件解析失败，使用默认配置并备份原文件: %s", exc)
            backup = self.paths.config_file.with_suffix(".json.bak")
            self.paths.config_file.replace(backup)
            cfg = AppConfig()
            self.save_config(cfg)
            return cfg

    def save_config(self, config: AppConfig) -> None:
        self.paths.data_dir.mkdir(parents=True, exist_ok=True)
        tmp = self.paths.config_file.with_suffix(".tmp")
        tmp.write_text(config.model_dump_json(indent=2), encoding="utf-8")
        tmp.replace(self.paths.config_file)

    def load_voice_bookmarks(self) -> list[VoiceBookmark]:
        if not self.paths.voices_file.is_file():
            return []
        try:
            data = json.loads(self.paths.voices_file.read_text(encoding="utf-8"))
            return [VoiceBookmark.model_validate(item) for item in data]
        except Exception as exc:
            logger.warning("读取收藏音色失败: %s", exc)
            return []

    def save_voice_bookmarks(self, bookmarks: list[VoiceBookmark]) -> None:
        payload = [b.model_dump(mode="json") for b in bookmarks]
        tmp = self.paths.voices_file.with_suffix(".tmp")
        tmp.write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")
        tmp.replace(self.paths.voices_file)

    def load_bgm_tracks(self) -> list[BgmTrack]:
        if not self.paths.bgm_index_file.is_file():
            return []
        try:
            data = json.loads(self.paths.bgm_index_file.read_text(encoding="utf-8"))
            return [BgmTrack.model_validate(item) for item in data]
        except Exception as exc:
            logger.warning("读取 BGM 索引失败: %s", exc)
            return []

    def save_bgm_tracks(self, tracks: list[BgmTrack]) -> None:
        self.paths.bgm_dir.mkdir(parents=True, exist_ok=True)
        payload = [t.model_dump(mode="json") for t in tracks]
        tmp = self.paths.bgm_index_file.with_suffix(".tmp")
        tmp.write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")
        tmp.replace(self.paths.bgm_index_file)
