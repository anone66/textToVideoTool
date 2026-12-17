//! 自适应限流器：动态并发控制、最小请求间隔节流与 429 指数退避（专为 Fish Audio s3-pro-free 优化）。

use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Notify};

struct LimiterState {
    current_concurrency: usize,
    active: usize,
    consecutive_success: u32,
    consecutive_rate_limits: u32,
    last_dispatch: Option<Instant>,
    cooldown_until: Option<Instant>,
}

pub struct AdaptiveRateLimiter {
    base_concurrency: usize,
    min_interval: Duration,
    state: Mutex<LimiterState>,
    notify: Notify,
}

impl AdaptiveRateLimiter {
    pub fn new(max_concurrency: usize, min_interval_ms: u64) -> Self {
        let base = max_concurrency.max(1);
        Self {
            base_concurrency: base,
            min_interval: Duration::from_millis(min_interval_ms),
            state: Mutex::new(LimiterState {
                current_concurrency: base,
                active: 0,
                consecutive_success: 0,
                consecutive_rate_limits: 0,
                last_dispatch: None,
                cooldown_until: None,
            }),
            notify: Notify::new(),
        }
    }

    pub async fn consecutive_rate_limits(&self) -> u32 {
        self.state.lock().await.consecutive_rate_limits
    }

    pub async fn acquire(&self) {
        loop {
            let wait_dur = {
                let mut st = self.state.lock().await;
                if st.active >= st.current_concurrency {
                    None
                } else {
                    let now = Instant::now();
                    let wait_cooldown = st
                        .cooldown_until
                        .and_then(|t| t.checked_duration_since(now))
                        .unwrap_or(Duration::ZERO);
                    let wait_interval = st
                        .last_dispatch
                        .and_then(|t| (t + self.min_interval).checked_duration_since(now))
                        .unwrap_or(Duration::ZERO);
                    let wait = wait_cooldown.max(wait_interval);
                    if wait.is_zero() {
                        st.active += 1;
                        st.last_dispatch = Some(now);
                        return;
                    }
                    Some(wait.min(Duration::from_secs(1)))
                }
            };

            match wait_dur {
                Some(d) => tokio::time::sleep(d).await,
                None => self.notify.notified().await,
            }
        }
    }

    pub async fn release(&self) {
        let mut st = self.state.lock().await;
        st.active = st.active.saturating_sub(1);
        drop(st);
        self.notify.notify_waiters();
    }

    pub async fn report_success(&self) {
        let mut st = self.state.lock().await;
        st.consecutive_rate_limits = 0;
        st.consecutive_success += 1;
        if st.current_concurrency < self.base_concurrency && st.consecutive_success >= 5 {
            st.current_concurrency = (st.current_concurrency + 1).min(self.base_concurrency);
            st.consecutive_success = 0;
            drop(st);
            self.notify.notify_waiters();
        }
    }

    pub async fn report_rate_limit(&self, attempt: u32) -> Duration {
        let secs = (1u64 << (attempt + 1).min(5)).min(32);
        let jitter_ms = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_millis()
            % 600) as u64
            + 100;
        let backoff = Duration::from_secs(secs) + Duration::from_millis(jitter_ms);
        let target = Instant::now() + backoff;

        let mut st = self.state.lock().await;
        st.consecutive_success = 0;
        st.consecutive_rate_limits += 1;
        st.current_concurrency = 1;
        st.cooldown_until = Some(match st.cooldown_until {
            Some(prev) if prev > target => prev,
            _ => target,
        });
        drop(st);
        self.notify.notify_waiters();
        backoff
    }
}
