export type WorkflowMode = "auto" | "review";
export type ChapterStatus =
  | "raw"
  | "annotating"
  | "annotated"
  | "reviewed"
  | "queued"
  | "synthesizing"
  | "synthesized"
  | "paused"
  | "exporting"
  | "done"
  | "failed";
export type SegmentType = "narration" | "dialogue" | "scene_break" | "title";
export type ValidationState = "ok" | "repaired" | "fallback" | "error";
export type ClipStatus = "pending" | "running" | "done" | "failed" | "skipped";
export type BgmMode = "off" | "fixed" | "mood";
export type Gender = "male" | "female" | "unknown";
export type AgeGroup = "child" | "teen" | "young" | "middle" | "elder";
export type MasteringPreset = "broadcast" | "fast_pass_through" | "audiophile";
export type LlmApiFormat = "openai_chat" | "openai_responses" | "anthropic" | "gemini";
export type ImageApiFormat = "gemini_image" | "openai_images" | "doubao_seedream" | "dashscope_wanx";
export type ShotGranularity = "on_demand" | "smart" | "paragraph" | "segment";
export type CharacterSheetMode = "body_base" | "costumed";
export type ShotStatus = "pending" | "running" | "done" | "failed" | "skipped";

export interface Book {
  id: string;
  title: string;
  author: string;
  workflow_mode: WorkflowMode;
  llm_profile_id: string;
  fish_model: string;
  bgm_mode: BgmMode;
  default_bgm_id: string;
  bgm_volume_db: number;
  export_dir: string;
  enable_visual_pipeline: boolean;
  image_profile_id: string;
  visual_style_preset: string;
  visual_style_prompt: string;
  visual_negative_prompt: string;
  aspect_ratio: string;
  shot_granularity: ShotGranularity;
  character_sheet_mode?: CharacterSheetMode;
  schema_version: number;
  created_at: string;
  updated_at: string;
}

export interface Chapter {
  id: string;
  volume_name: string;
  chapter_index: number;
  title: string;
  raw_text: string;
  clean_text: string;
  char_count: number;
  status: ChapterStatus;
  summary: string;
  bgm_mode_override: string;
  bgm_track_override: string;
  export_path: string;
  subtitle_srt_path: string;
  subtitle_lrc_path: string;
  timeline_path: string;
  visual_status: string;
  error_message: string;
  updated_at: string;
}

export interface Character {
  id: string;
  name: string;
  aliases: string[];
  gender: Gender;
  age_group: AgeGroup;
  personality: string;
  speech_style: string;
  importance: string;
  is_special: boolean;
  is_confirmed: boolean;
  color_hex: string;
  appearance_prompt: string;
  ref_image_path: string;
  ref_image_status: string;
  ref_image_error: string;
  ref_image_locked: boolean;
}

export interface VoiceAssignment {
  character_id: string;
  reference_id: string;
  voice_name: string;
  speed: number;
  volume_db: number;
  default_direction: string;
  is_auto_assigned: boolean;
}

export interface PolyphoneItem {
  word: string;
  pinyin: string;
}

export interface Segment {
  id: string;
  chapter_id: string;
  seq_order: number;
  seg_type: SegmentType;
  speaker_id: string;
  raw_text: string;
  annotated_text: string;
  tts_script?: string;
  vocal_intensity?: string;
  emotion: string;
  direction: string;
  sfx_before: string;
  pause_after_ms: number;
  bgm_mood: string;
  polyphones: PolyphoneItem[];
  confidence: number;
  edited_by_user: boolean;
  validation_state: ValidationState;
}

export interface Clip {
  id: string;
  chapter_id: string;
  segment_id: string;
  rendered_text: string;
  reference_id: string;
  fish_model: string;
  cache_key: string;
  file_path: string;
  duration_sec: number;
  utf8_bytes: number;
  status: ClipStatus;
  retry_count: number;
  error_message: string;
  updated_at: string;
}

