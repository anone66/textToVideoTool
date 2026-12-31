//! 三阶段流式并发章节编排器（批注池 → Fish 限流池 → 纯 Rust 多核音频母带池）、双轨进度与队列级用量统计。

use novelvoice_audio::{
    AudioEngine, AudioMetadata, AudioMixPlan, align_shots_to_timeline, resolve_export_concurrency,
    resolve_worker_threads, sanitize_filename,
};
use novelvoice_core::{
    FishAudioClient, ImageClient, LlmClient, NovelAnnotator, SegmentOptions, StoryboardDirector,
    segment_chapter,
};
use novelvoice_domain::{
    AppConfig, BgmMode, BgmTrack, Book, Chapter, ChapterStatus, ChapterTimeline, WorkflowMode,
    utc_now_iso,
};
use novelvoice_infra::ResourceCatalog;
use novelvoice_storage::{ClipCache, ImageCache, ProjectRepository};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Semaphore;

use crate::control::{ConcurrencyLimiter, TaskControlGate};
use crate::scheduler::{SynthesisScheduler, SynthesisSummary};
use crate::visual_scheduler::VisualScheduler;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChapterStageProgress {
    pub chapter_id: String,
    pub chapter_index: i32,
    pub title: String,
    pub stage: String,
    pub stage_label: String,
    pub progress_done: usize,
    pub progress_total: usize,
    pub detail: String,
    pub control_state: String,
    pub inflight_count: usize,
    // 双轨监控：LLM 批注 + Fish 语音 + 母带导出
    pub llm_done: usize,
    pub llm_total: usize,
    pub llm_status: String, // pending | running | paused | done | skipped | cancelled | failed
    pub llm_tokens: i64,
    pub synth_done: usize,
    pub synth_total: usize,
    pub synth_status: String,
    pub fish_chars: i64,
    pub export_status: String,
    pub export_percent: u8,
    pub export_stage_label: String,
    pub export_detail: String,
    pub visual_done: usize,
    pub visual_total: usize,
    pub visual_status: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PipelineProgressSnapshot {
    pub queue_id: String,
    pub book_id: String,
    pub book_title: String,
    pub label: String,
    pub created_at: String,
    pub is_running: bool,
    pub total_chapters: usize,
    pub workflow_mode: String,
    pub role_extract_status: String,
    pub role_extract_detail: String,
    pub annotate_done_chapters: usize,
    pub annotate_total_chapters: usize,
    pub synth_done_chapters: usize,
    pub synth_total_chapters: usize,
    pub export_done_chapters: usize,
    pub export_total_chapters: usize,
    pub done_chapters: usize,
    pub failed_chapters: usize,
    pub cancelled_chapters: usize,
    pub review_waiting_chapters: usize,
    // 队列级 LLM 与 Fish 实时进度与统计
    pub llm_chunks_done: usize,
    pub llm_chunks_total: usize,
    pub llm_inflight: usize,
    #[serde(default)]
    pub llm_concurrency: usize,
    pub llm_prompt_tokens: i64,
    pub llm_cached_tokens: i64,
    pub llm_completion_tokens: i64,
    pub llm_total_tokens: i64,
    pub synth_clips_done: usize,
    pub synth_clips_total: usize,
    pub fish_inflight: usize,
    pub export_inflight: usize,
    pub export_concurrency: usize,
    pub image_inflight: usize,
    pub fish_chars: i64,
    pub fish_utf8_bytes: i64,
    pub overall_percent: u32,
    pub summary_text: String,
    pub queue_state: String,
    pub inflight_requests: usize,
    pub chapters: Vec<ChapterStageProgress>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChapterRunOutcome {
    pub chapter_id: String,
    pub status: ChapterStatus,
    pub export_path: String,
    pub message: String,
    pub synthesis: Option<SynthesisSummary>,
}

#[derive(Debug, Clone)]
pub struct QueueRunMeta {
    pub queue_id: String,
    pub label: String,
    pub created_at: String,
}

impl Default for QueueRunMeta {
    fn default() -> Self {
        Self {
            queue_id: String::new(),
            label: String::new(),
            created_at: utc_now_iso(),
        }
    }
}

#[derive(Debug, Clone)]
struct ChapterRuntimeTrack {
    stage: String,
    progress_done: usize,
    progress_total: usize,
    detail: String,
    llm_done: usize,
    llm_total: usize,
    llm_status: String,
    llm_tokens: i64,
    synth_done: usize,
    synth_total: usize,
    synth_status: String,
    fish_chars: i64,
    export_status: String,
    export_percent: u8,
    export_stage_label: String,
    export_detail: String,
    visual_done: usize,
    visual_total: usize,
    visual_status: String,
}

impl Default for ChapterRuntimeTrack {
    fn default() -> Self {
        Self {
            stage: "queued".to_string(),
            progress_done: 0,
            progress_total: 1,
            detail: "等待调度".to_string(),
            llm_done: 0,
            llm_total: 0,
            llm_status: "pending".to_string(),
            llm_tokens: 0,
            synth_done: 0,
            synth_total: 0,
            synth_status: "pending".to_string(),
            fish_chars: 0,
            export_status: "pending".to_string(),
            export_percent: 0,
            export_stage_label: "等待中".to_string(),
            export_detail: String::new(),
            visual_done: 0,
            visual_total: 0,
            visual_status: "skipped".to_string(),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct QueueUsageTotals {
    llm_prompt_tokens: i64,
    llm_cached_tokens: i64,
    llm_completion_tokens: i64,
    fish_chars: i64,
    fish_utf8_bytes: i64,
}

fn stage_label(stage: &str) -> &'static str {
    match stage {
        "queued" => "排队中",
        "annotating" => "LLM 批注中",
        "annotated" => "待人工审校",
        "waiting_synth" => "等待语音生成",
        "synthesizing" => "语音生成中",
        "waiting_export" => "等待母带混音",
        "exporting" => "广播级母带混音中",
        "visual_planning" => "分镜规划中",
        "visual_generating" => "分镜画面生成中",
        "done" => "已完成",
        "pausing" => "等待暂停",
        "paused" => "已暂停",
        "cancelling" => "等待中止",
        "cancelled" => "已中止",
        "failed" => "执行失败",
        _ => "处理中",
    }
}

fn is_terminal_stage(stage: &str, workflow_mode: &str) -> bool {
    matches!(stage, "done" | "failed" | "cancelled")
        || (workflow_mode == "review" && stage == "annotated")
}

pub type SnapshotHook = Arc<dyn Fn(PipelineProgressSnapshot) + Send + Sync>;

pub struct PipelineOrchestrator {
    pub repo: Arc<ProjectRepository>,
    pub clip_cache: ClipCache,
    pub catalog: ResourceCatalog,
    pub config: AppConfig,
    pub bgm_tracks: Vec<BgmTrack>,
    pub llm_client: Option<Arc<LlmClient>>,
    pub llm_limiter: Option<Arc<ConcurrencyLimiter>>,
    pub fish_client: Option<Arc<FishAudioClient>>,
    pub image_client: Option<Arc<ImageClient>>,
    pub image_client_error: Option<String>,
    pub image_cache: Option<ImageCache>,
    pub project_dir: Option<PathBuf>,
}

impl PipelineOrchestrator {
    fn resolve_bgm_plan(&self, book: &Book, chapter: &Chapter) -> AudioMixPlan {
        let mode_str = if !chapter.bgm_mode_override.trim().is_empty() {
            chapter.bgm_mode_override.trim()
        } else {
            book.bgm_mode.as_str()
        };
        let bgm_mode = match mode_str {
            "fixed" => BgmMode::Fixed,
            "mood" => BgmMode::Mood,
            _ => BgmMode::Off,
        };
        let track_id = if !chapter.bgm_track_override.trim().is_empty() {
            chapter.bgm_track_override.trim()
        } else {
            book.default_bgm_id.trim()
        };
        let track = self
            .bgm_tracks
            .iter()
            .find(|t| t.id == track_id && t.enabled);

        AudioMixPlan {
            bgm_mode,
            fixed_bgm_path: track.map(|t| PathBuf::from(&t.file_path)),
            bgm_volume_db: book.bgm_volume_db + track.map(|t| t.volume_offset_db).unwrap_or(0.0),
            fade_in_sec: self.config.audio.bgm_fade_in_sec,
            fade_out_sec: self.config.audio.bgm_fade_out_sec,
            tail_hold_sec: self.config.audio.bgm_tail_hold_sec,
            enable_auto_ducking: self.config.audio.bgm_enable_ducking,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn run_chapters(
        self: Arc<Self>,
        book: Book,
        chapter_ids: Vec<String>,
        workflow_mode: WorkflowMode,
        force_reannotate: bool,
        bypass_cache: bool,
        control_gate: Arc<TaskControlGate>,
        queue_meta: QueueRunMeta,
        on_snapshot: Option<SnapshotHook>,
    ) -> Result<Vec<ChapterRunOutcome>, String> {
        let mut chapters = Vec::new();
        for cid in &chapter_ids {
            if let Some(ch) = self.repo.get_chapter(cid).map_err(|e| e.to_string())? {
                chapters.push(ch);
            }
        }
        if chapters.is_empty() {
            return Ok(Vec::new());
        }

        let tracks: Arc<Mutex<HashMap<String, ChapterRuntimeTrack>>> = Arc::new(Mutex::new(
            chapters
                .iter()
                .map(|c| (c.id.clone(), ChapterRuntimeTrack::default()))
                .collect(),
        ));
        let usage_totals: Arc<Mutex<QueueUsageTotals>> =
            Arc::new(Mutex::new(QueueUsageTotals::default()));
        let role_state: Arc<Mutex<(String, String)>> = Arc::new(Mutex::new((
            "skipped".to_string(),
            "已有角色表，直接开始".to_string(),
        )));
        let finished_flag = Arc::new(AtomicBool::new(false));

        let export_threads = resolve_worker_threads(self.config.audio.ffmpeg_max_threads);
        let export_concurrency = resolve_export_concurrency(self.config.audio.export_concurrency);
        let active_export_slots = export_concurrency.min(chapters.len().max(1));
        let per_chapter_export_threads = (export_threads / active_export_slots).max(1);

        let llm_conc_fallback = self
            .llm_client
            .as_ref()
            .map(|c| c.profile.concurrency.max(1))
            .unwrap_or(2);
        let llm_limiter = self
            .llm_limiter
            .clone()
            .unwrap_or_else(|| ConcurrencyLimiter::new(llm_conc_fallback));

        let emit_snapshot = {
            let chapters_meta: Vec<(String, i32, String)> = chapters
                .iter()
                .map(|c| (c.id.clone(), c.chapter_index, c.title.clone()))
                .collect();
            let tracks = Arc::clone(&tracks);
            let usage_totals = Arc::clone(&usage_totals);
            let role_state = Arc::clone(&role_state);
            let gate = Arc::clone(&control_gate);
            let finished_for_send = Arc::clone(&finished_flag);
            let finished_for_sched = Arc::clone(&finished_flag);
            let wf = workflow_mode.as_str().to_string();
            let hook = on_snapshot.clone();
            let q_id = queue_meta.queue_id.clone();
            let q_label = queue_meta.label.clone();
            let q_created = queue_meta.created_at.clone();
            let b_id = book.id.clone();
            let b_title = book.title.clone();
            let visual_enabled = book.enable_visual_pipeline;
            let exp_conc = export_concurrency;
            let llm_lim_for_snap = Arc::clone(&llm_limiter);

            struct EmitThrottle {
                last_emit: std::time::Instant,
                last_state: String,
                pending_flush: bool,
            }

            let throttle = Arc::new(Mutex::new(EmitThrottle {
                last_emit: std::time::Instant::now() - std::time::Duration::from_secs(1),
                last_state: String::new(),
                pending_flush: false,
            }));

            let send_now: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                let Some(cb) = &hook else { return };
                let is_finished = finished_for_send.load(Ordering::SeqCst);
                let (ch_rows, done, failed, cancelled, review_waiting, annot_done, synth_done, export_done, llm_chunks_done, llm_chunks_total, synth_clips_done, synth_clips_total, score_sum, u, re_st, re_det) = {
                    let tr_map = tracks.lock();
                    let u = usage_totals.lock().clone();
                    let (re_st, re_det) = role_state.lock().clone();

                    let mut ch_rows = Vec::with_capacity(chapters_meta.len());
                    let mut done = 0usize;
                    let mut failed = 0usize;
                    let mut cancelled = 0usize;
                    let mut review_waiting = 0usize;
                    let mut annot_done = 0usize;
                    let mut synth_done = 0usize;
                    let mut export_done = 0usize;
                    let mut llm_chunks_done = 0usize;
                    let mut llm_chunks_total = 0usize;
                    let mut synth_clips_done = 0usize;
                    let mut synth_clips_total = 0usize;
                    let mut score_sum = 0.0f64;

                    for (cid, idx, title) in &chapters_meta {
                        let t = tr_map.get(cid).cloned().unwrap_or_default();
                        let ctrl = gate.chapter_control_state(cid);
                        let terminal = is_terminal_stage(&t.stage, &wf);

                        // 关键修复：门控状态为暂停/中止且章节尚未进入终态时，始终以门控状态为权威展示，
                        // 彻底杜绝在途请求完成回调把“已暂停/已中止”覆盖回“生成中”。
                        let eff_stage = if !terminal
                            && matches!(ctrl, "pausing" | "paused" | "cancelling" | "cancelled")
                        {
                            ctrl.to_string()
                        } else {
                            t.stage.clone()
                        };

                        let eff_llm_status = if !terminal
                            && t.llm_status == "running"
                            && matches!(ctrl, "pausing" | "paused" | "cancelling" | "cancelled")
                        {
                            if ctrl == "pausing" || ctrl == "paused" {
                                "paused".to_string()
                            } else {
                                "cancelled".to_string()
                            }
                        } else {
                            t.llm_status.clone()
                        };

                        let eff_synth_status = if !terminal
                            && t.synth_status == "running"
                            && matches!(ctrl, "pausing" | "paused" | "cancelling" | "cancelled")
                        {
                            if ctrl == "pausing" || ctrl == "paused" {
                                "paused".to_string()
                            } else {
                                "cancelled".to_string()
                            }
                        } else {
                            t.synth_status.clone()
                        };

                        if matches!(t.llm_status.as_str(), "done" | "skipped") {
                            annot_done += 1;
                        }
                        if matches!(t.synth_status.as_str(), "done" | "skipped") {
                            synth_done += 1;
                        }
                        if t.export_status == "done" {
                            export_done += 1;
                        }

                        llm_chunks_done += t.llm_done;
                        llm_chunks_total += t.llm_total;
                        synth_clips_done += t.synth_done;
                        synth_clips_total += t.synth_total;

                        let weight = match t.stage.as_str() {
                            "done" => {
                                done += 1;
                                1.0
                            }
                            "annotated" => {
                                review_waiting += 1;
                                if wf == "review" { 1.0 } else { 0.35 }
                            }
                            "failed" => {
                                failed += 1;
                                0.0
                            }
                            "cancelled" => {
                                cancelled += 1;
                                0.0
                            }
                            "waiting_export" => 0.85,
                            "exporting" => {
                                let span = if visual_enabled { 0.07 } else { 0.14 };
                                0.85 + span * (t.export_percent as f64 / 100.0)
                            }
                            "visual_planning" => 0.92,
                            "visual_generating" => {
                                0.92 + 0.07 * (t.visual_done as f64 / t.visual_total.max(1) as f64)
                            }
                            "synthesizing" | "waiting_synth" => {
                                0.35 + 0.5 * (t.synth_done as f64 / t.synth_total.max(1) as f64)
                            }
                            "annotating" => {
                                0.35 * (t.llm_done as f64 / t.llm_total.max(1) as f64)
                            }
                            _ => 0.0,
                        };
                        score_sum += weight;

                        ch_rows.push(ChapterStageProgress {
                            chapter_id: cid.clone(),
                            chapter_index: *idx,
                            title: title.clone(),
                            stage_label: stage_label(&eff_stage).to_string(),
                            stage: eff_stage,
                            progress_done: t.progress_done,
                            progress_total: t.progress_total,
                            detail: t.detail,
                            control_state: ctrl.to_string(),
                            inflight_count: gate.chapter_inflight(cid),
                            llm_done: t.llm_done,
                            llm_total: t.llm_total,
                            llm_status: eff_llm_status,
                            llm_tokens: t.llm_tokens,
                            synth_done: t.synth_done,
                            synth_total: t.synth_total,
                            synth_status: eff_synth_status,
                            fish_chars: t.fish_chars,
                            export_status: t.export_status,
                            export_percent: t.export_percent,
                            export_stage_label: t.export_stage_label,
                            export_detail: t.export_detail,
                            visual_done: t.visual_done,
                            visual_total: t.visual_total,
                            visual_status: t.visual_status,
                        });
                    }
                    (
                        ch_rows,
                        done,
                        failed,
                        cancelled,
                        review_waiting,
                        annot_done,
                        synth_done,
                        export_done,
                        llm_chunks_done,
                        llm_chunks_total,
                        synth_clips_done,
                        synth_clips_total,
                        score_sum,
                        u,
                        re_st,
                        re_det,
                    )
                };
                // 此时已释放 tracks / usage_totals / role_state 全部锁，再执行外部 IPC 回调避免持锁阻塞与死锁风险

                let total = chapters_meta.len().max(1);
                let overall = ((score_sum / total as f64) * 100.0).round().clamp(0.0, 100.0) as u32;
                let all_terminal = done
                    + failed
                    + cancelled
                    + if wf == "review" { review_waiting } else { 0 }
                    >= chapters_meta.len();
                let mut q_state = gate.queue_control_state().to_string();
                if is_finished {
                    if gate.is_global_cancelled() || (cancelled > 0 && done == 0 && failed == 0) {
                        q_state = "cancelled".to_string();
                    } else {
                        q_state = "done".to_string();
                    }
                } else if all_terminal && q_state == "running" {
                    q_state = "done".to_string();
                }

                let pause_reason = gate.pause_reason();
                let summary_text = if (q_state == "paused" || q_state == "pausing")
                    && !pause_reason.is_empty()
                {
                    pause_reason
                } else if q_state == "cancelling" {
                    format!("正在中止队列（剩余 {} 个在途请求）...", gate.global_inflight())
                } else if q_state == "cancelled" {
                    format!("队列已中止 · 已完成 {done}/{total} · 已中止 {cancelled}")
                } else {
                    format!(
                        "总进度 {overall}% · 完成 {done}/{total} · LLM块 {llm_chunks_done}/{llm_chunks_total} · 语音 {synth_clips_done}/{synth_clips_total}"
                    )
                };

                cb(PipelineProgressSnapshot {
                    queue_id: q_id.clone(),
                    book_id: b_id.clone(),
                    book_title: b_title.clone(),
                    label: q_label.clone(),
                    created_at: q_created.clone(),
                    is_running: !is_finished,
                    total_chapters: chapters_meta.len(),
                    workflow_mode: wf.clone(),
                    role_extract_status: re_st,
                    role_extract_detail: re_det,
                    annotate_done_chapters: annot_done,
                    annotate_total_chapters: chapters_meta.len(),
                    synth_done_chapters: synth_done,
                    synth_total_chapters: chapters_meta.len(),
                    export_done_chapters: export_done,
                    export_total_chapters: chapters_meta.len(),
                    done_chapters: done,
                    failed_chapters: failed,
                    cancelled_chapters: cancelled,
                    review_waiting_chapters: review_waiting,
                    llm_chunks_done,
                    llm_chunks_total,
                    llm_inflight: gate.llm_inflight(),
                    llm_concurrency: llm_lim_for_snap.max_concurrency(),
                    llm_prompt_tokens: u.llm_prompt_tokens,
                    llm_cached_tokens: u.llm_cached_tokens,
                    llm_completion_tokens: u.llm_completion_tokens,
                    llm_total_tokens: u.llm_prompt_tokens + u.llm_completion_tokens,
                    synth_clips_done,
                    synth_clips_total,
                    fish_inflight: gate.fish_inflight(),
                    export_inflight: gate.export_inflight(),
                    export_concurrency: exp_conc,
                    image_inflight: gate.image_inflight(),
                    fish_chars: u.fish_chars,
                    fish_utf8_bytes: u.fish_utf8_bytes,
                    overall_percent: overall,
                    summary_text,
                    queue_state: q_state,
                    inflight_requests: gate.global_inflight(),
                    chapters: ch_rows,
                });
            });

            let gate_for_sched = Arc::clone(&control_gate);
            Arc::new(move || {
                let is_finished = finished_for_sched.load(Ordering::SeqCst);
                let q_state_probe = gate_for_sched.queue_control_state();
                let mut wait_for_flush: Option<std::time::Duration> = None;
                let should_send_now = {
                    let mut st = throttle.lock();
                    let state_changed = st.last_state != q_state_probe;
                    let elapsed = st.last_emit.elapsed();
                    if is_finished
                        || state_changed
                        || elapsed >= std::time::Duration::from_millis(50)
                    {
                        st.last_emit = std::time::Instant::now();
                        st.last_state = q_state_probe.to_string();
                        st.pending_flush = false;
                        true
                    } else {
                        if !st.pending_flush {
                            st.pending_flush = true;
                            wait_for_flush =
                                Some(std::time::Duration::from_millis(50).saturating_sub(elapsed));
                        }
                        false
                    }
                };

                if should_send_now {
                    send_now();
                } else if let Some(wait) = wait_for_flush {
                    if let Ok(rt) = tokio::runtime::Handle::try_current() {
                        let th = Arc::clone(&throttle);
                        let sn = Arc::clone(&send_now);
                        let gate_flush = Arc::clone(&gate_for_sched);
                        let fin_flush = Arc::clone(&finished_for_sched);
                        rt.spawn(async move {
                            tokio::time::sleep(wait).await;
                            let do_flush = {
                                let mut st = th.lock();
                                if st.pending_flush && !fin_flush.load(Ordering::SeqCst) {
                                    st.pending_flush = false;
                                    st.last_emit = std::time::Instant::now();
                                    st.last_state = gate_flush.queue_control_state().to_string();
                                    true
                                } else {
                                    st.pending_flush = false;
                                    false
                                }
                            };
                            if do_flush && !fin_flush.load(Ordering::SeqCst) {
                                sn();
                            }
                        });
                    } else {
                        let mut st = throttle.lock();
                        st.pending_flush = false;
                        st.last_emit = std::time::Instant::now();
                        drop(st);
                        send_now();
                    }
                }
            })
        };

        control_gate.set_on_change(Arc::clone(&emit_snapshot) as Arc<dyn Fn() + Send + Sync>);
        emit_snapshot();

        // 0. 角色圣经准备（按需，受队列门控约束）
        let existing_chars = self.repo.list_characters().map_err(|e| e.to_string())?;
        let has_non_special = existing_chars.iter().any(|c| !c.is_special);
        if !has_non_special && !control_gate.is_global_cancelled()
            && let Some(llm) = &self.llm_client {
                *role_state.lock() = ("running".into(), "正在抽取核心出场角色...".into());
                emit_snapshot();
                let annotator =
                    NovelAnnotator::new(self.catalog.clone(), self.config.annotation.clone());
                let sample: Vec<Chapter> = chapters.iter().take(3).cloned().collect();
                let extract_res = if let Some(_role_permit) = llm_limiter
                    .acquire_with_gate(Some(control_gate.as_ref()), "")
                    .await
                {
                    annotator
                        .extract_characters(
                            &sample,
                            &existing_chars,
                            llm,
                            12000,
                            Some(Arc::clone(&control_gate)),
                        )
                        .await
                } else {
                    Err(novelvoice_core::LlmError::new("任务已中止", None, false))
                };
                match extract_res {
                    Ok((new_chars, logs)) => {
                        for ch in &new_chars {
                            let _ = self.repo.upsert_character(ch, false);
                        }
                        for l in &logs {
                            let _ = self.repo.add_usage_log(l);
                            let mut u = usage_totals.lock();
                            u.llm_prompt_tokens += l.input_units;
                            u.llm_cached_tokens += l.cached_units;
                            u.llm_completion_tokens += l.output_units;
                        }
                        *role_state.lock() = (
                            "done".into(),
                            format!("已抽取 {} 个角色", new_chars.len()),
                        );
                    }
                    Err(e) => {
                        let status = if control_gate.is_global_cancelled() {
                            "cancelled"
                        } else {
                            "failed"
                        };
                        *role_state.lock() = (status.into(), format!("角色抽取跳过：{e}"));
                    }
                }
                emit_snapshot();
            }

        let synth_scheduler = self.fish_client.as_ref().map(|fc| {
            Arc::new(SynthesisScheduler::new(
                Arc::clone(&self.repo),
                self.clip_cache.clone(),
                self.catalog.clone(),
                self.config.clone(),
                Arc::clone(fc),
            ))
        });
        let fish_limiter = synth_scheduler.as_ref().map(|s| s.create_rate_limiter());

        let export_sem = Arc::new(Semaphore::new(export_concurrency));

        let mut handles = Vec::with_capacity(chapters.len());
        for ch in chapters {
            let orch = Arc::clone(&self);
            let book_c = book.clone();
            let gate = Arc::clone(&control_gate);
            let tr_map = Arc::clone(&tracks);
            let u_tot = Arc::clone(&usage_totals);
            let emit = Arc::clone(&emit_snapshot);
            let llm_lim = Arc::clone(&llm_limiter);
            let synth_s = synth_scheduler.clone();
            let fish_lim = fish_limiter.clone();
            let exp_sem = Arc::clone(&export_sem);

            handles.push(tokio::spawn(async move {
                let update_track = |f: &dyn Fn(&mut ChapterRuntimeTrack)| {
                    if let Some(t) = tr_map.lock().get_mut(&ch.id) {
                        f(t);
                    }
                    emit();
                };

                let mark_cancelled = || {
                    let _ = orch.repo.update_chapter_status(
                        &ch.id,
                        ChapterStatus::Paused,
                        Some("任务已中止"),
                        None,
                        None,
                    );
                    update_track(&|t| {
                        t.stage = "cancelled".to_string();
                        t.detail = "已中止（已缓存进度已保留）".to_string();
                        if t.llm_status == "running" {
                            t.llm_status = "cancelled".to_string();
                        }
                        if t.synth_status == "running" {
                            t.synth_status = "cancelled".to_string();
                        }
                        if t.export_status == "running" {
                            t.export_status = "cancelled".to_string();
                        }
                    });
                    ChapterRunOutcome {
                        chapter_id: ch.id.clone(),
                        status: ChapterStatus::Paused,
                        export_path: String::new(),
                        message: "任务已中止".into(),
                        synthesis: None,
                    }
                };

                if !gate.wait_if_paused(&ch.id).await {
                    return mark_cancelled();
                }

                // ---------- 阶段 1：切分 & LLM 批注（专注 100% 精准配音标注；全文分镜规划统一在阶段 4 全局执行） ----------
                let mut segments = orch.repo.list_segments(&ch.id).unwrap_or_default();
                let needs_annot = force_reannotate
                    || segments.is_empty()
                    || matches!(ch.status, ChapterStatus::Raw | ChapterStatus::Failed);

                if needs_annot {
                    let Some(llm) = orch.llm_client.clone() else {
                        update_track(&|t| {
                            t.stage = "failed".to_string();
                            t.llm_status = "failed".to_string();
                            t.detail = "未配置 LLM 客户端".to_string();
                        });
                        return ChapterRunOutcome {
                            chapter_id: ch.id,
                            status: ChapterStatus::Failed,
                            export_path: String::new(),
                            message: "未配置 LLM 客户端".into(),
                            synthesis: None,
                        };
                    };
                    update_track(&|t| {
                        t.stage = "annotating".to_string();
                        t.llm_status = "running".to_string();
                        t.detail = "切分与并发批注中...".to_string();
                    });
                    let _ = orch.repo.update_chapter_status(
                        &ch.id,
                        ChapterStatus::Annotating,
                        Some(""),
                        None,
                        None,
                    );

                    let clean = if ch.clean_text.is_empty() {
                        &ch.raw_text
                    } else {
                        &ch.clean_text
                    };
                    let pre_segs = segment_chapter(
                        &ch.id,
                        clean,
                        &SegmentOptions {
                            chapter_title: ch.title.clone(),
                            include_title: orch.config.fish.read_chapter_title,
                            max_segment_chars: orch.config.annotation.max_segment_chars,
                            pause_sentence_ms: orch.config.audio.pause_sentence_ms,
                            pause_speaker_switch_ms: orch.config.audio.pause_speaker_switch_ms,
                            pause_paragraph_ms: orch.config.audio.pause_paragraph_ms,
                            pause_scene_break_ms: orch.config.audio.pause_scene_break_ms,
                        },
                    );
                    let chars = orch.repo.list_characters().unwrap_or_default();
                    let annotator = NovelAnnotator::new(
                        orch.catalog.clone(),
                        orch.config.annotation.clone(),
                    );

                    let tr_for_llm = Arc::clone(&tr_map);
                    let u_for_llm = Arc::clone(&u_tot);
                    let emit_for_llm = Arc::clone(&emit);
                    let cid_for_llm = ch.id.clone();

                    match annotator
                        .annotate_chapter(
                            &ch,
                            &pre_segs,
                            &chars,
                            llm,
                            "",
                            "",
                            true,
                            false,
                            Arc::clone(&llm_lim),
                            Some(Arc::clone(&gate)),
                            Some(Arc::new(move |done, total, p_tok, c_tok, out_tok| {
                                {
                                    let mut u = u_for_llm.lock();
                                    u.llm_prompt_tokens += p_tok;
                                    u.llm_cached_tokens += c_tok;
                                    u.llm_completion_tokens += out_tok;
                                }
                                if let Some(t) = tr_for_llm.lock().get_mut(&cid_for_llm) {
                                    t.llm_done = done;
                                    t.llm_total = total;
                                    t.llm_tokens += p_tok + out_tok;
                                    t.progress_done = done;
                                    t.progress_total = total.max(1);
                                    t.detail = format!("LLM 批注 {done}/{total} 块");
                                }
                                emit_for_llm();
                            })),
                        )
                        .await
                    {
                        Ok(res) => {
                            for ul in &res.usage_logs {
                                let _ = orch.repo.add_usage_log(ul);
                            }
                            if res.cancelled || gate.is_cancelled(&ch.id) {
                                return mark_cancelled();
                            }
                            let mut speaker_id_remap: HashMap<String, String> = HashMap::new();
                            for nc in &res.new_characters {
                                match orch.repo.upsert_character_resolved(nc, false) {
                                    Ok(canonical_id) => {
                                        if canonical_id != nc.id {
                                            speaker_id_remap.insert(nc.id.clone(), canonical_id);
                                        }
                                    }
                                    Err(e) => {
                                        tracing::warn!(
                                            "写入新角色失败（{} / {}）：{e}",
                                            nc.id,
                                            nc.name
                                        );
                                    }
                                }
                            }
                            let mut final_segments = res.segments;
                            if !speaker_id_remap.is_empty() {
                                for seg in &mut final_segments {
                                    if let Some(canonical_id) = speaker_id_remap.get(&seg.speaker_id)
                                    {
                                        seg.speaker_id = canonical_id.clone();
                                    }
                                }
                            }
                            if let Err(e) =
                                orch.repo.replace_chapter_segments(&ch.id, &final_segments)
                            {
                                let msg = format!("保存章节分段失败：{e}");
                                tracing::error!("保存章节分段失败（{}）：{e}", ch.id);
                                let _ = orch.repo.update_chapter_status(
                                    &ch.id,
                                    ChapterStatus::Failed,
                                    Some(&msg),
                                    None,
                                    None,
                                );
                                update_track(&|t| {
                                    t.stage = "failed".to_string();
                                    t.llm_status = "failed".to_string();
                                    t.detail = msg.clone();
                                });
                                return ChapterRunOutcome {
                                    chapter_id: ch.id,
                                    status: ChapterStatus::Failed,
                                    export_path: String::new(),
                                    message: msg,
                                    synthesis: None,
                                };
                            }
                            if let Err(e) = orch.repo.update_chapter_status(
                                &ch.id,
                                ChapterStatus::Annotated,
                                Some(""),
                                Some(&res.summary),
                                None,
                            ) {
                                tracing::warn!("更新章节批注状态失败（{}）：{e}", ch.id);
                            }
                            update_track(&|t| {
                                t.llm_status = "done".to_string();
                                if t.llm_total == 0 {
                                    t.llm_total = 1;
                                }
                                t.llm_done = t.llm_total;
                            });
                            segments = orch
                                .repo
                                .list_segments(&ch.id)
                                .unwrap_or(final_segments);
                        }
                        Err(e) => {
                            if gate.is_cancelled(&ch.id) {
                                return mark_cancelled();
                            }
                            let msg = e.to_string();
                            let _ = orch.repo.update_chapter_status(
                                &ch.id,
                                ChapterStatus::Failed,
                                Some(&msg),
                                None,
                                None,
                            );
                            update_track(&|t| {
                                t.stage = "failed".to_string();
                                t.llm_status = "failed".to_string();
                                t.detail = msg.clone();
                            });
                            return ChapterRunOutcome {
                                chapter_id: ch.id,
                                status: ChapterStatus::Failed,
                                export_path: String::new(),
                                message: msg,
                                synthesis: None,
                            };
                        }
                    }
                } else {
                    update_track(&|t| {
                        t.llm_status = "skipped".to_string();
                        t.llm_done = 1;
                        t.llm_total = 1;
                    });
                }

                // 阶段 1 → 2 边界门控检查
                if !gate.wait_if_paused(&ch.id).await {
                    return mark_cancelled();
                }

                if workflow_mode == WorkflowMode::Review
                    && (!matches!(ch.status, ChapterStatus::Reviewed) || force_reannotate)
                {
                    update_track(&|t| {
                        t.stage = "annotated".to_string();
                        t.progress_done = 1;
                        t.progress_total = 1;
                        t.synth_status = "skipped".to_string();
                        t.export_status = "skipped".to_string();
                        t.detail = "已批注，等待人工审校".to_string();
                    });
                    return ChapterRunOutcome {
                        chapter_id: ch.id,
                        status: ChapterStatus::Annotated,
                        export_path: String::new(),
                        message: "已批注完成，等待审校".into(),
                        synthesis: None,
                    };
                }

                // ---------- 阶段 2：Fish Audio 语音合成 ----------
                let (Some(sched), Some(lim)) = (synth_s, fish_lim) else {
                    update_track(&|t| {
                        t.stage = "failed".to_string();
                        t.synth_status = "failed".to_string();
                        t.detail = "未配置 Fish Audio 客户端".to_string();
                    });
                    return ChapterRunOutcome {
                        chapter_id: ch.id,
                        status: ChapterStatus::Failed,
                        export_path: String::new(),
                        message: "未配置 Fish Audio 客户端".into(),
                        synthesis: None,
                    };
                };

                update_track(&|t| {
                    t.stage = "synthesizing".to_string();
                    t.synth_status = "running".to_string();
                    t.progress_done = 0;
                    t.progress_total = segments.len().max(1);
                    t.detail = "正在准备语音片段...".to_string();
                });
                let _ = orch.repo.update_chapter_status(
                    &ch.id,
                    ChapterStatus::Synthesizing,
                    Some(""),
                    None,
                    None,
                );

                let tr_for_cb = Arc::clone(&tr_map);
                let u_for_cb = Arc::clone(&u_tot);
                let emit_for_cb = Arc::clone(&emit);
                let cid_for_cb = ch.id.clone();

                let synth_res = sched
                    .synthesize_chapter(
                        &book_c,
                        &ch,
                        &segments,
                        lim,
                        Arc::clone(&gate),
                        bypass_cache,
                        Some(Arc::new(move |done, total, delta_chars, delta_bytes| {
                            {
                                let mut u = u_for_cb.lock();
                                u.fish_chars += delta_chars;
                                u.fish_utf8_bytes += delta_bytes;
                            }
                            // 仅更新进度数字与字符数，不覆盖 stage，确保门控状态不被在途回调冲掉
                            if let Some(t) = tr_for_cb.lock().get_mut(&cid_for_cb) {
                                t.synth_done = done;
                                t.synth_total = total;
                                t.fish_chars += delta_chars;
                                t.progress_done = done;
                                t.progress_total = total.max(1);
                                t.detail = format!("语音片段 {done}/{total}");
                            }
                            emit_for_cb();
                        })),
                    )
                    .await;

                let synth_sum = match synth_res {
                    Ok(s) => s,
                    Err(e) => {
                        if gate.is_cancelled(&ch.id) {
                            return mark_cancelled();
                        }
                        let _ = orch.repo.update_chapter_status(
                            &ch.id,
                            ChapterStatus::Failed,
                            Some(&e),
                            None,
                            None,
                        );
                        update_track(&|t| {
                            t.stage = "failed".to_string();
                            t.synth_status = "failed".to_string();
                            t.detail = e.clone();
                        });
                        return ChapterRunOutcome {
                            chapter_id: ch.id,
                            status: ChapterStatus::Failed,
                            export_path: String::new(),
                            message: e,
                            synthesis: None,
                        };
                    }
                };

                if gate.is_cancelled(&ch.id) || synth_sum.halted_kind == "cancelled" {
                    return mark_cancelled();
                }

                if !synth_sum.halted_kind.is_empty() || synth_sum.failed_clips > 0 {
                    let st = if matches!(
                        synth_sum.halted_kind.as_str(),
                        "auth" | "insufficient_balance" | "paused"
                    ) {
                        ChapterStatus::Paused
                    } else {
                        ChapterStatus::Failed
                    };
                    let msg = if !synth_sum.halted_reason.is_empty() {
                        synth_sum.halted_reason.clone()
                    } else {
                        format!("{} 个片段合成失败", synth_sum.failed_clips)
                    };
                    let _ = orch
                        .repo
                        .update_chapter_status(&ch.id, st, Some(&msg), None, None);
                    let st_str = if st == ChapterStatus::Paused {
                        "paused"
                    } else {
                        "failed"
                    };
                    update_track(&|t| {
                        t.stage = st_str.to_string();
                        t.synth_status = st_str.to_string();
                        t.detail = msg.clone();
                    });
                    return ChapterRunOutcome {
                        chapter_id: ch.id,
                        status: st,
                        export_path: String::new(),
                        message: msg,
                        synthesis: Some(synth_sum),
                    };
                }

                update_track(&|t| {
                    t.synth_status = "done".to_string();
                    if t.synth_total == 0 {
                        t.synth_total = synth_sum.total_clips.max(1);
                    }
                    t.synth_done = t.synth_total;
                });

                // 阶段 2 → 3 边界门控检查
                if !gate.wait_if_paused(&ch.id).await {
                    return mark_cancelled();
                }

                // ---------- 阶段 3：纯 Rust 多核广播级母带混音与导出 ----------
                update_track(&|t| {
                    t.stage = "waiting_export".to_string();
                    t.export_status = "pending".to_string();
                    t.export_percent = 0;
                    t.export_stage_label = "排队等待".to_string();
                    t.export_detail = format!("等待母带槽位（并行上限 {export_concurrency} 章）...");
                    t.detail = t.export_detail.clone();
                });
                let permit = tokio::select! {
                    _ = gate.wait_cancelled(&ch.id) => None,
                    p = exp_sem.acquire() => Some(p.expect("export sem closed")),
                };
                let Some(_permit) = permit else {
                    return mark_cancelled();
                };
                if !gate.wait_if_paused(&ch.id).await {
                    drop(_permit);
                    return mark_cancelled();
                }

                let _export_inflight = gate.track_export_inflight(&ch.id);
                update_track(&|t| {
                    t.stage = "exporting".to_string();
                    t.export_status = "running".to_string();
                    t.export_percent = 1;
                    t.export_stage_label = "准备导出".to_string();
                    t.export_detail = "正在准备章节音频时间轴...".to_string();
                    t.detail = t.export_detail.clone();
                });
                let _ = orch.repo.update_chapter_status(
                    &ch.id,
                    ChapterStatus::Exporting,
                    Some(""),
                    None,
                    None,
                );

                let clips_by_seg: HashMap<_, _> = orch
                    .repo
                    .list_clips(&ch.id)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|c| (c.segment_id.clone(), c))
                    .collect();
                let ext = if orch.config.audio.format.eq_ignore_ascii_case("wav") {
                    "wav"
                } else {
                    "mp3"
                };
                let fname = format!(
                    "{}.{ext}",
                    sanitize_filename(&format!("{:03}_{}", ch.chapter_index, ch.title), 80)
                );
                let out_path = PathBuf::from(&book_c.export_dir).join(fname);
                let mix_plan = orch.resolve_bgm_plan(&book_c, &ch);
                let meta = AudioMetadata {
                    book_title: book_c.title.clone(),
                    author: book_c.author.clone(),
                    chapter_title: ch.title.clone(),
                    track_no: ch.chapter_index.max(1) as u32,
                };
                let export_cfg = orch.config.audio.clone();
                let subtitle_cfg = orch.config.subtitle.clone();
                let speaker_names: HashMap<String, String> = orch
                    .repo
                    .list_characters()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|c| (c.id, c.name))
                    .collect();
                let segs_for_audio = segments.clone();
                let out_path_clone = out_path.clone();
                let tr_exp = Arc::clone(&tr_map);
                let em_exp = Arc::clone(&emit);
                let cid_exp = ch.id.clone();
                let progress_cb: novelvoice_audio::ExportProgressHook = Arc::new(move |prog| {
                    if let Some(t) = tr_exp.lock().get_mut(&cid_exp) {
                        t.export_percent = prog.percent;
                        t.export_stage_label = prog.phase_label.to_string();
                        t.export_detail = prog.detail.clone();
                        t.detail = format!("{} · {}%", prog.detail, prog.percent);
                    }
                    em_exp();
                });

                let audio_res = tokio::task::spawn_blocking(move || {
                    AudioEngine::assemble_chapter_with_progress(
                        &segs_for_audio,
                        &clips_by_seg,
                        &out_path_clone,
                        &export_cfg,
                        Some(&mix_plan),
                        &meta,
                        Some(per_chapter_export_threads),
                        Some(&speaker_names),
                        Some(&subtitle_cfg),
                        Some(progress_cb),
                    )
                })
                .await
                .map_err(|e| format!("音频导出任务异常：{e}"))
                .and_then(|r| r.map_err(|e| e.to_string()));

                drop(_export_inflight);
                drop(_permit);

                match audio_res {
                    Ok(ares) => {
                        update_track(&|t| {
                            t.export_status = "done".to_string();
                            t.export_percent = 100;
                            t.export_stage_label = "导出完成".to_string();
                            t.export_detail = format!(
                                "{:.1}s · {:.1} LUFS · {:.1} dBTP",
                                ares.duration_sec, ares.integrated_lufs, ares.true_peak_dbtp
                            );
                        });
                        let p_str = ares.output_path.to_string_lossy().to_string();
                        let srt_str = ares
                            .srt_path
                            .as_ref()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_default();
                        let lrc_str = ares
                            .lrc_path
                            .as_ref()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_default();

                        // 持久化采样级章节时间轴，并在已有分镜时自动重对齐时间戳
                        let ch_timeline = ChapterTimeline {
                            chapter_id: ch.id.clone(),
                            duration_ms: ares.duration_ms,
                            entries: ares.timeline_entries.clone(),
                            cues: ares.subtitle_cues.clone(),
                            audio_signature: p_str.clone(),
                            ..Default::default()
                        };
                        let _ = orch.repo.save_chapter_timeline(&ch_timeline);
                        let _ = orch.repo.update_chapter_outputs(
                            &ch.id,
                            Some(&srt_str),
                            Some(&lrc_str),
                            None,
                            None,
                        );
                        if let Ok(mut existing_shots) = orch.repo.list_chapter_shots(&ch.id)
                            && !existing_shots.is_empty() {
                                align_shots_to_timeline(
                                    &mut existing_shots,
                                    &ch_timeline.entries,
                                    ch_timeline.duration_ms,
                                );
                                let _ = orch.repo.replace_chapter_shots(&ch.id, &existing_shots);
                            }

                        // ---------- 阶段 4（可选）：上下文分镜规划 + 双参考图生图 ----------
                        let mut visual_tail_note = String::new();
                        if book_c.enable_visual_pipeline {
                            if let Some(img_cli) = orch.image_client.clone() {
                                if let (Some(img_cache), Some(pdir)) =
                                    (orch.image_cache.clone(), orch.project_dir.clone())
                                {
                                    let mut shots =
                                        orch.repo.list_chapter_shots(&ch.id).unwrap_or_default();
                                    let mut freshly_planned = false;
                                    let mut plan_err_msg: Option<String> = None;

                                    // 统一调用全文分镜导演（整章一次 LLM 统筹规划，保证看到全章内容且至少产出 1 个高细节分镜）
                                    if shots.is_empty() {
                                        if let Some(llm) = orch.llm_client.clone() {
                                            update_track(&|t| {
                                                t.stage = "visual_planning".to_string();
                                                t.export_status = "done".to_string();
                                                t.visual_status = "running".to_string();
                                                t.detail = "正在通读全章规划高细节分镜...".to_string();
                                            });
                                            let chars_all =
                                                orch.repo.list_characters().unwrap_or_default();
                                            let director =
                                                StoryboardDirector::new(orch.catalog.clone());
                                            match director
                                                .plan_chapter(
                                                    &book_c,
                                                    &ch,
                                                    &segments,
                                                    &chars_all,
                                                    Some(&ch_timeline),
                                                    &llm,
                                                    Some(Arc::clone(&llm_lim)),
                                                    Some(Arc::clone(&gate)),
                                                    None,
                                                )
                                                .await
                                            {
                                                Ok(plan_res) => {
                                                    for ul in &plan_res.usage_logs {
                                                        let _ = orch.repo.add_usage_log(ul);
                                                    }
                                                    if !plan_res.cancelled {
                                                        if let Err(e) = orch.repo.replace_chapter_shots(
                                                            &ch.id,
                                                            &plan_res.shots,
                                                        ) {
                                                            tracing::warn!("保存分镜结果失败（{}）：{e}", ch.id);
                                                        }
                                                        shots = plan_res.shots;
                                                        freshly_planned = true;
                                                    }
                                                }
                                                Err(e) => {
                                                    plan_err_msg =
                                                        Some(format!("分镜规划失败：{e}"));
                                                }
                                            }
                                        } else {
                                            plan_err_msg =
                                                Some("分镜规划失败：未配置 LLM 客户端".to_string());
                                        }
                                    }

                                    if let Some(err_s) = plan_err_msg {
                                        let _ = orch.repo.update_chapter_outputs(
                                            &ch.id,
                                            None,
                                            None,
                                            None,
                                            Some("failed"),
                                        );
                                        update_track(&|t| {
                                            t.visual_status = "failed".to_string();
                                            t.detail = err_s.clone();
                                        });
                                        visual_tail_note = format!(" · {err_s}");
                                    } else if shots.is_empty() {
                                        let _ = orch.repo.update_chapter_outputs(
                                            &ch.id,
                                            None,
                                            None,
                                            None,
                                            Some("done"),
                                        );
                                        update_track(&|t| {
                                            t.visual_status = "done".to_string();
                                        });
                                        visual_tail_note = " · LLM 判断本章无需额外出图".to_string();
                                    } else if !gate.is_cancelled(&ch.id) {
                                        // 仅对已有旧分镜重新对齐并落库（刚由 plan_chapter 规划的分镜已完成对齐与落库）
                                        if !freshly_planned {
                                            align_shots_to_timeline(
                                                &mut shots,
                                                &ch_timeline.entries,
                                                ch_timeline.duration_ms,
                                            );
                                            let _ = orch.repo.replace_chapter_shots(&ch.id, &shots);
                                        }

                                        let total_s = shots.len();
                                        update_track(&|t| {
                                            t.stage = "visual_generating".to_string();
                                            t.export_status = "done".to_string();
                                            t.visual_status = "running".to_string();
                                            t.visual_done = 0;
                                            t.visual_total = total_s;
                                            t.detail = format!("分镜生图 0/{total_s}");
                                        });
                                        let vs = Arc::new(VisualScheduler::new(
                                            Arc::clone(&orch.repo),
                                            img_cache,
                                            orch.catalog.clone(),
                                            img_cli,
                                            pdir,
                                        ));
                                        let tr_v = Arc::clone(&tr_map);
                                        let em_v = Arc::clone(&emit);
                                        let cid_v = ch.id.clone();
                                        let vsum = vs
                                            .generate_chapter_visuals(
                                                book_c.clone(),
                                                ch.clone(),
                                                shots,
                                                Arc::clone(&gate),
                                                false,
                                                Some(Arc::new(move |done, total| {
                                                    if let Some(t) = tr_v.lock().get_mut(&cid_v) {
                                                        t.visual_done = done;
                                                        t.visual_total = total;
                                                        t.detail = format!("分镜生图 {done}/{total}");
                                                    }
                                                    em_v();
                                                })),
                                            )
                                            .await;
                                        if gate.is_cancelled(&ch.id)
                                            || vsum.halted_kind == "cancelled"
                                        {
                                            return mark_cancelled();
                                        }
                                        update_track(&|t| {
                                            t.visual_done = vsum.done_shots;
                                            t.visual_total = vsum.total_shots;
                                            t.visual_status = if vsum.failed_shots == 0 {
                                                "done".to_string()
                                            } else if vsum.done_shots > 0 {
                                                "partial".to_string()
                                            } else {
                                                "failed".to_string()
                                            };
                                        });
                                        visual_tail_note = if vsum.failed_shots == 0 {
                                            format!(
                                                " · 出图 {}/{}",
                                                vsum.done_shots, vsum.total_shots
                                            )
                                        } else {
                                            format!(
                                                " · 出图 {}/{}（{}失败）",
                                                vsum.done_shots,
                                                vsum.total_shots,
                                                vsum.failed_shots
                                            )
                                        };
                                    }
                                }
                            } else {
                                let err_s = orch.image_client_error.clone().unwrap_or_else(|| {
                                    "生图客户端未就绪（请检查设置页生图 API 与代理）".to_string()
                                });
                                let _ = orch.repo.update_chapter_outputs(
                                    &ch.id,
                                    None,
                                    None,
                                    None,
                                    Some("failed"),
                                );
                                update_track(&|t| {
                                    t.visual_status = "failed".to_string();
                                    t.detail = err_s.clone();
                                });
                                visual_tail_note = format!(" · {err_s}");
                            }
                        }

                        if gate.is_cancelled(&ch.id) {
                            return mark_cancelled();
                        }
                        if let Err(e) = orch.repo.update_chapter_status(
                            &ch.id,
                            ChapterStatus::Done,
                            Some(""),
                            None,
                            Some(&p_str),
                        ) {
                            tracing::warn!("更新章节完成状态失败（{}）：{e}", ch.id);
                        }
                        update_track(&|t| {
                            t.stage = "done".to_string();
                            t.export_status = "done".to_string();
                            t.export_percent = 100;
                            t.export_stage_label = "导出完成".to_string();
                            t.export_detail = format!(
                                "{:.1}s · {:.1} LUFS · {:.1} dBTP",
                                ares.duration_sec, ares.integrated_lufs, ares.true_peak_dbtp
                            );
                            t.progress_done = 1;
                            t.progress_total = 1;
                            t.detail = format!(
                                "完成 · {:.1}s · {:.1} LUFS{visual_tail_note}",
                                ares.duration_sec, ares.integrated_lufs
                            );
                        });
                        ChapterRunOutcome {
                            chapter_id: ch.id,
                            status: ChapterStatus::Done,
                            export_path: p_str,
                            message: "完成".into(),
                            synthesis: Some(synth_sum),
                        }
                    }
                    Err(err) => {
                        let _ = orch.repo.update_chapter_status(
                            &ch.id,
                            ChapterStatus::Failed,
                            Some(&err),
                            None,
                            None,
                        );
                        update_track(&|t| {
                            t.stage = "failed".to_string();
                            t.export_status = "failed".to_string();
                            t.export_stage_label = "导出失败".to_string();
                            t.export_detail = err.clone();
                            t.detail = err.clone();
                        });
                        ChapterRunOutcome {
                            chapter_id: ch.id,
                            status: ChapterStatus::Failed,
                            export_path: String::new(),
                            message: err,
                            synthesis: Some(synth_sum),
                        }
                    }
                }
            }));
        }

        let mut outcomes = Vec::with_capacity(handles.len());
        for h in handles {
            if let Ok(out) = h.await {
                outcomes.push(out);
            }
        }
        finished_flag.store(true, Ordering::SeqCst);
        emit_snapshot();
        Ok(outcomes)
    }
}
