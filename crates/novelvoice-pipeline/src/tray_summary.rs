//! 托盘简要进度面板的纯 Rust 脱敏聚合、提示格式化与跨屏定位计算模块。
//!
//! 隐私与极简硬约束：
//! 本模块产出的任何结构与字符串严禁包含小说书名（`book_title`）、项目 ID、
//! 章节名/章号（`title` / `chapter_index`）、队列自定义标签（`label`）、角色名或报错原文。

use crate::orchestrator::{ChapterStageProgress, PipelineProgressSnapshot};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// 队列之外的独立后台长耗时任务类别（匿名）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundJobKind {
    CharacterSheet,
    StoryboardVisual,
    VideoExport,
}

impl BackgroundJobKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CharacterSheet => "character_sheet",
            Self::StoryboardVisual => "storyboard_visual",
            Self::VideoExport => "video_export",
        }
    }

    pub fn stage_key(self) -> &'static str {
        match self {
            Self::CharacterSheet => "character_sheet",
            Self::StoryboardVisual => "visual",
            Self::VideoExport => "video_export",
        }
    }

    pub fn stage_label(self) -> &'static str {
        match self {
            Self::CharacterSheet => "定妆照生成",
            Self::StoryboardVisual => "分镜生图",
            Self::VideoExport => "视频导出",
        }
    }

    pub fn stage_unit(self) -> &'static str {
        match self {
            Self::CharacterSheet => "张",
            Self::StoryboardVisual => "镜",
            Self::VideoExport => "",
        }
    }
}

/// 队列之外的独立后台任务进度记录（构造上不含任何书名/章节/角色字段）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundJobRecord {
    pub job_id: String,
    pub kind: BackgroundJobKind,
    /// `"running"` | `"done"` | `"failed"` | `"cancelled"`
    pub state: String,
    pub done: usize,
    pub total: usize,
    pub percent: u32,
    pub inflight: usize,
    pub created_seq: u64,
    #[serde(default)]
    pub finished_seq: u64,
}

/// 供 `aggregate_tray_progress` 使用的队列输入包装（附带单调结束序号，用于空闲态准确排序）。
#[derive(Debug, Clone, Copy)]
pub struct TrayQueueInput<'a> {
    pub snapshot: &'a PipelineProgressSnapshot,
    pub finished_seq: u64,
}

/// 单个环节的脱敏进度明细。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayStageProgress {
    /// `"llm"` | `"tts"` | `"mastering"` | `"visual"` | `"character_sheet"` | `"video_export"`
    pub key: String,
    /// 中文阶段名
    pub label: String,
    /// `"idle"` | `"pending"` | `"running"` | `"paused"` | `"done"` | `"failed"` | `"cancelled"` | `"skipped"`
    pub status: String,
    /// 0..=100
    pub percent: u32,
    /// 已完成数量（块 / 句 / 镜 / 张）；纯百分比环节固定为 0
    pub done: usize,
    /// 总数量；为 0 时前端仅展示百分比（绝不展示章数）
    pub total: usize,
    /// 计数单位（`"块"` / `"句"` / `"镜"` / `"张"` / `""`）
    pub unit: String,
    /// 当前在途并发数
    pub inflight: usize,
    /// 并行上限（母带导出等有并行池配置时非 0）
    pub concurrency: usize,
    /// 该环节是否参与当前任务
    pub active: bool,
}

/// 单个匿名任务的脱敏进度明细（供 M1 多任务胶囊标签切换使用）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayTaskProgress {
    /// 匿名序号（1, 2, 3...），前端展示为 `任务 #1`
    pub task_no: usize,
    /// `"pipeline"` | `"character_sheet"` | `"storyboard_visual"` | `"video_export"`
    pub kind: String,
    /// `"running"` | `"pausing"` | `"paused"` | `"cancelling"` | `"done"` | `"failed"` | `"cancelled"`
    pub state: String,
    /// 0..=100
    pub overall_percent: u32,
    /// 在途并发总数
    pub inflight_total: usize,
    /// 角色抽取匿名状态：`"idle"` | `"pending"` | `"running"` | `"done"` | `"skipped"` | `"failed"`
    pub role_extract_status: String,
    /// 各部分详细进度
    pub stages: Vec<TrayStageProgress>,
}

/// 托盘面板顶层脱敏快照 DTO（后端直推前端 `tray-popover` 与跨平台菜单/Tooltip）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayProgressSummary {
    /// `"idle"` | `"running"` | `"paused"` | `"done"` | `"failed"` | `"cancelled"`
    pub global_state: String,
    /// 是否存在活跃任务（运行中 / 等待暂停 / 已暂停 / 等待中止）
    pub has_active_tasks: bool,
    /// 运行中任务数（含 running / pausing / cancelling）
    pub running_count: usize,
    /// 已暂停任务数
    pub paused_count: usize,
    /// 活跃任务总数
    pub active_task_count: usize,
    /// 全局总体进度 0..=100
    pub overall_percent: u32,
    /// 全局在途并发数
    pub inflight_total: usize,
    /// 当前无活跃任务时，是否展示最近一次已结束任务的汇总
    pub showing_recent_completed: bool,
    /// 跨任务全局汇总的各部分详细进度（M1「全部汇总」视图）
    pub aggregate_stages: Vec<TrayStageProgress>,
    /// 匿名活跃分任务列表（M1「任务 #1 / #2 ...」切换视图）
    pub tasks: Vec<TrayTaskProgress>,
}

const STAGE_ORDER: [&str; 6] = [
    "llm",
    "tts",
    "mastering",
    "visual",
    "character_sheet",
    "video_export",
];

fn pct_ratio(done: usize, total: usize) -> u32 {
    if total == 0 {
        return 0;
    }
    (((done.min(total) as f64) / (total as f64)) * 100.0)
        .round()
        .clamp(0.0, 100.0) as u32
}

fn sanitize_role_extract_status(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "running" => "running".to_string(),
        "done" => "done".to_string(),
        "skipped" => "skipped".to_string(),
        "failed" => "failed".to_string(),
        "pending" => "pending".to_string(),
        _ => "idle".to_string(),
    }
}

