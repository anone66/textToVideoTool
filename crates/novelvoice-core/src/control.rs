//! 两级无竞态任务控制门控：支持队列级与单章节级「优雅暂停 / 恢复 / 立即中止」，并分别追踪 LLM 与 Fish 在途请求数。

use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::Notify;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InflightKind {
    Llm,
    Fish,
    Export,
    Image,
    Other,
}

struct GateInner {
    global_pause: bool,
    global_cancel: bool,
    pause_reason: String,
    ch_pause: HashSet<String>,
    ch_cancel: HashSet<String>,
    global_inflight: usize,
    llm_inflight: usize,
    fish_inflight: usize,
    export_inflight: usize,
    image_inflight: usize,
    ch_inflight: HashMap<String, usize>,
    on_change: Option<Arc<dyn Fn() + Send + Sync>>,
}

pub struct TaskControlGate {
    inner: Mutex<GateInner>,
    notify: Notify,
}

impl TaskControlGate {
    pub fn new(on_change: Option<Arc<dyn Fn() + Send + Sync>>) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(GateInner {
                global_pause: false,
                global_cancel: false,
                pause_reason: String::new(),
                ch_pause: HashSet::new(),
                ch_cancel: HashSet::new(),
                global_inflight: 0,
                llm_inflight: 0,
                fish_inflight: 0,
                export_inflight: 0,
                image_inflight: 0,
                ch_inflight: HashMap::new(),
                on_change,
            }),
            notify: Notify::new(),
        })
    }

    pub fn set_on_change(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        self.inner.lock().on_change = Some(cb);
    }

    fn fire_change(&self) {
        let cb = self.inner.lock().on_change.clone();
        if let Some(cb) = cb {
            cb();
        }
    }

    pub fn pause_reason(&self) -> String {
        self.inner.lock().pause_reason.clone()
    }

    pub fn request_pause_all(&self) {
        {
            let mut g = self.inner.lock();
            if g.global_cancel {
                return;
            }
            g.global_pause = true;
            if g.pause_reason.is_empty() {
                g.pause_reason = "已手动暂停队列".to_string();
            }
        }
        self.notify.notify_waiters();
        self.fire_change();
    }

    pub fn request_pause_all_with_reason(&self, reason: impl Into<String>) {
        {
            let mut g = self.inner.lock();
            if g.global_cancel {
                return;
            }
            g.global_pause = true;
            g.pause_reason = reason.into();
        }
        self.notify.notify_waiters();
        self.fire_change();
    }

    pub fn request_resume_all(&self) {
        {
            let mut g = self.inner.lock();
            if g.global_cancel {
                return;
            }
            g.global_pause = false;
            g.pause_reason.clear();
            g.ch_pause.clear();
        }
        self.notify.notify_waiters();
        self.fire_change();
    }

    pub fn request_cancel_all(&self) {
        {
            let mut g = self.inner.lock();
            g.global_cancel = true;
            g.global_pause = false;
            g.pause_reason.clear();
            g.ch_pause.clear();
        }
        self.notify.notify_waiters();
        self.fire_change();
    }

    pub fn request_pause_chapter(&self, chapter_id: &str) {
        {
            let mut g = self.inner.lock();
            if g.global_cancel || g.ch_cancel.contains(chapter_id) {
                return;
            }
            g.ch_pause.insert(chapter_id.to_string());
        }
        self.notify.notify_waiters();
        self.fire_change();
    }

    pub fn request_resume_chapter(&self, chapter_id: &str) {
        {
            let mut g = self.inner.lock();
            g.ch_pause.remove(chapter_id);
        }
        self.notify.notify_waiters();
        self.fire_change();
    }

    pub fn request_cancel_chapter(&self, chapter_id: &str) {
        {
            let mut g = self.inner.lock();
            g.ch_cancel.insert(chapter_id.to_string());
            g.ch_pause.remove(chapter_id);
        }
        self.notify.notify_waiters();
        self.fire_change();
    }

    pub fn is_cancelled(&self, chapter_id: &str) -> bool {
        let g = self.inner.lock();
        g.global_cancel || (!chapter_id.is_empty() && g.ch_cancel.contains(chapter_id))
    }

    pub fn is_global_cancelled(&self) -> bool {
        self.inner.lock().global_cancel
    }

    pub fn is_paused(&self, chapter_id: &str) -> bool {
        let g = self.inner.lock();
        if g.global_cancel || (!chapter_id.is_empty() && g.ch_cancel.contains(chapter_id)) {
            return false;
        }
        g.global_pause || (!chapter_id.is_empty() && g.ch_pause.contains(chapter_id))
    }

    pub fn global_inflight(&self) -> usize {
        self.inner.lock().global_inflight
    }

    pub fn llm_inflight(&self) -> usize {
        self.inner.lock().llm_inflight
    }

    pub fn fish_inflight(&self) -> usize {
        self.inner.lock().fish_inflight
    }

    pub fn export_inflight(&self) -> usize {
        self.inner.lock().export_inflight
    }

    pub fn image_inflight(&self) -> usize {
        self.inner.lock().image_inflight
    }

    pub fn chapter_inflight(&self, chapter_id: &str) -> usize {
        *self.inner.lock().ch_inflight.get(chapter_id).unwrap_or(&0)
    }

    pub fn queue_control_state(&self) -> &'static str {
        let g = self.inner.lock();
        if g.global_cancel {
            if g.global_inflight > 0 {
                "cancelling"
            } else {
                "cancelled"
            }
        } else if g.global_pause {
            if g.global_inflight > 0 {
                "pausing"
            } else {
                "paused"
            }
        } else {
            "running"
        }
    }

    pub fn chapter_control_state(&self, chapter_id: &str) -> &'static str {
        let g = self.inner.lock();
        let inflight = *g.ch_inflight.get(chapter_id).unwrap_or(&0);
        if g.global_cancel || g.ch_cancel.contains(chapter_id) {
            if inflight > 0 {
                "cancelling"
            } else {
                "cancelled"
            }
        } else if g.global_pause || g.ch_pause.contains(chapter_id) {
            if inflight > 0 { "pausing" } else { "paused" }
        } else {
            "running"
        }
    }

    /// 无竞态挂起等待：若当前处于暂停态则挂起，直到恢复（返回 `true`）或触发中止（返回 `false`）。
    pub async fn wait_if_paused(&self, chapter_id: &str) -> bool {
        loop {
            // 先注册并激活 waiter，再检查状态，彻底杜绝 lost-wakeup 竞态
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            if self.is_cancelled(chapter_id) {
                return false;
            }
            if !self.is_paused(chapter_id) {
                return true;
            }
            notified.await;
        }
    }

    /// 挂起直到触发队列级或该章节级中止，配合 `tokio::select!` 可立即中断在途 HTTP 请求。
    pub async fn wait_cancelled(&self, chapter_id: &str) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            if self.is_cancelled(chapter_id) {
                return;
            }
            notified.await;
        }
    }

    pub fn track_inflight(self: &Arc<Self>, chapter_id: &str) -> InflightGuard {
        self.track_inflight_kind(chapter_id, InflightKind::Other)
    }

    pub fn track_llm_inflight(self: &Arc<Self>, chapter_id: &str) -> InflightGuard {
        self.track_inflight_kind(chapter_id, InflightKind::Llm)
    }

    pub fn track_fish_inflight(self: &Arc<Self>, chapter_id: &str) -> InflightGuard {
        self.track_inflight_kind(chapter_id, InflightKind::Fish)
    }

    pub fn track_export_inflight(self: &Arc<Self>, chapter_id: &str) -> InflightGuard {
        self.track_inflight_kind(chapter_id, InflightKind::Export)
    }

    pub fn track_image_inflight(self: &Arc<Self>, chapter_id: &str) -> InflightGuard {
        self.track_inflight_kind(chapter_id, InflightKind::Image)
    }

    pub fn track_inflight_kind(
        self: &Arc<Self>,
        chapter_id: &str,
        kind: InflightKind,
    ) -> InflightGuard {
        {
            let mut g = self.inner.lock();
            g.global_inflight += 1;
            match kind {
                InflightKind::Llm => g.llm_inflight += 1,
                InflightKind::Fish => g.fish_inflight += 1,
                InflightKind::Export => g.export_inflight += 1,
                InflightKind::Image => g.image_inflight += 1,
                InflightKind::Other => {}
            }
            if !chapter_id.is_empty() {
                *g.ch_inflight.entry(chapter_id.to_string()).or_insert(0) += 1;
            }
        }
        self.fire_change();
        InflightGuard {
            gate: Arc::clone(self),
            chapter_id: chapter_id.to_string(),
            kind,
        }
    }
}

pub struct InflightGuard {
    gate: Arc<TaskControlGate>,
    chapter_id: String,
    kind: InflightKind,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        {
            let mut g = self.gate.inner.lock();
            g.global_inflight = g.global_inflight.saturating_sub(1);
            match self.kind {
                InflightKind::Llm => g.llm_inflight = g.llm_inflight.saturating_sub(1),
                InflightKind::Fish => g.fish_inflight = g.fish_inflight.saturating_sub(1),
                InflightKind::Export => g.export_inflight = g.export_inflight.saturating_sub(1),
                InflightKind::Image => g.image_inflight = g.image_inflight.saturating_sub(1),
                InflightKind::Other => {}
            }
            if !self.chapter_id.is_empty()
                && let Some(cnt) = g.ch_inflight.get_mut(&self.chapter_id) {
                    *cnt = cnt.saturating_sub(1);
                }
        }
        self.gate.fire_change();
    }
}
