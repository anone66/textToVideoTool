//! 全局应用配置模型（与 v1.x data/config.json 100% 双向兼容）。

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

use crate::{DEFAULT_UPDATE_MANIFEST_URL, WorkflowMode};

fn deserialize_optional_trimmed<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(deserializer)?;
    Ok(opt.and_then(|s| {
        let t = s.trim().to_string();
        if t.is_empty() { None } else { Some(t) }
    }))
}

fn deserialize_manifest_url<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?.unwrap_or_default();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        Ok(DEFAULT_UPDATE_MANIFEST_URL.to_string())
    } else {
        Ok(trimmed.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LlmApiFormat {
    /// OpenAI Chat Completions (/chat/completions) — 兼容 DeepSeek / 通义 / Kimi / Ollama 等
    #[default]
    OpenaiChat,
    /// OpenAI Responses API (/responses) — 适配 OpenAI 新版与 Codex / Responses 专属中转站
    OpenaiResponses,
    /// Anthropic Messages API (/messages) — Claude 原生协议
    Anthropic,
    /// Google Gemini API (/models/{model}:generateContent) — Gemini 原生协议
    Gemini,
}

impl LlmApiFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::OpenaiChat => "openai_chat",
            Self::OpenaiResponses => "openai_responses",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LlmProfile {
    pub id: String,
    pub name: String,
    pub preset_id: String,
    pub api_format: LlmApiFormat,
    pub base_url: String,
    pub model: String,
    pub secret_key_name: String,
    pub temperature: f64,
    pub max_tokens: u32,
    pub timeout_sec: u64,
    pub max_retries: u32,
    pub concurrency: usize,
    pub use_json_mode: bool,
    #[serde(default, deserialize_with = "deserialize_optional_trimmed")]
    pub reasoning_effort: Option<String>,
    pub extra_headers: BTreeMap<String, String>,
}

impl Default for LlmProfile {
    fn default() -> Self {
        Self {
            id: "deepseek_default".to_string(),
            name: "DeepSeek 默认".to_string(),
            preset_id: "deepseek".to_string(),
            api_format: LlmApiFormat::OpenaiChat,
            base_url: "https://api.deepseek.com".to_string(),
            model: "deepseek-chat".to_string(),
            secret_key_name: "llm_deepseek_default".to_string(),
            temperature: 0.2,
            max_tokens: 8192,
            timeout_sec: 120,
            max_retries: 3,
            concurrency: 3,
            use_json_mode: true,
            reasoning_effort: None,
            extra_headers: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FishSettings {
    pub secret_key_name: String,
    pub base_url: String,
    pub model: String,
    pub format: String,
    pub mp3_bitrate: u32,
    pub sample_rate: u32,
    pub latency: String,
    pub normalize: bool,
    pub language: String,
    pub quality_guard: bool,
    pub concurrency: usize,
    pub min_interval_ms: u64,
    pub budget_confirm_usd: f64,
    pub read_chapter_title: bool,
    pub merge_short_narration: bool,
    pub merge_max_chars: usize,
    pub carry_scene_emotion: bool,
    pub temperature: f64,
    pub top_p: f64,
}

impl Default for FishSettings {
    fn default() -> Self {
        Self {
            secret_key_name: "fish_api_key".to_string(),
            base_url: "https://api.fish.audio".to_string(),
            model: "s3-pro-free".to_string(),
            format: "mp3".to_string(),
            mp3_bitrate: 192,
            sample_rate: 44100,
            latency: "normal".to_string(),
            normalize: true,
            language: "zh".to_string(),
            quality_guard: false,
            concurrency: 2,
            min_interval_ms: 300,
            budget_confirm_usd: 5.0,
            read_chapter_title: true,
            merge_short_narration: true,
            merge_max_chars: 320,
            carry_scene_emotion: true,
            temperature: 0.65,
            top_p: 0.7,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MasteringPreset {
    /// 广播剧母带（默认推荐）：气口裁剪 + 片段均衡 + 双遍 -16 LUFS + -1.5 dBTP 真峰值限幅 + BGM 自动闪避
    #[default]
    Broadcast,
    /// 极速无损直出：无 BGM/无 DSP 时 MP3 帧级零重编码直出
    FastPassThrough,
    /// 发烧收藏级：全套双遍母带 + 320k MP3 / 无损 WAV
    Audiophile,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioExportSettings {
    pub format: String,
    pub mp3_bitrate_kbps: u32,
    pub pause_sentence_ms: i32,
    pub pause_speaker_switch_ms: i32,
    pub pause_paragraph_ms: i32,
    pub pause_scene_break_ms: i32,
    pub pause_chapter_head_ms: i32,
    pub pause_chapter_tail_ms: i32,
    pub filename_template: String,
    pub normalize_loudness: bool,
    pub trim_clip_silence: bool,
    pub level_clip_loudness: bool,
    pub smooth_fade_ms: i32,
    pub bgm_default_volume_db: f64,
    pub bgm_fade_in_sec: f64,
    pub bgm_fade_out_sec: f64,
    pub bgm_tail_hold_sec: f64,
    /// v2 新增：BGM 智能侧链自动闪避（人声起柔和压低背景音乐，默认开启）
    pub bgm_enable_ducking: bool,
    /// v2 新增：母带音质预设（向后兼容旧配置）
    pub mastering_preset: MasteringPreset,
    /// 线程预算：0 表示自动使用逻辑线程数 3/4
    pub ffmpeg_max_threads: i32,
    pub ffmpeg_low_priority: bool,
}

impl Default for AudioExportSettings {
    fn default() -> Self {
        Self {
            format: "mp3".to_string(),
            mp3_bitrate_kbps: 192,
            pause_sentence_ms: 350,
            pause_speaker_switch_ms: 480,
            pause_paragraph_ms: 750,
            pause_scene_break_ms: 1500,
            pause_chapter_head_ms: 1000,
            pause_chapter_tail_ms: 1000,
            filename_template: "{index:03d}_{title}.mp3".to_string(),
            normalize_loudness: true,
            trim_clip_silence: true,
            level_clip_loudness: true,
            smooth_fade_ms: 12,
            bgm_default_volume_db: -18.0,
            bgm_fade_in_sec: 2.0,
            bgm_fade_out_sec: 3.0,
            bgm_tail_hold_sec: 1.5,
            bgm_enable_ducking: true,
            mastering_preset: MasteringPreset::Broadcast,
            ffmpeg_max_threads: 0,
            ffmpeg_low_priority: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxySettings {
    /// "system" | "none" | "custom"
    pub mode: String,
    pub llm_proxy: String,
    pub fish_proxy: String,
}

impl Default for ProxySettings {
    fn default() -> Self {
        Self {
            mode: "system".to_string(),
            llm_proxy: String::new(),
            fish_proxy: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VoicePoolConfig {
    pub narrator_voice_id: String,
    pub narrator_voice_name: String,
    pub pools: BTreeMap<String, Vec<String>>,
}

impl Default for VoicePoolConfig {
    fn default() -> Self {
        let mut pools = BTreeMap::new();
        for key in [
            "male_young",
            "male_middle",
            "male_elder",
            "female_young",
            "female_middle",
            "female_elder",
            "child",
            "system",
            "default",
        ] {
            pools.insert(key.to_string(), Vec::new());
        }
        Self {
            narrator_voice_id: String::new(),
            narrator_voice_name: String::new(),
            pools,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AnnotationSettings {
    /// "low" | "medium" | "high"
    pub density: String,
    pub batch_char_limit: usize,
    pub max_segment_chars: usize,
    pub low_confidence_threshold: f64,
    pub strip_dialogue_quotes: bool,
    pub max_tags_per_segment: usize,
}

impl Default for AnnotationSettings {
    fn default() -> Self {
        Self {
            density: "medium".to_string(),
            batch_char_limit: 2600,
            max_segment_chars: 180,
            low_confidence_threshold: 0.6,
            strip_dialogue_quotes: true,
            max_tags_per_segment: 3,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// "light" | "dark" | "system"
    pub theme: String,
    pub default_workflow_mode: WorkflowMode,
    pub disclaimer_accepted: bool,
    pub active_llm_profile_id: String,
    pub llm_profiles: Vec<LlmProfile>,
    pub fish: FishSettings,
    pub audio: AudioExportSettings,
    pub proxy: ProxySettings,
    pub voice_pool: VoicePoolConfig,
    pub annotation: AnnotationSettings,
    pub recent_project_ids: Vec<String>,
    #[serde(default = "default_manifest_url", deserialize_with = "deserialize_manifest_url")]
    pub update_manifest_url: String,
    pub extra: BTreeMap<String, Value>,
}

fn default_manifest_url() -> String {
    DEFAULT_UPDATE_MANIFEST_URL.to_string()
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: "light".to_string(),
            default_workflow_mode: WorkflowMode::Auto,
            disclaimer_accepted: false,
            active_llm_profile_id: "deepseek_default".to_string(),
            llm_profiles: vec![LlmProfile::default()],
            fish: FishSettings::default(),
            audio: AudioExportSettings::default(),
            proxy: ProxySettings::default(),
            voice_pool: VoicePoolConfig::default(),
            annotation: AnnotationSettings::default(),
            recent_project_ids: Vec::new(),
            update_manifest_url: default_manifest_url(),
            extra: BTreeMap::new(),
        }
    }
}

impl AppConfig {
    pub fn active_llm_profile(&self) -> LlmProfile {
        self.llm_profiles
            .iter()
            .find(|p| p.id == self.active_llm_profile_id)
            .or_else(|| self.llm_profiles.first())
            .cloned()
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_v1_config_with_missing_new_fields_and_empty_manifest_url() {
        let raw = r#"{
          "theme": "dark",
          "default_workflow_mode": "review",
          "disclaimer_accepted": true,
          "active_llm_profile_id": "deepseek_default",
          "llm_profiles": [
            {
              "id": "deepseek_default",
              "name": "DeepSeek 默认",
              "preset_id": "deepseek",
              "base_url": "https://api.deepseek.com",
              "model": "deepseek-chat",
              "secret_key_name": "llm_deepseek_default",
              "reasoning_effort": "  "
            }
          ],
          "fish": { "model": "s3-pro-free", "concurrency": 1 },
          "audio": { "format": "mp3", "normalize_loudness": false },
          "update_manifest_url": ""
        }"#;

        let cfg: AppConfig = serde_json::from_str(raw).expect("v1 config should parse");
        assert_eq!(cfg.theme, "dark");
        assert_eq!(cfg.default_workflow_mode, WorkflowMode::Review);
        assert_eq!(cfg.fish.concurrency, 1);
        assert_eq!(cfg.fish.merge_max_chars, 320);
        assert_eq!(cfg.audio.bgm_enable_ducking, true);
        assert_eq!(cfg.audio.normalize_loudness, false);
        assert_eq!(cfg.update_manifest_url, DEFAULT_UPDATE_MANIFEST_URL);
        assert_eq!(cfg.active_llm_profile().reasoning_effort, None);
        assert_eq!(cfg.active_llm_profile().api_format, LlmApiFormat::OpenaiChat);
    }
}