fn sanitize_task_state(is_running: bool, raw: &str) -> String {
    let norm = raw.trim().to_ascii_lowercase();
    if !is_running {
        return match norm.as_str() {
            "cancelled" | "cancelling" => "cancelled".to_string(),
            "failed" => "failed".to_string(),
            // 当 is_running == false 但上游快照因提前异常退出滞留活跃态字符串时，强制收敛为终态防僵尸任务
            _ => "done".to_string(),
        };
    }
    match norm.as_str() {
        "running" => "running".to_string(),
        "pausing" => "pausing".to_string(),
        "paused" => "paused".to_string(),
        "cancelling" => "cancelling".to_string(),
        "cancelled" => "cancelled".to_string(),
        "done" => "done".to_string(),
        "failed" => "failed".to_string(),
        _ => "running".to_string(),
    }
}

fn is_active_state(state: &str) -> bool {
    matches!(state, "running" | "pausing" | "paused" | "cancelling")
}

fn merge_stage_status<'a>(statuses: impl IntoIterator<Item = &'a str>) -> String {
    let mut best_rank = 0u8;
    let mut best = "idle";
    for s in statuses {
        let (rank, norm) = match s {
            "running" => (7, "running"),
            "paused" | "pausing" => (6, "paused"),
            "failed" => (5, "failed"),
            "pending" => (4, "pending"),
            "done" => (3, "done"),
            "cancelled" | "cancelling" => (2, "cancelled"),
            "skipped" => (1, "skipped"),
            _ => (0, "idle"),
        };
        if rank > best_rank {
            best_rank = rank;
            best = norm;
        }
    }
    best.to_string()
}

fn derive_stage_status_from_chapters(
    chapters: &[ChapterStageProgress],
    extract: impl Fn(&ChapterStageProgress) -> &str,
    queue_state: &str,
    inflight: usize,
    done_count: usize,
    total_count: usize,
) -> String {
    if inflight > 0 {
        return "running".to_string();
    }
    if !chapters.is_empty() {
        let mut has_running = false;
        let mut has_paused = false;
        let mut has_pending = false;
        let mut has_failed = false;
        let mut has_cancelled = false;
        let mut has_done = false;
        let mut all_skipped = true;
        for ch in chapters {
            let st = extract(ch);
            if st != "skipped" {
                all_skipped = false;
            }
            match st {
                "running" | "planning" | "generating" => has_running = true,
                "paused" | "pausing" => has_paused = true,
                "pending" | "" => has_pending = true,
                "failed" => has_failed = true,
                "cancelled" | "cancelling" => has_cancelled = true,
                "done" => has_done = true,
                _ => {}
            }
        }
        if has_running {
            return if queue_state == "paused" {
                "paused".to_string()
            } else {
                "running".to_string()
            };
        }
        if has_paused {
            return "paused".to_string();
        }
        if has_pending {
            if queue_state == "paused" {
                return "paused".to_string();
            }
            if queue_state == "cancelled" {
                return "cancelled".to_string();
            }
            return if has_done {
                if is_active_state(queue_state) {
                    "running".to_string()
                } else {
                    "pending".to_string()
                }
            } else {
                "pending".to_string()
            };
        }
        if has_failed {
            return "failed".to_string();
        }
        if has_cancelled && !has_done {
            return "cancelled".to_string();
        }
        if all_skipped {
            return "skipped".to_string();
        }
        if has_done {
            return "done".to_string();
        }
    }

    if total_count > 0 && done_count >= total_count {
        "done".to_string()
    } else if queue_state == "paused" {
        "paused".to_string()
    } else if queue_state == "cancelled" {
        "cancelled".to_string()
    } else if queue_state == "done" {
        "done".to_string()
    } else {
        "pending".to_string()
    }
}

