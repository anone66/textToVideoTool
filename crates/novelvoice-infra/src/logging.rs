//! 脱敏日志初始化（按天滚动，自动屏蔽 API Key / Bearer Token）。

use regex::Regex;
use std::io::{self, Write};
use std::path::Path;
use std::sync::{OnceLock, RwLock};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

fn runtime_secrets() -> &'static RwLock<Vec<String>> {
    static SECRETS: OnceLock<RwLock<Vec<String>>> = OnceLock::new();
    SECRETS.get_or_init(|| RwLock::new(Vec::new()))
}

/// 更新全局日志脱敏器需要屏蔽的明文密钥列表（在应用启动与密钥变更时调用）。
pub fn update_log_redaction_secrets(secrets: Vec<String>) {
    if let Ok(mut guard) = runtime_secrets().write() {
        *guard = secrets.into_iter().filter(|s| s.len() >= 6).collect();
    }
}

#[derive(Clone)]
struct RedactingMakeWriter<M> {
    inner: M,
}

struct RedactingWriter<W> {
    inner: W,
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        let masked = {
            let explicit = runtime_secrets()
                .read()
                .map(|g| g.clone())
                .unwrap_or_default();
            mask_sensitive_text(&text, &explicit)
        };
        self.inner.write_all(masked.as_bytes())?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl<'a, M> MakeWriter<'a> for RedactingMakeWriter<M>
where
    M: MakeWriter<'a>,
{
    type Writer = RedactingWriter<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter {
            inner: self.inner.make_writer(),
        }
    }
}

fn secret_patterns() -> &'static [Regex] {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        vec![
            Regex::new(r"(?i)(Bearer\s+)[A-Za-z0-9._\-]{6,}").unwrap(),
            Regex::new(r"sk-[A-Za-z0-9_\-]{8,}").unwrap(),
            Regex::new(r#"(?i)("api_key"\s*:\s*")[^"]+(")"#).unwrap(),
            Regex::new(r#"(?i)(Authorization['"]?\s*[:=]\s*['"]?Bearer\s+)[^\s'"]+"#).unwrap(),
        ]
    })
}

pub fn mask_sensitive_text(text: &str, explicit_secrets: &[String]) -> String {
    let mut masked = text.to_string();
    for secret in explicit_secrets {
        if secret.len() >= 6 {
            masked = masked.replace(secret, "***REDACTED***");
        }
    }
    let pats = secret_patterns();
    masked = pats[0].replace_all(&masked, "${1}***REDACTED***").into_owned();
    masked = pats[1].replace_all(&masked, "sk-***REDACTED***").into_owned();
    masked = pats[2]
        .replace_all(&masked, "${1}***REDACTED***${2}")
        .into_owned();
    masked = pats[3].replace_all(&masked, "${1}***REDACTED***").into_owned();
    masked
}

pub fn init_logging(logs_dir: &Path) -> Option<WorkerGuard> {
    let _ = std::fs::create_dir_all(logs_dir);
    let file_appender = tracing_appender::rolling::daily(logs_dir, "novelvoice.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);

    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,novelvoice=debug"));

    let _ = tracing_subscriber::registry()
        .with(env_filter)
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(RedactingMakeWriter { inner: non_blocking }),
        )
        .with(
            tracing_subscriber::fmt::layer()
                .with_target(false)
                .with_writer(RedactingMakeWriter { inner: io::stdout }),
        )
        .try_init();

    Some(guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_bearer_sk_and_explicit_secrets() {
        let s = r#"Authorization: Bearer secret_token_abc {"api_key": "my_secret_key"} sk-1234567890abcdef custom_tok_xyz"#;
        let out = mask_sensitive_text(s, &["custom_tok_xyz".to_string()]);
        assert!(!out.contains("secret_token_abc"));
        assert!(!out.contains("my_secret_key"));
        assert!(!out.contains("1234567890abcdef"));
        assert!(!out.contains("custom_tok_xyz"));
        assert!(out.contains("***REDACTED***"));
    }
}
