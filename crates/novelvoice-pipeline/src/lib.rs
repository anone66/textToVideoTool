//! 三阶段并发流式编排器、全局 AdaptiveRateLimiter、两级优雅任务控制门控与实时进度快照。

pub mod control;
pub mod orchestrator;
pub mod rate_limiter;
pub mod scheduler;

pub use control::{InflightGuard, TaskControlGate};
pub use orchestrator::{
    ChapterRunOutcome, ChapterStageProgress, PipelineOrchestrator, PipelineProgressSnapshot,
    SnapshotHook,
};
pub use rate_limiter::AdaptiveRateLimiter;
pub use scheduler::{PreparedChapterClips, SynthesisScheduler, SynthesisSummary};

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
}