fn build_pipeline_stages(snap: &PipelineProgressSnapshot, task_state: &str) -> Vec<TrayStageProgress> {
    let mut stages = Vec::with_capacity(4);
    let is_review_mode = snap.workflow_mode.eq_ignore_ascii_case("review");

    // ① LLM 批注
    let llm_status = derive_stage_status_from_chapters(
        &snap.chapters,
        |c| c.llm_status.as_str(),
        task_state,
        snap.llm_inflight,
        snap.annotate_done_chapters,
        snap.annotate_total_chapters,
    );
    let llm_percent = if snap.llm_chunks_total > 0 {
        pct_ratio(snap.llm_chunks_done, snap.llm_chunks_total)
    } else if matches!(llm_status.as_str(), "done" | "skipped") {
        100
    } else if snap.annotate_total_chapters > 0 {
        pct_ratio(snap.annotate_done_chapters, snap.annotate_total_chapters)
    } else {
        0
    };
    stages.push(TrayStageProgress {
        key: "llm".to_string(),
        label: "LLM 批注".to_string(),
        status: llm_status,
        percent: llm_percent,
        done: snap.llm_chunks_done,
        total: snap.llm_chunks_total,
        unit: "块".to_string(),
        inflight: snap.llm_inflight,
        concurrency: snap.llm_concurrency,
        active: true,
    });

    // ② Fish 语音合成（review 模式下若未进入合成则不展示空阶段）
    let tts_involved = !is_review_mode
        || snap.synth_clips_total > 0
        || snap.synth_done_chapters > 0
        || snap.fish_inflight > 0
        || snap
            .chapters
            .iter()
            .any(|c| !matches!(c.synth_status.as_str(), "" | "pending" | "skipped"));
    if tts_involved {
        let tts_status = derive_stage_status_from_chapters(
            &snap.chapters,
            |c| c.synth_status.as_str(),
            task_state,
            snap.fish_inflight,
            snap.synth_done_chapters,
            snap.synth_total_chapters,
        );
        let tts_percent = if snap.synth_clips_total > 0 {
            pct_ratio(snap.synth_clips_done, snap.synth_clips_total)
        } else if matches!(tts_status.as_str(), "done" | "skipped") {
            100
        } else if snap.synth_total_chapters > 0 {
            pct_ratio(snap.synth_done_chapters, snap.synth_total_chapters)
        } else {
            0
        };
        stages.push(TrayStageProgress {
            key: "tts".to_string(),
            label: "语音合成".to_string(),
            status: tts_status,
            percent: tts_percent,
            done: snap.synth_clips_done,
            total: snap.synth_clips_total,
            unit: "句".to_string(),
            inflight: snap.fish_inflight,
            concurrency: 0,
            active: true,
        });
    }

    // ③ 广播级母带导出（严格不展示章数与章名，仅展示聚合百分比与并行数）
    let mastering_involved = !is_review_mode
        || snap.export_done_chapters > 0
        || snap.export_inflight > 0
        || snap
            .chapters
            .iter()
            .any(|c| !matches!(c.export_status.as_str(), "" | "pending" | "skipped"));
    if mastering_involved {
        let active_exports = snap
            .chapters
            .iter()
            .filter(|c| c.export_status == "running")
            .count();
        let mastering_inflight = snap.export_inflight.max(active_exports);
        let mastering_status = derive_stage_status_from_chapters(
            &snap.chapters,
            |c| c.export_status.as_str(),
            task_state,
            mastering_inflight,
            snap.export_done_chapters,
            snap.export_total_chapters,
        );
        let mastering_percent = if !snap.chapters.is_empty() {
            let denom = snap.export_total_chapters.max(snap.chapters.len()).max(1);
            let sum: f64 = snap
                .chapters
                .iter()
                .map(|c| match c.export_status.as_str() {
                    "done" | "skipped" => 100.0,
                    "running" => (c.export_percent.min(100)) as f64,
                    _ => 0.0,
                })
                .sum();
            (sum / denom as f64).round().clamp(0.0, 100.0) as u32
        } else if matches!(mastering_status.as_str(), "done" | "skipped") {
            100
        } else {
            pct_ratio(snap.export_done_chapters, snap.export_total_chapters)
        };
        stages.push(TrayStageProgress {
            key: "mastering".to_string(),
            label: "母带导出".to_string(),
            status: mastering_status,
            percent: mastering_percent,
            done: 0,
            total: 0,
            unit: String::new(),
            inflight: mastering_inflight,
            concurrency: snap.export_concurrency,
            active: true,
        });
    }

    // ④ 视觉分镜生图（仅在任务涉及分镜时显示）
    let visual_done: usize = snap.chapters.iter().map(|c| c.visual_done).sum();
    let visual_total: usize = snap.chapters.iter().map(|c| c.visual_total).sum();
    let visual_involved = visual_total > 0
        || snap.image_inflight > 0
        || snap.chapters.iter().any(|c| {
            matches!(
                c.visual_status.as_str(),
                "planning" | "generating" | "running" | "done" | "failed"
            )
        });
    if visual_involved {
        let visual_status = derive_stage_status_from_chapters(
            &snap.chapters,
            |c| c.visual_status.as_str(),
            task_state,
            snap.image_inflight,
            visual_done,
            visual_total,
        );
        let visual_percent = if visual_total > 0 {
            pct_ratio(visual_done, visual_total)
        } else if visual_status == "done" {
            100
        } else if snap.chapters.iter().any(|c| c.visual_status == "planning") {
            10
        } else {
            0
        };
        stages.push(TrayStageProgress {
            key: "visual".to_string(),
            label: "分镜生图".to_string(),
            status: visual_status,
            percent: visual_percent,
            done: visual_done,
            total: visual_total,
            unit: "镜".to_string(),
            inflight: snap.image_inflight,
            concurrency: 0,
            active: true,
        });
    }

    stages
}

fn pipeline_to_task(snap: &PipelineProgressSnapshot, task_no: usize) -> TrayTaskProgress {
    let state = sanitize_task_state(snap.is_running, &snap.queue_state);
    let stages = build_pipeline_stages(snap, &state);
    let inflight_total = snap
        .inflight_requests
        .max(snap.llm_inflight + snap.fish_inflight + snap.export_inflight + snap.image_inflight);
    TrayTaskProgress {
        task_no,
        kind: "pipeline".to_string(),
        state,
        overall_percent: snap.overall_percent.min(100),
        inflight_total,
        role_extract_status: sanitize_role_extract_status(&snap.role_extract_status),
        stages,
    }
}

fn bg_job_to_task(job: &BackgroundJobRecord, task_no: usize) -> TrayTaskProgress {
    let state = sanitize_task_state(job.state == "running", &job.state);
    let is_countable = !job.kind.stage_unit().is_empty();
    let percent = if job.total > 0 && is_countable {
        pct_ratio(job.done, job.total)
    } else if state == "done" {
        100
    } else {
        job.percent.min(100)
    };
    let stage = TrayStageProgress {
        key: job.kind.stage_key().to_string(),
        label: job.kind.stage_label().to_string(),
        status: state.clone(),
        percent,
        done: if is_countable { job.done } else { 0 },
        total: if is_countable { job.total } else { 0 },
        unit: job.kind.stage_unit().to_string(),
        inflight: if state == "running" {
            job.inflight.max(1)
        } else {
            0
        },
        concurrency: 0,
        active: true,
    };
    TrayTaskProgress {
        task_no,
        kind: job.kind.as_str().to_string(),
        state,
        overall_percent: percent,
        inflight_total: stage.inflight,
        role_extract_status: "idle".to_string(),
        stages: vec![stage],
    }
}

fn merge_stages_across_tasks(tasks: &[TrayTaskProgress]) -> Vec<TrayStageProgress> {
    let mut grouped: HashMap<&str, Vec<&TrayStageProgress>> = HashMap::new();
    for task in tasks {
        for st in &task.stages {
            if st.active {
                grouped.entry(st.key.as_str()).or_default().push(st);
            }
        }
    }

    let mut out = Vec::new();
    for key in STAGE_ORDER {
        let Some(items) = grouped.get(key) else {
            continue;
        };
        if items.is_empty() {
            continue;
        }
        let first = items[0];
        let done: usize = items.iter().map(|s| s.done).sum();
        let total: usize = items.iter().map(|s| s.total).sum();
        let inflight: usize = items.iter().map(|s| s.inflight).sum();
        // LLM 并发池在所有队列间全局共享，聚合上限取 max 避免按队列数重复叠加
        let concurrency: usize = if key == "llm" {
            items.iter().map(|s| s.concurrency).max().unwrap_or(0)
        } else {
            items.iter().map(|s| s.concurrency).sum()
        };
        let status = merge_stage_status(items.iter().map(|s| s.status.as_str()));
        let percent = if total > 0 && !first.unit.is_empty() {
            pct_ratio(done, total)
        } else {
            let sum_pct: u32 = items.iter().map(|s| s.percent.min(100)).sum();
            (sum_pct as f64 / items.len() as f64)
                .round()
                .clamp(0.0, 100.0) as u32
        };

        out.push(TrayStageProgress {
            key: first.key.clone(),
            label: first.label.clone(),
            status,
            percent,
            done: if first.unit.is_empty() { 0 } else { done },
            total: if first.unit.is_empty() { 0 } else { total },
            unit: first.unit.clone(),
            inflight,
            concurrency,
            active: true,
        });
    }
    out
}

