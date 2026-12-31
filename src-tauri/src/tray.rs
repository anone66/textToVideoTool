//! 系统托盘进度简要面板生命周期、跨屏定位、Hover/右键防抖与跨平台降级实现。
//!
//! - Windows：无原生阻塞菜单，在 `.setup()` 中安全预建隐藏 `tray-popover` 窗口（规避 WebView2 同步回调死锁 wry#583），
//!   悬浮（仅主窗口隐藏到托盘时）与右键统一唤起该轻量面板；再次右键或按 `Escape` 或失焦可关闭。
//! - Ubuntu Linux（`libappindicator`）：底层不支持悬浮与右键坐标事件，自动降级为动态刷新原生托盘菜单顶部只读脱敏进度行
//!   （状态变化立即刷新，高频进度 700ms 节流并带尾部补刷）。

use crate::AppState;
#[cfg(target_os = "linux")]
use novelvoice_pipeline::format_linux_tray_menu_lines;
use novelvoice_pipeline::{
    BackgroundJobKind, BackgroundJobRecord, PopoverPositionInput, TrayProgressSummary,
    TrayQueueInput, aggregate_tray_progress, compute_popover_position, format_tray_tooltip,
};
use parking_lot::Mutex;
use serde::Serialize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
#[cfg(target_os = "linux")]
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, Rect, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

pub const MAIN_TRAY_ID: &str = "main_tray";
pub const TRAY_POPOVER_LABEL: &str = "tray-popover";

pub const POPOVER_LOGICAL_WIDTH: f64 = 324.0;
pub const POPOVER_DEFAULT_LOGICAL_HEIGHT: f64 = 240.0;
pub const POPOVER_MIN_LOGICAL_HEIGHT: f64 = 148.0;
pub const POPOVER_MAX_LOGICAL_HEIGHT: f64 = 460.0;

const HOVER_HIDE_DELAY_ICON_MS: u64 = 320;
const HOVER_HIDE_DELAY_POPOVER_MS: u64 = 220;
const PINNED_BLUR_GRACE_MS: u64 = 140;
const RIGHT_CLICK_BLUR_TOGGLE_MS: u64 = 250;
const MAX_FINISHED_BG_JOBS: usize = 10;

pub static FORCE_EXIT: AtomicBool = AtomicBool::new(false);
pub static TRAY_READY: AtomicBool = AtomicBool::new(false);

static BG_JOB_SEQ: AtomicU64 = AtomicU64::new(1);
static FINISHED_SEQ: AtomicU64 = AtomicU64::new(1);
static POPOVER_CREATING: AtomicBool = AtomicBool::new(false);
static LAST_TRAY_TOOLTIP: std::sync::OnceLock<Mutex<String>> = std::sync::OnceLock::new();

#[cfg(target_os = "linux")]
struct LinuxMenuCache {
    lines: Vec<String>,
    global_state: String,
    running_count: usize,
    paused_count: usize,
    last_updated: Instant,
    trailing_scheduled: bool,
}

#[cfg(target_os = "linux")]
static LAST_LINUX_MENU_CACHE: std::sync::OnceLock<Mutex<LinuxMenuCache>> =
    std::sync::OnceLock::new();