export interface DictEntry {
  id?: number | null;
  key_text: string;
  entry_type: string;
  value_text: string;
  note: string;
}

export interface BgmTrack {
  id: string;
  name: string;
  file_path: string;
  moods: string[];
  volume_offset_db: number;
  duration_sec: number;
  enabled: boolean;
}

export interface VoiceBookmark {
  reference_id: string;
  name: string;
  gender: Gender;
  age_group: AgeGroup;
  note: string;
  sample_url: string;
}

export interface ProjectSummary {
  id: string;
  title: string;
  author: string;
  db_path: string;
  chapter_count: number;
  done_count: number;
  total_chars: number;
  llm_prompt_tokens: number;
  llm_cached_tokens: number;
  llm_completion_tokens: number;
  llm_total_tokens: number;
  fish_chars: number;
  fish_utf8_bytes: number;
  workflow_mode: WorkflowMode;
  fish_model: string;
  updated_at: string;
}

export interface BookUsageTotals {
  total_chars: number;
  llm_prompt_tokens: number;
  llm_cached_tokens: number;
  llm_completion_tokens: number;
  llm_total_tokens: number;
  fish_chars: number;
  fish_utf8_bytes: number;
}

export interface LlmProfile {
  id: string;
  name: string;
  preset_id: string;
  api_format: LlmApiFormat;
  base_url: string;
  model: string;
  secret_key_name: string;
  temperature: number;
  max_tokens: number;
  timeout_sec: number;
  max_retries: number;
  concurrency: number;
  use_json_mode: boolean;
  reasoning_effort: string | null;
  extra_headers: Record<string, string>;
}

export interface FishSettings {
  secret_key_name: string;
  base_url: string;
  model: string;
  format: string;
  mp3_bitrate: number;
  sample_rate: number;
  latency: string;
  normalize: boolean;
  language: string;
  quality_guard: boolean;
  concurrency: number;
  timeout_sec?: number;
  min_interval_ms: number;
  budget_confirm_usd: number;
  read_chapter_title: boolean;
  merge_short_narration: boolean;
  merge_max_chars: number;
  carry_scene_emotion: boolean;
  temperature: number;
  top_p: number;
  expressive_vocalization_boost?: boolean;
  route_vocalization_to_drama?: boolean;
}

export interface AudioExportSettings {
  format: string;
  mp3_bitrate_kbps: number;
  pause_sentence_ms: number;
  pause_speaker_switch_ms: number;
  pause_paragraph_ms: number;
  pause_scene_break_ms: number;
  pause_chapter_head_ms: number;
  pause_chapter_tail_ms: number;
  filename_template: string;
  normalize_loudness: boolean;
  trim_clip_silence: boolean;
  level_clip_loudness: boolean;
  smooth_fade_ms: number;
  bgm_default_volume_db: number;
  bgm_fade_in_sec: number;
  bgm_fade_out_sec: number;
  bgm_tail_hold_sec: number;
  bgm_enable_ducking: boolean;
  mastering_preset: MasteringPreset;
  ffmpeg_max_threads: number;
  ffmpeg_low_priority: boolean;
  export_concurrency?: number;
}

export interface SubtitleSettings {
  export_srt: boolean;
  export_lrc: boolean;
  embed_mp3_lyrics: boolean;
  include_speaker_prefix: boolean;
  max_chars_per_cue: number;
  min_cue_duration_ms: number;
  disable_merge_for_exact_timing: boolean;
}

export interface ImageProfile {
  id: string;
  name: string;
  preset_id: string;
  api_format: ImageApiFormat;
  base_url: string;
  model: string;
  secret_key_name: string;
  timeout_sec: number;
  max_retries: number;
  concurrency: number;
  output_format: string;
  quality: string;
  extra_headers: Record<string, string>;
}

export interface ProxySettings {
  mode: string;
  llm_proxy: string;
  fish_proxy: string;
  image_proxy: string;
}

export interface VoicePoolConfig {
  narrator_voice_id: string;
  narrator_voice_name: string;
  pools: Record<string, string[]>;
}