/// 将多队列快照与独立后台任务聚合成严格脱敏的托盘进度快照（M1 多任务模型）。
///
/// - `ordered_queues`：按创建时间正序排列的队列快照列表（附带单调 `finished_seq`）
/// - `bg_jobs`：独立后台任务（定妆照 / 分镜生图 / 视频导出）
pub fn aggregate_tray_progress(
    ordered_queues: &[TrayQueueInput<'_>],
    bg_jobs: &[&BackgroundJobRecord],
) -> TrayProgressSummary {
    let mut active_tasks: Vec<TrayTaskProgress> = Vec::new();
    let mut recent_finished_queue: Option<(u64, usize, &PipelineProgressSnapshot)> = None;

    for (idx, item) in ordered_queues.iter().enumerate() {
        let snap = item.snapshot;
        let state = sanitize_task_state(snap.is_running, &snap.queue_state);
        if is_active_state(&state) {
            let no = active_tasks.len() + 1;
            active_tasks.push(pipeline_to_task(snap, no));
        } else {
            let replace = match recent_finished_queue {
                None => true,
                Some((prev_seq, prev_idx, _)) => {
                    item.finished_seq > prev_seq
                        || (item.finished_seq == prev_seq && idx >= prev_idx)
                }
            };
            if replace {
                recent_finished_queue = Some((item.finished_seq, idx, snap));
            }
        }
    }

    let mut sorted_jobs: Vec<&BackgroundJobRecord> = bg_jobs.to_vec();
    sorted_jobs.sort_by_key(|j| j.created_seq);

    let mut recent_finished_job: Option<(u64, &BackgroundJobRecord)> = None;
    for job in sorted_jobs {
        let state = sanitize_task_state(job.state == "running", &job.state);
        if is_active_state(&state) {
            let no = active_tasks.len() + 1;
            active_tasks.push(bg_job_to_task(job, no));
        } else {
            let replace = match recent_finished_job {
                None => true,
                Some((prev_seq, prev_job)) => {
                    job.finished_seq > prev_seq
                        || (job.finished_seq == prev_seq && job.created_seq >= prev_job.created_seq)
                }
            };
            if replace {
                recent_finished_job = Some((job.finished_seq, job));
            }
        }
    }

    if !active_tasks.is_empty() {
        let running_count = active_tasks
            .iter()
            .filter(|t| matches!(t.state.as_str(), "running" | "pausing" | "cancelling"))
            .count();
        let paused_count = active_tasks
            .iter()
            .filter(|t| t.state == "paused")
            .count();
        let overall_percent = ((active_tasks
            .iter()
            .map(|t| t.overall_percent.min(100))
            .sum::<u32>() as f64)
            / (active_tasks.len() as f64))
            .round()
            .clamp(0.0, 100.0) as u32;
        let inflight_total: usize = active_tasks.iter().map(|t| t.inflight_total).sum();
        let global_state = if running_count > 0 {
            "running".to_string()
        } else if paused_count > 0 {
            "paused".to_string()
        } else {
            "idle".to_string()
        };
        let aggregate_stages = merge_stages_across_tasks(&active_tasks);

        return TrayProgressSummary {
            global_state,
            has_active_tasks: true,
            running_count,
            paused_count,
            active_task_count: active_tasks.len(),
            overall_percent,
            inflight_total,
            showing_recent_completed: false,
            aggregate_stages,
            tasks: active_tasks,
        };
    }

    // 空闲态：按单调完成序号（finished_seq）选取最近一次已结束的任务，避免旧队列遮蔽新完成的独立后台任务
    let recent_task = match (recent_finished_queue, recent_finished_job) {
        (Some((q_seq, _, q)), Some((j_seq, j))) => {
            if j_seq > q_seq {
                Some(bg_job_to_task(j, 1))
            } else {
                Some(pipeline_to_task(q, 1))
            }
        }
        (Some((_, _, q)), None) => Some(pipeline_to_task(q, 1)),
        (None, Some((_, j))) => Some(bg_job_to_task(j, 1)),
        (None, None) => None,
    };

    if let Some(rt) = recent_task {
        return TrayProgressSummary {
            global_state: rt.state.clone(),
            has_active_tasks: false,
            running_count: 0,
            paused_count: 0,
            active_task_count: 0,
            overall_percent: rt.overall_percent,
            inflight_total: 0,
            showing_recent_completed: true,
            aggregate_stages: rt.stages,
            tasks: Vec::new(),
        };
    }

    TrayProgressSummary {
        global_state: "idle".to_string(),
        has_active_tasks: false,
        running_count: 0,
        paused_count: 0,
        active_task_count: 0,
        overall_percent: 0,
        inflight_total: 0,
        showing_recent_completed: false,
        aggregate_stages: Vec::new(),
        tasks: Vec::new(),
    }
}

/// 生成严格脱敏的托盘原生 Tooltip（确保远低于 Windows 128 UTF-16 字符上限）。
pub fn format_tray_tooltip(summary: &TrayProgressSummary) -> String {
    if !summary.has_active_tasks {
        if summary.showing_recent_completed {
            return match summary.global_state.as_str() {
                "failed" => "NovelVoice Studio · 最近任务存在失败".to_string(),
                "cancelled" => "NovelVoice Studio · 最近任务已中止".to_string(),
                _ => "NovelVoice Studio · 最近任务已完成".to_string(),
            };
        }
        return "NovelVoice Studio · 空闲".to_string();
    }

    if summary.active_task_count == 1 {
        let state_label = if summary.paused_count > 0 && summary.running_count == 0 {
            "已暂停"
        } else {
            "后台运行中"
        };
        return format!(
            "NovelVoice Studio · {} {}%",
            state_label, summary.overall_percent
        );
    }

    if summary.paused_count > 0 && summary.running_count > 0 {
        format!(
            "NovelVoice Studio · {} 运行 / {} 暂停（总 {}%）",
            summary.running_count, summary.paused_count, summary.overall_percent
        )
    } else if summary.paused_count > 0 {
        format!(
            "NovelVoice Studio · {} 个任务已暂停（总 {}%）",
            summary.paused_count, summary.overall_percent
        )
    } else {
        format!(
            "NovelVoice Studio · {} 个任务运行中（总 {}%）",
            summary.running_count, summary.overall_percent
        )
    }
}

fn task_state_cn(state: &str) -> &'static str {
    match state {
        "running" => "运行中",
        "pausing" => "暂停中",
        "paused" => "已暂停",
        "cancelling" => "中止中",
        "cancelled" => "已中止",
        "failed" => "失败",
        "done" => "已完成",
        _ => "空闲",
    }
}

