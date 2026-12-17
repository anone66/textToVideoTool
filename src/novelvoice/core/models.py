"""全链路领域数据模型与配置模型（Pydantic v2）。"""

from __future__ import annotations

from datetime import datetime, timezone
from enum import StrEnum
from typing import Any, Literal

from pydantic import BaseModel, Field, field_validator


def utc_now_iso() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="seconds")


class WorkflowMode(StrEnum):
    AUTO = "auto"
    REVIEW = "review"


class ChapterStatus(StrEnum):
    RAW = "raw"
    ANNOTATING = "annotating"
    ANNOTATED = "annotated"
    REVIEWED = "reviewed"
    QUEUED = "queued"
    SYNTHESIZING = "synthesizing"
    SYNTHESIZED = "synthesized"
    PAUSED = "paused"
    EXPORTING = "exporting"
    DONE = "done"
    FAILED = "failed"


class SegmentType(StrEnum):
    NARRATION = "narration"
    DIALOGUE = "dialogue"
    SCENE_BREAK = "scene_break"
    TITLE = "title"


class ValidationState(StrEnum):
    OK = "ok"
    REPAIRED = "repaired"
    FALLBACK = "fallback"
    ERROR = "error"


class ClipStatus(StrEnum):
    PENDING = "pending"
    RUNNING = "running"
    DONE = "done"
    FAILED = "failed"
    SKIPPED = "skipped"


class BgmMode(StrEnum):
    OFF = "off"
    FIXED = "fixed"
    MOOD = "mood"


class Gender(StrEnum):
    MALE = "male"
    FEMALE = "female"
    UNKNOWN = "unknown"


class AgeGroup(StrEnum):
    CHILD = "child"
    TEEN = "teen"
    YOUNG = "young"
    MIDDLE = "middle"
    ELDER = "elder"


# -------------------- 项目业务实体 --------------------


class Book(BaseModel):
    id: str
    title: str
    author: str = ""
    workflow_mode: WorkflowMode = WorkflowMode.AUTO
    llm_profile_id: str = "deepseek_default"
    fish_model: str = "s3-pro-free"
    bgm_mode: BgmMode = BgmMode.OFF
    default_bgm_id: str = ""
    bgm_volume_db: float = -18.0
    export_dir: str = ""
    schema_version: int = 1
    created_at: str = Field(default_factory=utc_now_iso)
    updated_at: str = Field(default_factory=utc_now_iso)


class Chapter(BaseModel):
    id: str
    volume_name: str = ""
    chapter_index: int
    title: str
    raw_text: str
    clean_text: str = ""
    char_count: int = 0
    status: ChapterStatus = ChapterStatus.RAW
    summary: str = ""
    bgm_mode_override: str = ""
    bgm_track_override: str = ""
    export_path: str = ""
    error_message: str = ""
    updated_at: str = Field(default_factory=utc_now_iso)


class Character(BaseModel):
    id: str
    name: str
    aliases: list[str] = Field(default_factory=list)
    gender: Gender = Gender.UNKNOWN
    age_group: AgeGroup = AgeGroup.YOUNG
    personality: str = ""
    speech_style: str = ""
    importance: Literal["main", "supporting", "minor", "special"] = "minor"
    is_special: bool = False
    is_confirmed: bool = True
    color_hex: str = "#1A73E8"


class VoiceAssignment(BaseModel):
    character_id: str
    reference_id: str
    voice_name: str = ""
    speed: float = 1.0
    volume_db: float = 0.0
    default_direction: str = ""
    is_auto_assigned: bool = False


class PolyphoneItem(BaseModel):
    word: str
    pinyin: str


class Segment(BaseModel):
    id: str
    chapter_id: str
    seq_order: int
    seg_type: SegmentType = SegmentType.NARRATION
    speaker_id: str = "narrator"
    raw_text: str
    annotated_text: str = ""
    emotion: str = ""
    direction: str = ""
    sfx_before: str = ""
    pause_after_ms: int = 250
    bgm_mood: str = ""
    polyphones: list[PolyphoneItem] = Field(default_factory=list)
    confidence: float = 1.0
    edited_by_user: bool = False
    validation_state: ValidationState = ValidationState.OK


class Clip(BaseModel):
    id: str
    chapter_id: str
    segment_id: str
    rendered_text: str
    reference_id: str
    fish_model: str
    cache_key: str
    file_path: str = ""
    duration_sec: float = 0.0
    utf8_bytes: int = 0
    status: ClipStatus = ClipStatus.PENDING
    retry_count: int = 0
    error_message: str = ""
    updated_at: str = Field(default_factory=utc_now_iso)


class DictEntry(BaseModel):
    id: int | None = None
    key_text: str
    entry_type: Literal["phoneme", "alias"] = "phoneme"
    value_text: str
    note: str = ""


class UsageLog(BaseModel):
    id: int | None = None
    provider: Literal["llm", "fish"]
    model: str
    chapter_id: str = ""
    input_units: int = 0
    cached_units: int = 0
    output_units: int = 0
    estimated_cost: float = 0.0
    created_at: str = Field(default_factory=utc_now_iso)


class BgmTrack(BaseModel):
    id: str
    name: str
    file_path: str
    moods: list[str] = Field(default_factory=list)
    volume_offset_db: float = 0.0
    duration_sec: float = 0.0
    enabled: bool = True


class VoiceBookmark(BaseModel):
    reference_id: str
    name: str
    gender: Gender = Gender.UNKNOWN
    age_group: AgeGroup = AgeGroup.YOUNG
    note: str = ""
    sample_url: str = ""