export interface AnnotationSettings {
  density: string;
  batch_char_limit: number;
  max_segment_chars: number;
  low_confidence_threshold: number;
  strip_dialogue_quotes: boolean;
  max_tags_per_segment: number;
}

export interface AppConfig {
  theme: "light" | "dark" | "system";
  default_workflow_mode: WorkflowMode;
  disclaimer_accepted: boolean;
  active_llm_profile_id: string;
  llm_profiles: LlmProfile[];
  active_image_profile_id: string;
  image_profiles: ImageProfile[];
  fish: FishSettings;
  audio: AudioExportSettings;
  subtitle: SubtitleSettings;
  proxy: ProxySettings;
  voice_pool: VoicePoolConfig;
  annotation: AnnotationSettings;
  recent_project_ids: string[];
  close_to_tray?: boolean;
  minimize_to_tray?: boolean;
  update_manifest_url: string;
  extra: Record<string, unknown>;
}

export interface FishModelInfo {
  id: string;
  label: string;
  price_per_m_bytes_usd?: number;
  is_free?: boolean;
  supports_scoped_tags?: boolean;
  supports_natural_direction?: boolean;
  supports_custom_prosody?: boolean;
  allowed_latencies?: string[];
  default_concurrency?: number;
  default_min_interval_ms?: number;
  notes?: string;
}

export interface LlmPreset {
  id: string;
  name: string;
  api_format?: LlmApiFormat;
  base_url: string;
  default_model: string;
  models: string[];
}

export interface ImagePreset {
  id: string;
  name: string;
  api_format: ImageApiFormat;
  base_url: string;
  default_model: string;
  models: string[];
  supports_reference_images?: boolean;
}

export interface VisualStylePreset {
  id: string;
  name: string;
  prompt: string;
  negative_prompt: string;
}

export interface BootstrapInfo {
  version: string;
  platform?: string;
  is_portable_mode: boolean;
  data_dir: string;
  config: AppConfig;
  secrets_status: Record<string, boolean>;
  secrets_decryption_failed: boolean;
  fish_models: FishModelInfo[];
  llm_presets: LlmPreset[];
  image_presets: ImagePreset[];
  visual_styles: VisualStylePreset[];
  fish_tags: {
    emotions?: string[];
    tones?: string[];
    sfx?: string[];
    pauses?: string[];
    scoped_tags?: string[];
    bgm_moods?: string[];
  };
  projects: ProjectSummary[];
  bgm_tracks: BgmTrack[];
  voice_bookmarks: VoiceBookmark[];
}

export interface UsageSummary {
  input_units: number;
  cached_units: number;
  output_units: number;
  estimated_cost: number;
}

export interface ProjectDetail {
  book: Book;
  chapters: Chapter[];
  characters: Character[];
  voice_assignments: Record<string, VoiceAssignment>;
  character_line_counts: Record<string, number>;
  dict_entries: DictEntry[];
  usage_summary: Record<string, UsageSummary>;
  book_totals: BookUsageTotals;
}

export interface ChapterDraft {
  index: number;
  volume_name: string;
  title: string;
  raw_text: string;
  clean_text: string;
  char_count: number;
}

export interface ImportPreviewResult {
  encoding: string;
  total_chapters: number;
  total_chars: number;
  drafts: ChapterDraft[];
}

export interface TimelineEntry {
  segment_id: string;
  seq_order: number;
  speaker_id: string;
  speaker_name: string;
  seg_type: SegmentType;
  raw_text: string;
  start_ms: number;
  end_ms: number;
  is_estimated_within_merge: boolean;
}

export interface SubtitleCue {
  index: number;
  segment_id: string;
  speaker_id: string;
  speaker_name: string;
  start_ms: number;
  end_ms: number;
  text: string;
}

export interface ChapterTimeline {
  chapter_id: string;
  duration_ms: number;
  entries: TimelineEntry[];
  cues: SubtitleCue[];
  audio_signature: string;
  updated_at: string;
}

