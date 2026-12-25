//! 全局配置持久化与资源目录（模型列表 / 标签白名单 / LLM 预设 / 提示词模板）加载。

use novelvoice_domain::{AppConfig, BgmTrack, VoiceBookmark};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;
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

#[derive(Debug)]
struct ParsedCatalogCache {
    fish_models: Vec<Value>,
    fish_models_by_id: HashMap<String, Value>,
    valid_fish_model_ids: HashSet<String>,
    emotions: HashSet<String>,
    tones: HashSet<String>,
    sfx: HashSet<String>,
    pauses: HashSet<String>,
    scoped_tags: HashSet<String>,
    bgm_moods: HashSet<String>,
    llm_presets: Vec<Value>,
    image_presets: Vec<Value>,
    visual_styles: Vec<Value>,
    ad_patterns: Vec<String>,
    reasoning_models: HashSet<String>,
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
    parsed: Arc<ParsedCatalogCache>,
}

impl ResourceCatalog {
    fn extract_string_set(data: &Value, key: &str) -> HashSet<String> {
        data.get(key)
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn load(paths: PortablePaths) -> Result<Self, ConfigError> {
        let fish_models_data = Self::load_json(&paths.resources_dir, "fish_models.json")?;
        let fish_tags_data = Self::load_json(&paths.resources_dir, "fish_tags.json")?;
        let llm_presets_data = Self::load_json(&paths.resources_dir, "llm_presets.json")?;
        let image_presets_data = Self::load_json(&paths.resources_dir, "image_presets.json")
            .unwrap_or_else(|_| serde_json::json!({ "presets": [] }));
        let visual_styles_data = Self::load_json(&paths.resources_dir, "visual_styles.json")
            .unwrap_or_else(|_| serde_json::json!({ "styles": [] }));
        let chapter_patterns_data = Self::load_json(&paths.resources_dir, "chapter_patterns.json")?;

        let fish_models: Vec<Value> = fish_models_data
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut fish_models_by_id = HashMap::with_capacity(fish_models.len());
        let mut valid_fish_model_ids = HashSet::with_capacity(fish_models.len());
        for m in &fish_models {
            if let Some(id) = m.get("id").and_then(Value::as_str) {
                fish_models_by_id.insert(id.to_string(), m.clone());
                valid_fish_model_ids.insert(id.to_string());
            }
        }
        let llm_presets: Vec<Value> = llm_presets_data
            .get("presets")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut reasoning_models = HashSet::new();
        for preset in &llm_presets {
            if let Some(arr) = preset.get("reasoning_models").and_then(Value::as_array) {
                for v in arr {
                    if let Some(s) = v.as_str() {
                        reasoning_models.insert(s.to_string());
                    }
                }
            }
        }
        let image_presets = image_presets_data
            .get("presets")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let visual_styles = visual_styles_data
            .get("styles")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let ad_patterns = chapter_patterns_data
            .get("ad_patterns")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();

        let parsed = Arc::new(ParsedCatalogCache {
            fish_models,
            fish_models_by_id,
            valid_fish_model_ids,
            emotions: Self::extract_string_set(&fish_tags_data, "emotions"),
            tones: Self::extract_string_set(&fish_tags_data, "tones"),
            sfx: Self::extract_string_set(&fish_tags_data, "sfx"),
            pauses: Self::extract_string_set(&fish_tags_data, "pauses"),
            scoped_tags: Self::extract_string_set(&fish_tags_data, "scoped_tags"),
            bgm_moods: Self::extract_string_set(&fish_tags_data, "bgm_moods"),
            llm_presets,
            image_presets,
            visual_styles,
            ad_patterns,
            reasoning_models,
        });

        Ok(Self {
            paths,
            fish_models_data,
            fish_tags_data,
            llm_presets_data,
            image_presets_data,
            visual_styles_data,
            chapter_patterns_data,
            parsed,
        })
    }

    fn load_json(resources_dir: &Path, filename: &str) -> Result<Value, ConfigError> {
        let target = resources_dir.join("config").join(filename);
        let text = fs::read_to_string(target)?;
        Ok(serde_json::from_str(&text)?)
    }

    pub fn fish_models(&self) -> Vec<Value> {
        self.parsed.fish_models.clone()
    }

    pub fn get_fish_model_info(&self, model_id: &str) -> Option<Value> {
        if let Some(m) = self.parsed.fish_models_by_id.get(model_id) {
            return Some(m.clone());
        }
        // 绝不静默回退到付费模型，兜底使用 s3-pro-free
        self.parsed
            .fish_models_by_id
            .get("s3-pro-free")
            .or_else(|| self.parsed.fish_models.first())
            .cloned()
    }

    /// Fish Audio 免费模型（如 `s3-pro-free`、`s2.1-pro-free`）不支持自定义 `prosody.speed` / `prosody.volume`，
    /// 传入非默认值会直接返回 HTTP 400。
    pub fn fish_model_supports_custom_prosody(&self, model_id: &str) -> bool {
        if let Some(info) = self.get_fish_model_info(model_id) {
            if let Some(supported) = info.get("supports_custom_prosody").and_then(Value::as_bool) {
                return supported;
            }
            if info.get("is_free").and_then(Value::as_bool).unwrap_or(false) {
                return false;
            }
        }
        !model_id.trim().ends_with("-free")
    }

    pub fn valid_fish_model_ids(&self) -> HashSet<String> {
        self.parsed.valid_fish_model_ids.clone()
    }

    pub fn valid_fish_model_ids_ref(&self) -> &HashSet<String> {
        &self.parsed.valid_fish_model_ids
    }

    pub fn emotions_ref(&self) -> &HashSet<String> {
        &self.parsed.emotions
    }

    pub fn tones_ref(&self) -> &HashSet<String> {
        &self.parsed.tones
    }

    pub fn sfx_ref(&self) -> &HashSet<String> {
        &self.parsed.sfx
    }

    pub fn pauses_ref(&self) -> &HashSet<String> {
        &self.parsed.pauses
    }

    pub fn scoped_tags_ref(&self) -> &HashSet<String> {
        &self.parsed.scoped_tags
    }

    pub fn bgm_moods_ref(&self) -> &HashSet<String> {
        &self.parsed.bgm_moods
    }

    pub fn emotions(&self) -> HashSet<String> {
        self.parsed.emotions.clone()
    }

    pub fn tones(&self) -> HashSet<String> {
        self.parsed.tones.clone()
    }

    pub fn sfx(&self) -> HashSet<String> {
        self.parsed.sfx.clone()
    }

    pub fn pauses(&self) -> HashSet<String> {
        self.parsed.pauses.clone()
    }

    pub fn scoped_tags(&self) -> HashSet<String> {
        self.parsed.scoped_tags.clone()
    }

    pub fn bgm_moods(&self) -> HashSet<String> {
        self.parsed.bgm_moods.clone()
    }

    pub fn llm_presets(&self) -> Vec<Value> {
        self.parsed.llm_presets.clone()
    }

    pub fn image_presets(&self) -> Vec<Value> {
        self.parsed.image_presets.clone()
    }

    pub fn visual_styles(&self) -> Vec<Value> {
        self.parsed.visual_styles.clone()
    }

    pub fn resolve_visual_style_prompt(&self, preset_id: &str, custom_prompt: &str) -> String {
        let trimmed = custom_prompt.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
        self.parsed
            .visual_styles
            .iter()
            .find(|s| s.get("id").and_then(Value::as_str) == Some(preset_id))
            .and_then(|s| s.get("prompt").and_then(Value::as_str))
            .unwrap_or("精致国风动漫厚涂插画，电影级光影构图，人物面部精致稳定，色彩浓郁细腻，无文字水印")
            .to_string()
    }

    pub fn ad_patterns(&self) -> Vec<String> {
        self.parsed.ad_patterns.clone()
    }

    pub fn is_reasoning_model(&self, model_name: &str) -> bool {
        let lower = model_name.to_ascii_lowercase();
        if lower.contains("reasoner") || lower.starts_with("o1") || lower.starts_with("o3") {
            return true;
        }
        self.parsed.reasoning_models.contains(model_name)
    }

    pub fn load_prompt(&self, name: &str) -> Result<String, ConfigError> {
        let safe_name = crate::paths::validate_safe_id(name, "prompt")
            .map_err(|msg| ConfigError::Io(std::io::Error::new(std::io::ErrorKind::InvalidInput, msg)))?;
        let custom = self.paths.prompts_dir().join(format!("{safe_name}.txt"));
        if custom.is_file() {
            return Ok(fs::read_to_string(custom)?);
        }
        let builtin = self
            .paths
            .resources_dir
            .join("prompts")
            .join(format!("{safe_name}.txt"));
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
        let tmp = crate::paths::unique_temp_path(target, "json");
        let text = serde_json::to_string_pretty(value)?;
        fs::write(&tmp, text.as_bytes())?;
        crate::paths::replace_file_atomic(&tmp, target)?;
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
