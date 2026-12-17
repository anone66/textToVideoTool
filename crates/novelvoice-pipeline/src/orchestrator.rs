//! 三阶段流式并发章节编排器（批注池 → Fish 限流池 → 纯 Rust 多核音频母带池）与实时进度快照。

use novelvoice_audio::{
    AudioEngine, AudioMetadata, AudioMixPlan, resolve_worker_threads, sanitize_filename,
};
use novelvoice_core::{
    FishAudioClient, LlmClient, NovelAnnotator, SegmentOptions, segment_chapter,
};
use novelvoice_domain::{
    AppConfig, BgmMode, BgmTrack, Book, Chapter, ChapterStatus, WorkflowMode,
};
use novelvoice_infra::ResourceCatalog;
use novelvoice_storage::{ClipCache, ProjectRepository};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Semaphore;

use crate::control::TaskControlGate;
use crate::scheduler::{SynthesisScheduler, SynthesisSummary};

#[derive(Debug, Clone, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineProgressSnapshot {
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

fn stage_label(stage: &str) -> &'static str {
    match stage {
        "queued" => "排队中",
        "annotating" => "并发批注中",
        "annotated" => "待人工审校",
        "waiting_synth" => "等待语音生成",
        "synthesizing" => "语音生成中",
        "waiting_export" => "等待母带混音",
        "exporting" => "广播级母带混音中",
        "done" => "已完成",
        "pausing" => "等待暂停",
        "paused" => "已暂停",
        "cancelling" => "等待中止",
        "cancelled" => "已中止",
        "failed" => "执行失败",
        _ => "处理中",
    }
}

pub type SnapshotHook = Arc<dyn Fn(PipelineProgressSnapshot) + Send + Sync>;

pub struct PipelineOrchestrator {
    pub repo: Arc<ProjectRepository>,
    pub clip_cache: ClipCache,
    pub catalog: ResourceCatalog,
    pub config: AppConfig,
    pub bgm_tracks: Vec<BgmTrack>,
    pub llm_client: Option<Arc<LlmClient>>,
    pub fish_client: Option<Arc<FishAudioClient>>,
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