pub fn next_finished_seq() -> u64 {
    FINISHED_SEQ.fetch_add(1, Ordering::SeqCst)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrayPopoverMode {
    #[default]
    Hidden,
    Hover,
    Pinned,
}

#[derive(Debug, Clone, Copy)]
pub struct TrayAnchor {
    pub tray_x: i32,
    pub tray_y: i32,
    pub tray_w: i32,
    pub tray_h: i32,
    pub cursor_x: i32,
    pub cursor_y: i32,
}

pub struct TrayPopoverController {
    pub mode: TrayPopoverMode,
    pub pointer_on_icon: bool,
    pub pointer_in_popover: bool,
    pub hide_gen: u64,
    pub last_anchor: Option<TrayAnchor>,
    pub logical_height: f64,
    pub opened_at: Option<Instant>,
    pub last_blur_hidden_at: Option<Instant>,
}

impl Default for TrayPopoverController {
    fn default() -> Self {
        Self {
            mode: TrayPopoverMode::Hidden,
            pointer_on_icon: false,
            pointer_in_popover: false,
            hide_gen: 0,
            last_anchor: None,
            logical_height: POPOVER_DEFAULT_LOGICAL_HEIGHT,
            opened_at: None,
            last_blur_hidden_at: None,
        }
    }
}

/// 发送给 `tray-popover` 窗口的完整脱敏状态。
#[derive(Debug, Clone, Serialize)]
pub struct TrayPopoverState {
    pub summary: TrayProgressSummary,
    pub theme: String,
    pub main_visible: bool,
    pub pinned: bool,
}

/// 独立后台任务 RAII 守卫：即使命令中途报错返回或 panic，也保证将任务收敛为终态，不留僵尸运行项。
pub struct BackgroundJobGuard {
    app: AppHandle,
    state: Arc<AppState>,
    job_id: String,
    finished: bool,
}

impl BackgroundJobGuard {
    pub fn start(
        app: AppHandle,
        state: Arc<AppState>,
        kind: BackgroundJobKind,
        total: usize,
    ) -> Self {
        let seq = BG_JOB_SEQ.fetch_add(1, Ordering::SeqCst);
        let job_id = format!("bg_{}_{}", kind.as_str(), seq);
        let rec = BackgroundJobRecord {
            job_id: job_id.clone(),
            kind,
            state: "running".to_string(),
            done: 0,
            total,
            percent: 0,
            inflight: 1,
            created_seq: seq,
            finished_seq: 0,
        };
        {
            let mut jobs = state.bg_jobs.lock();
            jobs.insert(job_id.clone(), rec);
            prune_finished_bg_jobs(&mut jobs);
        }
        sync_tray_state(&app, &state);
        Self {
            app,
            state,
            job_id,
            finished: false,
        }
    }

    pub fn job_id(&self) -> &str {
        &self.job_id
    }

    pub fn update_progress(&self, done: usize, total: usize, percent: u32) {
        update_bg_job_progress(&self.app, &self.state, &self.job_id, done, total, percent);
    }

    pub fn finish(mut self, final_state: &str, done: usize, total: usize, percent: u32) {
        self.finished = true;
        finish_bg_job(
            &self.app,
            &self.state,
            &self.job_id,
            final_state,
            Some((done, total, percent)),
        );
    }
}

impl Drop for BackgroundJobGuard {
    fn drop(&mut self) {
        if !self.finished {
            finish_bg_job(&self.app, &self.state, &self.job_id, "failed", None);
        }
    }
}

pub fn update_bg_job_progress(
    app: &AppHandle,
    state: &AppState,
    job_id: &str,
    done: usize,
    total: usize,
    percent: u32,
) {
    let changed = {
        let mut jobs = state.bg_jobs.lock();
        if let Some(rec) = jobs.get_mut(job_id) {
            let next_pct = percent.min(100);
            if rec.done != done || rec.total != total || rec.percent != next_pct {
                rec.done = done;
                rec.total = total;
                rec.percent = next_pct;
                true
            } else {
                false
            }
        } else {
            false
        }
    };
    if changed {
        sync_tray_state(app, state);
    }
}

pub fn finish_bg_job(
    app: &AppHandle,
    state: &AppState,
    job_id: &str,
    final_state: &str,
    explicit_progress: Option<(usize, usize, u32)>,
) {
    let norm_state = match final_state {
        "done" => "done",
        "cancelled" => "cancelled",
        _ => "failed",
    };
    {
        let mut jobs = state.bg_jobs.lock();
        if let Some(rec) = jobs.get_mut(job_id) {
            rec.state = norm_state.to_string();
            rec.inflight = 0;
            rec.finished_seq = next_finished_seq();
            if let Some((done, total, percent)) = explicit_progress {
                if total > 0 {
                    rec.total = total;
                }
                rec.done = done;
                rec.percent = percent.min(100);
            } else if norm_state == "done" {
                if rec.total > 0 {
                    rec.done = rec.total;
                }
                rec.percent = 100;
            }
        }
        prune_finished_bg_jobs(&mut jobs);
    }
    sync_tray_state(app, state);
}

pub fn upsert_video_export_job(
    app: &AppHandle,
    state: &AppState,
    session_id: &str,
    percent: u32,
    raw_state: &str,
) {
    let norm_state = match raw_state {
        "running" => "running",
        "done" => "done",
        "cancelled" => "cancelled",
        "failed" => "failed",
        _ => "running",
    };
    let job_id = format!("bg_vid_{session_id}");
    {
        let mut jobs = state.bg_jobs.lock();
        if let Some(rec) = jobs.get_mut(&job_id) {
            // 终态单调保护：已进入 done/failed/cancelled 的视频导出任务不可被迟到的 running 事件复活
            if rec.state != "running" && norm_state == "running" {
                return;
            }
            rec.state = norm_state.to_string();
            rec.percent = match norm_state {
                "done" => 100,
                "failed" | "cancelled" => {
                    if percent > 0 {
                        percent.min(100)
                    } else {
                        rec.percent
                    }
                }
                _ => percent.min(100),
            };
            rec.inflight = usize::from(norm_state == "running");
            if norm_state != "running" {
                rec.finished_seq = next_finished_seq();
            }
        } else {
            let seq = BG_JOB_SEQ.fetch_add(1, Ordering::SeqCst);
            let finished_seq = if norm_state == "running" {
                0
            } else {
                next_finished_seq()
            };
            jobs.insert(
                job_id.clone(),
                BackgroundJobRecord {
                    job_id,
                    kind: BackgroundJobKind::VideoExport,
                    state: norm_state.to_string(),
                    done: 0,
                    total: 0,
                    percent: if norm_state == "done" {
                        100
                    } else {
                        percent.min(100)
                    },
                    inflight: usize::from(norm_state == "running"),
                    created_seq: seq,
                    finished_seq,
                },
            );
        }
        prune_finished_bg_jobs(&mut jobs);
    }
    sync_tray_state(app, state);
}

fn prune_finished_bg_jobs(jobs: &mut std::collections::BTreeMap<String, BackgroundJobRecord>) {
    let mut finished_keys: Vec<(u64, String)> = jobs
        .iter()
        .filter(|(_, rec)| rec.state != "running")
        .map(|(k, rec)| (rec.finished_seq.max(rec.created_seq), k.clone()))
        .collect();
    if finished_keys.len() <= MAX_FINISHED_BG_JOBS {
        return;
    }
    finished_keys.sort_by_key(|(seq, _)| *seq);
    let to_remove = finished_keys.len() - MAX_FINISHED_BG_JOBS;
    for (_, k) in finished_keys.into_iter().take(to_remove) {
        jobs.remove(&k);
    }
}

pub fn is_main_window_visible(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(true)
}

pub fn is_main_window_hidden_to_tray(app: &AppHandle) -> bool {
    !is_main_window_visible(app)
}

pub fn build_tray_popover_state(app: &AppHandle, state: &AppState) -> TrayPopoverState {
    let summary = {
        let qs = state.queues.lock();
        let order = state.queue_order.lock();
        let ordered_snaps: Vec<TrayQueueInput<'_>> = order
            .iter()
            .filter_map(|id| {
                qs.get(id).map(|rt| TrayQueueInput {
                    snapshot: &rt.snapshot,
                    finished_seq: rt.finished_seq,
                })
            })
            .collect();
        let bg = state.bg_jobs.lock();
        let bg_refs: Vec<_> = bg.values().collect();
        aggregate_tray_progress(&ordered_snaps, &bg_refs)
    };
    let theme = {
        let cfg = state.config.lock();
        if cfg.theme.eq_ignore_ascii_case("dark") {
            "dark".to_string()
        } else {
            "light".to_string()
        }
    };
    let pinned = state.tray_popover.lock().mode == TrayPopoverMode::Pinned;
    TrayPopoverState {
        summary,
        theme,
        main_visible: is_main_window_visible(app),
        pinned,
    }
}

/// 同步更新系统托盘 Tooltip、Linux 原生进度菜单与浮动面板前端状态。
pub fn sync_tray_state(app: &AppHandle, state: &AppState) {
    let payload = build_tray_popover_state(app, state);
    update_tray_tooltip_from_summary(app, &payload.summary);

    #[cfg(target_os = "linux")]
    update_linux_tray_menu(app, &payload.summary);

    if app.get_webview_window(TRAY_POPOVER_LABEL).is_some() {
        let _ = app.emit_to(TRAY_POPOVER_LABEL, "tray:progress", &payload);
    }
}

fn update_tray_tooltip_from_summary(app: &AppHandle, summary: &TrayProgressSummary) {
    let tooltip = format_tray_tooltip(summary);
    let cache = LAST_TRAY_TOOLTIP.get_or_init(|| Mutex::new(String::new()));
    {
        let mut last = cache.lock();
        if *last == tooltip {
            return;
        }
        *last = tooltip.clone();
    }
    if let Some(tray) = app.tray_by_id(MAIN_TRAY_ID) {
        let _ = tray.set_tooltip(Some(tooltip));
    }
}

#[cfg(target_os = "linux")]
fn build_linux_tray_menu(
    app: &AppHandle,
    summary: &TrayProgressSummary,
) -> tauri::Result<Menu<tauri::Wry>> {
    let progress_lines = format_linux_tray_menu_lines(summary);
    let mut owned_items: Vec<MenuItem<tauri::Wry>> = Vec::with_capacity(progress_lines.len());
    for (idx, line) in progress_lines.iter().enumerate() {
        owned_items.push(MenuItem::with_id(
            app,
            format!("tray_prog_{idx}"),
            line,
            false,
            None::<&str>,
        )?);
    }
    let sep_top = PredefinedMenuItem::separator(app)?;
    let show_item = MenuItem::with_id(app, "tray_show", "显示主窗口", true, None::<&str>)?;
    let hide_item = MenuItem::with_id(app, "tray_hide", "隐藏到托盘", true, None::<&str>)?;
    let sep_bottom = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItem::with_id(app, "tray_quit", "退出程序", true, None::<&str>)?;

    let mut refs: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> =
        Vec::with_capacity(owned_items.len() + 5);
    for item in &owned_items {
        refs.push(item);
    }
    refs.push(&sep_top);
    refs.push(&show_item);
    refs.push(&hide_item);
    refs.push(&sep_bottom);
    refs.push(&quit_item);
    Menu::with_items(app, &refs)
}

#[cfg(target_os = "linux")]
fn update_linux_tray_menu(app: &AppHandle, summary: &TrayProgressSummary) {
    if !TRAY_READY.load(Ordering::SeqCst) {
        return;
    }
    let lines = format_linux_tray_menu_lines(summary);
    let cache = LAST_LINUX_MENU_CACHE.get_or_init(|| {
        Mutex::new(LinuxMenuCache {
            lines: Vec::new(),
            global_state: String::new(),
            running_count: 0,
            paused_count: 0,
            last_updated: Instant::now()
                .checked_sub(Duration::from_secs(5))
                .unwrap_or_else(Instant::now),
            trailing_scheduled: false,
        })
    });

    let mut schedule_trailing = false;
    {
        let mut guard = cache.lock();
        if guard.lines == lines {
            return;
        }
        let state_changed = guard.global_state != summary.global_state
            || guard.running_count != summary.running_count
            || guard.paused_count != summary.paused_count
            || !summary.has_active_tasks;

        // 仅高频同态数值跳动时节流 700ms，状态切换/终态立即刷新；节流时安排尾部补刷防停留在旧值
        if !state_changed && guard.last_updated.elapsed() < Duration::from_millis(700) {
            if !guard.trailing_scheduled {
                guard.trailing_scheduled = true;
                schedule_trailing = true;
            }
            drop(guard);
            if schedule_trailing {
                let app_c = app.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(720)).await;
                    if let Some(c) = LAST_LINUX_MENU_CACHE.get() {
                        c.lock().trailing_scheduled = false;
                    }
                    if let Some(st) = app_c.try_state::<Arc<AppState>>() {
                        let latest = build_tray_popover_state(&app_c, st.inner()).summary;
                        update_linux_tray_menu(&app_c, &latest);
                    }
                });
            }
            return;
        }

        guard.lines = lines;
        guard.global_state = summary.global_state.clone();
        guard.running_count = summary.running_count;
        guard.paused_count = summary.paused_count;
        guard.last_updated = Instant::now();
        guard.trailing_scheduled = false;
    }

    if let Some(tray) = app.tray_by_id(MAIN_TRAY_ID) {
        if let Ok(menu) = build_linux_tray_menu(app, summary) {
            let _ = tray.set_menu(Some(menu));
        }
    }
}

