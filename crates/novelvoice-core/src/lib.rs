//! 简体中文小说导入分章、规则预切分、LLM 角色抽取与原文零改动批注、IR→Fish 渲染与客户端。

pub mod annotator;
pub mod control;
pub mod fish_client;
pub mod importer;
pub mod llm_client;
pub mod renderer;
pub mod segmenter;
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
pub use voice_resolver::{extract_reference_id, resolve_voice_for_character};
