//! NovelVoice Studio v2.0 Tauri v2 桌面宿主应用：全量 IPC Commands 与实时事件推送。

mod tray;

use novelvoice_audio::{
    AudioMetadata, BundleExportOptions, ChapterBundleResult, JianyingDraftExportResult,
    align_shots_to_timeline, batch_export_chapters_structured, build_subtitle_cues,
    export_chapter_bundle, export_chapter_jianying_draft, probe_duration_fast, write_lrc_file,
    write_srt_file,
};
use novelvoice_core::{
    ChapterDraft, DEFAULT_CHAPTER_PATTERN, DEFAULT_VOLUME_PATTERN, FishAudioClient,
    FishRequestEvent, FishVoiceModel, ImageClient, ImageRequestEvent, LlmClient, LlmRequestEvent,
    NovelAnnotator, RenderedPayload, StoryboardDirector, SynthesizeRequest,
    detect_image_mime_and_ext, drafts_to_chapters, extract_reference_id, import_txt_file,
    render_segment_for_fish, resolve_tts_params_for_segments, resolve_voice_for_character,
};
use novelvoice_domain::{
    APP_VERSION, AppConfig, BgmMode, BgmTrack, Book, Chapter, ChapterStatus, ChapterTimeline,
    Character, Clip, DictEntry, ProjectSummary, Segment, ShotStatus, StoryboardShot,
    VoiceAssignment, VoiceBookmark, WorkflowMode, utc_now_iso,
};
use novelvoice_infra::{
    ConfigStore, PortablePaths, ProxyProbeResult, ProxyTarget, ResolvedProxy, ResourceCatalog,
    SecretStore, UpdateInfo, UpdatePlatform, check_remote_update_for_platform, download_update_zip,
    init_logging, probe_proxy_endpoint, replace_file_atomic, resolve_proxy_for_target,
    stage_update_zip, unique_temp_path, update_log_redaction_secrets, validate_safe_id,
};
use novelvoice_pipeline::{
    BackgroundJobKind, BackgroundJobRecord, ConcurrencyLimiter, PipelineOrchestrator,
    PipelineProgressSnapshot, QueueRunMeta, TaskControlGate, VisualScheduler, VisualSummary,
};
use novelvoice_storage::{
    ClipCache, ClipCacheKeyInput, ImageCache, ProjectManager, ProjectRepository, UsageSummary,
    compute_clip_cache_key,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_dialog::DialogExt;

static QUEUE_SEQ: AtomicU64 = AtomicU64::new(1);

pub struct ExportSession {
    pub final_path: PathBuf,
    pub tmp_path: PathBuf,
    pub file: fs::File,
}

#[derive(Debug, Serialize)]
pub struct ExportSessionInfo {
    pub session_id: String,
    pub output_path: String,
}

fn allow_asset_dir_if_present(app: &AppHandle, raw_dir: &str) {
    let trimmed = raw_dir.trim();
    if trimmed.is_empty() {
        return;
    }
    let dir = PathBuf::from(trimmed);
    if dir.is_dir() {
        if let Err(e) = app.asset_protocol_scope().allow_directory(&dir, true) {
            tracing::warn!("注册资产目录白名单失败（{}）：{e}", dir.display());
        }
    }
}

pub struct QueueRuntime {
    pub gate: Arc<TaskControlGate>,
    pub snapshot: PipelineProgressSnapshot,
    pub finished_seq: u64,
}

pub struct AppState {
    pub paths: PortablePaths,
    pub catalog: ResourceCatalog,
    pub config_store: ConfigStore,
    pub config: Mutex<AppConfig>,
    pub secrets: Mutex<SecretStore>,
    pub active_project_id: Mutex<Option<String>>,
    pub repos: Mutex<HashMap<String, Arc<ProjectRepository>>>,
    pub queues: Mutex<BTreeMap<String, QueueRuntime>>,
    pub queue_order: Mutex<Vec<String>>,
    pub llm_limiter: Arc<ConcurrencyLimiter>,
    pub fish_timeout_sec: Arc<AtomicU64>,
    pub bg_jobs: Mutex<BTreeMap<String, BackgroundJobRecord>>,
    pub tray_popover: Mutex<tray::TrayPopoverController>,
    pub llm_traces: Mutex<Vec<LlmRequestEvent>>,
    pub fish_traces: Mutex<Vec<FishRequestEvent>>,
    pub image_traces: Mutex<Vec<ImageRequestEvent>>,
    pub export_sessions: Mutex<HashMap<String, ExportSession>>,
    _log_guard: Option<tracing_appender::non_blocking::WorkerGuard>,
}

impl AppState {
    pub fn bootstrap() -> Self {
        Self::bootstrap_with_resource_dir(None)
    }

    pub fn bootstrap_with_resource_dir(resource_dir_hint: Option<&Path>) -> Self {
        let paths = PortablePaths::resolve_with_resource_dir(None, None, resource_dir_hint);
        let log_guard = init_logging(&paths.logs_dir());
        let catalog = ResourceCatalog::load(paths.clone()).unwrap_or_else(|e| {
            panic!(
                "加载 resources/ 配置失败（resources_dir={}）：{e}",
                paths.resources_dir.display()
            )
        });
        let config_store = ConfigStore::new(paths.clone());
        let config = config_store.load_config();
        let initial_llm_conc = config.active_llm_profile().concurrency.max(1);
        let initial_fish_timeout = config.fish.effective_timeout_sec();
        let secrets = SecretStore::open(paths.secrets_file());
        update_log_redaction_secrets(secrets.all_values_for_masking());
        Self {
            paths,
            catalog,
            config_store,
            config: Mutex::new(config),
            secrets: Mutex::new(secrets),
            active_project_id: Mutex::new(None),
            repos: Mutex::new(HashMap::new()),
            queues: Mutex::new(BTreeMap::new()),
            queue_order: Mutex::new(Vec::new()),
            llm_limiter: ConcurrencyLimiter::new(initial_llm_conc),
            fish_timeout_sec: Arc::new(AtomicU64::new(initial_fish_timeout)),
            bg_jobs: Mutex::new(BTreeMap::new()),
            tray_popover: Mutex::new(tray::TrayPopoverController::default()),
            llm_traces: Mutex::new(Vec::new()),
            fish_traces: Mutex::new(Vec::new()),
            image_traces: Mutex::new(Vec::new()),
            export_sessions: Mutex::new(HashMap::new()),
            _log_guard: log_guard,
        }
    }

    fn get_or_open_repo(&self, project_id: &str) -> Result<(Book, Arc<ProjectRepository>), String> {
        let safe_id = validate_safe_id(project_id, "project_id")?;
        if let Some(cached) = self.repos.lock().get(safe_id).cloned() {
            if let Ok(Some(book)) = cached.get_book() {
                return Ok((book, cached));
            }
            self.repos.lock().remove(safe_id);
        }
        let (book, repo) = ProjectManager::new(self.paths.clone())
            .open_project(safe_id)
            .map_err(|e| e.to_string())?;
        let arc_repo = Arc::new(repo);
        self.repos
            .lock()
            .insert(book.id.clone(), Arc::clone(&arc_repo));
        Ok((book, arc_repo))
    }

    fn open_active_repo(&self) -> Result<(Book, Arc<ProjectRepository>), String> {
        let pid = self
            .active_project_id
            .lock()
            .clone()
            .ok_or_else(|| "请先打开一个小说项目".to_string())?;
        self.get_or_open_repo(&pid)
    }

    fn open_repo_by_id_or_active(
        &self,
        book_id: Option<&str>,
    ) -> Result<(Book, Arc<ProjectRepository>), String> {
        let pid = match book_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => id.to_string(),
            None => self
                .active_project_id
                .lock()
                .clone()
                .ok_or_else(|| "请先打开一个小说项目".to_string())?,
        };
        self.get_or_open_repo(&pid)
    }
}

#[derive(Debug, Serialize)]
pub struct BootstrapInfo {
    pub version: String,
    pub platform: String,
    pub is_portable_mode: bool,
    pub data_dir: String,
    pub config: AppConfig,
    pub secrets_status: BTreeMap<String, bool>,
    pub secrets_decryption_failed: bool,
    pub fish_models: Vec<Value>,
    pub llm_presets: Vec<Value>,
    pub image_presets: Vec<Value>,
    pub visual_styles: Vec<Value>,
    pub fish_tags: Value,
    pub projects: Vec<ProjectSummary>,
    pub bgm_tracks: Vec<BgmTrack>,
    pub voice_bookmarks: Vec<VoiceBookmark>,
}

#[tauri::command]
fn get_bootstrap_info(state: State<'_, Arc<AppState>>) -> Result<BootstrapInfo, String> {
    let config = state.config.lock().clone();
    let secrets = state.secrets.lock();
    let mut secrets_status = BTreeMap::new();
    secrets_status.insert(
        config.fish.secret_key_name.clone(),
        secrets.has(&config.fish.secret_key_name),
    );
    for p in &config.llm_profiles {
        secrets_status.insert(p.secret_key_name.clone(), secrets.has(&p.secret_key_name));
    }
    for p in &config.image_profiles {
        secrets_status.insert(p.secret_key_name.clone(), secrets.has(&p.secret_key_name));
    }
    let decryption_failed = secrets.decryption_failed;
    drop(secrets);

    let projects = ProjectManager::new(state.paths.clone())
        .list_projects()
        .map_err(|e| e.to_string())?;

    Ok(BootstrapInfo {
        version: APP_VERSION.to_string(),
        platform: std::env::consts::OS.to_string(),
        is_portable_mode: state.paths.is_portable_mode,
        data_dir: state.paths.data_dir.to_string_lossy().to_string(),
        config,
        secrets_status,
        secrets_decryption_failed: decryption_failed,
        fish_models: state.catalog.fish_models(),
        llm_presets: state.catalog.llm_presets(),
        image_presets: state.catalog.image_presets(),
        visual_styles: state.catalog.visual_styles(),
        fish_tags: state.catalog.fish_tags_data.clone(),
        projects,
        bgm_tracks: state.config_store.load_bgm_tracks(),
        voice_bookmarks: state.config_store.load_voice_bookmarks(),
    })
}

#[tauri::command]
fn save_config(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    config: AppConfig,
) -> Result<AppConfig, String> {
    state
        .config_store
        .save_config(&config)
        .map_err(|e| e.to_string())?;
    let next_llm_conc = config.active_llm_profile().concurrency.max(1);
    let next_fish_timeout = config.fish.effective_timeout_sec();
    *state.config.lock() = config.clone();
    // 立即热更新全局共享 LLM 并发上限与 Fish 超时时间，运行中/暂停恢复的队列立刻生效
    state.llm_limiter.set_max_concurrency(next_llm_conc);
    state
        .fish_timeout_sec
        .store(next_fish_timeout, Ordering::Relaxed);
    let updated_snaps: Vec<PipelineProgressSnapshot> = {
        let mut qs = state.queues.lock();
        let mut snaps = Vec::new();
        for rt in qs.values_mut() {
            if rt.snapshot.is_running && rt.snapshot.llm_concurrency != next_llm_conc {
                rt.snapshot.llm_concurrency = next_llm_conc;
                snaps.push(rt.snapshot.clone());
            }
        }
        snaps
    };
    for snap in updated_snaps {
        let _ = app.emit("pipeline:progress", &snap);
    }
    tray::sync_tray_state(&app, state.inner());
    Ok(config)
}

#[tauri::command]
fn set_secret(state: State<'_, Arc<AppState>>, name: String, value: String) -> Result<bool, String> {
    let mut secrets = state.secrets.lock();
    secrets.set(&name, &value)?;
    update_log_redaction_secrets(secrets.all_values_for_masking());
    Ok(secrets.has(&name))
}

// ==================== 项目管理 ====================