/// 生成 Ubuntu Linux (`libappindicator`) 原生托盘菜单顶部的脱敏只读进度行。
pub fn format_linux_tray_menu_lines(summary: &TrayProgressSummary) -> Vec<String> {
    let mut lines = Vec::new();
    if !summary.has_active_tasks {
        if summary.showing_recent_completed {
            lines.push(format!(
                "最近任务：{} ({}%)",
                task_state_cn(&summary.global_state),
                summary.overall_percent
            ));
        } else {
            lines.push("当前空闲 · 无进行中任务".to_string());
            return lines;
        }
    } else if summary.active_task_count == 1 {
        let state_cn = task_state_cn(&summary.global_state);
        if summary.inflight_total > 0 {
            lines.push(format!(
                "总进度 {}% · {} · 在途 {}",
                summary.overall_percent, state_cn, summary.inflight_total
            ));
        } else {
            lines.push(format!("总进度 {}% · {}", summary.overall_percent, state_cn));
        }
    } else {
        lines.push(format!(
            "总进度 {}% · {} 个任务（{} 运行 / {} 暂停）",
            summary.overall_percent,
            summary.active_task_count,
            summary.running_count,
            summary.paused_count
        ));
    }

    for st in &summary.aggregate_stages {
        let mut line = if st.total > 0 && !st.unit.is_empty() {
            format!(
                "{}：{}/{} {} ({}%)",
                st.label, st.done, st.total, st.unit, st.percent
            )
        } else {
            format!("{}：{}%", st.label, st.percent)
        };
        if st.key == "mastering" && st.inflight > 0 {
            if st.concurrency > 0 {
                line.push_str(&format!(" · 并行 {}/{}", st.inflight, st.concurrency));
            } else {
                line.push_str(&format!(" · 并行 {}", st.inflight));
            }
        } else if st.inflight > 0 {
            if st.concurrency > 0 {
                line.push_str(&format!(" · 在途 {}/{}", st.inflight, st.concurrency));
            } else {
                line.push_str(&format!(" · 在途 {}", st.inflight));
            }
        }
        lines.push(line);
    }

    if summary.tasks.len() > 1 {
        for task in summary.tasks.iter().take(4) {
            lines.push(format!(
                "  任务 #{}：{}%（{}）",
                task.task_no,
                task.overall_percent,
                task_state_cn(&task.state)
            ));
        }
        if summary.tasks.len() > 4 {
            lines.push(format!("  ... 其余 {} 个任务", summary.tasks.len() - 4));
        }
    }

    lines
}

/// 浮动面板跨屏防出屏定位输入（全部为物理像素）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopoverPositionInput {
    pub tray_x: i32,
    pub tray_y: i32,
    pub tray_w: i32,
    pub tray_h: i32,
    pub cursor_x: i32,
    pub cursor_y: i32,
    pub work_x: i32,
    pub work_y: i32,
    pub work_w: i32,
    pub work_h: i32,
    pub monitor_x: i32,
    pub monitor_y: i32,
    pub monitor_w: i32,
    pub monitor_h: i32,
    pub popover_w: i32,
    pub popover_h: i32,
    pub margin: i32,
}

