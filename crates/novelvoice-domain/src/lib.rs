//! NovelVoice Studio 领域数据模型与全局应用配置（与 v1.x data/ 目录 100% 兼容）。

pub mod config;
pub mod entities;

pub use config::*;
pub use entities::*;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_GITHUB_REPO: &str = "anone66/textToVideoTool";
pub const DEFAULT_UPDATE_MANIFEST_URL: &str =
    "https://api.github.com/repos/anone66/textToVideoTool/releases/latest";
pub const DEFAULT_RELEASES_PAGE_URL: &str = "https://github.com/anone66/textToVideoTool/releases";

/// 返回与 Python `datetime.now(timezone.utc).isoformat(timespec="seconds")` 兼容的 UTC ISO 字符串。
pub fn utc_now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}
