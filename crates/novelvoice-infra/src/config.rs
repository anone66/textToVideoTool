//! 全局配置持久化与资源目录（模型列表 / 标签白名单 / LLM 预设 / 提示词模板）加载。

use novelvoice_domain::{AppConfig, BgmTrack, VoiceBookmark};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use thiserror::Error;
use tracing::warn;

use crate::paths::PortablePaths;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON 解析错误: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone)]
pub struct ResourceCatalog {
    pub paths: PortablePaths,
    pub fish_models_data: Value,
    pub fish_tags_data: Value,
    pub llm_presets_data: Value,
    pub image_presets_data: Value,
    pub visual_styles_data: Value,
    pub chapter_patterns_data: Value,
}

impl ResourceCatalog {
    pub fn load(paths: PortablePaths) -> Result<Self, ConfigError> {
        let fish_models_data = Self::load_json(&paths.resources_dir, "fish_models.json")?;
        let fish_tags_data = Self::load_json(&paths.resources_dir, "fish_tags.json")?;
        let llm_presets_data = Self::load_json(&paths.resources_dir, "llm_presets.json")?;
        let image_presets_data = Self::load_json(&paths.resources_dir, "image_presets.json")
            .unwrap_or_else(|_| serde_json::json!({ "presets": [] }));
        let visual_styles_data = Self::load_json(&paths.resources_dir, "visual_styles.json")
            .unwrap_or_else(|_| serde_json::json!({ "styles": [] }));
        let chapter_patterns_data = Self::load_json(&paths.resources_dir, "chapter_patterns.json")?;
        Ok(Self {
            paths,
            fish_models_data,
            fish_tags_data,
            llm_presets_data,
            image_presets_data,
            visual_styles_data,
            chapter_patterns_data,
        })
    }

    fn load_json(resources_dir: &Path, filename: &str) -> Result<Value, ConfigError> {
        let target = resources_dir.join("config").join(filename);
        let text = fs::read_to_string(target)?;
        Ok(serde_json::from_str(&text)?)
    }

