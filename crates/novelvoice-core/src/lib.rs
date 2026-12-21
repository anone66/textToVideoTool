//! 简体中文小说导入分章、规则预切分、LLM 角色抽取与原文零改动批注、IR→Fish 渲染与客户端。

pub mod annotator;
pub mod control;
pub mod fish_client;
pub mod image_client;
pub mod importer;
pub mod llm_client;
pub mod renderer;
pub mod segmenter;
pub mod storyboard;
pub mod voice_resolver;

pub use annotator::{
    AnnotationResult, ChunkProgressHook, NovelAnnotator, sanitize_inline_tags,
    strip_allowed_inline_tags, validate_verbatim,
};
pub use control::{InflightGuard, InflightKind, TaskControlGate};
pub use fish_client::{
    FishAudioClient, FishError, FishErrorKind, FishRequestEvent, FishRequestHook, FishRouteHook,
    FishVoiceModel, SynthesizeRequest,
};
pub use image_client::{
    ImageCallMeta, ImageClient, ImageError, ImageErrorKind, ImageGenRequest, ImageGenResponse,
    ImageRequestEvent, ImageRequestHook, OpenAiImageSource, PipiModelCaps, ReferenceImageInput,
    build_gemini_image_payload, build_gemini_image_url, build_openai_image_url,
    build_pipi_task_url, detect_image_mime_and_ext, extract_openai_image_source, extract_task_id,
    is_pipi_profile, map_aspect_ratio_for_pipi, map_aspect_ratio_to_openai_size,
    parse_gemini_image_response, resolve_pipi_model_caps,
};
pub use importer::{
    ChapterDraft, DEFAULT_CHAPTER_PATTERN, DEFAULT_VOLUME_PATTERN, clean_novel_text,
    detect_and_decode, drafts_to_chapters, escape_fish_conflicts, import_txt_file, split_chapters,
};
pub use llm_client::{
    ChatMessage, LlmCallMeta, LlmClient, LlmError, LlmRequestEvent, LlmResponse,
    RequestEventHook, RouteEventHook, build_chat_url, build_endpoint_url, extract_and_repair_json,
};
pub use renderer::{
    InlineDictItem, RenderedPayload, compute_scene_carry_emotions, extract_paragraph_key,
    is_speakable_text, match_pronunciation_dict, render_merged_segments_for_fish,
    render_segment_for_fish, strip_outer_quotes,
};
pub use segmenter::{SegmentOptions, is_scene_break, segment_chapter};
pub use storyboard::{
    RollingSceneState, StoryboardChunkHook, StoryboardDirector, StoryboardPlanResult,
    VisualTriggerItem, build_character_sheet_prompt, build_shots_from_visual_triggers,
    validate_and_normalize_batch_shots,
};
pub use voice_resolver::{extract_reference_id, resolve_voice_for_character};