export interface StoryboardShot {
  id: string;
  chapter_id: string;
  shot_index: number;
  scene_id: string;
  segment_ids: string[];
  start_ms: number;
  end_ms: number;
  location: string;
  time_weather: string;
  shot_type: string;
  character_ids: string[];
  visual_prompt: string;
  use_prev_scene_ref: boolean;
  image_path: string;
  cache_key: string;
  status: ShotStatus;
  error_message: string;
  edited_by_user: boolean;
  updated_at: string;
}

export interface ReviewChapterData {
  chapter: Chapter;
  segments: Segment[];
  clips: Clip[];
  timeline: ChapterTimeline | null;
  shots: StoryboardShot[];
}

export interface RenderedPayload {
  text: string;
  utf8_bytes: number;
  dict_hash: string;
  is_speakable: boolean;
  vocal_intensity?: string;
  effective_model?: string;
  effective_temperature?: number | null;
  effective_speed?: number | null;
  effective_normalize?: boolean | null;
}

export interface FishVoiceModel {
  id: string;
  title: string;
  description: string;
  author: string;
  languages: string[];
  tags: string[];
  like_count: number;
  task_count: number;
  sample_audio_url: string;
}

export interface AuditionVoicePayload {
  mode: "sample" | "tts";
  character_id?: string | null;
  reference_id?: string | null;
  sample_url?: string | null;
  text?: string | null;
  speed?: number | null;
  direction?: string | null;
  voice_name?: string | null;
}

export interface AuditionVoiceResult {
  path: string;
  title: string;
  subtitle: string;
  reference_id: string;
  from_fallback_pool: boolean;
}

export interface ChapterStageProgress {
  chapter_id: string;
  chapter_index: number;
  title: string;
  stage: string;
  stage_label: string;
  progress_done: number;
  progress_total: number;
  detail: string;
  control_state: string;
  inflight_count: number;
  llm_done: number;
  llm_total: number;
  llm_status: string;
  llm_tokens: number;
  synth_done: number;
  synth_total: number;
  synth_status: string;
  fish_chars: number;
  export_status: string;
  export_percent?: number;
  export_stage_label?: string;
  export_detail?: string;
  visual_done?: number;
  visual_total?: number;
  visual_status?: string;
}

export interface PipelineProgressSnapshot {
  queue_id: string;
  book_id: string;
  book_title: string;
  label: string;
  created_at: string;
  is_running: boolean;
  total_chapters: number;
  workflow_mode: string;
  role_extract_status: string;
  role_extract_detail: string;
  annotate_done_chapters: number;
  annotate_total_chapters: number;
  synth_done_chapters: number;
  synth_total_chapters: number;
  export_done_chapters: number;
  export_total_chapters: number;
  done_chapters: number;
  failed_chapters: number;
  cancelled_chapters: number;
  review_waiting_chapters: number;
  llm_chunks_done: number;
  llm_chunks_total: number;
  llm_inflight: number;
  llm_concurrency?: number;
  llm_prompt_tokens: number;
  llm_cached_tokens: number;
  llm_completion_tokens: number;
  llm_total_tokens: number;
  synth_clips_done: number;
  synth_clips_total: number;
  fish_inflight: number;
  export_inflight?: number;
  export_concurrency?: number;
  image_inflight?: number;
  fish_chars: number;
  fish_utf8_bytes: number;
  overall_percent: number;
  summary_text: string;
  queue_state: string;
  inflight_requests: number;
  chapters: ChapterStageProgress[];
}

export interface QueueFinishedEvent {
  queue_id: string;
  book_id: string;
  book_title: string;
  label: string;
  done_chapters: number;
  failed_chapters: number;
  cancelled_chapters: number;
  review_waiting_chapters: number;
  error: string | null;
}