pub fn show_main_window(app: &AppHandle) {
    hide_tray_popover(app);
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
    if let Some(state) = app.try_state::<Arc<AppState>>() {
        sync_tray_state(app, state.inner());
    }
}

pub fn hide_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.hide();
    }
    if let Some(state) = app.try_state::<Arc<AppState>>() {
        sync_tray_state(app, state.inner());
    }
}

fn create_tray_popover_window(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    if let Some(win) = app.get_webview_window(TRAY_POPOVER_LABEL) {
        return Ok(win);
    }
    WebviewWindowBuilder::new(
        app,
        TRAY_POPOVER_LABEL,
        WebviewUrl::App("index.html?view=tray".into()),
    )
    .title("NovelVoice Studio · 进度概览")
    .inner_size(POPOVER_LOGICAL_WIDTH, POPOVER_DEFAULT_LOGICAL_HEIGHT)
    .resizable(false)
    .decorations(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .shadow(true)
    .focused(false)
    .visible(false)
    .build()
}

pub fn hide_tray_popover(app: &AppHandle) {
    if let Some(state) = app.try_state::<Arc<AppState>>() {
        let mut ctrl = state.tray_popover.lock();
        ctrl.mode = TrayPopoverMode::Hidden;
        ctrl.pointer_in_popover = false;
        ctrl.hide_gen = ctrl.hide_gen.wrapping_add(1);
    }
    if let Some(win) = app.get_webview_window(TRAY_POPOVER_LABEL) {
        let _ = win.hide();
    }
}

fn find_monitor_for_point(app: &AppHandle, x: i32, y: i32) -> Option<tauri::Monitor> {
    if let Ok(monitors) = app.available_monitors() {
        for m in monitors {
            let pos = m.position();
            let size = m.size();
            let right = pos.x + size.width as i32;
            let bottom = pos.y + size.height as i32;
            if x >= pos.x && x < right && y >= pos.y && y < bottom {
                return Some(m);
            }
        }
    }
    app.primary_monitor().ok().flatten()
}

fn extract_tray_anchor(app: &AppHandle, rect: &Rect, cursor: PhysicalPosition<f64>) -> TrayAnchor {
    let cursor_x = cursor.x.round() as i32;
    let cursor_y = cursor.y.round() as i32;
    let scale = find_monitor_for_point(app, cursor_x, cursor_y)
        .map(|m| m.scale_factor())
        .unwrap_or(1.0);
    let pos = rect.position.to_physical::<i32>(scale);
    let size = rect.size.to_physical::<u32>(scale);
    TrayAnchor {
        tray_x: pos.x,
        tray_y: pos.y,
        tray_w: size.width as i32,
        tray_h: size.height as i32,
        cursor_x,
        cursor_y,
    }
}

fn position_popover_window(
    app: &AppHandle,
    win: &WebviewWindow,
    anchor: TrayAnchor,
    logical_height: f64,
) {
    let probe_x = if anchor.tray_w > 0 {
        anchor.tray_x + anchor.tray_w / 2
    } else {
        anchor.cursor_x
    };
    let probe_y = if anchor.tray_h > 0 {
        anchor.tray_y + anchor.tray_h / 2
    } else {
        anchor.cursor_y
    };

    let Some(monitor) = find_monitor_for_point(app, probe_x, probe_y) else {
        return;
    };
    let scale = monitor.scale_factor().max(0.5);
    let work = monitor.work_area();
    let mon_pos = monitor.position();
    let mon_size = monitor.size();

    let popover_w = (POPOVER_LOGICAL_WIDTH * scale).round() as i32;
    let popover_h = (logical_height * scale).round() as i32;
    let margin = (8.0 * scale).round() as i32;

    let (x, y) = compute_popover_position(PopoverPositionInput {
        tray_x: anchor.tray_x,
        tray_y: anchor.tray_y,
        tray_w: anchor.tray_w,
        tray_h: anchor.tray_h,
        cursor_x: anchor.cursor_x,
        cursor_y: anchor.cursor_y,
        work_x: work.position.x,
        work_y: work.position.y,
        work_w: work.size.width as i32,
        work_h: work.size.height as i32,
        monitor_x: mon_pos.x,
        monitor_y: mon_pos.y,
        monitor_w: mon_size.width as i32,
        monitor_h: mon_size.height as i32,
        popover_w,
        popover_h,
        margin,
    });

    let _ = win.set_position(PhysicalPosition::new(x, y));
}

fn present_popover_window(
    app: &AppHandle,
    state: &AppState,
    win: &WebviewWindow,
    anchor: TrayAnchor,
    logical_height: f64,
    focus_window: bool,
) {
    let payload = build_tray_popover_state(app, state);
    let _ = app.emit_to(TRAY_POPOVER_LABEL, "tray:progress", &payload);

    let _ = win.set_size(LogicalSize::new(POPOVER_LOGICAL_WIDTH, logical_height));
    position_popover_window(app, win, anchor, logical_height);
    let _ = win.show();

    if focus_window {
        let _ = win.set_focus();
    }
}

fn open_tray_popover(app: &AppHandle, anchor: TrayAnchor, target_mode: TrayPopoverMode) {
    let Some(state) = app.try_state::<Arc<AppState>>() else {
        return;
    };

    let logical_height = {
        let mut ctrl = state.tray_popover.lock();
        ctrl.hide_gen = ctrl.hide_gen.wrapping_add(1);
        ctrl.last_anchor = Some(anchor);
        ctrl.opened_at = Some(Instant::now());
        if target_mode == TrayPopoverMode::Pinned {
            ctrl.mode = TrayPopoverMode::Pinned;
        } else if ctrl.mode != TrayPopoverMode::Pinned {
            ctrl.mode = TrayPopoverMode::Hover;
        }
        ctrl.logical_height
    };

    // 正常路径：窗口已在 .setup() 期间预建完成，直接定位显示，不触发任何同步建窗
    if let Some(win) = app.get_webview_window(TRAY_POPOVER_LABEL) {
        present_popover_window(
            app,
            state.inner(),
            &win,
            anchor,
            logical_height,
            target_mode == TrayPopoverMode::Pinned,
        );
        return;
    }

    // 极端兜底：切到独立 OS 线程建窗，严格避免 Windows WebView2 在同步事件回调中死锁 (wry#583)
    if POPOVER_CREATING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let app_c = app.clone();
    std::thread::spawn(move || {
        let created = create_tray_popover_window(&app_c);
        POPOVER_CREATING.store(false, Ordering::SeqCst);
        let Ok(win) = created else {
            return;
        };
        let Some(st) = app_c.try_state::<Arc<AppState>>() else {
            return;
        };
        let (mode, last_anchor, lh) = {
            let ctrl = st.tray_popover.lock();
            (ctrl.mode, ctrl.last_anchor, ctrl.logical_height)
        };
        if mode != TrayPopoverMode::Hidden {
            let effective_anchor = last_anchor.unwrap_or(anchor);
            present_popover_window(
                &app_c,
                st.inner(),
                &win,
                effective_anchor,
                lh,
                mode == TrayPopoverMode::Pinned,
            );
        }
    });
}

fn schedule_delayed_hover_hide(app: &AppHandle, state: &Arc<AppState>, delay_ms: u64) {
    let expected_gen = {
        let mut ctrl = state.tray_popover.lock();
        if ctrl.mode != TrayPopoverMode::Hover || ctrl.pointer_on_icon || ctrl.pointer_in_popover {
            return;
        }
        ctrl.hide_gen = ctrl.hide_gen.wrapping_add(1);
        ctrl.hide_gen
    };

    let app_c = app.clone();
    let state_c = Arc::clone(state);
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        let should_hide = {
            let mut ctrl = state_c.tray_popover.lock();
            if ctrl.hide_gen == expected_gen
                && ctrl.mode == TrayPopoverMode::Hover
                && !ctrl.pointer_on_icon
                && !ctrl.pointer_in_popover
            {
                ctrl.mode = TrayPopoverMode::Hidden;
                true
            } else {
                false
            }
        };
        if should_hide {
            if let Some(win) = app_c.get_webview_window(TRAY_POPOVER_LABEL) {
                let _ = win.hide();
            }
        }
    });
}

