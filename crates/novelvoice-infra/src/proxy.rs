//! 统一代理 URL 规范化、系统/自定义代理解析、TCP 连通性探测与 reqwest 注入工具。

use novelvoice_domain::ProxySettings;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyTarget {
    Llm,
    Fish,
    Update,
}

const SUPPORTED_SCHEMES: &[&str] = &["http", "https", "socks5", "socks5h"];

/// 规范化用户输入的代理地址：去空白、修全角冒号、补默认 http://、兼容 socks://。
pub fn normalize_proxy_url(raw: &str) -> Result<String, String> {
    let mut text = raw.trim().replace('：', ":");
    if text.is_empty() {
        return Ok(String::new());
    }
    if !text.contains("://") {
        text = format!("http://{text}");
    }
    let mut parsed = Url::parse(&text).map_err(|e| format!("代理地址格式无效（{raw}）：{e}"))?;
    let mut scheme = parsed.scheme().to_ascii_lowercase();
    if scheme == "socks" {
        scheme = "socks5".to_string();
        let replaced = text.replacen("socks://", "socks5://", 1);
        parsed = Url::parse(&replaced).map_err(|e| format!("代理地址格式无效：{e}"))?;
    }
    if !SUPPORTED_SCHEMES.contains(&scheme.as_str()) {
        return Err(format!(
            "不支持的代理协议「{}」，仅支持 http://、https://、socks5:// 或 socks5h://",
            parsed.scheme()
        ));
    }
    if parsed.host_str().is_none() {
        return Err(format!("代理地址缺少主机名：{raw}"));
    }
    let out = parsed.to_string();
    Ok(out.trim_end_matches('/').to_string())
}

/// 脱敏显示代理 URL（隐藏密码）。
pub fn mask_proxy_url(url_str: &str) -> String {
    if url_str.is_empty() {
        return String::new();
    }
    if let Ok(mut parsed) = Url::parse(url_str) {
        if parsed.password().is_some() {
            let _ = parsed.set_password(Some("***"));
            return parsed.to_string().trim_end_matches('/').to_string();
        }
    }
    url_str.to_string()
}

pub fn proxy_host_port(url_str: &str) -> Option<(String, u16)> {
    let parsed = Url::parse(url_str).ok()?;
    let host = parsed.host_str()?.to_string();
    let port = parsed.port().unwrap_or_else(|| match parsed.scheme() {
        "http" => 80,
        "https" => 443,
        "socks5" | "socks5h" => 1080,
        _ => 8080,
    });
    Some((host, port))
}

pub fn inspect_system_proxies() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for key in [
        "ALL_PROXY",
        "all_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "NO_PROXY",
        "no_proxy",
    ] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                map.entry(key.to_ascii_lowercase())
                    .or_insert_with(|| trimmed.to_string());
            }
        }
    }
    map
}

