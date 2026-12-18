//! NovelVoice Studio v2.0 Tauri v2 桌面宿主应用：全量 IPC Commands 与实时事件推送。

use novelvoice_audio::{batch_export_chapters_structured, probe_duration_fast};
use novelvoice_core::{
    ChapterDraft, DEFAULT_CHAPTER_PATTERN, DEFAULT_VOLUME_PATTERN, FishAudioClient,
    FishRequestEvent, FishVoiceModel, LlmClient, LlmRequestEvent, RenderedPayload,
    SynthesizeRequest, drafts_to_chapters, extract_reference_id, import_txt_file,
    render_segment_for_fish, resolve_voice_for_character,
};
use novelvoice_domain::{
    APP_VERSION, AppConfig, BgmMode, BgmTrack, Book, Chapter, ChapterStatus, Character, Clip,
    DictEntry, ProjectSummary, Segment, VoiceAssignment, VoiceBookmark, WorkflowMode, utc_now_iso,
};
use novelvoice_infra::{
    ConfigStore, PortablePaths, ProxyProbeResult, ProxyTarget, ResolvedProxy, ResourceCatalog,
    SecretStore, UpdateInfo, check_remote_update, download_update_zip, init_logging,
    probe_proxy_endpoint, resolve_proxy_for_target, stage_update_zip,
    write_windows_deferred_update_script,
};
use novelvoice_pipeline::{
    PipelineOrchestrator, PipelineProgressSnapshot, QueueRunMeta, TaskControlGate,
};
use novelvoice_storage::{
    ClipCache, ClipCacheKeyInput, ProjectManager, ProjectRepository, UsageSummary,
    compute_clip_cache_key,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter, State};

static QUEUE_SEQ: AtomicU64 = AtomicU64::new(1);

pub struct QueueRuntime {
    pub gate: Arc<TaskControlGate>,
    pub snapshot: PipelineProgressSnapshot,
}

pub struct AppState {
    pub paths: PortablePaths,
    pub catalog: ResourceCatalog,
    pub config_store: ConfigStore,
    pub config: Mutex<AppConfig>,
    pub secrets: Mutex<SecretStore>,
    pub active_project_id: Mutex<Option<String>>,
    pub queues: Mutex<BTreeMap<String, QueueRuntime>>,
    pub queue_order: Mutex<Vec<String>>,
    pub llm_traces: Mutex<Vec<LlmRequestEvent>>,
    pub fish_traces: Mutex<Vec<FishRequestEvent>>,
    _log_guard: Option<tracing_appender::non_blocking::WorkerGuard>,
}

impl AppState {
    pub fn bootstrap() -> Self {
        let paths = PortablePaths::resolve(None, None);
        let log_guard = init_logging(&paths.logs_dir());
        let catalog = ResourceCatalog::load(paths.clone()).expect("加载 resources/ 配置失败");
        let config_store = ConfigStore::new(paths.clone());
        let config = config_store.load_config();
        let secrets = SecretStore::open(paths.secrets_file());
        Self {
            paths,
            catalog,
            config_store,
            config: Mutex::new(config),
            secrets: Mutex::new(secrets),
            active_project_id: Mutex::new(None),
            queues: Mutex::new(BTreeMap::new()),
            queue_order: Mutex::new(Vec::new()),
            llm_traces: Mutex::new(Vec::new()),
            fish_traces: Mutex::new(Vec::new()),
            _log_guard: log_guard,
        }
    }

    fn open_active_repo(&self) -> Result<(Book, ProjectRepository), String> {
        let pid = self
            .active_project_id
            .lock()
            .clone()
            .ok_or_else(|| "请先打开一个小说项目".to_string())?;
        ProjectManager::new(self.paths.clone())
            .open_project(&pid)
            .map_err(|e| e.to_string())
    }

    fn open_repo_by_id_or_active(&self, book_id: Option<&str>) -> Result<(Book, ProjectRepository), String> {
        let pid = match book_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => id.to_string(),
            None => self
                .active_project_id
                .lock()
                .clone()
                .ok_or_else(|| "请先打开一个小说项目".to_string())?,
        };
        ProjectManager::new(self.paths.clone())
            .open_project(&pid)
            .map_err(|e| e.to_string())
    }
}

