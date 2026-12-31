//! 重导出 `novelvoice_core::control` 的无竞态任务控制门控，保持 API 向后兼容。

pub use novelvoice_core::control::{
    ConcurrencyLimiter, ConcurrencyPermit, InflightGuard, InflightKind, TaskControlGate,
};