export interface LlmRequestEvent {
  queue_id: string;
  request_id: string;
  step_label: string;
  stage: string;
  status: string;
  model: string;
  url: string;
  attempt: number;
  max_attempts: number;
  proxy_mode: string;
  uses_proxy: boolean;
  proxy_url: string;
  route_reason: string;
  latency_ms: number;
  http_status: number | null;
  prompt_tokens: number;
  cached_tokens: number;
  completion_tokens: number;
  chapter_id: string;
  chunk_index: number;
  chunk_total: number;
  message: string;
}

export interface FishRequestEvent {
  queue_id: string;
  request_id: string;
  chapter_id: string;
  clip_id: string;
  step_label: string;
  text_preview: string;
  model: string;
  status: string;
  attempt: number;
  max_attempts: number;
  uses_proxy: boolean;
  proxy_url: string;
  route_reason: string;
  latency_ms: number;
  http_status: number | null;
  audio_bytes: number;
  message: string;
}

export interface ResolvedProxy {
  target: string;
  mode: string;
  effective_proxy: string | null;
  uses_proxy: boolean;
  source: string;
  reason: string;
  warning: string;
  raw_configured: string;
}

export interface ProxyProbeResult {
  proxy_url: string;
  reachable: boolean;
  latency_ms: number;
  message: string;
}

export interface ImageRequestEvent {
  queue_id: string;
  request_id: string;
  step_label: string;
  status: string;
  model: string;
  url: string;
  attempt: number;
  max_attempts: number;
  uses_proxy: boolean;
  proxy_url: string;
  latency_ms: number;
  http_status: number | null;
  chapter_id: string;
  shot_id: string;
  character_id: string;
  ref_count: number;
  message: string;
}

export interface ExportSubtitleResult {
  srt_path: string;
  lrc_path: string;
  cues_count: number;
}

export interface BatchSheetResult {
  total: number;
  succeeded: number;
  failed: number;
  errors: string[];
}

export interface VisualSummary {
  total_shots: number;
  done_shots: number;
  cached_hits: number;
  failed_shots: number;
  auto_sheets_generated: number;
  halted_kind: string;
  halted_reason: string;
}

export interface BundleExportOptions {
  include_srt: boolean;
  include_lrc: boolean;
  include_text_file: boolean;
  include_images: boolean;
  include_timeline_json: boolean;
}

export interface ChapterBundleResult {
  chapter_id: string;
  output_dir: string;
  audio_path: string | null;
  srt_path: string | null;
  lrc_path: string | null;
  timeline_json_path: string | null;
  exported_images: number;
  missing_shots: number;
}

export interface JianyingDraftExportResult {
  chapter_id: string;
  draft_dir: string;
  draft_name: string;
  duration_ms: number;
  image_clips_count: number;
  subtitle_clips_count: number;
  missing_shot_ids: string[];
}

export interface UpdateInfo {
  current_version: string;
  latest_version: string;
  has_update: boolean;
  download_url: string;
  sha256: string;
  notes: string;
  html_url: string;
  asset_name?: string;
  can_auto_apply?: boolean;
}

export interface TrayStageProgress {
  key: "llm" | "tts" | "mastering" | "visual" | "character_sheet" | "video_export" | string;
  label: string;
  status: string;
  percent: number;
  done: number;
  total: number;
  unit: string;
  inflight: number;
  concurrency: number;
  active: boolean;
}

export interface TrayTaskProgress {
  task_no: number;
  kind: "pipeline" | "character_sheet" | "storyboard_visual" | "video_export" | string;
  state: string;
  overall_percent: number;
  inflight_total: number;
  role_extract_status: string;
  stages: TrayStageProgress[];
}

export interface TrayProgressSummary {
  global_state: string;
  has_active_tasks: boolean;
  running_count: number;
  paused_count: number;
  active_task_count: number;
  overall_percent: number;
  inflight_total: number;
  showing_recent_completed: boolean;
  aggregate_stages: TrayStageProgress[];
  tasks: TrayTaskProgress[];
}

export interface TrayPopoverState {
  summary: TrayProgressSummary;
  theme: "light" | "dark" | string;
  main_visible: boolean;
  pinned: boolean;
}