class ProjectSummary(BaseModel):
    id: str
    title: str
    author: str = ""
    db_path: str
    chapter_count: int = 0
    done_count: int = 0
    workflow_mode: WorkflowMode = WorkflowMode.AUTO
    fish_model: str = "s3-pro-free"
    updated_at: str = Field(default_factory=utc_now_iso)


# -------------------- 全局应用配置 --------------------


class LlmProfile(BaseModel):
    id: str = "deepseek_default"
    name: str = "DeepSeek 默认"
    preset_id: str = "deepseek"
    base_url: str = "https://api.deepseek.com"
    model: str = "deepseek-chat"
    secret_key_name: str = "llm_deepseek_default"
    temperature: float = 0.2
    max_tokens: int = 8192
    timeout_sec: int = 120
    max_retries: int = 3
    concurrency: int = 3
    use_json_mode: bool = True
    reasoning_effort: str | None = None
    extra_headers: dict[str, str] = Field(default_factory=dict)

    @field_validator("reasoning_effort", mode="before")
    @classmethod
    def _normalize_reasoning_effort(cls, value: Any) -> str | None:
        if value is None:
            return None
        text = str(value).strip()
        return text or None


class FishSettings(BaseModel):
    secret_key_name: str = "fish_api_key"
    base_url: str = "https://api.fish.audio"
    model: str = "s3-pro-free"
    format: Literal["mp3", "wav", "opus"] = "mp3"
    mp3_bitrate: Literal[64, 128, 192] = 192
    sample_rate: int = 44100
    latency: Literal["normal", "balanced", "low"] = "normal"
    normalize: bool = True
    language: str = "zh"
    quality_guard: bool = False
    concurrency: int = 2
    min_interval_ms: int = 300
    budget_confirm_usd: float = 5.0
    read_chapter_title: bool = True
    merge_short_narration: bool = True
    merge_max_chars: int = 320
    carry_scene_emotion: bool = True
    temperature: float = 0.65
    top_p: float = 0.7


class AudioExportSettings(BaseModel):
    format: Literal["mp3", "wav", "opus"] = "mp3"
    mp3_bitrate_kbps: int = 192
    pause_sentence_ms: int = 350
    pause_speaker_switch_ms: int = 480
    pause_paragraph_ms: int = 750
    pause_scene_break_ms: int = 1500
    pause_chapter_head_ms: int = 1000
    pause_chapter_tail_ms: int = 1000
    filename_template: str = "{index:03d}_{title}.mp3"
    normalize_loudness: bool = False
    trim_clip_silence: bool = True
    level_clip_loudness: bool = True
    smooth_fade_ms: int = 10
    bgm_default_volume_db: float = -18.0
    bgm_fade_in_sec: float = 2.0
    bgm_fade_out_sec: float = 3.0
    bgm_tail_hold_sec: float = 1.5
    ffmpeg_max_threads: int = 0  # 0 表示自动使用 CPU 逻辑线程数的 3/4
    ffmpeg_low_priority: bool = True  # 后台低优先级防卡顿


class ProxySettings(BaseModel):
    mode: Literal["system", "none", "custom"] = "system"
    llm_proxy: str = ""
    fish_proxy: str = ""


class VoicePoolConfig(BaseModel):
    """按 性别_年龄段 组织的兜底音色池，确保全自动模式下同一龙套前后音色一致。"""

    narrator_voice_id: str = ""
    narrator_voice_name: str = ""
    pools: dict[str, list[str]] = Field(
        default_factory=lambda: {
            "male_young": [],
            "male_middle": [],
            "male_elder": [],
            "female_young": [],
            "female_middle": [],
            "female_elder": [],
            "child": [],
            "system": [],
            "default": [],
        }
    )


class AnnotationSettings(BaseModel):
    density: Literal["low", "medium", "high"] = "medium"
    batch_char_limit: int = 2600
    max_segment_chars: int = 180
    low_confidence_threshold: float = 0.6
    strip_dialogue_quotes: bool = True
    max_tags_per_segment: int = 3


class AppConfig(BaseModel):
    theme: Literal["light", "dark", "system"] = "light"
    default_workflow_mode: WorkflowMode = WorkflowMode.AUTO
    disclaimer_accepted: bool = False
    active_llm_profile_id: str = "deepseek_default"
    llm_profiles: list[LlmProfile] = Field(default_factory=lambda: [LlmProfile()])
    fish: FishSettings = Field(default_factory=FishSettings)
    audio: AudioExportSettings = Field(default_factory=AudioExportSettings)
    proxy: ProxySettings = Field(default_factory=ProxySettings)
    voice_pool: VoicePoolConfig = Field(default_factory=VoicePoolConfig)
    annotation: AnnotationSettings = Field(default_factory=AnnotationSettings)
    recent_project_ids: list[str] = Field(default_factory=list)
    update_manifest_url: str = "https://api.github.com/repos/anone66/textToVideoTool/releases/latest"
    extra: dict[str, Any] = Field(default_factory=dict)

    @field_validator("update_manifest_url", mode="before")
    @classmethod
    def _normalize_update_manifest_url(cls, value: Any) -> str:
        text = str(value or "").strip()
        if not text:
            return "https://api.github.com/repos/anone66/textToVideoTool/releases/latest"
        return text

    def get_active_llm_profile(self) -> LlmProfile:
        for profile in self.llm_profiles:
            if profile.id == self.active_llm_profile_id:
                return profile
        return self.llm_profiles[0]