pub fn handle_popover_pointer_state(app: &AppHandle, state: &Arc<AppState>, inside: bool) {
    let need_schedule = {
        let mut ctrl = state.tray_popover.lock();
        ctrl.pointer_in_popover = inside;
        if inside {
            ctrl.hide_gen = ctrl.hide_gen.wrapping_add(1);
            false
        } else {
            ctrl.mode == TrayPopoverMode::Hover && !ctrl.pointer_on_icon
        }
    };
    if need_schedule {
        schedule_delayed_hover_hide(app, state, HOVER_HIDE_DELAY_POPOVER_MS);
    }
}

pub fn handle_popover_resize(app: &AppHandle, state: &AppState, raw_height: f64) {
    if !raw_height.is_finite() {
        return;
    }
    let clamped = raw_height.clamp(POPOVER_MIN_LOGICAL_HEIGHT, POPOVER_MAX_LOGICAL_HEIGHT);
    let (changed, anchor) = {
        let mut ctrl = state.tray_popover.lock();
        let diff = (ctrl.logical_height - clamped).abs();
        if diff < 1.5 {
            (false, ctrl.last_anchor)
        } else {
            ctrl.logical_height = clamped;
            (true, ctrl.last_anchor)
        }
    };
    if !changed {
        return;
    }
    if let Some(win) = app.get_webview_window(TRAY_POPOVER_LABEL) {
        let _ = win.set_size(LogicalSize::new(POPOVER_LOGICAL_WIDTH, clamped));
        if let Some(anchor) = anchor {
            position_popover_window(app, &win, anchor, clamped);
        }
    }
}