#[derive(Debug, Serialize)]
pub struct ImportPreviewResult {
    pub encoding: String,
    pub total_chapters: usize,
    pub total_chars: i64,
    pub drafts: Vec<ChapterDraft>,
}

#[tauri::command]
fn preview_import_txt(
    state: State<'_, Arc<AppState>>,
    file_path: String,
    encoding_override: Option<String>,
    chapter_pattern: Option<String>,
    volume_pattern: Option<String>,
) -> Result<ImportPreviewResult, String> {
    let pat = chapter_pattern
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_CHAPTER_PATTERN);
    let vpat = volume_pattern
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_VOLUME_PATTERN);
    let ads = state.catalog.ad_patterns();
    let (encoding, drafts) = import_txt_file(
        Path::new(&file_path),
        encoding_override.as_deref(),
        pat,
        vpat,
        &ads,
    )?;
    let total_chars: i64 = drafts.iter().map(|d| i64::from(d.char_count)).sum();
    Ok(ImportPreviewResult {
        encoding,
        total_chapters: drafts.len(),
        total_chars,
        drafts,
    })
}

#[derive(Debug, Deserialize)]
pub struct CreateProjectPayload {
    pub title: String,
    pub author: String,
    pub workflow_mode: WorkflowMode,
    pub fish_model: String,
    pub file_path: Option<String>,
    pub drafts: Vec<ChapterDraft>,
}

#[tauri::command]
fn create_project(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    payload: CreateProjectPayload,
) -> Result<Book, String> {
    let cfg = state.config.lock().clone();
    let mgr = ProjectManager::new(state.paths.clone());
    let (book, repo) = mgr
        .create_project(
            &payload.title,
            &payload.author,
            payload.workflow_mode,
            &cfg.active_llm_profile_id,
            &payload.fish_model,
            BgmMode::Off,
            "",
            cfg.audio.bgm_default_volume_db,
        )
        .map_err(|e| e.to_string())?;

    if !payload.drafts.is_empty() {
        let chapters = drafts_to_chapters(&payload.drafts, 1);
        repo.upsert_chapters(&chapters).map_err(|e| e.to_string())?;
    }
    if let Some(src) = payload.file_path {
        let src_p = Path::new(&src);
        if src_p.is_file() {
            let dst = state
                .paths
                .project_dir(&book.id)
                .join("source")
                .join(src_p.file_name().unwrap_or_default());
            let _ = fs::copy(src_p, dst);
        }
    }

    allow_asset_dir_if_present(&app, &book.export_dir);
    state
        .repos
        .lock()
        .insert(book.id.clone(), Arc::new(repo));
    *state.active_project_id.lock() = Some(book.id.clone());
    Ok(book)
}

#[derive(Debug, Serialize)]
pub struct BookUsageTotals {
    pub total_chars: i64,
    pub llm_prompt_tokens: i64,
    pub llm_cached_tokens: i64,
    pub llm_completion_tokens: i64,
    pub llm_total_tokens: i64,
    pub fish_chars: i64,
    pub fish_utf8_bytes: i64,
}

#[derive(Debug, Serialize)]
pub struct ProjectDetail {
    pub book: Book,
    pub chapters: Vec<Chapter>,
    pub characters: Vec<Character>,
    pub voice_assignments: BTreeMap<String, VoiceAssignment>,
    pub character_line_counts: BTreeMap<String, i64>,
    pub dict_entries: Vec<DictEntry>,
    pub usage_summary: BTreeMap<String, UsageSummary>,
    pub book_totals: BookUsageTotals,
}

#[tauri::command]
fn open_project(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    project_id: String,
) -> Result<ProjectDetail, String> {
    let (book, repo) = state.get_or_open_repo(&project_id)?;
    allow_asset_dir_if_present(&app, &book.export_dir);
    *state.active_project_id.lock() = Some(book.id.clone());

    let chapters = repo.list_chapters().map_err(|e| e.to_string())?;
    let total_chars: i64 = chapters.iter().map(|c| i64::from(c.char_count)).sum();
    let (
        llm_prompt_tokens,
        llm_cached_tokens,
        llm_completion_tokens,
        llm_total_tokens,
        fish_chars,
        fish_utf8_bytes,
    ) = repo.summarize_book_totals().unwrap_or((0, 0, 0, 0, 0, 0));

    Ok(ProjectDetail {
        book,
        chapters,
        characters: repo.list_characters().map_err(|e| e.to_string())?,
        voice_assignments: repo.list_voice_assignments().map_err(|e| e.to_string())?,
        character_line_counts: repo.get_character_line_counts().map_err(|e| e.to_string())?,
        dict_entries: repo.list_dict_entries().map_err(|e| e.to_string())?,
        usage_summary: repo.summarize_usage().map_err(|e| e.to_string())?,
        book_totals: BookUsageTotals {
            total_chars,
            llm_prompt_tokens,
            llm_cached_tokens,
            llm_completion_tokens,
            llm_total_tokens,
            fish_chars,
            fish_utf8_bytes,
        },
    })
}

