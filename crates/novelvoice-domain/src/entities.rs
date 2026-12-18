//! 项目级业务实体模型（100% 对齐 SQLite 8 表字段与 JSON 序列化格式）。

use serde::{Deserialize, Serialize};
use std::str::FromStr;

use crate::utc_now_iso;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowMode {
    #[default]
    Auto,
    Review,
}

impl WorkflowMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Review => "review",
        }
    }
}

impl FromStr for WorkflowMode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "review" => Ok(Self::Review),
            other => Err(format!("未知 WorkflowMode: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChapterStatus {
    #[default]
    Raw,
    Annotating,
    Annotated,
    Reviewed,
    Queued,
    Synthesizing,
    Synthesized,
    Paused,
    Exporting,
    Done,
    Failed,
}

impl ChapterStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Annotating => "annotating",
            Self::Annotated => "annotated",
            Self::Reviewed => "reviewed",
            Self::Queued => "queued",
            Self::Synthesizing => "synthesizing",
            Self::Synthesized => "synthesized",
            Self::Paused => "paused",
            Self::Exporting => "exporting",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

impl FromStr for ChapterStatus {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "raw" => Ok(Self::Raw),
            "annotating" => Ok(Self::Annotating),
            "annotated" => Ok(Self::Annotated),
            "reviewed" => Ok(Self::Reviewed),
            "queued" => Ok(Self::Queued),
            "synthesizing" => Ok(Self::Synthesizing),
            "synthesized" => Ok(Self::Synthesized),
            "paused" => Ok(Self::Paused),
            "exporting" => Ok(Self::Exporting),
            "done" => Ok(Self::Done),
            "failed" => Ok(Self::Failed),
            other => Err(format!("未知 ChapterStatus: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SegmentType {
    #[default]
    Narration,
    Dialogue,
    SceneBreak,
    Title,
}

impl SegmentType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Narration => "narration",
            Self::Dialogue => "dialogue",
            Self::SceneBreak => "scene_break",
            Self::Title => "title",
        }
    }
}

impl FromStr for SegmentType {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "narration" => Ok(Self::Narration),
            "dialogue" => Ok(Self::Dialogue),
            "scene_break" => Ok(Self::SceneBreak),
            "title" => Ok(Self::Title),
            other => Err(format!("未知 SegmentType: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ValidationState {
    #[default]
    Ok,
    Repaired,
    Fallback,
    Error,
}

impl ValidationState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Repaired => "repaired",
            Self::Fallback => "fallback",
            Self::Error => "error",
        }
    }
}

impl FromStr for ValidationState {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ok" => Ok(Self::Ok),
            "repaired" => Ok(Self::Repaired),
            "fallback" => Ok(Self::Fallback),
            "error" => Ok(Self::Error),
            other => Err(format!("未知 ValidationState: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClipStatus {
    #[default]
    Pending,
    Running,
    Done,
    Failed,
    Skipped,
}

impl ClipStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
}

impl FromStr for ClipStatus {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "pending" => Ok(Self::Pending),
            "running" => Ok(Self::Running),
            "done" => Ok(Self::Done),
            "failed" => Ok(Self::Failed),
            "skipped" => Ok(Self::Skipped),
            other => Err(format!("未知 ClipStatus: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BgmMode {
    #[default]
    Off,
    Fixed,
    Mood,
}

impl BgmMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Fixed => "fixed",
            Self::Mood => "mood",
        }
    }
}

impl FromStr for BgmMode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Self::Off),
            "fixed" => Ok(Self::Fixed),
            "mood" => Ok(Self::Mood),
            other => Err(format!("未知 BgmMode: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Gender {
    Male,
    Female,
    #[default]
    Unknown,
}

impl Gender {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Male => "male",
            Self::Female => "female",
            Self::Unknown => "unknown",
        }
    }
}

impl FromStr for Gender {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "male" => Ok(Self::Male),
            "female" => Ok(Self::Female),
            "unknown" | "" => Ok(Self::Unknown),
            other => Err(format!("未知 Gender: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgeGroup {
    Child,
    Teen,
    #[default]
    Young,
    Middle,
    Elder,
}

impl AgeGroup {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Child => "child",
            Self::Teen => "teen",
            Self::Young => "young",
            Self::Middle => "middle",
            Self::Elder => "elder",
        }
    }
}

impl FromStr for AgeGroup {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "child" => Ok(Self::Child),
            "teen" => Ok(Self::Teen),
            "young" | "" => Ok(Self::Young),
            "middle" => Ok(Self::Middle),
            "elder" => Ok(Self::Elder),
            other => Err(format!("未知 AgeGroup: {other}")),
        }
    }
}