#[derive(Debug, Serialize)]
pub struct BootstrapInfo {
    pub version: String,
    pub is_portable_mode: bool,
    pub data_dir: String,
    pub config: AppConfig,
    pub secrets_status: BTreeMap<String, bool>,
    pub secrets_decryption_failed: bool,
    pub fish_models: Vec<Value>,
    pub llm_presets: Vec<Value>,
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
    let decryption_failed = secrets.decryption_failed;
    drop(secrets);

    let projects = ProjectManager::new(state.paths.clone())
        .list_projects()
        .map_err(|e| e.to_string())?;

    Ok(BootstrapInfo {
        version: APP_VERSION.to_string(),
        is_portable_mode: state.paths.is_portable_mode,
        data_dir: state.paths.data_dir.to_string_lossy().to_string(),
        config,
        secrets_status,
        secrets_decryption_failed: decryption_failed,
        fish_models: state.catalog.fish_models(),
        llm_presets: state.catalog.llm_presets(),
        fish_tags: state.catalog.fish_tags_data.clone(),
        projects,
        bgm_tracks: state.config_store.load_bgm_tracks(),
        voice_bookmarks: state.config_store.load_voice_bookmarks(),
    })
}

#[tauri::command]
fn save_config(state: State<'_, Arc<AppState>>, config: AppConfig) -> Result<AppConfig, String> {
    state
        .config_store
        .save_config(&config)
        .map_err(|e| e.to_string())?;
    *state.config.lock() = config.clone();
    Ok(config)
}