    pub async fn run_chapters(
        self: Arc<Self>,
        book: Book,
        chapter_ids: Vec<String>,
        workflow_mode: WorkflowMode,
        force_reannotate: bool,
        bypass_cache: bool,
        control_gate: Arc<TaskControlGate>,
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

        let stages: Arc<Mutex<HashMap<String, (String, usize, usize, String)>>> = Arc::new(
            Mutex::new(
                chapters
                    .iter()
                    .map(|c| (c.id.clone(), ("queued".to_string(), 0, 1, "等待调度".to_string())))
                    .collect(),
            ),
        );
        let role_state: Arc<Mutex<(String, String)>> = Arc::new(Mutex::new((
            "skipped".to_string(),
            "已有角色表，直接开始".to_string(),
        )));

        let emit_snapshot = {
            let chapters_meta: Vec<(String, i32, String)> = chapters
                .iter()
                .map(|c| (c.id.clone(), c.chapter_index, c.title.clone()))
                .collect();
            let stages = Arc::clone(&stages);
            let role_state = Arc::clone(&role_state);
            let gate = Arc::clone(&control_gate);
            let wf = workflow_mode.as_str().to_string();
            let hook = on_snapshot.clone();
            Arc::new(move || {
                let Some(cb) = &hook else { return };
                let st_map = stages.lock();
                let (re_st, re_det) = role_state.lock().clone();
                let mut ch_rows = Vec::with_capacity(chapters_meta.len());
                let mut done = 0usize;
                let mut failed = 0usize;
                let mut cancelled = 0usize;
                let mut review_waiting = 0usize;
                let mut annot_done = 0usize;
                let mut synth_done = 0usize;
                let mut export_done = 0usize;
                let mut score_sum = 0.0f64;

                for (cid, idx, title) in &chapters_meta {
                    let (st, pd, pt, det) = st_map
                        .get(cid)
                        .cloned()
                        .unwrap_or_else(|| ("queued".into(), 0, 1, String::new()));
                    let weight = match st.as_str() {
                        "done" => {
                            done += 1;
                            annot_done += 1;
                            synth_done += 1;
                            export_done += 1;
                            1.0
                        }
                        "annotated" => {
                            review_waiting += 1;
                            annot_done += 1;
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
                        "exporting" => {
                            annot_done += 1;
                            synth_done += 1;
                            0.9
                        }
                        "synthesizing" => {
                            annot_done += 1;
                            0.35 + 0.5 * (pd as f64 / pt.max(1) as f64)
                        }
                        "annotating" => 0.35 * (pd as f64 / pt.max(1) as f64),
                        _ => 0.0,
                    };
                    score_sum += weight;
                    ch_rows.push(ChapterStageProgress {
                        chapter_id: cid.clone(),
                        chapter_index: *idx,
                        title: title.clone(),
                        stage_label: stage_label(&st).to_string(),
                        stage: st,
                        progress_done: pd,
                        progress_total: pt,
                        detail: det,
                        control_state: gate.chapter_control_state(cid).to_string(),
                        inflight_count: gate.chapter_inflight(cid),
                    });
                }

                let total = chapters_meta.len().max(1);
                let overall = ((score_sum / total as f64) * 100.0).round().clamp(0.0, 100.0) as u32;
                let all_terminal = done + failed + cancelled + if wf == "review" { review_waiting } else { 0 } >= chapters_meta.len();
                let mut q_state = gate.queue_control_state().to_string();
                if all_terminal && q_state == "running" {
                    q_state = "done".to_string();
                }
                let pause_reason = gate.pause_reason();
                let summary_text = if (q_state == "paused" || q_state == "pausing") && !pause_reason.is_empty() {
                    pause_reason
                } else {
                    format!("总进度 {overall}% · 完成 {done}/{total} · 失败 {failed}")
                };
                cb(PipelineProgressSnapshot {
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
                    overall_percent: overall,
                    summary_text,
                    queue_state: q_state,
                    inflight_requests: gate.global_inflight(),
                    chapters: ch_rows,
                });
            })
        };

        control_gate.set_on_change(Arc::clone(&emit_snapshot) as Arc<dyn Fn() + Send + Sync>);
        emit_snapshot();

        // 0. 角色圣经准备（按需）
        let existing_chars = self.repo.list_characters().map_err(|e| e.to_string())?;
        let has_non_special = existing_chars.iter().any(|c| !c.is_special);
        if !has_non_special {
            if let Some(llm) = &self.llm_client {
                *role_state.lock() = ("running".into(), "正在抽取核心出场角色...".into());
                emit_snapshot();
                let annotator =
                    NovelAnnotator::new(self.catalog.clone(), self.config.annotation.clone());
                let sample: Vec<Chapter> = chapters.iter().take(3).cloned().collect();
                match annotator
                    .extract_characters(&sample, &existing_chars, llm, 12000)
                    .await
                {
                    Ok((new_chars, logs)) => {
                        for ch in &new_chars {
                            let _ = self.repo.upsert_character(ch, false);
                        }
                        for l in &logs {
                            let _ = self.repo.add_usage_log(l);
                        }
                        *role_state.lock() = (
                            "done".into(),
                            format!("已抽取 {} 个角色", new_chars.len()),
                        );
                    }
                    Err(e) => {
                        *role_state.lock() = ("failed".into(), format!("角色抽取跳过：{e}"));
                    }
                }
                emit_snapshot();
            }
        }

        let llm_conc = self
            .llm_client
            .as_ref()
            .map(|c| c.profile.concurrency.max(1))
            .unwrap_or(2);
        let llm_sem = Arc::new(Semaphore::new(llm_conc));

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

        let export_threads = resolve_worker_threads(self.config.audio.ffmpeg_max_threads);
        let export_sem = Arc::new(Semaphore::new(2.min(export_threads).max(1)));

        let mut handles = Vec::with_capacity(chapters.len());
        for ch in chapters {
            let orch = Arc::clone(&self);
            let book_c = book.clone();
            let gate = Arc::clone(&control_gate);
            let st_map = Arc::clone(&stages);
            let emit = Arc::clone(&emit_snapshot);
            let llm_s = Arc::clone(&llm_sem);
            let synth_s = synth_scheduler.clone();
            let fish_lim = fish_limiter.clone();
            let exp_sem = Arc::clone(&export_sem);

            handles.push(tokio::spawn(async move {
                let set_stage = |stage: &str, pd: usize, pt: usize, det: String| {
                    st_map.lock().insert(ch.id.clone(), (stage.to_string(), pd, pt, det));
                    emit();
                };

                if !gate.wait_if_paused(&ch.id).await {
                    set_stage("cancelled", 0, 1, "已中止".into());
                    return ChapterRunOutcome {
                        chapter_id: ch.id,
                        status: ChapterStatus::Paused,
                        export_path: String::new(),
                        message: "任务已中止".into(),
                        synthesis: None,
                    };
                }

                // ---------- 阶段 1：切分 & LLM 批注 ----------
                let mut segments = orch.repo.list_segments(&ch.id).unwrap_or_default();
                let needs_annot = force_reannotate
                    || segments.is_empty()
                    || matches!(ch.status, ChapterStatus::Raw | ChapterStatus::Failed);

                if needs_annot {
                    let Some(llm) = orch.llm_client.clone() else {
                        set_stage("failed", 0, 1, "未配置 LLM 客户端".into());
                        return ChapterRunOutcome {
                            chapter_id: ch.id,
                            status: ChapterStatus::Failed,
                            export_path: String::new(),
                            message: "未配置 LLM 客户端".into(),
                            synthesis: None,
                        };
                    };
                    set_stage("annotating", 0, 1, "切分与并发批注中...".into());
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
                    match annotator
                        .annotate_chapter(&ch, &pre_segs, &chars, llm, "", "", true, llm_s)
                        .await
                    {
                        Ok(res) => {
                            for nc in &res.new_characters {
                                let _ = orch.repo.upsert_character(nc, false);
                            }
                            for ul in &res.usage_logs {
                                let _ = orch.repo.add_usage_log(ul);
                            }
                            let _ = orch.repo.replace_chapter_segments(&ch.id, &res.segments);
                            let _ = orch.repo.update_chapter_status(
                                &ch.id,
                                ChapterStatus::Annotated,
                                Some(""),
                                Some(&res.summary),
                                None,
                            );
                            segments = res.segments;
                        }
                        Err(e) => {
                            let msg = e.to_string();
                            let _ = orch.repo.update_chapter_status(
                                &ch.id,
                                ChapterStatus::Failed,
                                Some(&msg),
                                None,
                                None,
                            );
                            set_stage("failed", 0, 1, msg.clone());
                            return ChapterRunOutcome {
                                chapter_id: ch.id,
                                status: ChapterStatus::Failed,
                                export_path: String::new(),
                                message: msg,
                                synthesis: None,
                            };
                        }
                    }
                }

                if workflow_mode == WorkflowMode::Review && !matches!(ch.status, ChapterStatus::Reviewed) {
                    set_stage("annotated", 1, 1, "已批注，等待人工审校".into());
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
                    set_stage("failed", 0, 1, "未配置 Fish Audio 客户端".into());
                    return ChapterRunOutcome {
                        chapter_id: ch.id,
                        status: ChapterStatus::Failed,
                        export_path: String::new(),
                        message: "未配置 Fish Audio 客户端".into(),
                        synthesis: None,
                    };
                };

                set_stage("synthesizing", 0, segments.len().max(1), "正在合成语音...".into());
                let _ = orch.repo.update_chapter_status(
                    &ch.id,
                    ChapterStatus::Synthesizing,
                    Some(""),
                    None,
                    None,
                );

                let st_for_cb = Arc::clone(&st_map);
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
                        Some(Arc::new(move |done, total| {
                            st_for_cb.lock().insert(
                                cid_for_cb.clone(),
                                (
                                    "synthesizing".into(),
                                    done,
                                    total.max(1),
                                    format!("语音片段 {done}/{total}"),
                                ),
                            );
                            emit_for_cb();
                        })),
                    )
                    .await;

                let synth_sum = match synth_res {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = orch.repo.update_chapter_status(
                            &ch.id,
                            ChapterStatus::Failed,
                            Some(&e),
                            None,
                            None,
                        );
                        set_stage("failed", 0, 1, e.clone());
                        return ChapterRunOutcome {
                            chapter_id: ch.id,
                            status: ChapterStatus::Failed,
                            export_path: String::new(),
                            message: e,
                            synthesis: None,
                        };
                    }
                };

                if !synth_sum.halted_kind.is_empty() || synth_sum.failed_clips > 0 {
                    let st = if matches!(synth_sum.halted_kind.as_str(), "auth" | "insufficient_balance" | "cancelled" | "paused") {
                        ChapterStatus::Paused
                    } else {
                        ChapterStatus::Failed
                    };
                    let msg = if !synth_sum.halted_reason.is_empty() {
                        synth_sum.halted_reason.clone()
                    } else {
                        format!("{} 个片段合成失败", synth_sum.failed_clips)
                    };
                    let _ = orch.repo.update_chapter_status(&ch.id, st, Some(&msg), None, None);
                    set_stage(if st == ChapterStatus::Paused { "paused" } else { "failed" }, synth_sum.done_clips, synth_sum.total_clips.max(1), msg.clone());
                    return ChapterRunOutcome {
                        chapter_id: ch.id,
                        status: st,
                        export_path: String::new(),
                        message: msg,
                        synthesis: Some(synth_sum),
                    };
                }

                // ---------- 阶段 3：纯 Rust 多核广播级母带混音与导出 ----------
                set_stage("waiting_export", 0, 1, "等待音频引擎...".into());
                let _permit = exp_sem.acquire().await.expect("export sem closed");
                set_stage("exporting", 0, 1, "纯 Rust 浮点母带混音导出中...".into());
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
                let segs_for_audio = segments.clone();
                let out_path_clone = out_path.clone();

                let audio_res = tokio::task::spawn_blocking(move || {
                    AudioEngine::assemble_chapter(
                        &segs_for_audio,
                        &clips_by_seg,
                        &out_path_clone,
                        &export_cfg,
                        Some(&mix_plan),
                        &meta,
                        Some((export_threads / 2).max(1)),
                    )
                })
                .await
                .map_err(|e| format!("音频导出任务异常：{e}"))
                .and_then(|r| r.map_err(|e| e.to_string()));

                drop(_permit);

                match audio_res {
                    Ok(ares) => {
                        let p_str = ares.output_path.to_string_lossy().to_string();
                        let _ = orch.repo.update_chapter_status(
                            &ch.id,
                            ChapterStatus::Done,
                            Some(""),
                            None,
                            Some(&p_str),
                        );
                        set_stage(
                            "done",
                            1,
                            1,
                            format!(
                                "完成 · {:.1}s · {:.1} LUFS",
                                ares.duration_sec, ares.integrated_lufs
                            ),
                        );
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
                        set_stage("failed", 0, 1, err.clone());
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
        emit_snapshot();
        Ok(outcomes)
    }
}