pub fn handle_popover_focus_lost(app: &AppHandle) {
    let Some(state) = app.try_state::<Arc<AppState>>() else {
        return;
    };
    let should_hide = {
        let mut ctrl = state.tray_popover.lock();
        let past_grace = ctrl
            .opened_at
            .map(|t| t.elapsed() >= Duration::from_millis(PINNED_BLUR_GRACE_MS))
            .unwrap_or(true);
        if ctrl.mode == TrayPopoverMode::Pinned && past_grace {
            ctrl.mode = TrayPopoverMode::Hidden;
            ctrl.pointer_in_popover = false;
            ctrl.last_blur_hidden_at = Some(Instant::now());
            true
        } else {
            false
        }
    };
    if should_hide {
        if let Some(win) = app.get_webview_window(TRAY_POPOVER_LABEL) {
            let _ = win.hide();
        }
    }
}

/// 初始化跨平台系统托盘图标与事件处理（在 `.setup()` 中调用，安全预建隐藏面板窗口）。
pub fn setup_system_tray(app: &tauri::App, state: &AppState) -> tauri::Result<()> {
    let initial_summary = build_tray_popover_state(app.handle(), state).summary;
    let initial_tooltip = format_tray_tooltip(&initial_summary);

    let mut tray_builder = TrayIconBuilder::with_id(MAIN_TRAY_ID)
        .tooltip(initial_tooltip)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "tray_show" => show_main_window(app),
            "tray_hide" => hide_main_window(app),
            "tray_quit" => {
                FORCE_EXIT.store(true, Ordering::SeqCst);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            let app = tray.app_handle();
            match event {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
                | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                } => {
                    show_main_window(app);
                }
                TrayIconEvent::Click {
                    button: MouseButton::Right,
                    button_state: MouseButtonState::Up,
                    rect,
                    position,
                    ..
                } => {
                    let (is_pinned_visible, recently_blur_hidden) = app
                        .try_state::<Arc<AppState>>()
                        .map(|st| {
                            let mut ctrl = st.tray_popover.lock();
                            let pinned = ctrl.mode == TrayPopoverMode::Pinned;
                            let recent_blur = ctrl
                                .last_blur_hidden_at
                                .take()
                                .is_some_and(|t| {
                                    t.elapsed() < Duration::from_millis(RIGHT_CLICK_BLUR_TOGGLE_MS)
                                });
                            (pinned, recent_blur)
                        })
                        .unwrap_or((false, false));
                    let visible = app
                        .get_webview_window(TRAY_POPOVER_LABEL)
                        .and_then(|w| w.is_visible().ok())
                        .unwrap_or(false);
                    if (is_pinned_visible && visible) || recently_blur_hidden {
                        hide_tray_popover(app);
                    } else {
                        let anchor = extract_tray_anchor(app, &rect, position);
                        open_tray_popover(app, anchor, TrayPopoverMode::Pinned);
                    }
                }
                TrayIconEvent::Enter { rect, position, .. } => {
                    if let Some(st) = app.try_state::<Arc<AppState>>() {
                        let mut ctrl = st.tray_popover.lock();
                        ctrl.pointer_on_icon = true;
                        ctrl.hide_gen = ctrl.hide_gen.wrapping_add(1);
                    }
                    // 仅在主窗口最小化/隐藏到托盘时响应鼠标悬浮，避免前台办公时误弹打扰
                    if is_main_window_hidden_to_tray(app) {
                        let anchor = extract_tray_anchor(app, &rect, position);
                        open_tray_popover(app, anchor, TrayPopoverMode::Hover);
                    }
                }
                TrayIconEvent::Leave { .. } => {
                    if let Some(st) = app.try_state::<Arc<AppState>>() {
                        let should_schedule = {
                            let mut ctrl = st.tray_popover.lock();
                            ctrl.pointer_on_icon = false;
                            ctrl.mode == TrayPopoverMode::Hover && !ctrl.pointer_in_popover
                        };
                        if should_schedule {
                            schedule_delayed_hover_hide(
                                app,
                                st.inner(),
                                HOVER_HIDE_DELAY_ICON_MS,
                            );
                        }
                    }
                }
                _ => {}
            }
        });

    // Ubuntu Linux (`libappindicator`) 仅通过原生菜单交互，必须挂载动态菜单；
    // Windows 不挂载原生菜单（避免阻塞式菜单与自定义面板冲突），并在 .setup() 阶段安全预建隐藏面板窗口。
    #[cfg(target_os = "linux")]
    {
        let tray_menu = build_linux_tray_menu(app.handle(), &initial_summary)?;
        tray_builder = tray_builder.menu(&tray_menu);
    }

    if let Some(icon) = app.default_window_icon() {
        tray_builder = tray_builder.icon(icon.clone());
    }
    tray_builder.build(app)?;

    #[cfg(not(target_os = "linux"))]
    if let Err(e) = create_tray_popover_window(app.handle()) {
        tracing::warn!("预建托盘进度面板窗口失败（将在首次触发时重试）：{e}");
    }

    Ok(())
}