    pub fn fish_models(&self) -> Vec<Value> {
        self.fish_models_data
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    pub fn get_fish_model_info(&self, model_id: &str) -> Option<Value> {
        let models = self.fish_models();
        if let Some(m) = models
            .iter()
            .find(|m| m.get("id").and_then(Value::as_str) == Some(model_id))
        {
            return Some(m.clone());
        }
        // 绝不静默回退到付费模型，兜底使用 s3-pro-free
        models
            .iter()
            .find(|m| m.get("id").and_then(Value::as_str) == Some("s3-pro-free"))
            .or_else(|| models.first())
            .cloned()
    }

    pub fn valid_fish_model_ids(&self) -> HashSet<String> {
        self.fish_models()
            .into_iter()
            .filter_map(|m| m.get("id").and_then(Value::as_str).map(String::from))
            .collect()
    }

    fn string_set(&self, key: &str) -> HashSet<String> {
        self.fish_tags_data
            .get(key)
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn emotions(&self) -> HashSet<String> {
        self.string_set("emotions")
    }

    pub fn tones(&self) -> HashSet<String> {
        self.string_set("tones")
    }

    pub fn sfx(&self) -> HashSet<String> {
        self.string_set("sfx")
    }

    pub fn pauses(&self) -> HashSet<String> {
        self.string_set("pauses")
    }

    pub fn scoped_tags(&self) -> HashSet<String> {
        self.string_set("scoped_tags")
    }

    pub fn bgm_moods(&self) -> HashSet<String> {
        self.string_set("bgm_moods")
    }

    pub fn llm_presets(&self) -> Vec<Value> {
        self.llm_presets_data
            .get("presets")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    pub fn image_presets(&self) -> Vec<Value> {
        self.image_presets_data
            .get("presets")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    pub fn visual_styles(&self) -> Vec<Value> {
        self.visual_styles_data
            .get("styles")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    pub fn resolve_visual_style_prompt(&self, preset_id: &str, custom_prompt: &str) -> String {
        let trimmed = custom_prompt.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
        self.visual_styles()
            .iter()
            .find(|s| s.get("id").and_then(Value::as_str) == Some(preset_id))
            .and_then(|s| s.get("prompt").and_then(Value::as_str))
            .unwrap_or("精致国风动漫厚涂插画，电影级光影构图，人物面部精致稳定，色彩浓郁细腻，无文字水印")
            .to_string()
    }

    pub fn ad_patterns(&self) -> Vec<String> {
        self.chapter_patterns_data
            .get("ad_patterns")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn is_reasoning_model(&self, model_name: &str) -> bool {
        let lower = model_name.to_ascii_lowercase();
        if lower.contains("reasoner") || lower.starts_with("o1") || lower.starts_with("o3") {
            return true;
        }
        self.llm_presets().iter().any(|preset| {
            preset
                .get("reasoning_models")
                .and_then(Value::as_array)
                .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(model_name)))
        })
    }

    pub fn load_prompt(&self, name: &str) -> Result<String, ConfigError> {
        let custom = self.paths.prompts_dir().join(format!("{name}.txt"));
        if custom.is_file() {
            return Ok(fs::read_to_string(custom)?);
        }
        let builtin = self
            .paths
            .resources_dir
            .join("prompts")
            .join(format!("{name}.txt"));
        Ok(fs::read_to_string(builtin)?)
    }
}

#[derive(Debug, Clone)]
pub struct ConfigStore {
    pub paths: PortablePaths,
}

impl ConfigStore {
    pub fn new(paths: PortablePaths) -> Self {
        Self { paths }
    }

    fn atomic_write_json<T: serde::Serialize + ?Sized>(
        &self,
        target: &Path,
        value: &T,
    ) -> Result<(), ConfigError> {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = target.with_extension("tmp");
        let text = serde_json::to_string_pretty(value)?;
        fs::write(&tmp, text.as_bytes())?;
        fs::rename(&tmp, target)?;
        Ok(())
    }

    pub fn load_config(&self) -> AppConfig {
        let cfg_file = self.paths.config_file();
        if !cfg_file.is_file() {
            let cfg = AppConfig::default();
            let _ = self.save_config(&cfg);
            return cfg;
        }
        match fs::read_to_string(&cfg_file)
            .map_err(ConfigError::from)
            .and_then(|s| serde_json::from_str::<AppConfig>(&s).map_err(ConfigError::from))
        {
            Ok(cfg) => cfg,
            Err(exc) => {
                warn!("配置文件解析失败，使用默认配置并备份原文件: {exc}");
                let backup = cfg_file.with_extension("json.bak");
                let _ = fs::rename(&cfg_file, backup);
                let cfg = AppConfig::default();
                let _ = self.save_config(&cfg);
                cfg
            }
        }
    }

    pub fn save_config(&self, config: &AppConfig) -> Result<(), ConfigError> {
        self.atomic_write_json(&self.paths.config_file(), config)
    }

    pub fn load_voice_bookmarks(&self) -> Vec<VoiceBookmark> {
        let file = self.paths.voices_file();
        if !file.is_file() {
            return Vec::new();
        }
        fs::read_to_string(&file)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<VoiceBookmark>>(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_voice_bookmarks(&self, bookmarks: &[VoiceBookmark]) -> Result<(), ConfigError> {
        self.atomic_write_json(&self.paths.voices_file(), bookmarks)
    }

    pub fn load_bgm_tracks(&self) -> Vec<BgmTrack> {
        let file = self.paths.bgm_index_file();
        if !file.is_file() {
            return Vec::new();
        }
        fs::read_to_string(&file)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<BgmTrack>>(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_bgm_tracks(&self, tracks: &[BgmTrack]) -> Result<(), ConfigError> {
        self.atomic_write_json(&self.paths.bgm_index_file(), tracks)
    }
}