#[tauri::command]
fn list_projects(state: State<'_, Arc<AppState>>) -> Result<Vec<ProjectSummary>, String> {
    ProjectManager::new(state.paths.clone())
        .list_projects()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_project(
    state: State<'_, Arc<AppState>>,
    project_id: String,
    keep_exports: bool,
) -> Result<(), String> {
    {
        let mut active = state.active_project_id.lock();
        if active.as_deref() == Some(project_id.as_str()) {
            *active = None;
        }
    }
    // 先释放缓存的 SQLite 连接句柄，再删除磁盘目录（防止 Windows 文件占用报错）
    state.repos.lock().remove(project_id.trim());
    ProjectManager::new(state.paths.clone())
        .delete_project(&project_id, keep_exports)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn update_book(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    mut book: Book,
) -> Result<Book, String> {
    let (_, repo) = state.open_active_repo()?;
    repo.save_book(&mut book).map_err(|e| e.to_string())?;
    allow_asset_dir_if_present(&app, &book.export_dir);
    Ok(book)
}

// ==================== 章节 & 批量导出 ====================

#[tauri::command]
fn list_chapters(state: State<'_, Arc<AppState>>) -> Result<Vec<Chapter>, String> {
    let (_, repo) = state.open_active_repo()?;
    repo.list_chapters().map_err(|e| e.to_string())
}

#[tauri::command]
fn reset_chapters_for_reprocess(
    state: State<'_, Arc<AppState>>,
    chapter_ids: Vec<String>,
) -> Result<usize, String> {
    let (book, repo) = state.open_active_repo()?;
    let cache = ClipCache::open(state.paths.project_dir(&book.id).join("cache").join("clips"));
    let ext = state.config.lock().fish.format.clone();
    let mut cleaned = 0usize;
    for cid in &chapter_ids {
        let (unref, old_exp) = repo
            .reset_chapter_for_reprocess(cid)
            .map_err(|e| e.to_string())?;
        for (ck, fp) in unref {
            cache.delete(&ck, &ext);
            if !fp.is_empty() {
                let _ = fs::remove_file(fp);
            }
        }
        if !old_exp.is_empty() {
            let _ = fs::remove_file(old_exp);
        }
        cleaned += 1;
    }
    Ok(cleaned)
}

#[tauri::command]
fn batch_export_chapters(
    state: State<'_, Arc<AppState>>,
    chapter_ids: Vec<String>,
    destination_root: String,
    nested_chapter_dirs: bool,
    include_text_file: bool,
) -> Result<(String, usize), String> {
    let (book, repo) = state.open_active_repo()?;
    let all = repo.list_chapters().map_err(|e| e.to_string())?;
    let selected: Vec<Chapter> = if chapter_ids.is_empty() {
        all
    } else {
        all.into_iter()
            .filter(|c| chapter_ids.contains(&c.id))
            .collect()
    };
    let (dir, files) = batch_export_chapters_structured(
        &book.title,
        &selected,
        Path::new(&destination_root),
        nested_chapter_dirs,
        include_text_file,
    )
    .map_err(|e| e.to_string())?;
    Ok((dir.to_string_lossy().to_string(), files.len()))
}

// ==================== 角色与音色 ====================

#[tauri::command]
fn save_character(state: State<'_, Arc<AppState>>, character: Character) -> Result<(), String> {
    if !character.id.trim().is_empty() {
        validate_safe_id(&character.id, "character_id")?;
    }
    let (_, repo) = state.open_active_repo()?;
    repo.upsert_character(&character, false)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn merge_characters(
    state: State<'_, Arc<AppState>>,
    source_id: String,
    target_id: String,
) -> Result<(), String> {
    let (_, repo) = state.open_active_repo()?;
    repo.merge_characters(&source_id, &target_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn save_voice_assignment(
    state: State<'_, Arc<AppState>>,
    mut assignment: VoiceAssignment,
) -> Result<VoiceAssignment, String> {
    let (_, repo) = state.open_active_repo()?;
    assignment.reference_id = extract_reference_id(&assignment.reference_id);
    repo.save_voice_assignment(&assignment)
        .map_err(|e| e.to_string())?;
    Ok(assignment)
}

#[tauri::command]
async fn search_fish_voices(
    state: State<'_, Arc<AppState>>,
    title: String,
    tag: String,
    language: String,
    page_number: usize,
) -> Result<Vec<FishVoiceModel>, String> {
    let cfg = state.config.lock().clone();
    let api_key = state.secrets.lock().get(&cfg.fish.secret_key_name);
    let client = FishAudioClient::new(
        api_key,
        cfg.fish,
        state.catalog.clone(),
        cfg.proxy,
        None,
        None,
    )
    .map_err(|e| e.to_string())?;
    client
        .list_models(&title, &tag, &language, 24, page_number.max(1))
        .await
        .map_err(|e| e.to_string())
}

#[derive(Debug, Deserialize)]
pub struct AuditionVoicePayload {
    /// "sample" 下载官方示例音频；"tts" 使用 Fish TTS 实时合成试听
    pub mode: String,
    pub character_id: Option<String>,
    pub reference_id: Option<String>,
    pub sample_url: Option<String>,
    pub text: Option<String>,
    pub speed: Option<f64>,
    pub direction: Option<String>,
    pub voice_name: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct AuditionVoiceResult {
    pub path: String,
    pub title: String,
    pub subtitle: String,
    pub reference_id: String,
    pub from_fallback_pool: bool,
}

#[tauri::command]
async fn audition_voice(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    payload: AuditionVoicePayload,
) -> Result<AuditionVoiceResult, String> {
    let cfg = state.config.lock().clone();
    let api_key = state.secrets.lock().get(&cfg.fish.secret_key_name);
    let app_for_fish = app.clone();
    let state_for_fish = Arc::clone(state.inner());
    let client = FishAudioClient::new(
        api_key,
        cfg.fish.clone(),
        state.catalog.clone(),
        cfg.proxy.clone(),
        None,
        Some(Arc::new(move |ev| {
            {
                let mut traces = state_for_fish.fish_traces.lock();
                if traces.len() >= 200 {
                    traces.remove(0);
                }
                traces.push(ev.clone());
            }
            let _ = app_for_fish.emit("fish:trace", &ev);
        })),
    )
    .map_err(|e| e.to_string())?;

    let samples_dir = state.paths.voice_samples_dir();
    let mode = payload.mode.trim().to_ascii_lowercase();

    if mode == "sample" {
        let sample_url = payload.sample_url.unwrap_or_default();
        let ref_id = extract_reference_id(payload.reference_id.as_deref().unwrap_or(""));
        let safe_id: String = ref_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .take(48)
            .collect();
        let file_stem = if safe_id.is_empty() {
            format!(
                "sample_{:x}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
            )
        } else {
            format!("sample_{safe_id}")
        };
        let lower_url = sample_url.to_ascii_lowercase();
        let ext = if lower_url.contains(".wav") {
            "wav"
        } else if lower_url.contains(".ogg") {
            "ogg"
        } else if lower_url.contains(".m4a") {
            "m4a"
        } else {
            "mp3"
        };
        let dest = samples_dir.join(format!("{file_stem}.{ext}"));
        let saved = client
            .download_sample_audio(&sample_url, &dest)
            .await
            .map_err(|e| e.to_string())?;
        let title = payload
            .voice_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                if ref_id.is_empty() {
                    "Fish 官方音色".to_string()
                } else {
                    let prefix: String = ref_id.chars().take(10).collect();
                    format!("音色 {prefix}")
                }
            });
        return Ok(AuditionVoiceResult {
            path: saved.to_string_lossy().to_string(),
            title,
            subtitle: "Fish 官方示例（本地代理缓存）".to_string(),
            reference_id: ref_id,
            from_fallback_pool: false,
        });
    }

    // TTS 实时合成试听：支持「当前角色试听（含兜底池解析）」与「音色市场/兜底池任意 ID 试听」
    let mut ref_id = extract_reference_id(payload.reference_id.as_deref().unwrap_or(""));
    let mut speed = payload.speed.unwrap_or(1.0).clamp(0.5, 2.0);
    let mut direction = payload.direction.unwrap_or_default().trim().to_string();
    let mut display_name = payload.voice_name.unwrap_or_default().trim().to_string();
    let mut from_fallback_pool = false;
    let mut model = cfg.fish.model.clone();
    let default_text = "你好".to_string();

    if let Ok((book, repo)) = state.open_active_repo() {
        if !book.fish_model.is_empty() {
            model = book.fish_model.clone();
        }
        if let Some(cid) = payload
            .character_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let chars = repo.list_characters().map_err(|e| e.to_string())?;
            let assignments = repo.list_voice_assignments().map_err(|e| e.to_string())?;
            if let Some(ch) = chars.iter().find(|c| c.id == cid) {
                if display_name.is_empty() {
                    display_name = ch.name.clone();
                }
                let saved_va = assignments.get(&ch.id);
                if payload.speed.is_none() {
                    if let Some(va) = saved_va {
                        speed = va.speed.clamp(0.5, 2.0);
                    }
                }
                if direction.is_empty() {
                    if let Some(va) = saved_va {
                        direction = va.default_direction.trim().to_string();
                    }
                }
                if ref_id.is_empty() {
                    let resolved = resolve_voice_for_character(ch, &assignments, &cfg.voice_pool);
                    ref_id = resolved.reference_id;
                    from_fallback_pool = resolved.is_auto_assigned
                        || saved_va.is_none_or(|a| a.reference_id.trim().is_empty());
                }
            }
        }
        drop(repo);
    }

    let raw_text = payload
        .text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or(default_text);

    let clean_dir = direction.replace(['[', ']'], "");
    let tts_text = if clean_dir.trim().is_empty() {
        raw_text
    } else {
        format!("[{}] {raw_text}", clean_dir.trim())
    };

    let effective_speed = if state.catalog.fish_model_supports_custom_prosody(&model) {
        speed
    } else {
        1.0
    };
    let safe_latency = client.resolve_safe_latency(&model, &cfg.fish.latency);
    let cache_key = compute_clip_cache_key(&ClipCacheKeyInput {
        rendered_text: &tts_text,
        reference_id: &ref_id,
        fish_model: &model,
        speed: effective_speed,
        volume_db: 0.0,
        latency: &safe_latency,
        normalize: cfg.fish.normalize,
        audio_format: &cfg.fish.format,
        mp3_bitrate: cfg.fish.mp3_bitrate,
        sample_rate: cfg.fish.sample_rate,
        dict_hash: "",
        temperature: Some(cfg.fish.temperature),
        top_p: Some(cfg.fish.top_p),
    });

    let cache = ClipCache::open(samples_dir);
    let saved_path = if let Some(hit) = cache.get(&cache_key, &cfg.fish.format) {
        hit
    } else {
        let bytes = client
            .synthesize(&SynthesizeRequest {
                text: tts_text,
                reference_id: ref_id.clone(),
                model_id: Some(model.clone()),
                speed: effective_speed,
                step_label: format!(
                    "角色试听 · {}",
                    if display_name.is_empty() {
                        "音色预览"
                    } else {
                        display_name.as_str()
                    }
                ),
                attempt: 1,
                max_attempts: 1,
                ..Default::default()
            })
            .await
            .map_err(|e| e.to_string())?;
        cache
            .put_bytes(&cache_key, &bytes, &cfg.fish.format)
            .map_err(|e| e.to_string())?
    };

    let title = if display_name.is_empty() {
        if ref_id.is_empty() {
            "默认音色试听".to_string()
        } else {
            let prefix: String = ref_id.chars().take(10).collect();
            format!("音色 {prefix}")
        }
    } else {
        display_name
    };
    let short_ref = if ref_id.is_empty() {
        "默认声线".to_string()
    } else {
        let prefix: String = ref_id.chars().take(8).collect();
        format!("{prefix}…")
    };
    let subtitle = if from_fallback_pool {
        format!("兜底音色池试听 ({short_ref}) · {model}")
    } else {
        format!("台词合成试听 ({short_ref}) · {model}")
    };

    Ok(AuditionVoiceResult {
        path: saved_path.to_string_lossy().to_string(),
        title,
        subtitle,
        reference_id: ref_id,
        from_fallback_pool,
    })
}

#[tauri::command]
fn save_voice_bookmarks(
    state: State<'_, Arc<AppState>>,
    bookmarks: Vec<VoiceBookmark>,
) -> Result<(), String> {
    state
        .config_store
        .save_voice_bookmarks(&bookmarks)
        .map_err(|e| e.to_string())
}

// ==================== 剧本审校与单句试听 ====================

#[derive(Debug, Serialize)]
pub struct ReviewChapterData {
    pub chapter: Chapter,
    pub segments: Vec<Segment>,
    pub clips: Vec<Clip>,
    pub timeline: Option<ChapterTimeline>,
    pub shots: Vec<StoryboardShot>,
}

#[tauri::command]
fn get_chapter_review_data(
    state: State<'_, Arc<AppState>>,
    chapter_id: String,
) -> Result<ReviewChapterData, String> {
    let (_, repo) = state.open_active_repo()?;
    let chapter = repo
        .get_chapter(&chapter_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "找不到该章节".to_string())?;
    let segments = repo.list_segments(&chapter_id).map_err(|e| e.to_string())?;
    let clips = repo.list_clips(&chapter_id).map_err(|e| e.to_string())?;
    let timeline = repo
        .get_chapter_timeline(&chapter_id)
        .map_err(|e| e.to_string())?;
    let shots = repo
        .list_chapter_shots(&chapter_id)
        .map_err(|e| e.to_string())?;
    Ok(ReviewChapterData {
        chapter,
        segments,
        clips,
        timeline,
        shots,
    })
}

#[tauri::command]
fn update_segment(state: State<'_, Arc<AppState>>, mut segment: Segment) -> Result<Segment, String> {
    let (_, repo) = state.open_active_repo()?;
    segment.edited_by_user = true;
    repo.update_segment(&segment).map_err(|e| e.to_string())?;
    Ok(segment)
}

#[tauri::command]
fn preview_rendered_segment(
    state: State<'_, Arc<AppState>>,
    segment: Segment,
) -> Result<RenderedPayload, String> {
    let (book, repo) = state.open_active_repo()?;
    let cfg = state.config.lock().clone();
    let chars = repo.list_characters().map_err(|e| e.to_string())?;
    let assignments = repo.list_voice_assignments().map_err(|e| e.to_string())?;
    let dicts = repo.list_dict_entries().map_err(|e| e.to_string())?;
    let ch = chars
        .iter()
        .find(|c| c.id == segment.speaker_id)
        .or_else(|| chars.iter().find(|c| c.id == "narrator"))
        .cloned()
        .unwrap_or_default();
    let va = resolve_voice_for_character(&ch, &assignments, &cfg.voice_pool);
    let base_model = if book.fish_model.is_empty() {
        cfg.fish.model.as_str()
    } else {
        book.fish_model.as_str()
    };
    let eff = resolve_tts_params_for_segments(
        std::slice::from_ref(&segment),
        base_model,
        va.speed,
        va.volume_db,
        &cfg.fish,
        &state.catalog,
    );
    let mut rendered = render_segment_for_fish(
        &segment,
        &eff.model_id,
        &state.catalog,
        Some(&va),
        &dicts,
        cfg.annotation.strip_dialogue_quotes,
        cfg.annotation.max_tags_per_segment,
        "",
    );
    rendered.effective_model = eff.model_id;
    rendered.effective_temperature = Some((eff.temperature * 100.0).round() / 100.0);
    rendered.effective_speed = Some((eff.speed * 100.0).round() / 100.0);
    rendered.effective_normalize = Some(eff.normalize);
    Ok(rendered)
}

#[tauri::command]
async fn synthesize_single_segment(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    segment: Segment,
) -> Result<String, String> {
    let (book, repo) = state.open_active_repo()?;
    let cfg = state.config.lock().clone();
    let api_key = state.secrets.lock().get(&cfg.fish.secret_key_name);
    let app_for_fish = app.clone();
    let state_for_fish = Arc::clone(state.inner());
    let client = FishAudioClient::new(
        api_key,
        cfg.fish.clone(),
        state.catalog.clone(),
        cfg.proxy.clone(),
        None,
        Some(Arc::new(move |ev| {
            {
                let mut traces = state_for_fish.fish_traces.lock();
                if traces.len() >= 200 {
                    traces.remove(0);
                }
                traces.push(ev.clone());
            }
            let _ = app_for_fish.emit("fish:trace", &ev);
        })),
    )
    .map_err(|e| e.to_string())?;

    let chars = repo.list_characters().map_err(|e| e.to_string())?;
    let assignments = repo.list_voice_assignments().map_err(|e| e.to_string())?;
    let dicts = repo.list_dict_entries().map_err(|e| e.to_string())?;
    let ch = chars
        .iter()
        .find(|c| c.id == segment.speaker_id)
        .or_else(|| chars.iter().find(|c| c.id == "narrator"))
        .cloned()
        .unwrap_or_default();
    let va = resolve_voice_for_character(&ch, &assignments, &cfg.voice_pool);
    let base_model = if book.fish_model.is_empty() {
        cfg.fish.model.as_str()
    } else {
        book.fish_model.as_str()
    };
    let mut eff = resolve_tts_params_for_segments(
        std::slice::from_ref(&segment),
        base_model,
        va.speed,
        va.volume_db,
        &cfg.fish,
        &state.catalog,
    );
    eff.latency = client.resolve_safe_latency(&eff.model_id, &eff.latency);
    let rendered = render_segment_for_fish(
        &segment,
        &eff.model_id,
        &state.catalog,
        Some(&va),
        &dicts,
        cfg.annotation.strip_dialogue_quotes,
        cfg.annotation.max_tags_per_segment,
        "",
    );
    drop(repo);
    if !rendered.is_speakable {
        return Err("该片段不含可朗读文本".to_string());
    }

    let cache_key = compute_clip_cache_key(&ClipCacheKeyInput {
        rendered_text: &rendered.text,
        reference_id: &va.reference_id,
        fish_model: &eff.model_id,
        speed: eff.speed,
        volume_db: eff.volume_db,
        latency: &eff.latency,
        normalize: eff.normalize,
        audio_format: &cfg.fish.format,
        mp3_bitrate: cfg.fish.mp3_bitrate,
        sample_rate: cfg.fish.sample_rate,
        dict_hash: &rendered.dict_hash,
        temperature: Some(eff.temperature),
        top_p: Some(eff.top_p),
    });

    let cache = ClipCache::open(state.paths.project_dir(&book.id).join("cache").join("clips"));
    if let Some(hit) = cache.get(&cache_key, &cfg.fish.format) {
        return Ok(hit.to_string_lossy().to_string());
    }

    let bytes = client
        .synthesize(&SynthesizeRequest {
            text: rendered.text,
            reference_id: va.reference_id,
            model_id: Some(eff.model_id),
            speed: eff.speed,
            volume_db: eff.volume_db,
            latency: Some(eff.latency),
            normalize: Some(eff.normalize),
            temperature: Some(eff.temperature),
            top_p: Some(eff.top_p),
            inline_dict_items: rendered.inline_dict_items,
            ..Default::default()
        })
        .await
        .map_err(|e| e.to_string())?;

    let saved = cache
        .put_bytes(&cache_key, &bytes, &cfg.fish.format)
        .map_err(|e| e.to_string())?;
    Ok(saved.to_string_lossy().to_string())
}

#[tauri::command]
fn mark_chapter_reviewed(
    state: State<'_, Arc<AppState>>,
    chapter_id: String,
) -> Result<(), String> {
    let (_, repo) = state.open_active_repo()?;
    repo.update_chapter_status(&chapter_id, ChapterStatus::Reviewed, None, None, None)
        .map_err(|e| e.to_string())
}

// ==================== BGM 管理 ====================

#[tauri::command]
fn import_bgm_file(state: State<'_, Arc<AppState>>, source_path: String) -> Result<BgmTrack, String> {
    let src = Path::new(&source_path);
    if !src.is_file() {
        return Err("找不到音频文件".to_string());
    }
    let fname = src
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("bgm.mp3");
    let stem = src
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or("背景音乐");
    let id = format!(
        "bgm_{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    );
    let dst = state.paths.bgm_dir().join(format!("{id}_{fname}"));
    fs::create_dir_all(state.paths.bgm_dir()).map_err(|e| e.to_string())?;
    fs::copy(src, &dst).map_err(|e| e.to_string())?;

    let duration_sec = probe_duration_fast(&dst);
    let track = BgmTrack {
        id,
        name: stem.to_string(),
        file_path: dst.to_string_lossy().to_string(),
        moods: Vec::new(),
        volume_offset_db: 0.0,
        duration_sec,
        enabled: true,
    };
    let mut tracks = state.config_store.load_bgm_tracks();
    tracks.push(track.clone());
    state
        .config_store
        .save_bgm_tracks(&tracks)
        .map_err(|e| e.to_string())?;
    Ok(track)
}

#[tauri::command]
fn save_bgm_tracks(state: State<'_, Arc<AppState>>, tracks: Vec<BgmTrack>) -> Result<(), String> {
    state
        .config_store
        .save_bgm_tracks(&tracks)
        .map_err(|e| e.to_string())
}

// ==================== 多队列并发流水线控制 ====================

#[derive(Debug, Deserialize)]
pub struct RunPipelinePayload {
    pub book_id: Option<String>,
    pub label: Option<String>,
    pub chapter_ids: Vec<String>,
    pub workflow_mode: WorkflowMode,
    pub force_reannotate: bool,
    pub bypass_cache: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct QueueFinishedEvent {
    pub queue_id: String,
    pub book_id: String,
    pub book_title: String,
    pub label: String,
    pub done_chapters: usize,
    pub failed_chapters: usize,
    pub cancelled_chapters: usize,
    pub review_waiting_chapters: usize,
    pub error: Option<String>,
}

fn build_queue_label(chapters: &[Chapter], custom: Option<&str>) -> String {
    if let Some(lbl) = custom.map(str::trim).filter(|s| !s.is_empty()) {
        return lbl.to_string();
    }
    if chapters.is_empty() {
        return "空队列".to_string();
    }
    if chapters.len() == 1 {
        return format!("#{:03} {}", chapters[0].chapter_index, chapters[0].title);
    }
    let min_idx = chapters.iter().map(|c| c.chapter_index).min().unwrap_or(1);
    let max_idx = chapters.iter().map(|c| c.chapter_index).max().unwrap_or(1);
    format!("第 #{min_idx:03}~#{max_idx:03} 章（{} 章）", chapters.len())
}

#[tauri::command]
async fn start_pipeline(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    payload: RunPipelinePayload,
) -> Result<PipelineProgressSnapshot, String> {
    if payload.chapter_ids.is_empty() {
        return Err("请先勾选至少一个章节".to_string());
    }

    let (book, repo) = state.open_repo_by_id_or_active(payload.book_id.as_deref())?;
    let mut selected_chapters = Vec::new();
    for cid in &payload.chapter_ids {
        if let Some(ch) = repo.get_chapter(cid).map_err(|e| e.to_string())? {
            selected_chapters.push(ch);
        }
    }
    if selected_chapters.is_empty() {
        return Err("未找到所选章节，请刷新后重试".to_string());
    }

    let seq = QUEUE_SEQ.fetch_add(1, Ordering::SeqCst);
    let ts_part = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        % 0xffff;
    let queue_id = format!("q_{seq:03}_{ts_part:04x}");
    let label = build_queue_label(&selected_chapters, payload.label.as_deref());
    let created_at = utc_now_iso();

    let cfg = state.config.lock().clone();
    let profile = cfg.active_llm_profile();
    let llm_conc = profile.concurrency.max(1);
    state.llm_limiter.set_max_concurrency(llm_conc);
    let llm_key = state.secrets.lock().get(&profile.secret_key_name);
    let fish_key = state.secrets.lock().get(&cfg.fish.secret_key_name);

    let app_for_trace = app.clone();
    let state_for_trace = Arc::clone(state.inner());
    let qid_for_llm = queue_id.clone();
    let llm_client = LlmClient::new(
        profile,
        llm_key,
        state.catalog.clone(),
        cfg.proxy.clone(),
        Some(Arc::new(move |mut ev| {
            ev.queue_id = qid_for_llm.clone();
            {
                let mut traces = state_for_trace.llm_traces.lock();
                if traces.len() >= 400 {
                    traces.remove(0);
                }
                traces.push(ev.clone());
            }
            let _ = app_for_trace.emit("llm:trace", &ev);
        })),
        None,
    )
    .ok()
    .map(Arc::new);

    let app_for_fish = app.clone();
    let state_for_fish = Arc::clone(state.inner());
    let qid_for_fish = queue_id.clone();
    state
        .fish_timeout_sec
        .store(cfg.fish.effective_timeout_sec(), Ordering::Relaxed);
    let fish_client = FishAudioClient::new(
        fish_key,
        cfg.fish.clone(),
        state.catalog.clone(),
        cfg.proxy.clone(),
        None,
        Some(Arc::new(move |mut ev| {
            ev.queue_id = qid_for_fish.clone();
            {
                let mut traces = state_for_fish.fish_traces.lock();
                if traces.len() >= 500 {
                    traces.remove(0);
                }
                traces.push(ev.clone());
            }
            let _ = app_for_fish.emit("fish:trace", &ev);
        })),
    )
    .ok()
    .map(|cli| Arc::new(cli.with_shared_timeout(Arc::clone(&state.fish_timeout_sec))));

    let project_dir = state.paths.project_dir(&book.id);
    let clip_cache = ClipCache::open(project_dir.join("cache").join("clips"));
    let image_cache = ImageCache::open(state.paths.project_image_cache_dir(&book.id));
    let bgm_tracks = state.config_store.load_bgm_tracks();

    let (image_client, image_client_error) = if book.enable_visual_pipeline {
        let img_profile = cfg.find_image_profile(&book.image_profile_id);
        let img_key = state.secrets.lock().get(&img_profile.secret_key_name);
        let app_for_img = app.clone();
        let state_for_img = Arc::clone(state.inner());
        let qid_for_img = queue_id.clone();
        match ImageClient::new(
            img_profile,
            img_key,
            cfg.proxy.clone(),
            Some(Arc::new(move |mut ev| {
                ev.queue_id = qid_for_img.clone();
                {
                    let mut traces = state_for_img.image_traces.lock();
                    if traces.len() >= 300 {
                        traces.remove(0);
                    }
                    traces.push(ev.clone());
                }
                let _ = app_for_img.emit("image:trace", &ev);
            })),
        ) {
            Ok(cli) => (Some(Arc::new(cli)), None),
            Err(e) => (None, Some(e.to_string())),
        }
    } else {
        (None, None)
    };

    let orchestrator = Arc::new(PipelineOrchestrator {
        repo,
        clip_cache,
        catalog: state.catalog.clone(),
        config: cfg,
        bgm_tracks,
        llm_client,
        llm_limiter: Some(Arc::clone(&state.llm_limiter)),
        fish_client,
        image_client,
        image_client_error,
        image_cache: Some(image_cache),
        project_dir: Some(project_dir),
    });

    let gate = TaskControlGate::new(None);
    let initial_snapshot = PipelineProgressSnapshot {
        queue_id: queue_id.clone(),
        book_id: book.id.clone(),
        book_title: book.title.clone(),
        label: label.clone(),
        created_at: created_at.clone(),
        is_running: true,
        total_chapters: selected_chapters.len(),
        workflow_mode: payload.workflow_mode.as_str().to_string(),
        annotate_total_chapters: selected_chapters.len(),
        synth_total_chapters: selected_chapters.len(),
        export_total_chapters: selected_chapters.len(),
        llm_concurrency: llm_conc,
        summary_text: format!("正在启动队列：{label}"),
        queue_state: "running".to_string(),
        ..Default::default()
    };

    {
        let mut qs = state.queues.lock();
        let mut order = state.queue_order.lock();
        qs.insert(
            queue_id.clone(),
            QueueRuntime {
                gate: Arc::clone(&gate),
                snapshot: initial_snapshot.clone(),
                finished_seq: 0,
            },
        );
        order.push(queue_id.clone());
        // 保留最近 30 条非运行中历史队列，防止长期运行内存无限增长
        while order.len() > 30 {
            if let Some(pos) = order.iter().position(|id| {
                qs.get(id).is_some_and(|rt| !rt.snapshot.is_running)
            }) {
                let removed = order.remove(pos);
                qs.remove(&removed);
            } else {
                break;
            }
        }
    }
    let _ = app.emit("pipeline:progress", &initial_snapshot);
    tray::sync_tray_state(&app, state.inner());

    let app_for_task = app.clone();
    let state_for_task = Arc::clone(state.inner());
    let q_meta = QueueRunMeta {
        queue_id: queue_id.clone(),
        label: label.clone(),
        created_at,
    };
    let book_id_fin = book.id.clone();
    let book_title_fin = book.title.clone();
    let qid_fin = queue_id.clone();
    let label_fin = label.clone();

    tauri::async_runtime::spawn(async move {
        let app_for_snap = app_for_task.clone();
        let state_for_snap = Arc::clone(&state_for_task);
        let qid_for_snap = qid_fin.clone();
        let res = orchestrator
            .run_chapters(
                book,
                payload.chapter_ids,
                payload.workflow_mode,
                payload.force_reannotate,
                payload.bypass_cache,
                gate,
                q_meta,
                Some(Arc::new(move |snap| {
                    let applied = {
                        let mut qs = state_for_snap.queues.lock();
                        if let Some(rt) = qs.get_mut(&qid_for_snap) {
                            // 终态守卫：防止延迟尾帧在队列收尾完成后覆写已结束状态
                            if rt.finished_seq != 0 {
                                false
                            } else {
                                rt.snapshot = snap.clone();
                                true
                            }
                        } else {
                            false
                        }
                    };
                    if applied {
                        let _ = app_for_snap.emit("pipeline:progress", &snap);
                        tray::sync_tray_state(&app_for_snap, &state_for_snap);
                    }
                })),
            )
            .await;

        let mut done_ch = 0usize;
        let mut failed_ch = 0usize;
        let mut cancelled_ch = 0usize;
        let mut review_ch = 0usize;
        let err_msg = match &res {
            Ok(_) => None,
            Err(e) => Some(e.clone()),
        };

        if let Some(rt) = state_for_task.queues.lock().get_mut(&qid_fin) {
            rt.snapshot.is_running = false;
            rt.finished_seq = tray::next_finished_seq();
            if let Some(e) = &err_msg {
                rt.snapshot.queue_state = "failed".to_string();
                rt.snapshot.summary_text = format!("队列异常：{e}");
            } else if matches!(
                rt.snapshot.queue_state.as_str(),
                "" | "running" | "pausing" | "paused" | "cancelling"
            ) {
                rt.snapshot.queue_state =
                    if rt.snapshot.failed_chapters > 0 && rt.snapshot.done_chapters == 0 {
                        "failed".to_string()
                    } else if rt.snapshot.cancelled_chapters > 0
                        && rt.snapshot.done_chapters == 0
                        && rt.snapshot.failed_chapters == 0
                    {
                        "cancelled".to_string()
                    } else {
                        "done".to_string()
                    };
            }
            done_ch = rt.snapshot.done_chapters;
            failed_ch = rt.snapshot.failed_chapters;
            cancelled_ch = rt.snapshot.cancelled_chapters;
            review_ch = rt.snapshot.review_waiting_chapters;
            let _ = app_for_task.emit("pipeline:progress", &rt.snapshot);
        }
        tray::sync_tray_state(&app_for_task, &state_for_task);

        let _ = app_for_task.emit(
            "pipeline:finished",
            &QueueFinishedEvent {
                queue_id: qid_fin,
                book_id: book_id_fin,
                book_title: book_title_fin,
                label: label_fin,
                done_chapters: done_ch,
                failed_chapters: failed_ch,
                cancelled_chapters: cancelled_ch,
                review_waiting_chapters: review_ch,
                error: err_msg,
            },
        );
    });

    Ok(initial_snapshot)
}

#[tauri::command]
fn control_pipeline(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    queue_id: Option<String>,
    action: String,
    chapter_id: Option<String>,
) -> Result<(), String> {
    let gate = {
        let qs = state.queues.lock();
        if let Some(qid) = queue_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            qs.get(qid).map(|rt| Arc::clone(&rt.gate))
        } else {
            let order = state.queue_order.lock();
            order
                .iter()
                .rev()
                .find_map(|id| qs.get(id).filter(|rt| rt.snapshot.is_running).map(|rt| Arc::clone(&rt.gate)))
        }
    };
    let Some(gate) = gate else {
        return Ok(());
    };
    match (action.as_str(), chapter_id.as_deref()) {
        ("pause", None) => gate.request_pause_all(),
        ("resume", None) => gate.request_resume_all(),
        ("cancel", None) => gate.request_cancel_all(),
        ("pause", Some(cid)) => gate.request_pause_chapter(cid),
        ("resume", Some(cid)) => gate.request_resume_chapter(cid),
        ("cancel", Some(cid)) => gate.request_cancel_chapter(cid),
        _ => return Err(format!("未知控制动作：{action}")),
    }
    tray::sync_tray_state(&app, state.inner());
    Ok(())
}

#[tauri::command]
fn remove_queue(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    queue_id: String,
) -> Result<(), String> {
    let mut qs = state.queues.lock();
    if let Some(rt) = qs.get(&queue_id) {
        if rt.snapshot.is_running {
            return Err("该队列仍在运行中，请先中止后再移除".to_string());
        }
    }
    qs.remove(&queue_id);
    drop(qs);
    state.queue_order.lock().retain(|id| id != &queue_id);
    state.llm_traces.lock().retain(|ev| ev.queue_id != queue_id);
    state.fish_traces.lock().retain(|ev| ev.queue_id != queue_id);
    state.image_traces.lock().retain(|ev| ev.queue_id != queue_id);
    tray::sync_tray_state(&app, state.inner());
    Ok(())
}

#[tauri::command]
fn get_image_traces(state: State<'_, Arc<AppState>>) -> Vec<ImageRequestEvent> {
    state.image_traces.lock().clone()
}

#[tauri::command]
fn get_pipeline_state(
    state: State<'_, Arc<AppState>>,
) -> (
    Vec<PipelineProgressSnapshot>,
    Vec<LlmRequestEvent>,
    Vec<FishRequestEvent>,
) {
    let snapshots = {
        let qs = state.queues.lock();
        let order = state.queue_order.lock();
        order
            .iter()
            .rev()
            .filter_map(|id| qs.get(id).map(|rt| rt.snapshot.clone()))
            .collect()
    };
    (
        snapshots,
        state.llm_traces.lock().clone(),
        state.fish_traces.lock().clone(),
    )
}

#[tauri::command]
fn clear_traces(
    state: State<'_, Arc<AppState>>,
    target: String,
    queue_id: Option<String>,
) {
    let qid_filter = queue_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    match target.as_str() {
        "llm" => {
            let mut list = state.llm_traces.lock();
            if let Some(qid) = qid_filter {
                list.retain(|ev| ev.queue_id != qid);
            } else {
                list.clear();
            }
        }
        "fish" => {
            let mut list = state.fish_traces.lock();
            if let Some(qid) = qid_filter {
                list.retain(|ev| ev.queue_id != qid);
            } else {
                list.clear();
            }
        }
        "image" => {
            let mut list = state.image_traces.lock();
            if let Some(qid) = qid_filter {
                list.retain(|ev| ev.queue_id != qid);
            } else {
                list.clear();
            }
        }
        _ => {
            let mut l = state.llm_traces.lock();
            let mut f = state.fish_traces.lock();
            let mut im = state.image_traces.lock();
            if let Some(qid) = qid_filter {
                l.retain(|ev| ev.queue_id != qid);
                f.retain(|ev| ev.queue_id != qid);
                im.retain(|ev| ev.queue_id != qid);
            } else {
                l.clear();
                f.clear();
                im.clear();
            }
        }
    }
}

// ==================== 连通性测试、代理诊断与无损更新 ====================

#[tauri::command]
fn inspect_proxy_routes(state: State<'_, Arc<AppState>>) -> (ResolvedProxy, ResolvedProxy) {
    let cfg = state.config.lock().clone();
    let llm_url = cfg.active_llm_profile().base_url;
    let fish_url = cfg.fish.base_url;
    (
        resolve_proxy_for_target(&cfg.proxy, ProxyTarget::Llm, &llm_url),
        resolve_proxy_for_target(&cfg.proxy, ProxyTarget::Fish, &fish_url),
    )
}

#[tauri::command]
async fn probe_proxy(proxy_url: String) -> ProxyProbeResult {
    probe_proxy_endpoint(&proxy_url, Duration::from_secs(3)).await
}

#[tauri::command]
async fn test_llm_connection(state: State<'_, Arc<AppState>>) -> Result<(bool, String), String> {
    let cfg = state.config.lock().clone();
    let profile = cfg.active_llm_profile();
    let key = state.secrets.lock().get(&profile.secret_key_name);
    let client = LlmClient::new(profile, key, state.catalog.clone(), cfg.proxy, None, None)
        .map_err(|e| e.to_string())?;
    client.test_connection().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn test_fish_connection(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<(bool, String), String> {
    let cfg = state.config.lock().clone();
    let key = state.secrets.lock().get(&cfg.fish.secret_key_name);
    let app_for_fish = app.clone();
    let state_for_fish = Arc::clone(state.inner());
    let client = FishAudioClient::new(
        key,
        cfg.fish,
        state.catalog.clone(),
        cfg.proxy,
        None,
        Some(Arc::new(move |ev| {
            {
                let mut traces = state_for_fish.fish_traces.lock();
                if traces.len() >= 200 {
                    traces.remove(0);
                }
                traces.push(ev.clone());
            }
            let _ = app_for_fish.emit("fish:trace", &ev);
        })),
    )
    .map_err(|e| e.to_string())?;
    client.test_connection().await.map_err(|e| e.to_string())
}

// ==================== 字幕、角色定妆照、分镜出图与素材包/剪映导出 ====================

fn build_image_client_for_app(
    app: &AppHandle,
    state: &Arc<AppState>,
    profile_id: Option<&str>,
) -> Result<Arc<ImageClient>, String> {
    let cfg = state.config.lock().clone();
    let profile = match profile_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => cfg.find_image_profile(id),
        None => cfg.active_image_profile(),
    };
    let api_key = state.secrets.lock().get(&profile.secret_key_name);
    let app_c = app.clone();
    let state_c = Arc::clone(state);
    ImageClient::new(
        profile,
        api_key,
        cfg.proxy,
        Some(Arc::new(move |ev| {
            {
                let mut traces = state_c.image_traces.lock();
                if traces.len() >= 300 {
                    traces.remove(0);
                }
                traces.push(ev.clone());
            }
            let _ = app_c.emit("image:trace", &ev);
        })),
    )
    .map(Arc::new)
    .map_err(|e| e.to_string())
}

fn build_llm_client_for_app(
    app: &AppHandle,
    state: &Arc<AppState>,
    book_llm_profile_id: Option<&str>,
) -> Result<Arc<LlmClient>, String> {
    let cfg = state.config.lock().clone();
    let profile = book_llm_profile_id
        .and_then(|id| cfg.llm_profiles.iter().find(|p| p.id == id).cloned())
        .unwrap_or_else(|| cfg.active_llm_profile());
    let api_key = state.secrets.lock().get(&profile.secret_key_name);
    let app_c = app.clone();
    let state_c = Arc::clone(state);
    LlmClient::new(
        profile,
        api_key,
        state.catalog.clone(),
        cfg.proxy,
        Some(Arc::new(move |ev| {
            {
                let mut traces = state_c.llm_traces.lock();
                if traces.len() >= 400 {
                    traces.remove(0);
                }
                traces.push(ev.clone());
            }
            let _ = app_c.emit("llm:trace", &ev);
        })),
        None,
    )
    .map(Arc::new)
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn test_image_connection(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    profile_id: Option<String>,
) -> Result<(bool, String), String> {
    let client = build_image_client_for_app(&app, state.inner(), profile_id.as_deref())?;
    match client.test_connection().await {
        Ok((ms, bytes)) => Ok((
            true,
            format!(
                "生图连通成功！模型 {} · 耗时 {}ms · 返回 {:.1} KB",
                client.profile.model,
                ms,
                bytes as f64 / 1024.0
            ),
        )),
        Err(e) => Ok((false, e.to_string())),
    }
}

#[tauri::command]
fn get_chapter_timeline(
    state: State<'_, Arc<AppState>>,
    chapter_id: String,
) -> Result<Option<ChapterTimeline>, String> {
    let (_, repo) = state.open_active_repo()?;
    repo.get_chapter_timeline(&chapter_id)
        .map_err(|e| e.to_string())
}

#[derive(Debug, Serialize)]
pub struct ExportSubtitleResult {
    pub srt_path: String,
    pub lrc_path: String,
    pub cues_count: usize,
}

#[tauri::command]
fn export_chapter_subtitles(
    state: State<'_, Arc<AppState>>,
    chapter_id: String,
) -> Result<ExportSubtitleResult, String> {
    let (book, repo) = state.open_active_repo()?;
    let chapter = repo
        .get_chapter(&chapter_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "找不到该章节".to_string())?;
    let mut tl = repo
        .get_chapter_timeline(&chapter_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "该章节暂无时间轴数据，请先合成并导出本章音频。".to_string())?;

    let sub_cfg = state.config.lock().subtitle.clone();
    let cues = build_subtitle_cues(&tl.entries, &sub_cfg);
    if cues.is_empty() {
        return Err("没有可导出的有效字幕条目".to_string());
    }
    tl.cues = cues.clone();
    repo.save_chapter_timeline(&tl).map_err(|e| e.to_string())?;

    let base_audio = if !chapter.export_path.is_empty() {
        std::path::PathBuf::from(&chapter.export_path)
    } else {
        std::path::PathBuf::from(&book.export_dir).join(format!(
            "{:03}_{}.mp3",
            chapter.chapter_index,
            novelvoice_audio::sanitize_filename(&chapter.title, 80)
        ))
    };
    let meta = AudioMetadata {
        book_title: book.title,
        author: book.author,
        chapter_title: chapter.title,
        track_no: chapter.chapter_index.max(1) as u32,
    };

    let mut srt_str = String::new();
    let mut lrc_str = String::new();
    if sub_cfg.export_srt {
        let p = base_audio.with_extension("srt");
        write_srt_file(&cues, &p).map_err(|e| e.to_string())?;
        srt_str = p.to_string_lossy().to_string();
    }
    if sub_cfg.export_lrc {
        let p = base_audio.with_extension("lrc");
        write_lrc_file(&cues, &meta, &p).map_err(|e| e.to_string())?;
        lrc_str = p.to_string_lossy().to_string();
    }
    if sub_cfg.embed_mp3_lyrics
        && base_audio.is_file()
        && base_audio
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("mp3"))
    {
        let _ = novelvoice_audio::write_mp3_lyrics_tags(&base_audio, &cues, &meta);
    }

    let _ = repo.update_chapter_outputs(&chapter_id, Some(&srt_str), Some(&lrc_str), None, None);

    Ok(ExportSubtitleResult {
        srt_path: srt_str,
        lrc_path: lrc_str,
        cues_count: cues.len(),
    })
}

#[tauri::command]
async fn extract_missing_appearances(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<usize, String> {
    let (book, repo) = state.open_active_repo()?;
    let chars = repo.list_characters().map_err(|e| e.to_string())?;
    let missing: Vec<Character> = chars
        .into_iter()
        .filter(|c| !c.is_special && c.appearance_prompt.trim().is_empty())
        .collect();
    if missing.is_empty() {
        return Ok(0);
    }
    let chapters: Vec<Chapter> = repo
        .list_chapters()
        .map_err(|e| e.to_string())?
        .into_iter()
        .take(3)
        .collect();
    let llm = build_llm_client_for_app(&app, state.inner(), Some(&book.llm_profile_id))?;
    let annot_cfg = state.config.lock().annotation.clone();
    let annotator = NovelAnnotator::new(state.catalog.clone(), annot_cfg);
    let _llm_permit = state.llm_limiter.acquire().await;
    let (map, logs) = annotator
        .extract_missing_appearances(&chapters, &missing, &llm, 12000, None)
        .await
        .map_err(|e| e.to_string())?;
    drop(_llm_permit);
    for ul in &logs {
        let _ = repo.add_usage_log(ul);
    }
    let mut updated = 0usize;
    for (cid, desc) in map {
        if repo
            .update_character_visual(&cid, Some(&desc), None, None, None, None)
            .is_ok()
        {
            updated += 1;
        }
    }
    Ok(updated)
}

#[tauri::command]
async fn generate_character_sheet(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    character_id: String,
    force: bool,
) -> Result<Character, String> {
    let (book, repo) = state.open_active_repo()?;
    let ch = repo
        .get_character(&character_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "找不到该角色".to_string())?;
    let img_cli = build_image_client_for_app(&app, state.inner(), Some(&book.image_profile_id))?;
    let pdir = state.paths.project_dir(&book.id);
    let img_cache = ImageCache::open(state.paths.project_image_cache_dir(&book.id));
    let sched = VisualScheduler::new(repo, img_cache, state.catalog.clone(), img_cli, pdir);
    sched.generate_character_sheet(&book, &ch, force, None).await
}

#[derive(Debug, Serialize)]
pub struct BatchSheetResult {
    pub total: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub errors: Vec<String>,
}

#[tauri::command]
async fn batch_generate_character_sheets(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    include_minor: bool,
) -> Result<BatchSheetResult, String> {
    let (book, repo) = state.open_active_repo()?;
    let chars = repo.list_characters().map_err(|e| e.to_string())?;
    let targets: Vec<Character> = chars
        .into_iter()
        .filter(|c| {
            !c.is_special
                && !c.ref_image_locked
                && (include_minor || c.importance != "minor")
                && (c.ref_image_path.is_empty() || !Path::new(&c.ref_image_path).is_file())
        })
        .collect();
    let total = targets.len();
    if total == 0 {
        return Ok(BatchSheetResult {
            total: 0,
            succeeded: 0,
            failed: 0,
            errors: Vec::new(),
        });
    }
    let img_cli = build_image_client_for_app(&app, state.inner(), Some(&book.image_profile_id))?;
    let pdir = state.paths.project_dir(&book.id);
    let img_cache = ImageCache::open(state.paths.project_image_cache_dir(&book.id));
    let sched = VisualScheduler::new(repo, img_cache, state.catalog.clone(), img_cli, pdir);

    let job_guard = tray::BackgroundJobGuard::start(
        app.clone(),
        Arc::clone(state.inner()),
        BackgroundJobKind::CharacterSheet,
        total,
    );
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut errors = Vec::new();
    for (idx, ch) in targets.into_iter().enumerate() {
        match sched.generate_character_sheet(&book, &ch, false, None).await {
            Ok(_) => succeeded += 1,
            Err(e) => {
                failed += 1;
                errors.push(format!("{}：{e}", ch.name));
            }
        }
        let done = idx + 1;
        let pct = ((done as f64 / total.max(1) as f64) * 100.0).round() as u32;
        job_guard.update_progress(done, total, pct);
    }
    let final_state = if failed > 0 && succeeded == 0 {
        "failed"
    } else {
        "done"
    };
    let final_pct = if failed == 0 {
        100
    } else if total > 0 {
        ((succeeded as f64 / total as f64) * 100.0).round() as u32
    } else {
        0
    };
    job_guard.finish(final_state, succeeded, total, final_pct);
    Ok(BatchSheetResult {
        total,
        succeeded,
        failed,
        errors,
    })
}

#[tauri::command]
fn upload_character_ref_image(
    state: State<'_, Arc<AppState>>,
    character_id: String,
    source_path: String,
) -> Result<Character, String> {
    let (book, repo) = state.open_active_repo()?;
    let mut ch = repo
        .get_character(&character_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "找不到该角色".to_string())?;
    let src = Path::new(&source_path);
    if !src.is_file() {
        return Err("找不到所选图片文件".to_string());
    }
    let bytes = fs::read(src).map_err(|e| format!("读取图片失败：{e}"))?;
    if bytes.is_empty() {
        return Err("图片文件为空".to_string());
    }
    let safe_char_id = validate_safe_id(&ch.id, "character_id")?;
    let (_, ext) = detect_image_mime_and_ext(&bytes);
    let dir = state.paths.project_character_images_dir(&book.id);
    fs::create_dir_all(&dir).map_err(|e| format!("创建角色图片目录失败：{e}"))?;
    let dst = dir.join(format!("{safe_char_id}.{ext}"));
    let tmp = unique_temp_path(&dst, "ref");
    fs::write(&tmp, &bytes).map_err(|e| format!("写入角色图片失败：{e}"))?;
    replace_file_atomic(&tmp, &dst).map_err(|e| format!("替换角色图片失败：{e}"))?;

    let path_str = dst.to_string_lossy().to_string();
    repo.update_character_visual(
        &ch.id,
        None,
        Some(&path_str),
        Some("manual"),
        Some(""),
        Some(true),
    )
    .map_err(|e| e.to_string())?;
    ch.ref_image_path = path_str;
    ch.ref_image_status = "manual".to_string();
    ch.ref_image_error.clear();
    ch.ref_image_locked = true;
    Ok(ch)
}

#[tauri::command]
fn list_chapter_shots(
    state: State<'_, Arc<AppState>>,
    chapter_id: String,
) -> Result<Vec<StoryboardShot>, String> {
    let (_, repo) = state.open_active_repo()?;
    repo.list_chapter_shots(&chapter_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn plan_chapter_storyboard(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    chapter_id: String,
    force_replan: bool,
) -> Result<Vec<StoryboardShot>, String> {
    let (book, repo) = state.open_active_repo()?;
    let existing = repo
        .list_chapter_shots(&chapter_id)
        .map_err(|e| e.to_string())?;
    if !force_replan && !existing.is_empty() {
        return Ok(existing);
    }
    let chapter = repo
        .get_chapter(&chapter_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "找不到该章节".to_string())?;
    let segments = repo.list_segments(&chapter_id).map_err(|e| e.to_string())?;
    if segments.is_empty() {
        return Err("本章尚未完成配音切分与标注，请先运行标注或全流程。".to_string());
    }
    let chars = repo.list_characters().map_err(|e| e.to_string())?;
    let timeline = repo
        .get_chapter_timeline(&chapter_id)
        .map_err(|e| e.to_string())?;

    let _ = repo.update_chapter_outputs(&chapter_id, None, None, None, Some("planning"));
    let llm = build_llm_client_for_app(&app, state.inner(), Some(&book.llm_profile_id))?;
    let director = StoryboardDirector::new(state.catalog.clone());
    let plan_res = director
        .plan_chapter(
            &book,
            &chapter,
            &segments,
            &chars,
            timeline.as_ref(),
            &llm,
            Some(Arc::clone(&state.llm_limiter)),
            None,
            None,
        )
        .await
        .map_err(|e| {
            let _ = repo.update_chapter_outputs(&chapter_id, None, None, None, Some("failed"));
            e.to_string()
        })?;

    for ul in &plan_res.usage_logs {
        let _ = repo.add_usage_log(ul);
    }
    repo.replace_chapter_shots(&chapter_id, &plan_res.shots)
        .map_err(|e| e.to_string())?;
    let _ = repo.update_chapter_outputs(&chapter_id, None, None, None, Some("planned"));
    Ok(plan_res.shots)
}

#[tauri::command]
fn update_storyboard_shot(
    state: State<'_, Arc<AppState>>,
    mut shot: StoryboardShot,
) -> Result<StoryboardShot, String> {
    let (_, repo) = state.open_active_repo()?;
    shot.edited_by_user = true;
    repo.upsert_shot(&shot).map_err(|e| e.to_string())?;
    Ok(shot)
}

#[tauri::command]
fn split_storyboard_shot(
    state: State<'_, Arc<AppState>>,
    chapter_id: String,
    shot_id: String,
    split_before_segment_id: String,
) -> Result<Vec<StoryboardShot>, String> {
    let (_, repo) = state.open_active_repo()?;
    let mut shots = repo
        .list_chapter_shots(&chapter_id)
        .map_err(|e| e.to_string())?;
    let Some(pos) = shots.iter().position(|s| s.id == shot_id) else {
        return Err("找不到待拆分的分镜".to_string());
    };
    let target = shots[pos].clone();
    let Some(seg_pos) = target
        .segment_ids
        .iter()
        .position(|id| id == &split_before_segment_id)
    else {
        return Err("找不到拆分点对应的片段".to_string());
    };
    if seg_pos == 0 || seg_pos >= target.segment_ids.len() {
        return Err("无法在镜头首句之前拆分".to_string());
    }
    let left_segs = target.segment_ids[..seg_pos].to_vec();
    let right_segs = target.segment_ids[seg_pos..].to_vec();

    let mut left = target.clone();
    left.segment_ids = left_segs;
    left.edited_by_user = true;

    let mut right = target;
    right.segment_ids = right_segs;
    right.use_prev_scene_ref = true;
    right.image_path.clear();
    right.cache_key.clear();
    right.status = ShotStatus::Pending;
    right.error_message.clear();
    right.edited_by_user = true;

    shots[pos] = left;
    shots.insert(pos + 1, right);

    for (idx, s) in shots.iter_mut().enumerate() {
        s.shot_index = idx as i32;
        s.id = format!("shot_{chapter_id}_{idx:04}");
    }
    if let Ok(Some(tl)) = repo.get_chapter_timeline(&chapter_id) {
        align_shots_to_timeline(&mut shots, &tl.entries, tl.duration_ms);
    }
    repo.replace_chapter_shots(&chapter_id, &shots)
        .map_err(|e| e.to_string())?;
    Ok(shots)
}

#[tauri::command]
fn merge_storyboard_shots(
    state: State<'_, Arc<AppState>>,
    chapter_id: String,
    shot_id_a: String,
    shot_id_b: String,
) -> Result<Vec<StoryboardShot>, String> {
    let (_, repo) = state.open_active_repo()?;
    let mut shots = repo
        .list_chapter_shots(&chapter_id)
        .map_err(|e| e.to_string())?;
    let Some(pos_a) = shots.iter().position(|s| s.id == shot_id_a) else {
        return Err("找不到待合并的第一个镜头".to_string());
    };
    let Some(pos_b) = shots.iter().position(|s| s.id == shot_id_b) else {
        return Err("找不到待合并的第二个镜头".to_string());
    };
    if pos_a.abs_diff(pos_b) != 1 {
        return Err("仅支持合并相邻的两个镜头".to_string());
    }
    let (first, second) = if pos_a < pos_b {
        (pos_a, pos_b)
    } else {
        (pos_b, pos_a)
    };
    let removed = shots.remove(second);
    let target = &mut shots[first];
    target.segment_ids.extend(removed.segment_ids);
    for cid in removed.character_ids {
        if !target.character_ids.contains(&cid) && target.character_ids.len() < 3 {
            target.character_ids.push(cid);
        }
    }
    target.edited_by_user = true;

    for (idx, s) in shots.iter_mut().enumerate() {
        s.shot_index = idx as i32;
        s.id = format!("shot_{chapter_id}_{idx:04}");
    }
    if let Ok(Some(tl)) = repo.get_chapter_timeline(&chapter_id) {
        align_shots_to_timeline(&mut shots, &tl.entries, tl.duration_ms);
    }
    repo.replace_chapter_shots(&chapter_id, &shots)
        .map_err(|e| e.to_string())?;
    Ok(shots)
}

#[tauri::command]
async fn generate_single_shot_image(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    chapter_id: String,
    shot_id: String,
    force: bool,
) -> Result<StoryboardShot, String> {
    let (book, repo) = state.open_active_repo()?;
    let chapter = repo
        .get_chapter(&chapter_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "找不到该章节".to_string())?;
    let shots = repo
        .list_chapter_shots(&chapter_id)
        .map_err(|e| e.to_string())?;
    let pos = shots
        .iter()
        .position(|s| s.id == shot_id)
        .ok_or_else(|| "找不到该分镜".to_string())?;
    let shot = shots[pos].clone();

    // 回溯同场景前序最近一张成功分镜图作为环境参考
    let prev_ref = if shot.use_prev_scene_ref {
        shots[..pos]
            .iter()
            .rev()
            .take_while(|s| s.scene_id == shot.scene_id)
            .find(|s| {
                s.status == ShotStatus::Done
                    && !s.image_path.is_empty()
                    && Path::new(&s.image_path).is_file()
            })
            .map(|s| std::path::PathBuf::from(&s.image_path))
    } else {
        None
    };

    let img_cli = build_image_client_for_app(&app, state.inner(), Some(&book.image_profile_id))?;
    let pdir = state.paths.project_dir(&book.id);
    let img_cache = ImageCache::open(state.paths.project_image_cache_dir(&book.id));
    let sched = VisualScheduler::new(repo, img_cache, state.catalog.clone(), img_cli, pdir);
    let (updated, _) = sched
        .generate_single_shot(&book, &chapter, &shot, prev_ref.as_deref(), force, None)
        .await
        .map_err(|(msg, _)| msg)?;
    Ok(updated)
}

#[tauri::command]
async fn run_chapter_visuals(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    chapter_id: String,
    force_replan: bool,
    bypass_cache: bool,
) -> Result<VisualSummary, String> {
    let (book, repo) = state.open_active_repo()?;
    let chapter = repo
        .get_chapter(&chapter_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "找不到该章节".to_string())?;

    let mut shots = repo
        .list_chapter_shots(&chapter_id)
        .map_err(|e| e.to_string())?;
    if force_replan || shots.is_empty() {
        let segments = repo.list_segments(&chapter_id).map_err(|e| e.to_string())?;
        if segments.is_empty() {
            return Err("本章尚未完成配音切分与标注，请先运行标注。".to_string());
        }
        let chars = repo.list_characters().map_err(|e| e.to_string())?;
        let timeline = repo
            .get_chapter_timeline(&chapter_id)
            .map_err(|e| e.to_string())?;
        let _ = repo.update_chapter_outputs(&chapter_id, None, None, None, Some("planning"));
        let llm = build_llm_client_for_app(&app, state.inner(), Some(&book.llm_profile_id))?;
        let director = StoryboardDirector::new(state.catalog.clone());
        let plan_res = director
            .plan_chapter(
                &book,
                &chapter,
                &segments,
                &chars,
                timeline.as_ref(),
                &llm,
                Some(Arc::clone(&state.llm_limiter)),
                None,
                None,
            )
            .await
            .map_err(|e| e.to_string())?;
        for ul in &plan_res.usage_logs {
            let _ = repo.add_usage_log(ul);
        }
        repo.replace_chapter_shots(&chapter_id, &plan_res.shots)
            .map_err(|e| e.to_string())?;
        shots = plan_res.shots;
    }

    let img_cli = build_image_client_for_app(&app, state.inner(), Some(&book.image_profile_id))?;
    let pdir = state.paths.project_dir(&book.id);
    let img_cache = ImageCache::open(state.paths.project_image_cache_dir(&book.id));
    let sched = Arc::new(VisualScheduler::new(
        Arc::clone(&repo),
        img_cache,
        state.catalog.clone(),
        img_cli,
        pdir,
    ));
    let total_shots = shots.len();
    let job_guard = tray::BackgroundJobGuard::start(
        app.clone(),
        Arc::clone(state.inner()),
        BackgroundJobKind::StoryboardVisual,
        total_shots,
    );
    let app_for_vis = app.clone();
    let state_for_vis = Arc::clone(state.inner());
    let vis_job_id = job_guard.job_id().to_string();
    let gate = TaskControlGate::new(None);
    let summary = sched
        .generate_chapter_visuals(
            book,
            chapter,
            shots,
            gate,
            bypass_cache,
            Some(Arc::new(move |done, total| {
                let pct = if total > 0 {
                    ((done as f64 / total as f64) * 100.0).round() as u32
                } else {
                    100
                };
                tray::update_bg_job_progress(&app_for_vis, &state_for_vis, &vis_job_id, done, total, pct);
            })),
        )
        .await;
    let final_state = if summary.failed_shots > 0 && summary.done_shots == 0 {
        "failed"
    } else {
        "done"
    };
    let completed = summary.done_shots;
    let denom = summary.total_shots.max(total_shots);
    let final_pct = if summary.failed_shots == 0 {
        100
    } else if denom > 0 {
        ((completed as f64 / denom as f64) * 100.0).round() as u32
    } else {
        0
    };
    job_guard.finish(final_state, completed, denom, final_pct);
    Ok(summary)
}

#[tauri::command]
fn export_chapters_bundle(
    state: State<'_, Arc<AppState>>,
    chapter_ids: Vec<String>,
    destination_root: String,
    options: BundleExportOptions,
) -> Result<Vec<ChapterBundleResult>, String> {
    let (book, repo) = state.open_active_repo()?;
    let sub_cfg = state.config.lock().subtitle.clone();
    let dest = Path::new(&destination_root);
    let mut results = Vec::new();
    for cid in &chapter_ids {
        let Some(ch) = repo.get_chapter(cid).map_err(|e| e.to_string())? else {
            continue;
        };
        let tl = repo.get_chapter_timeline(cid).map_err(|e| e.to_string())?;
        let shots = repo.list_chapter_shots(cid).map_err(|e| e.to_string())?;
        let res = export_chapter_bundle(&book, &ch, tl.as_ref(), &shots, &sub_cfg, dest, &options)
            .map_err(|e| e.to_string())?;
        if let Some(ref tp) = res.timeline_json_path {
            let _ = repo.update_chapter_outputs(
                cid,
                None,
                None,
                Some(&tp.to_string_lossy()),
                None,
            );
        }
        results.push(res);
    }
    Ok(results)
}

#[tauri::command]
fn export_jianying_drafts(
    state: State<'_, Arc<AppState>>,
    chapter_ids: Vec<String>,
    destination_root: String,
) -> Result<Vec<JianyingDraftExportResult>, String> {
    let (book, repo) = state.open_active_repo()?;
    let sub_cfg = state.config.lock().subtitle.clone();
    let dest = Path::new(&destination_root);
    let mut results = Vec::new();
    for cid in &chapter_ids {
        let Some(ch) = repo.get_chapter(cid).map_err(|e| e.to_string())? else {
            continue;
        };
        let tl = repo.get_chapter_timeline(cid).map_err(|e| e.to_string())?;
        let shots = repo.list_chapter_shots(cid).map_err(|e| e.to_string())?;
        let res =
            export_chapter_jianying_draft(&book, &ch, tl.as_ref(), &shots, &sub_cfg, dest)
                .map_err(|e| e.to_string())?;
        results.push(res);
    }
    Ok(results)
}

#[tauri::command]
async fn check_update(state: State<'_, Arc<AppState>>) -> Result<UpdateInfo, String> {
    let cfg = state.config.lock().clone();
    let platform = UpdatePlatform::detect(state.paths.is_portable_mode);
    check_remote_update_for_platform(&cfg.update_manifest_url, APP_VERSION, &cfg.proxy, platform)
        .await
        .map_err(|e| e.to_string())
}

fn ensure_in_app_zip_update_supported(state: &AppState) -> Result<(), String> {
    let platform = UpdatePlatform::detect(state.paths.is_portable_mode);
    if !platform.supports_in_app_zip_update() {
        return Err(
            "当前为系统安装包模式（非便携版），不支持应用内 ZIP 原地覆盖；请下载新版安装包（Ubuntu .deb 或 Windows 安装程序）升级，用户数据目录将自动完整保留。"
                .to_string(),
        );
    }
    Ok(())
}

fn apply_update_zip_impl(
    app: &AppHandle,
    state: &AppState,
    zip_path: &Path,
) -> Result<(bool, String), String> {
    ensure_in_app_zip_update_supported(state)?;
    let stage_dir = tempfile::Builder::new()
        .prefix("nv_stage_")
        .tempdir()
        .map_err(|e| format!("创建更新暂存目录失败：{e}"))?;
    let stage = stage_dir.path().to_path_buf();
    let staged_root = stage_update_zip(zip_path, &stage).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let persisted_stage = stage_dir.keep();
        let script = novelvoice_infra::write_windows_deferred_update_script(
            &staged_root,
            &state.paths.app_root,
            std::process::id(),
            &persisted_stage,
            true,
        )
        .map_err(|e| e.to_string())?;
        let mut cmd = std::process::Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
            &script.to_string_lossy(),
        ])
        .creation_flags(CREATE_NO_WINDOW);
        cmd.spawn()
            .map_err(|e| format!("启动后台无损更新进程失败：{e}"))?;
        let app_exit = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(600));
            tray::FORCE_EXIT.store(true, Ordering::SeqCst);
            app_exit.exit(0);
        });
        Ok((
            true,
            "更新包校验完成！软件即将自动关闭并在后台静默替换程序文件（严格保留 data/），完成后自动重启。"
                .to_string(),
        ))
    }
    #[cfg(not(windows))]
    {
        let _ = app;
        let items = novelvoice_infra::apply_staged_update_in_place(
            &staged_root,
            &state.paths.app_root,
        )
        .map_err(|e| e.to_string())?;
        drop(stage_dir);
        Ok((
            false,
            format!("已完成无损更新（更新 {} 项，data/ 未受影响），重启后生效。", items.len()),
        ))
    }
}

#[tauri::command]
async fn open_video_export_session(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    default_name: String,
) -> Result<Option<ExportSessionInfo>, String> {
    let clean_name = default_name
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect::<String>();
    let safe_name = if clean_name.trim().is_empty() {
        "chapter.mp4".to_string()
    } else if clean_name.to_ascii_lowercase().ends_with(".mp4") {
        clean_name
    } else {
        format!("{clean_name}.mp4")
    };

    let app_clone = app.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app_clone
            .dialog()
            .file()
            .set_file_name(&safe_name)
            .add_filter("MP4 视频文件", &["mp4"])
            .blocking_save_file()
    })
    .await
    .map_err(|e| format!("打开保存对话框失败：{e}"))?;

    let Some(file_path) = picked else {
        return Ok(None);
    };
    let mut final_path = file_path
        .into_path()
        .map_err(|e| format!("解析导出文件路径失败：{e}"))?;
    if final_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| !e.eq_ignore_ascii_case("mp4"))
        .unwrap_or(true)
    {
        final_path.set_extension("mp4");
    }

    if let Some(parent) = final_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("创建目标目录失败：{e}"))?;
        }
    }
    let tmp_path = unique_temp_path(&final_path, "mp4");
    let file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp_path)
        .map_err(|e| format!("创建临时导出文件失败（{}）：{e}", tmp_path.display()))?;

    let session_id = uuid::Uuid::new_v4().simple().to_string();
    let output_path = final_path.to_string_lossy().to_string();
    state.export_sessions.lock().insert(
        session_id.clone(),
        ExportSession {
            final_path,
            tmp_path,
            file,
        },
    );
    Ok(Some(ExportSessionInfo {
        session_id,
        output_path,
    }))
}