fn matches_no_proxy(target_url: &str, no_proxy: &str) -> bool {
    let np = no_proxy.trim();
    if np.is_empty() {
        return false;
    }
    if np == "*" {
        return true;
    }
    let host = match Url::parse(target_url).ok().and_then(|u| u.host_str().map(str::to_ascii_lowercase)) {
        Some(h) => h,
        None => return false,
    };
    np.split(',').map(str::trim).filter(|s| !s.is_empty()).any(|entry| {
        let e = entry.trim_start_matches('.').to_ascii_lowercase();
        host == e || host.ends_with(&format!(".{e}"))
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedProxy {
    pub target: ProxyTarget,
    pub mode: String,
    pub effective_proxy: Option<String>,
    pub uses_proxy: bool,
    pub source: String,
    pub reason: String,
    pub warning: String,
    pub raw_configured: String,
}

impl ResolvedProxy {
    pub fn display_proxy(&self) -> String {
        self.effective_proxy
            .as_deref()
            .map(mask_proxy_url)
            .unwrap_or_default()
    }

    pub fn short_label(&self) -> String {
        if self.uses_proxy {
            if let Some(proxy) = &self.effective_proxy {
                if let (Some((host, port)), Ok(u)) = (proxy_host_port(proxy), Url::parse(proxy)) {
                    return format!("代理 {}://{host}:{port}", u.scheme());
                }
                return format!("代理 {}", self.display_proxy());
            }
        }
        "直连".to_string()
    }

    pub fn apply_to_reqwest(&self, builder: reqwest::ClientBuilder) -> Result<reqwest::ClientBuilder, String> {
        match self.mode.as_str() {
            "none" => Ok(builder.no_proxy()),
            "custom" => {
                if let Some(proxy_url) = &self.effective_proxy {
                    let proxy = reqwest::Proxy::all(proxy_url)
                        .map_err(|e| format!("构造自定义代理失败：{e}"))?;
                    Ok(builder.no_proxy().proxy(proxy))
                } else {
                    Ok(builder.no_proxy())
                }
            }
            _ => {
                // system 模式：若有显式解析的代理则直接应用，同时兼容 reqwest 默认系统环境变量读取
                if let Some(proxy_url) = &self.effective_proxy {
                    let proxy = reqwest::Proxy::all(proxy_url)
                        .map_err(|e| format!("构造系统代理失败：{e}"))?;
                    Ok(builder.proxy(proxy))
                } else {
                    Ok(builder)
                }
            }
        }
    }
}

pub fn resolve_proxy_for_target(
    settings: &ProxySettings,
    target: ProxyTarget,
    target_url: &str,
) -> ResolvedProxy {
    let raw_custom = match target {
        ProxyTarget::Llm => settings.llm_proxy.trim().to_string(),
        ProxyTarget::Fish => settings.fish_proxy.trim().to_string(),
        ProxyTarget::Update => {
            if !settings.fish_proxy.trim().is_empty() {
                settings.fish_proxy.trim().to_string()
            } else {
                settings.llm_proxy.trim().to_string()
            }
        }
    };

    if settings.mode == "none" {
        let warning = if !raw_custom.is_empty() {
            "已填写自定义代理地址，但当前模式为「直连」，自定义代理未启用。".to_string()
        } else {
            String::new()
        };
        return ResolvedProxy {
            target,
            mode: "none".to_string(),
            effective_proxy: None,
            uses_proxy: false,
            source: "direct_mode".to_string(),
            reason: "已设为直连模式".to_string(),
            warning,
            raw_configured: raw_custom,
        };
    }

    if settings.mode == "custom" {
        if raw_custom.is_empty() {
            return ResolvedProxy {
                target,
                mode: "custom".to_string(),
                effective_proxy: None,
                uses_proxy: false,
                source: "direct_empty_custom".to_string(),
                reason: "自定义模式但未填地址".to_string(),
                warning: String::new(),
                raw_configured: String::new(),
            };
        }
        return match normalize_proxy_url(&raw_custom) {
            Ok(norm) => ResolvedProxy {
                target,
                mode: "custom".to_string(),
                effective_proxy: Some(norm),
                uses_proxy: true,
                source: "custom".to_string(),
                reason: "自定义代理".to_string(),
                warning: String::new(),
                raw_configured: raw_custom,
            },
            Err(err) => ResolvedProxy {
                target,
                mode: "custom".to_string(),
                effective_proxy: None,
                uses_proxy: false,
                source: "invalid_custom".to_string(),
                reason: format!("代理格式错误：{err}"),
                warning: err,
                raw_configured: raw_custom,
            },
        };
    }

    // system 模式
    let warning = if !raw_custom.is_empty() {
        "已填写自定义代理地址，但当前模式为「跟随系统代理」，下方自定义地址不会生效；请切换为「自定义代理」。"
            .to_string()
    } else {
        String::new()
    };

    let sys = inspect_system_proxies();
    let check_url = if target_url.trim().is_empty() {
        "https://example.com"
    } else {
        target_url.trim()
    };

    if let Some(np) = sys.get("no_proxy") {
        if matches_no_proxy(check_url, np) {
            return ResolvedProxy {
                target,
                mode: "system".to_string(),
                effective_proxy: None,
                uses_proxy: false,
                source: "direct_no_proxy".to_string(),
                reason: "命中系统 NO_PROXY 规则".to_string(),
                warning,
                raw_configured: raw_custom,
            };
        }
    }

    let is_http = check_url.starts_with("http://");
    let chosen = if is_http {
        sys.get("http_proxy").or_else(|| sys.get("all_proxy"))
    } else {
        sys.get("https_proxy")
            .or_else(|| sys.get("all_proxy"))
            .or_else(|| sys.get("http_proxy"))
    };

    if let Some(raw_sys) = chosen {
        if let Ok(norm) = normalize_proxy_url(raw_sys) {
            return ResolvedProxy {
                target,
                mode: "system".to_string(),
                effective_proxy: Some(norm),
                uses_proxy: true,
                source: "system".to_string(),
                reason: "系统代理".to_string(),
                warning,
                raw_configured: raw_custom,
            };
        }
    }

    ResolvedProxy {
        target,
        mode: "system".to_string(),
        effective_proxy: None,
        uses_proxy: false,
        source: "direct_no_system_proxy".to_string(),
        reason: "未检测到系统代理".to_string(),
        warning,
        raw_configured: raw_custom,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteStatusReport {
    pub target: ProxyTarget,
    pub mode: String,
    pub uses_proxy: bool,
    pub proxy_url: String,
    pub verified_via_proxy: Option<bool>,
    pub peer_addr: String,
    pub latency_ms: u64,
    pub ok: bool,
    pub reason: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyProbeResult {
    pub proxy_url: String,
    pub reachable: bool,
    pub latency_ms: u64,
    pub message: String,
}

/// 对代理端口执行轻量 TCP 握手，验证代理端口是否已监听且可达。
pub async fn probe_proxy_endpoint(proxy_url: &str, timeout: Duration) -> ProxyProbeResult {
    let masked = mask_proxy_url(proxy_url);
    let Some((host, port)) = proxy_host_port(proxy_url) else {
        return ProxyProbeResult {
            proxy_url: masked.clone(),
            reachable: false,
            latency_ms: 0,
            message: format!("代理地址无法解析：{masked}"),
        };
    };

    let t0 = Instant::now();
    match tokio::time::timeout(timeout, TcpStream::connect((host.as_str(), port))).await {
        Ok(Ok(_stream)) => {
            let ms = t0.elapsed().as_millis() as u64;
            ProxyProbeResult {
                proxy_url: masked,
                reachable: true,
                latency_ms: ms,
                message: format!("代理端口 {host}:{port} 可达（TCP 握手 {ms} ms）"),
            }
        }
        Ok(Err(err)) => ProxyProbeResult {
            proxy_url: masked,
            reachable: false,
            latency_ms: 0,
            message: format!("无法连接代理端口 {host}:{port}（{err}），请确认代理软件已启动且端口一致"),
        },
        Err(_) => ProxyProbeResult {
            proxy_url: masked,
            reachable: false,
            latency_ms: timeout.as_millis() as u64,
            message: format!(
                "连接代理端口 {host}:{port} 超时（>{}s），请检查代理软件/防火墙配置",
                timeout.as_secs()
            ),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_masks_proxy_urls() {
        assert_eq!(
            normalize_proxy_url("127.0.0.1：7890").unwrap(),
            "http://127.0.0.1:7890"
        );
        assert_eq!(
            normalize_proxy_url("socks://127.0.0.1:10808/").unwrap(),
            "socks5://127.0.0.1:10808"
        );
        assert!(normalize_proxy_url("ftp://127.0.0.1:21").is_err());
        assert_eq!(
            mask_proxy_url("http://user:topsecret@127.0.0.1:7890"),
            "http://user:***@127.0.0.1:7890"
        );
    }

    #[test]
    fn resolves_custom_and_direct_modes() {
        let custom = ProxySettings {
            mode: "custom".to_string(),
            llm_proxy: "127.0.0.1:7890".to_string(),
            fish_proxy: "socks5://127.0.0.1:10808".to_string(),
        };
        let r_llm = resolve_proxy_for_target(&custom, ProxyTarget::Llm, "https://api.deepseek.com");
        assert!(r_llm.uses_proxy);
        assert_eq!(r_llm.effective_proxy.as_deref(), Some("http://127.0.0.1:7890"));

        let direct = ProxySettings {
            mode: "none".to_string(),
            llm_proxy: "127.0.0.1:7890".to_string(),
            fish_proxy: String::new(),
        };
        let r_dir = resolve_proxy_for_target(&direct, ProxyTarget::Llm, "https://api.deepseek.com");
        assert!(!r_dir.uses_proxy);
        assert!(!r_dir.warning.is_empty());
    }
}
