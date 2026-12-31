//! 便携目录探测、Windows 原生 DPAPI 密钥存储、配置/资源加载、代理诊断、脱敏日志与无损更新器。

pub mod config;
pub mod logging;
pub mod paths;
pub mod proxy;
pub mod secrets;
pub mod updater;

pub use config::{ConfigError, ConfigStore, ResourceCatalog};
pub use logging::{init_logging, mask_sensitive_text, update_log_redaction_secrets};
pub use paths::{PortablePaths, replace_file_atomic, unique_temp_path, validate_safe_id};
pub use proxy::{
    ProxyProbeResult, ProxyTarget, ResolvedProxy, RouteStatusReport, inspect_system_proxies,
    mask_proxy_url, normalize_proxy_url, probe_proxy_endpoint, proxy_host_port,
    resolve_proxy_for_target,
};
pub use secrets::SecretStore;
pub use updater::{
    UpdateError, UpdateInfo, UpdatePlatform, apply_staged_update_in_place, check_remote_update,
    check_remote_update_for_platform, download_update_zip, is_newer_version, normalize_update_url,
    select_release_asset, stage_update_zip, write_windows_deferred_update_script,
};