#[tauri::command]
fn write_binary_export_chunk(
    state: State<'_, Arc<AppState>>,
    request: tauri::ipc::Request<'_>,
) -> Result<usize, String> {
    let session_id = request
        .headers()
        .get("x-export-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "缺少导出会话标识 x-export-session-id".to_string())?;

    let position: Option<u64> = match request
        .headers()
        .get("x-export-position")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(
            raw.parse::<u64>()
                .map_err(|e| format!("非法写入偏移 x-export-position：{e}"))?,
        ),
        None => None,
    };

    let bytes: &[u8] = match request.body() {
        tauri::ipc::InvokeBody::Raw(b) => b.as_slice(),
        tauri::ipc::InvokeBody::Json(_) => {
            return Err("导出数据块必须使用原始二进制格式传输".to_string());
        }
    };

    let mut sessions = state.export_sessions.lock();
    let session = sessions
        .get_mut(session_id)
        .ok_or_else(|| "无效或已关闭的视频导出会话".to_string())?;
    if let Some(pos) = position {
        session
            .file
            .seek(SeekFrom::Start(pos))
            .map_err(|e| format!("定位导出文件偏移失败：{e}"))?;
    }
    session
        .file
        .write_all(bytes)
        .map_err(|e| format!("写入导出文件失败：{e}"))?;
    Ok(bytes.len())
}