/// 根据托盘图标矩形、任务栏所在边与显示器工作区计算面板左上角物理坐标，保证 100% 不出屏。
pub fn compute_popover_position(input: PopoverPositionInput) -> (i32, i32) {
    let has_rect = input.tray_w > 0 && input.tray_h > 0;
    let anchor_x = if has_rect {
        input.tray_x + input.tray_w / 2
    } else {
        input.cursor_x
    };
    let anchor_y = if has_rect {
        input.tray_y + input.tray_h / 2
    } else {
        input.cursor_y
    };

    let work_right = input.work_x + input.work_w;
    let work_bottom = input.work_y + input.work_h;
    let mon_right = input.monitor_x + input.monitor_w;
    let mon_bottom = input.monitor_y + input.monitor_h;

    let bottom_gap = mon_bottom - work_bottom;
    let top_gap = input.work_y - input.monitor_y;
    let left_gap = input.work_x - input.monitor_x;
    let right_gap = mon_right - work_right;

    let (raw_x, raw_y) = if bottom_gap >= top_gap && bottom_gap >= left_gap && bottom_gap >= right_gap
        && bottom_gap > 0
    {
        // 任务栏在底部（Windows 最常见）
        let x = anchor_x - input.popover_w / 2;
        let top_ref = if has_rect {
            input.tray_y.min(work_bottom)
        } else {
            work_bottom
        };
        let y = top_ref - input.popover_h - input.margin;
        (x, y)
    } else if top_gap >= left_gap && top_gap >= right_gap && top_gap > 0 {
        // 任务栏在顶部
        let x = anchor_x - input.popover_w / 2;
        let bottom_ref = if has_rect {
            (input.tray_y + input.tray_h).max(input.work_y)
        } else {
            input.work_y
        };
        let y = bottom_ref + input.margin;
        (x, y)
    } else if right_gap >= left_gap && right_gap > 0 {
        // 任务栏在右侧
        let left_ref = if has_rect {
            input.tray_x.min(work_right)
        } else {
            work_right
        };
        let x = left_ref - input.popover_w - input.margin;
        let y = anchor_y - input.popover_h / 2;
        (x, y)
    } else if left_gap > 0 {
        // 任务栏在左侧
        let right_ref = if has_rect {
            (input.tray_x + input.tray_w).max(input.work_x)
        } else {
            input.work_x
        };
        let x = right_ref + input.margin;
        let y = anchor_y - input.popover_h / 2;
        (x, y)
    } else {
        // 自动隐藏任务栏或无工作区差值：按锚点上下半屏判断
        let x = anchor_x - input.popover_w / 2;
        let y = if anchor_y >= input.work_y + input.work_h / 2 {
            anchor_y - input.popover_h - input.margin
        } else {
            anchor_y + input.margin
        };
        (x, y)
    };

    let min_x = input.work_x + input.margin;
    let max_x = (work_right - input.popover_w - input.margin).max(min_x);
    let min_y = input.work_y + input.margin;
    let max_y = (work_bottom - input.popover_h - input.margin).max(min_y);

    (raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_sensitive_queue(
        queue_id: &str,
        book_title: &str,
        label: &str,
        chapter_title: &str,
        state: &str,
        overall_percent: u32,
    ) -> PipelineProgressSnapshot {
        PipelineProgressSnapshot {
            queue_id: queue_id.to_string(),
            book_id: "book_secret_001".to_string(),
            book_title: book_title.to_string(),
            label: label.to_string(),
            created_at: "2026-12-31T10:00:00Z".to_string(),
            is_running: is_active_state(state),
            total_chapters: 4,
            workflow_mode: "auto".to_string(),
            role_extract_status: "done".to_string(),
            role_extract_detail: "抽取角色：林默、苏清雪".to_string(),
            annotate_done_chapters: 3,
            annotate_total_chapters: 4,
            synth_done_chapters: 2,
            synth_total_chapters: 4,
            export_done_chapters: 1,
            export_total_chapters: 4,
            done_chapters: 1,
            failed_chapters: 0,
            cancelled_chapters: 0,
            review_waiting_chapters: 0,
            llm_chunks_done: 12,
            llm_chunks_total: 20,
            llm_inflight: 2,
            synth_clips_done: 40,
            synth_clips_total: 100,
            fish_inflight: 3,
            export_inflight: 1,
            export_concurrency: 2,
            image_inflight: 1,
            overall_percent,
            summary_text: format!("《{book_title}》敏感汇总"),
            queue_state: state.to_string(),
            inflight_requests: 7,
            chapters: vec![
                ChapterStageProgress {
                    chapter_id: "ch_001".to_string(),
                    chapter_index: 1,
                    title: chapter_title.to_string(),
                    llm_status: "done".to_string(),
                    synth_status: "done".to_string(),
                    export_status: "done".to_string(),
                    export_percent: 100,
                    visual_done: 4,
                    visual_total: 4,
                    visual_status: "done".to_string(),
                    ..Default::default()
                },
                ChapterStageProgress {
                    chapter_id: "ch_002".to_string(),
                    chapter_index: 2,
                    title: "第二章 绝密剧情标题".to_string(),
                    llm_status: "running".to_string(),
                    synth_status: "running".to_string(),
                    export_status: "running".to_string(),
                    export_percent: 60,
                    visual_done: 2,
                    visual_total: 8,
                    visual_status: "generating".to_string(),
                    ..Default::default()
                },
                ChapterStageProgress {
                    chapter_id: "ch_003".to_string(),
                    chapter_index: 3,
                    title: "第三章 机密章节".to_string(),
                    llm_status: "pending".to_string(),
                    synth_status: "pending".to_string(),
                    export_status: "pending".to_string(),
                    export_percent: 0,
                    visual_done: 0,
                    visual_total: 0,
                    visual_status: "pending".to_string(),
                    ..Default::default()
                },
                ChapterStageProgress {
                    chapter_id: "ch_004".to_string(),
                    chapter_index: 4,
                    title: "第四章 隐藏尾声".to_string(),
                    llm_status: "pending".to_string(),
                    synth_status: "pending".to_string(),
                    export_status: "pending".to_string(),
                    export_percent: 0,
                    visual_done: 0,
                    visual_total: 0,
                    visual_status: "pending".to_string(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn desensitization_strictly_strips_book_chapter_and_character_info() {
        let q = sample_sensitive_queue(
            "q_1",
            "凡人修仙秘录",
            "第1-4章紧急批次",
            "第一章 秘境奇遇",
            "running",
            52,
        );
        let summary = aggregate_tray_progress(
            &[TrayQueueInput {
                snapshot: &q,
                finished_seq: 0,
            }],
            &[],
        );
        let json = serde_json::to_string(&summary).expect("serialize tray summary");
        let tooltip = format_tray_tooltip(&summary);
        let linux_lines = format_linux_tray_menu_lines(&summary).join("\n");

        for forbidden in [
            "凡人修仙秘录",
            "book_secret_001",
            "第1-4章紧急批次",
            "第一章",
            "秘境奇遇",
            "绝密剧情标题",
            "机密章节",
            "林默",
            "苏清雪",
            "ch_001",
            "章",
        ] {
            assert!(
                !json.contains(forbidden),
                "JSON payload leaked forbidden text '{forbidden}': {json}"
            );
            assert!(
                !tooltip.contains(forbidden),
                "Tooltip leaked forbidden text '{forbidden}': {tooltip}"
            );
            assert!(
                !linux_lines.contains(forbidden),
                "Linux menu leaked forbidden text '{forbidden}': {linux_lines}"
            );
        }

        // 母带导出必须为纯百分比（100 + 60 + 0 + 0 = 160 / 4 = 40%），不暴露章数
        let mastering = summary
            .aggregate_stages
            .iter()
            .find(|s| s.key == "mastering")
            .expect("mastering stage present");
        assert_eq!(mastering.percent, 40);
        assert_eq!(mastering.done, 0);
        assert_eq!(mastering.total, 0);
        assert_eq!(mastering.unit, "");
        assert_eq!(mastering.inflight, 1);
        assert_eq!(mastering.concurrency, 2);

        // 分镜生图按镜数聚合（6 / 12 = 50%）
        let visual = summary
            .aggregate_stages
            .iter()
            .find(|s| s.key == "visual")
            .expect("visual stage present");
        assert_eq!(visual.done, 6);
        assert_eq!(visual.total, 12);
        assert_eq!(visual.percent, 50);
        assert_eq!(visual.unit, "镜");
    }

    #[test]
    fn m1_multi_task_aggregates_queues_and_background_jobs_anonymously() {
        let q1 = sample_sensitive_queue("q_1", "小说甲", "批次A", "第1章", "running", 80);
        let mut q2 = sample_sensitive_queue("q_2", "小说乙", "批次B", "第9章", "paused", 30);
        q2.llm_chunks_done = 4;
        q2.llm_chunks_total = 10;
        q2.llm_inflight = 0;
        q2.synth_clips_done = 10;
        q2.synth_clips_total = 50;
        q2.fish_inflight = 0;
        q2.export_inflight = 0;
        q2.image_inflight = 0;
        q2.inflight_requests = 0;
        q2.chapters.iter_mut().for_each(|c| {
            c.visual_done = 0;
            c.visual_total = 0;
            c.visual_status = "pending".to_string();
        });

        let sheet_job = BackgroundJobRecord {
            job_id: "bg_sheet_1".to_string(),
            kind: BackgroundJobKind::CharacterSheet,
            state: "running".to_string(),
            done: 3,
            total: 6,
            percent: 50,
            inflight: 1,
            created_seq: 10,
            finished_seq: 0,
        };
        let visual_job = BackgroundJobRecord {
            job_id: "bg_vis_1".to_string(),
            kind: BackgroundJobKind::StoryboardVisual,
            state: "running".to_string(),
            done: 2,
            total: 8,
            percent: 25,
            inflight: 1,
            created_seq: 11,
            finished_seq: 0,
        };
        let video_job = BackgroundJobRecord {
            job_id: "bg_vid_1".to_string(),
            kind: BackgroundJobKind::VideoExport,
            state: "running".to_string(),
            done: 0,
            total: 0,
            percent: 65,
            inflight: 1,
            created_seq: 12,
            finished_seq: 0,
        };

        let summary = aggregate_tray_progress(
            &[
                TrayQueueInput {
                    snapshot: &q1,
                    finished_seq: 0,
                },
                TrayQueueInput {
                    snapshot: &q2,
                    finished_seq: 0,
                },
            ],
            &[&video_job, &sheet_job, &visual_job],
        );

        assert!(summary.has_active_tasks);
        assert_eq!(summary.global_state, "running");
        assert_eq!(summary.active_task_count, 5);
        assert_eq!(summary.running_count, 4);
        assert_eq!(summary.paused_count, 1);
        // (80 + 30 + 50 + 25 + 65) / 5 = 50
        assert_eq!(summary.overall_percent, 50);

        // 匿名序号按队列先、独立任务按 created_seq 顺序递增
        assert_eq!(summary.tasks.len(), 5);
        assert_eq!(summary.tasks[0].task_no, 1);
        assert_eq!(summary.tasks[0].kind, "pipeline");
        assert_eq!(summary.tasks[1].task_no, 2);
        assert_eq!(summary.tasks[1].state, "paused");
        assert_eq!(summary.tasks[2].task_no, 3);
        assert_eq!(summary.tasks[2].kind, "character_sheet");
        assert_eq!(summary.tasks[3].task_no, 4);
        assert_eq!(summary.tasks[3].kind, "storyboard_visual");
        assert_eq!(summary.tasks[4].task_no, 5);
        assert_eq!(summary.tasks[4].kind, "video_export");

        // 跨队列 LLM 块累加：12+4 / 20+10 = 16/30 (53%)
        let llm = summary
            .aggregate_stages
            .iter()
            .find(|s| s.key == "llm")
            .unwrap();
        assert_eq!((llm.done, llm.total, llm.percent), (16, 30, 53));

        // 流水线分镜 (6/12) + 独立分镜任务 (2/8) 合并为 8/20 (40%)
        let visual = summary
            .aggregate_stages
            .iter()
            .find(|s| s.key == "visual")
            .unwrap();
        assert_eq!((visual.done, visual.total, visual.percent), (8, 20, 40));

        // 定妆照与视频导出出现在全局汇总中
        assert!(summary.aggregate_stages.iter().any(|s| s.key == "character_sheet"));
        assert!(summary.aggregate_stages.iter().any(|s| s.key == "video_export"));

        // Tooltip 必须远低于 Windows 128 UTF-16 上限
        let tip = format_tray_tooltip(&summary);
        assert!(tip.encode_utf16().count() < 128, "tooltip too long: {tip}");
        assert!(tip.contains("4 运行 / 1 暂停"));

        // Linux 菜单含匿名分任务行与省略提示（超过 4 个任务）
        let menu_lines = format_linux_tray_menu_lines(&summary);
        assert!(menu_lines.iter().any(|l| l.contains("任务 #1：80%")));
        assert!(menu_lines.iter().any(|l| l.contains("其余 1 个任务")));
    }

    #[test]
    fn idle_and_recent_completed_states_behave_cleanly() {
        let empty = aggregate_tray_progress(&[], &[]);
        assert_eq!(empty.global_state, "idle");
        assert!(!empty.has_active_tasks);
        assert!(!empty.showing_recent_completed);
        assert!(empty.aggregate_stages.is_empty());
        assert_eq!(format_tray_tooltip(&empty), "NovelVoice Studio · 空闲");
        assert_eq!(
            format_linux_tray_menu_lines(&empty),
            vec!["当前空闲 · 无进行中任务".to_string()]
        );

        let mut finished = sample_sensitive_queue("q_done", "绝密书名", "标签", "章名", "done", 100);
        finished.is_running = false;
        finished.llm_inflight = 0;
        finished.fish_inflight = 0;
        finished.export_inflight = 0;
        finished.image_inflight = 0;
        finished.inflight_requests = 0;
        finished.llm_chunks_done = 20;
        finished.synth_clips_done = 100;
        finished.export_done_chapters = 4;
        for ch in &mut finished.chapters {
            ch.llm_status = "done".to_string();
            ch.synth_status = "done".to_string();
            ch.export_status = "done".to_string();
            ch.export_percent = 100;
            ch.visual_done = ch.visual_total;
            if ch.visual_total > 0 {
                ch.visual_status = "done".to_string();
            }
        }

        let recent = aggregate_tray_progress(
            &[TrayQueueInput {
                snapshot: &finished,
                finished_seq: 5,
            }],
            &[],
        );
        assert!(!recent.has_active_tasks);
        assert!(recent.showing_recent_completed);
        assert_eq!(recent.global_state, "done");
        assert_eq!(recent.overall_percent, 100);
        assert!(recent.tasks.is_empty());
        assert!(!recent.aggregate_stages.is_empty());
        assert_eq!(
            format_tray_tooltip(&recent),
            "NovelVoice Studio · 最近任务已完成"
        );

        // 更晚结束的独立后台任务（且全部失败）应覆盖较早完成的队列，且失败任务不得伪造 100% 进度
        let newer_failed_sheet = BackgroundJobRecord {
            job_id: "bg_sheet_fail".to_string(),
            kind: BackgroundJobKind::CharacterSheet,
            state: "failed".to_string(),
            done: 0,
            total: 6,
            percent: 0,
            inflight: 0,
            created_seq: 20,
            finished_seq: 8,
        };
        let recent_after_bg = aggregate_tray_progress(
            &[TrayQueueInput {
                snapshot: &finished,
                finished_seq: 5,
            }],
            &[&newer_failed_sheet],
        );
        assert!(!recent_after_bg.has_active_tasks);
        assert!(recent_after_bg.showing_recent_completed);
        assert_eq!(recent_after_bg.global_state, "failed");
        assert_eq!(recent_after_bg.overall_percent, 0);
        assert_eq!(recent_after_bg.aggregate_stages.len(), 1);
        assert_eq!(recent_after_bg.aggregate_stages[0].key, "character_sheet");
        assert_eq!(recent_after_bg.aggregate_stages[0].done, 0);
        assert_eq!(recent_after_bg.aggregate_stages[0].percent, 0);
    }

    #[test]
    fn non_running_snapshot_with_stale_running_state_never_becomes_zombie() {
        let mut crashed_queue = sample_sensitive_queue(
            "q_crash",
            "异常书名",
            "异常批次",
            "第1章",
            "running",
            0,
        );
        // 模拟 orchestrator 提前报错退出：is_running=false 但 queue_state 仍滞留 "running"
        crashed_queue.is_running = false;
        crashed_queue.queue_state = "running".to_string();

        let summary = aggregate_tray_progress(
            &[TrayQueueInput {
                snapshot: &crashed_queue,
                finished_seq: 12,
            }],
            &[],
        );
        assert!(!summary.has_active_tasks, "stopped queue must never stay active");
        assert_eq!(summary.active_task_count, 0);
        assert!(summary.tasks.is_empty());
        assert!(summary.showing_recent_completed);
    }

    #[test]
    fn popover_position_clamps_for_bottom_top_left_right_and_negative_monitor() {
        // 1. 标准 Windows 1080p 底部任务栏（工作区高 1040），右下角托盘图标
        let (x, y) = compute_popover_position(PopoverPositionInput {
            tray_x: 1840,
            tray_y: 1044,
            tray_w: 24,
            tray_h: 32,
            cursor_x: 1852,
            cursor_y: 1060,
            work_x: 0,
            work_y: 0,
            work_w: 1920,
            work_h: 1040,
            monitor_x: 0,
            monitor_y: 0,
            monitor_w: 1920,
            monitor_h: 1080,
            popover_w: 320,
            popover_h: 280,
            margin: 8,
        });
        assert_eq!(x, 1920 - 320 - 8); // 右边界防出屏钳制
        assert_eq!(y, 1040 - 280 - 8); // 贴合底部任务栏上方

        // 2. 顶部任务栏（工作区从 y=40 开始）
        let (tx, ty) = compute_popover_position(PopoverPositionInput {
            tray_x: 1600,
            tray_y: 4,
            tray_w: 24,
            tray_h: 32,
            cursor_x: 1612,
            cursor_y: 20,
            work_x: 0,
            work_y: 40,
            work_w: 1920,
            work_h: 1040,
            monitor_x: 0,
            monitor_y: 0,
            monitor_w: 1920,
            monitor_h: 1080,
            popover_w: 320,
            popover_h: 280,
            margin: 8,
        });
        assert_eq!(tx, 1612 - 160);
        assert_eq!(ty, 48);

        // 3. 左侧副屏（负坐标 x = -1920..0）+ 右侧任务栏 + 零尺寸 tray_rect 退化到鼠标坐标
        let (nx, ny) = compute_popover_position(PopoverPositionInput {
            tray_x: 0,
            tray_y: 0,
            tray_w: 0,
            tray_h: 0,
            cursor_x: -20,
            cursor_y: 900,
            work_x: -1920,
            work_y: 0,
            work_w: 1860,
            work_h: 1080,
            monitor_x: -1920,
            monitor_y: 0,
            monitor_w: 1920,
            monitor_h: 1080,
            popover_w: 320,
            popover_h: 280,
            margin: 8,
        });
        assert!(nx >= -1920 + 8 && nx + 320 <= -60 - 8);
        assert!(ny >= 8 && ny + 280 <= 1080 - 8);
    }

    #[test]
    fn llm_concurrency_surfaces_and_aggregates_as_shared_pool_max() {
        let mut q1 = sample_sensitive_queue("q_1", "书A", "批A", "第1章", "running", 40);
        q1.llm_inflight = 2;
        q1.llm_concurrency = 4;

        let mut q2 = sample_sensitive_queue("q_2", "书B", "批B", "第2章", "running", 20);
        q2.llm_inflight = 2;
        q2.llm_concurrency = 4;

        let summary = aggregate_tray_progress(
            &[
                TrayQueueInput {
                    snapshot: &q1,
                    finished_seq: 0,
                },
                TrayQueueInput {
                    snapshot: &q2,
                    finished_seq: 0,
                },
            ],
            &[],
        );

        let llm_stage = summary
            .aggregate_stages
            .iter()
            .find(|s| s.key == "llm")
            .expect("llm aggregate stage present");
        assert_eq!(llm_stage.inflight, 4);
        assert_eq!(llm_stage.concurrency, 4, "共享全局 LLM 并发池上限不应按队列数翻倍");

        let menu_lines = format_linux_tray_menu_lines(&summary).join("\n");
        assert!(
            menu_lines.contains("在途 4/4"),
            "Linux 托盘菜单应展示 LLM 在途 4/4，实际：{menu_lines}"
        );
    }
}