fn default_llm_profile_id() -> String {
    "deepseek_default".to_string()
}

fn default_fish_model() -> String {
    "s3-pro-free".to_string()
}

fn default_bgm_volume_db() -> f64 {
    -18.0
}

fn default_schema_version() -> i32 {
    1
}

fn default_importance() -> String {
    "minor".to_string()
}

fn default_true() -> bool {
    true
}

fn default_color_hex() -> String {
    "#1A73E8".to_string()
}

fn default_speed() -> f64 {
    1.0
}

fn default_narrator() -> String {
    "narrator".to_string()
}

fn default_pause_ms() -> i32 {
    250
}

fn default_confidence() -> f64 {
    1.0
}

fn default_entry_type() -> String {
    "phoneme".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Book {
    pub id: String,
    pub title: String,
    pub author: String,
    pub workflow_mode: WorkflowMode,
    #[serde(default = "default_llm_profile_id")]
    pub llm_profile_id: String,
    #[serde(default = "default_fish_model")]
    pub fish_model: String,
    pub bgm_mode: BgmMode,
    pub default_bgm_id: String,
    #[serde(default = "default_bgm_volume_db")]
    pub bgm_volume_db: f64,
    pub export_dir: String,
    #[serde(default = "default_schema_version")]
    pub schema_version: i32,
    #[serde(default = "utc_now_iso")]
    pub created_at: String,
    #[serde(default = "utc_now_iso")]
    pub updated_at: String,
}

impl Default for Book {
    fn default() -> Self {
        let now = utc_now_iso();
        Self {
            id: String::new(),
            title: String::new(),
            author: String::new(),
            workflow_mode: WorkflowMode::Auto,
            llm_profile_id: default_llm_profile_id(),
            fish_model: default_fish_model(),
            bgm_mode: BgmMode::Off,
            default_bgm_id: String::new(),
            bgm_volume_db: default_bgm_volume_db(),
            export_dir: String::new(),
            schema_version: 1,
            created_at: now.clone(),
            updated_at: now,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Chapter {
    pub id: String,
    pub volume_name: String,
    pub chapter_index: i32,
    pub title: String,
    pub raw_text: String,
    pub clean_text: String,
    pub char_count: i32,
    pub status: ChapterStatus,
    pub summary: String,
    pub bgm_mode_override: String,
    pub bgm_track_override: String,
    pub export_path: String,
    pub error_message: String,
    #[serde(default = "utc_now_iso")]
    pub updated_at: String,
}

impl Default for Chapter {
    fn default() -> Self {
        Self {
            id: String::new(),
            volume_name: String::new(),
            chapter_index: 1,
            title: String::new(),
            raw_text: String::new(),
            clean_text: String::new(),
            char_count: 0,
            status: ChapterStatus::Raw,
            summary: String::new(),
            bgm_mode_override: String::new(),
            bgm_track_override: String::new(),
            export_path: String::new(),
            error_message: String::new(),
            updated_at: utc_now_iso(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Character {
    pub id: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub gender: Gender,
    pub age_group: AgeGroup,
    pub personality: String,
    pub speech_style: String,
    #[serde(default = "default_importance")]
    pub importance: String,
    pub is_special: bool,
    #[serde(default = "default_true")]
    pub is_confirmed: bool,
    #[serde(default = "default_color_hex")]
    pub color_hex: String,
}

impl Default for Character {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            aliases: Vec::new(),
            gender: Gender::Unknown,
            age_group: AgeGroup::Young,
            personality: String::new(),
            speech_style: String::new(),
            importance: default_importance(),
            is_special: false,
            is_confirmed: true,
            color_hex: default_color_hex(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceAssignment {
    pub character_id: String,
    pub reference_id: String,
    pub voice_name: String,
    #[serde(default = "default_speed")]
    pub speed: f64,
    pub volume_db: f64,
    pub default_direction: String,
    pub is_auto_assigned: bool,
}

impl Default for VoiceAssignment {
    fn default() -> Self {
        Self {
            character_id: String::new(),
            reference_id: String::new(),
            voice_name: String::new(),
            speed: 1.0,
            volume_db: 0.0,
            default_direction: String::new(),
            is_auto_assigned: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolyphoneItem {
    pub word: String,
    pub pinyin: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Segment {
    pub id: String,
    pub chapter_id: String,
    pub seq_order: i32,
    pub seg_type: SegmentType,
    #[serde(default = "default_narrator")]
    pub speaker_id: String,
    pub raw_text: String,
    pub annotated_text: String,
    pub emotion: String,
    pub direction: String,
    pub sfx_before: String,
    #[serde(default = "default_pause_ms")]
    pub pause_after_ms: i32,
    pub bgm_mood: String,
    pub polyphones: Vec<PolyphoneItem>,
    #[serde(default = "default_confidence")]
    pub confidence: f64,
    pub edited_by_user: bool,
    pub validation_state: ValidationState,
}

impl Default for Segment {
    fn default() -> Self {
        Self {
            id: String::new(),
            chapter_id: String::new(),
            seq_order: 0,
            seg_type: SegmentType::Narration,
            speaker_id: default_narrator(),
            raw_text: String::new(),
            annotated_text: String::new(),
            emotion: String::new(),
            direction: String::new(),
            sfx_before: String::new(),
            pause_after_ms: default_pause_ms(),
            bgm_mood: String::new(),
            polyphones: Vec::new(),
            confidence: 1.0,
            edited_by_user: false,
            validation_state: ValidationState::Ok,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Clip {
    pub id: String,
    pub chapter_id: String,
    pub segment_id: String,
    pub rendered_text: String,
    pub reference_id: String,
    pub fish_model: String,
    pub cache_key: String,
    pub file_path: String,
    pub duration_sec: f64,
    pub utf8_bytes: i64,
    pub status: ClipStatus,
    pub retry_count: i32,
    pub error_message: String,
    #[serde(default = "utc_now_iso")]
    pub updated_at: String,
}

impl Default for Clip {
    fn default() -> Self {
        Self {
            id: String::new(),
            chapter_id: String::new(),
            segment_id: String::new(),
            rendered_text: String::new(),
            reference_id: String::new(),
            fish_model: String::new(),
            cache_key: String::new(),
            file_path: String::new(),
            duration_sec: 0.0,
            utf8_bytes: 0,
            status: ClipStatus::Pending,
            retry_count: 0,
            error_message: String::new(),
            updated_at: utc_now_iso(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DictEntry {
    pub id: Option<i64>,
    pub key_text: String,
    #[serde(default = "default_entry_type")]
    pub entry_type: String,
    pub value_text: String,
    pub note: String,
}

impl Default for DictEntry {
    fn default() -> Self {
        Self {
            id: None,
            key_text: String::new(),
            entry_type: default_entry_type(),
            value_text: String::new(),
            note: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageLog {
    pub id: Option<i64>,
    pub provider: String,
    pub model: String,
    pub chapter_id: String,
    pub input_units: i64,
    pub cached_units: i64,
    pub output_units: i64,
    pub estimated_cost: f64,
    #[serde(default = "utc_now_iso")]
    pub created_at: String,
}

impl Default for UsageLog {
    fn default() -> Self {
        Self {
            id: None,
            provider: "llm".to_string(),
            model: String::new(),
            chapter_id: String::new(),
            input_units: 0,
            cached_units: 0,
            output_units: 0,
            estimated_cost: 0.0,
            created_at: utc_now_iso(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BgmTrack {
    pub id: String,
    pub name: String,
    pub file_path: String,
    pub moods: Vec<String>,
    pub volume_offset_db: f64,
    pub duration_sec: f64,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for BgmTrack {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            file_path: String::new(),
            moods: Vec::new(),
            volume_offset_db: 0.0,
            duration_sec: 0.0,
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceBookmark {
    pub reference_id: String,
    pub name: String,
    pub gender: Gender,
    pub age_group: AgeGroup,
    pub note: String,
    pub sample_url: String,
}

impl Default for VoiceBookmark {
    fn default() -> Self {
        Self {
            reference_id: String::new(),
            name: String::new(),
            gender: Gender::Unknown,
            age_group: AgeGroup::Young,
            note: String::new(),
            sample_url: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectSummary {
    pub id: String,
    pub title: String,
    pub author: String,
    pub db_path: String,
    pub chapter_count: usize,
    pub done_count: usize,
    pub total_chars: i64,
    pub llm_prompt_tokens: i64,
    pub llm_cached_tokens: i64,
    pub llm_completion_tokens: i64,
    pub llm_total_tokens: i64,
    pub fish_chars: i64,
    pub fish_utf8_bytes: i64,
    pub workflow_mode: WorkflowMode,
    #[serde(default = "default_fish_model")]
    pub fish_model: String,
    #[serde(default = "utc_now_iso")]
    pub updated_at: String,
}

impl Default for ProjectSummary {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            author: String::new(),
            db_path: String::new(),
            chapter_count: 0,
            done_count: 0,
            total_chars: 0,
            llm_prompt_tokens: 0,
            llm_cached_tokens: 0,
            llm_completion_tokens: 0,
            llm_total_tokens: 0,
            fish_chars: 0,
            fish_utf8_bytes: 0,
            workflow_mode: WorkflowMode::Auto,
            fish_model: default_fish_model(),
            updated_at: utc_now_iso(),
        }
    }
}