#[tauri::command]
fn finish_binary_export_session(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<String, String> {
    let sid = session_id.trim();
    let mut session = state
        .export_sessions
        .lock()
        .remove(sid)
        .ok_or_else(|| "找不到待提交的视频导出会话".to_string())?;
    if let Err(e) = session.file.flush() {
        tray::upsert_video_export_job(&app, state.inner(), sid, 0, "failed");
        return Err(format!("刷新导出文件缓冲失败：{e}"));
    }
    let final_path = session.final_path;
    let tmp_path = session.tmp_path;
    drop(session.file);
    if let Err(e) = replace_file_atomic(&tmp_path, &final_path) {
        tray::upsert_video_export_job(&app, state.inner(), sid, 0, "failed");
        return Err(format!("原子提交导出文件失败（{}）：{e}", final_path.display()));
    }
    tray::upsert_video_export_job(&app, state.inner(), sid, 100, "done");
    Ok(final_path.to_string_lossy().to_string())
}

#[tauri::command]
fn abort_binary_export_session(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<(), String> {
    let sid = session_id.trim();
    if let Some(session) = state.export_sessions.lock().remove(sid) {
        let tmp_path = session.tmp_path;
        drop(session.file);
        let _ = fs::remove_file(tmp_path);
        tray::upsert_video_export_job(&app, state.inner(), sid, 0, "cancelled");
    }
    Ok(())
}

#[tauri::command]
fn report_video_export_progress(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    session_id: String,
    percent: u32,
    status: String,
) -> Result<(), String> {
    let sid = session_id.trim();
    if sid.is_empty() {
        return Ok(());
    }
    let norm = status.trim();
    let has_session = state.export_sessions.lock().contains_key(sid);
    if norm == "running" || norm.is_empty() {
        if !has_session {
            return Ok(());
        }
    } else {
        let has_existing_job = state
            .bg_jobs
            .lock()
            .contains_key(&format!("bg_vid_{sid}"));
        if !has_session && !has_existing_job {
            return Ok(());
        }
    }
    tray::upsert_video_export_job(&app, state.inner(), sid, percent, norm);
    Ok(())
}

#[tauri::command]
fn apply_local_update_zip(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    zip_path: String,
) -> Result<(bool, String), String> {
    apply_update_zip_impl(&app, state.inner(), Path::new(&zip_path))
}

#[tauri::command]
async fn download_and_apply_update(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    download_url: String,
    sha256: String,
) -> Result<(bool, String), String> {
    ensure_in_app_zip_update_supported(state.inner())?;
    let proxy_cfg = state.config.lock().proxy.clone();
    let dl_tmp = tempfile::Builder::new()
        .prefix("nv_update_dl_")
        .suffix(".zip")
        .tempfile()
        .map_err(|e| format!("创建临时下载文件失败：{e}"))?;
    let dest_zip = dl_tmp.path().to_path_buf();
    let saved_zip = download_update_zip(&download_url, &sha256, &dest_zip, &proxy_cfg)
        .await
        .map_err(|e| e.to_string())?;
    let res = apply_update_zip_impl(&app, state.inner(), &saved_zip);
    drop(dl_tmp);
    res
}

#[tauri::command]
fn hide_to_tray(app: AppHandle) -> Result<(), String> {
    if !tray::TRAY_READY.load(Ordering::SeqCst) {
        return Err("当前桌面环境未启用系统托盘，已取消隐藏窗口。".to_string());
    }
    tray::hide_main_window(&app);
    Ok(())
}

#[tauri::command]
fn show_main_from_tray(app: AppHandle) -> Result<(), String> {
    tray::show_main_window(&app);
    Ok(())
}

#[tauri::command]
fn get_tray_popover_state(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> tray::TrayPopoverState {
    tray::build_tray_popover_state(&app, state.inner())
}

#[tauri::command]
fn tray_popover_pointer_state(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    inside: bool,
) {
    tray::handle_popover_pointer_state(&app, state.inner(), inside);
}

#[tauri::command]
fn tray_popover_resize(app: AppHandle, state: State<'_, Arc<AppState>>, height: f64) {
    tray::handle_popover_resize(&app, state.inner(), height);
}

#[tauri::command]
fn hide_tray_popover(app: AppHandle) {
    tray::hide_tray_popover(&app);
}

#[tauri::command]
fn quit_app(app: AppHandle) -> Result<(), String> {
    tray::FORCE_EXIT.store(true, Ordering::SeqCst);
    app.exit(0);
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            let tauri_resource_dir = app.path().resource_dir().ok();
            let state = Arc::new(AppState::bootstrap_with_resource_dir(
                tauri_resource_dir.as_deref(),
            ));
            let setup_paths = state.paths.clone();
            let state_for_tray = Arc::clone(&state);
            app.manage(state);

            let scope = app.asset_protocol_scope();
            for dir in [
                setup_paths.projects_dir(),
                setup_paths.bgm_dir(),
                setup_paths.voice_samples_dir(),
            ] {
                let _ = fs::create_dir_all(&dir);
                if let Err(e) = scope.allow_directory(&dir, true) {
                    tracing::warn!("注册资产目录白名单失败（{}）：{e}", dir.display());
                }
            }

            // 注册系统托盘与进度简要面板（Linux 缺少 AppIndicator 扩展时优雅降级，不阻断启动）
            match tray::setup_system_tray(app, state_for_tray.as_ref()) {
                Ok(()) => tray::TRAY_READY.store(true, Ordering::SeqCst),
                Err(e) => {
                    tray::TRAY_READY.store(false, Ordering::SeqCst);
                    tracing::warn!("初始化系统托盘失败，将禁用托盘隐藏并以常规窗口模式运行：{e}");
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == tray::TRAY_POPOVER_LABEL {
                match event {
                    WindowEvent::Focused(false) => {
                        tray::handle_popover_focus_lost(window.app_handle());
                    }
                    WindowEvent::CloseRequested { api, .. } => {
                        if !tray::FORCE_EXIT.load(Ordering::SeqCst) {
                            api.prevent_close();
                            tray::hide_tray_popover(window.app_handle());
                        }
                    }
                    _ => {}
                }
                return;
            }
            if window.label() != "main" {
                return;
            }
            match event {
                WindowEvent::CloseRequested { api, .. } => {
                    if tray::FORCE_EXIT.load(Ordering::SeqCst)
                        || !tray::TRAY_READY.load(Ordering::SeqCst)
                    {
                        return;
                    }
                    let close_to_tray = window
                        .try_state::<Arc<AppState>>()
                        .map(|s| s.config.lock().close_to_tray)
                        .unwrap_or(true);
                    if close_to_tray {
                        api.prevent_close();
                        tray::hide_main_window(window.app_handle());
                    }
                }
                WindowEvent::Resized(_) => {
                    if tray::TRAY_READY.load(Ordering::SeqCst)
                        && window.is_minimized().unwrap_or(false)
                    {
                        let minimize_to_tray = window
                            .try_state::<Arc<AppState>>()
                            .map(|s| s.config.lock().minimize_to_tray)
                            .unwrap_or(false);
                        if minimize_to_tray {
                            tray::hide_main_window(window.app_handle());
                        }
                    }
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_bootstrap_info,
            save_config,
            set_secret,
            preview_import_txt,
            create_project,
            open_project,
            list_projects,
            delete_project,
            update_book,
            list_chapters,
            reset_chapters_for_reprocess,
            batch_export_chapters,
            save_character,
            merge_characters,
            save_voice_assignment,
            search_fish_voices,
            audition_voice,
            save_voice_bookmarks,
            get_chapter_review_data,
            update_segment,
            preview_rendered_segment,
            synthesize_single_segment,
            mark_chapter_reviewed,
            import_bgm_file,
            save_bgm_tracks,
            start_pipeline,
            control_pipeline,
            remove_queue,
            get_pipeline_state,
            get_image_traces,
            clear_traces,
            inspect_proxy_routes,
            probe_proxy,
            test_llm_connection,
            test_fish_connection,
            test_image_connection,
            get_chapter_timeline,
            export_chapter_subtitles,
            extract_missing_appearances,
            generate_character_sheet,
            batch_generate_character_sheets,
            upload_character_ref_image,
            list_chapter_shots,
            plan_chapter_storyboard,
            update_storyboard_shot,
            split_storyboard_shot,
            merge_storyboard_shots,
            generate_single_shot_image,
            run_chapter_visuals,
            export_chapters_bundle,
            export_jianying_drafts,
            open_video_export_session,
            write_binary_export_chunk,
            finish_binary_export_session,
            abort_binary_export_session,
            report_video_export_progress,
            check_update,
            apply_local_update_zip,
            download_and_apply_update,
            hide_to_tray,
            show_main_from_tray,
            get_tray_popover_state,
            tray_popover_pointer_state,
            tray_popover_resize,
            hide_tray_popover,
            quit_app,
        ])
        .run(tauri::generate_context!())
        .expect("error while running NovelVoice Studio");
}
