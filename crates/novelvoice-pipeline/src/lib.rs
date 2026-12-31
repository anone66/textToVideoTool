//! 三阶段并发流式编排器、全局 AdaptiveRateLimiter、两级优雅任务控制门控与实时进度快照。

pub mod control;
pub mod orchestrator;
pub mod rate_limiter;
pub mod scheduler;
pub mod tray_summary;
pub mod visual_scheduler;

pub use control::{InflightGuard, InflightKind, TaskControlGate};
pub use orchestrator::{
    ChapterRunOutcome, ChapterStageProgress, PipelineOrchestrator, PipelineProgressSnapshot,
    QueueRunMeta, SnapshotHook,
};
pub use rate_limiter::AdaptiveRateLimiter;
pub use scheduler::{PreparedChapterClips, SynthesisScheduler, SynthesisSummary};
pub use tray_summary::{
    BackgroundJobKind, BackgroundJobRecord, PopoverPositionInput, TrayProgressSummary,
    TrayQueueInput, TrayStageProgress, TrayTaskProgress, aggregate_tray_progress,
    compute_popover_position, format_linux_tray_menu_lines, format_tray_tooltip,
};
pub use visual_scheduler::{VisualProgressHook, VisualScheduler, VisualSummary};

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn control_gate_graceful_pause_resume_and_cancel() {
        let gate = TaskControlGate::new(None);
        assert_eq!(gate.queue_control_state(), "running");

        gate.request_pause_chapter("c0001");
        assert!(gate.is_paused("c0001"));
        assert!(!gate.is_paused("c0002"));

        let g2 = gate.clone();
        let waiter = tokio::spawn(async move { g2.wait_if_paused("c0001").await });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(!waiter.is_finished());

        gate.request_resume_chapter("c0001");
        assert!(waiter.await.unwrap());

        gate.request_cancel_all();
        assert!(!gate.wait_if_paused("c0002").await);
    }

    #[tokio::test]
    async fn control_gate_tracks_llm_fish_inflight_and_wakes_cancel_immediately() {
        let gate = TaskControlGate::new(None);
        {
            let _llm = gate.track_llm_inflight("c1");
            let _fish = gate.track_fish_inflight("c1");
            assert_eq!(gate.llm_inflight(), 1);
            assert_eq!(gate.fish_inflight(), 1);
            assert_eq!(gate.global_inflight(), 2);
            gate.request_pause_all();
            assert_eq!(gate.queue_control_state(), "pausing");
        }
        assert_eq!(gate.global_inflight(), 0);
        assert_eq!(gate.queue_control_state(), "paused");

        let g2 = gate.clone();
        let cancel_waiter = tokio::spawn(async move {
            g2.wait_cancelled("c1").await;
            true
        });
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        assert!(!cancel_waiter.is_finished());

        gate.request_cancel_chapter("c1");
        assert!(cancel_waiter.await.unwrap());
        assert_eq!(gate.chapter_control_state("c1"), "cancelled");
        assert_eq!(gate.chapter_control_state("c2"), "paused");
    }

    #[tokio::test]
    async fn adaptive_rate_limiter_backs_off_and_recovers() {
        let limiter = AdaptiveRateLimiter::new(2, 10);
        limiter.acquire().await;
        limiter.release().await;
        limiter.report_success().await;
        assert_eq!(limiter.consecutive_rate_limits().await, 0);

        let backoff = limiter.report_rate_limit(0).await;
        assert!(backoff.as_millis() >= 2000);
        assert_eq!(limiter.consecutive_rate_limits().await, 1);
    }

    #[tokio::test]
    async fn adaptive_rate_limiter_concurrent_permits_never_deadlock_or_exceed_cap() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let limiter = Arc::new(AdaptiveRateLimiter::new(3, 0));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));

        let mut handles = Vec::new();
        for _ in 0..24 {
            let lim = Arc::clone(&limiter);
            let act = Arc::clone(&active);
            let pk = Arc::clone(&peak);
            handles.push(tokio::spawn(async move {
                let _permit = lim.acquire_permit().await;
                let cur = act.fetch_add(1, Ordering::SeqCst) + 1;
                pk.fetch_max(cur, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                act.fetch_sub(1, Ordering::SeqCst);
            }));
        }
        for h in handles {
            h.await.unwrap();
        }
        assert_eq!(active.load(Ordering::SeqCst), 0);
        assert!(peak.load(Ordering::SeqCst) <= 3);
    }
}