#[tauri::command]
fn set_secret(state: State<'_, Arc<AppState>>, name: String, value: String) -> Result<bool, String> {
    let mut secrets = state.secrets.lock();
    secrets.set(&name, &value)?;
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
fn open_project(state: State<'_, Arc<AppState>>, project_id: String) -> Result<ProjectDetail, String> {
    let mgr = ProjectManager::new(state.paths.clone());
    let (book, repo) = mgr.open_project(&project_id).map_err(|e| e.to_string())?;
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
    ProjectManager::new(state.paths.clone())
        .delete_project(&project_id, keep_exports)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn update_book(state: State<'_, Arc<AppState>>, mut book: Book) -> Result<Book, String> {
    let (_, repo) = state.open_active_repo()?;
    repo.save_book(&mut book).map_err(|e| e.to_string())?;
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
    let mut default_text = "夜色深沉，微风拂过青石板路，远处的灯火在雨幕中轻轻摇曳。".to_string();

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
                if ch.id != "narrator" {
                    default_text = format!(
                        "你好，我是{}，这是当前的配音试听效果，听听语速和语气是否合适。",
                        ch.name
                    );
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

    let safe_latency = client.resolve_safe_latency(&model, &cfg.fish.latency);
    let cache_key = compute_clip_cache_key(&ClipCacheKeyInput {
        rendered_text: &tts_text,
        reference_id: &ref_id,
        fish_model: &model,
        speed,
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
                speed,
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
    Ok(ReviewChapterData {
        chapter,
        segments,
        clips,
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
    let model = if book.fish_model.is_empty() {
        cfg.fish.model.as_str()
    } else {
        book.fish_model.as_str()
    };
    Ok(render_segment_for_fish(
        &segment,
        model,
        &state.catalog,
        Some(&va),
        &dicts,
        cfg.annotation.strip_dialogue_quotes,
        cfg.annotation.max_tags_per_segment,
        "",
    ))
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
    let model = if book.fish_model.is_empty() {
        cfg.fish.model.clone()
    } else {
        book.fish_model.clone()
    };
    let rendered = render_segment_for_fish(
        &segment,
        &model,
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

    let safe_latency = client.resolve_safe_latency(&model, &cfg.fish.latency);
    let cache_key = compute_clip_cache_key(&ClipCacheKeyInput {
        rendered_text: &rendered.text,
        reference_id: &va.reference_id,
        fish_model: &model,
        speed: va.speed,
        volume_db: va.volume_db,
        latency: &safe_latency,
        normalize: cfg.fish.normalize,
        audio_format: &cfg.fish.format,
        mp3_bitrate: cfg.fish.mp3_bitrate,
        sample_rate: cfg.fish.sample_rate,
        dict_hash: &rendered.dict_hash,
        temperature: Some(cfg.fish.temperature),
        top_p: Some(cfg.fish.top_p),
    });

    let cache = ClipCache::open(state.paths.project_dir(&book.id).join("cache").join("clips"));
    if let Some(hit) = cache.get(&cache_key, &cfg.fish.format) {
        return Ok(hit.to_string_lossy().to_string());
    }

    let bytes = client
        .synthesize(&SynthesizeRequest {
            text: rendered.text,
            reference_id: va.reference_id,
            model_id: Some(model),
            speed: va.speed,
            volume_db: va.volume_db,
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
    .map(Arc::new);

    let clip_cache = ClipCache::open(state.paths.project_dir(&book.id).join("cache").join("clips"));
    let bgm_tracks = state.config_store.load_bgm_tracks();

    let orchestrator = Arc::new(PipelineOrchestrator {
        repo: Arc::new(repo),
        clip_cache,
        catalog: state.catalog.clone(),
        config: cfg,
        bgm_tracks,
        llm_client,
        fish_client,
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
                    if let Some(rt) = state_for_snap.queues.lock().get_mut(&qid_for_snap) {
                        rt.snapshot = snap.clone();
                    }
                    let _ = app_for_snap.emit("pipeline:progress", &snap);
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
            if let Some(e) = &err_msg {
                rt.snapshot.summary_text = format!("队列异常：{e}");
            }
            done_ch = rt.snapshot.done_chapters;
            failed_ch = rt.snapshot.failed_chapters;
            cancelled_ch = rt.snapshot.cancelled_chapters;
            review_ch = rt.snapshot.review_waiting_chapters;
            let _ = app_for_task.emit("pipeline:progress", &rt.snapshot);
        }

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
    Ok(())
}

#[tauri::command]
fn remove_queue(state: State<'_, Arc<AppState>>, queue_id: String) -> Result<(), String> {
    let mut qs = state.queues.lock();
    if let Some(rt) = qs.get(&queue_id) {
        if rt.snapshot.is_running {
            return Err("该队列仍在运行中，请先中止后再移除".to_string());
        }
    }
    qs.remove(&queue_id);
    state.queue_order.lock().retain(|id| id != &queue_id);
    state.llm_traces.lock().retain(|ev| ev.queue_id != queue_id);
    state.fish_traces.lock().retain(|ev| ev.queue_id != queue_id);
    Ok(())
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
        _ => {
            let mut l = state.llm_traces.lock();
            let mut f = state.fish_traces.lock();
            if let Some(qid) = qid_filter {
                l.retain(|ev| ev.queue_id != qid);
                f.retain(|ev| ev.queue_id != qid);
            } else {
                l.clear();
                f.clear();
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

#[tauri::command]
async fn check_update(state: State<'_, Arc<AppState>>) -> Result<UpdateInfo, String> {
    let cfg = state.config.lock().clone();
    check_remote_update(&cfg.update_manifest_url, APP_VERSION, &cfg.proxy)
        .await
        .map_err(|e| e.to_string())
}

fn apply_update_zip_impl(
    app: &AppHandle,
    state: &AppState,
    zip_path: &Path,
) -> Result<(bool, String), String> {
    let stage = std::env::temp_dir().join(format!("nv_stage_{}", std::process::id()));
    let staged_root = stage_update_zip(zip_path, &stage).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = write_windows_deferred_update_script(
            &staged_root,
            &state.paths.app_root,
            std::process::id(),
            &stage,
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
        let _ = fs::remove_dir_all(&stage);
        Ok((
            false,
            format!("已完成无损更新（更新 {} 项，data/ 未受影响），重启后生效。", items.len()),
        ))
    }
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
    let proxy_cfg = state.config.lock().proxy.clone();
    let dest_zip = std::env::temp_dir().join(format!("nv_update_dl_{}.zip", std::process::id()));
    let saved_zip = download_update_zip(&download_url, &sha256, &dest_zip, &proxy_cfg)
        .await
        .map_err(|e| e.to_string())?;
    let res = apply_update_zip_impl(&app, state.inner(), &saved_zip);
    let _ = fs::remove_file(&saved_zip);
    res
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let state = Arc::new(AppState::bootstrap());
    tauri::Builder::default()
        .manage(state)
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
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
            clear_traces,
            inspect_proxy_routes,
            probe_proxy,
            test_llm_connection,
            test_fish_connection,
            check_update,
            apply_local_update_zip,
            download_and_apply_update,
        ])
        .run(tauri::generate_context!())
        .expect("error while running NovelVoice Studio");
}
