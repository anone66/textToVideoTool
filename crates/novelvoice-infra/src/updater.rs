//! 无损数据便携版程序更新器（在线 GitHub Releases / 自定义清单 + 本地 ZIP 包离线更新）。
//! 核心安全原则：严格排除并保护 `data/` 目录，防范 Zip Slip，校验 SHA-256。

use novelvoice_domain::{DEFAULT_RELEASES_PAGE_URL, DEFAULT_UPDATE_MANIFEST_URL, ProxySettings};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;
use thiserror::Error;

use crate::proxy::{ProxyTarget, resolve_proxy_for_target};

#[derive(Debug, Error)]
pub enum UpdateError {
    #[error("{0}")]
    Message(String),
    #[error("IO 错误：{0}")]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdatePlatform {
    WindowsPortable,
    WindowsInstaller,
    LinuxDeb,
}

impl UpdatePlatform {
    pub fn detect(is_portable_mode: bool) -> Self {
        #[cfg(windows)]
        {
            if is_portable_mode {
                Self::WindowsPortable
            } else {
                Self::WindowsInstaller
            }
        }
        #[cfg(not(windows))]
        {
            let _ = is_portable_mode;
            Self::LinuxDeb
        }
    }

    pub fn supports_in_app_zip_update(self) -> bool {
        matches!(self, Self::WindowsPortable)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub download_url: String,
    pub sha256: String,
    pub notes: String,
    pub html_url: String,
    #[serde(default)]
    pub asset_name: String,
    #[serde(default)]
    pub can_auto_apply: bool,
}

pub fn select_release_asset(
    assets: &[Value],
    platform: UpdatePlatform,
) -> Option<(String, String)> {
    let parsed: Vec<(String, String, String)> = assets
        .iter()
        .filter_map(|asset| {
            let raw_name = asset.get("name").and_then(Value::as_str)?.trim();
            let dl = asset
                .get("browser_download_url")
                .and_then(Value::as_str)?
                .trim();
            if raw_name.is_empty() || dl.is_empty() {
                return None;
            }
            let lower = raw_name.to_ascii_lowercase();
            if lower.ends_with(".sha256") || lower.ends_with(".sig") || lower.ends_with(".asc") {
                return None;
            }
            Some((raw_name.to_string(), dl.to_string(), lower))
        })
        .collect();

    let is_other_os = |lower: &str| {
        lower.contains("linux")
            || lower.contains("ubuntu")
            || lower.contains("macos")
            || lower.contains("darwin")
    };

    match platform {
        UpdatePlatform::WindowsPortable => {
            let mut fallback = None;
            for (name, dl, lower) in &parsed {
                if !lower.ends_with(".zip") || is_other_os(lower) {
                    continue;
                }
                if fallback.is_none() {
                    fallback = Some((name.clone(), dl.clone()));
                }
                if lower.contains("win") || lower.contains("portable") || lower.contains("novelvoice")
                {
                    return Some((name.clone(), dl.clone()));
                }
            }
            fallback
        }
        UpdatePlatform::WindowsInstaller => {
            let mut fallback_exe = None;
            let mut fallback_msi = None;
            let mut fallback_zip = None;
            for (name, dl, lower) in &parsed {
                if is_other_os(lower) {
                    continue;
                }
                if lower.ends_with(".exe") {
                    if lower.contains("setup")
                        || lower.contains("nsis")
                        || lower.contains("x64")
                        || lower.contains("win")
                    {
                        return Some((name.clone(), dl.clone()));
                    }
                    if fallback_exe.is_none() {
                        fallback_exe = Some((name.clone(), dl.clone()));
                    }
                } else if lower.ends_with(".msi") && fallback_msi.is_none() {
                    fallback_msi = Some((name.clone(), dl.clone()));
                } else if lower.ends_with(".zip") && fallback_zip.is_none() {
                    fallback_zip = Some((name.clone(), dl.clone()));
                }
            }
            fallback_exe.or(fallback_msi).or(fallback_zip)
        }
        UpdatePlatform::LinuxDeb => {
            let mut fallback_deb = None;
            for (name, dl, lower) in &parsed {
                if !lower.ends_with(".deb")
                    || lower.contains("arm64")
                    || lower.contains("aarch64")
                {
                    continue;
                }
                if lower.contains("amd64") || lower.contains("x86_64") {
                    return Some((name.clone(), dl.clone()));
                }
                if fallback_deb.is_none() {
                    fallback_deb = Some((name.clone(), dl.clone()));
                }
            }
            fallback_deb
        }
    }
}

fn version_part_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\d+").unwrap())
}

fn sha256_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b([0-9a-fA-F]{64})\b").unwrap())
}

fn github_web_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^https?://(?:www\.)?github\.com/([^/\s]+)/([^/\s]+?)(?:\.git)?(?:/releases(?:/(latest)|/tag/([^/\s?#]+))?)?/?(?:[?#].*)?$",
        )
        .unwrap()
    })
}

pub fn normalize_update_url(manifest_url: &str) -> String {
    let url = manifest_url.trim();
    if url.is_empty() {
        return DEFAULT_UPDATE_MANIFEST_URL.to_string();
    }
    if let Some(caps) = github_web_re().captures(url) {
        let owner = &caps[1];
        let repo = &caps[2];
        if let Some(tag) = caps.get(4) {
            return format!(
                "https://api.github.com/repos/{owner}/{repo}/releases/tags/{}",
                tag.as_str()
            );
        }
        return format!("https://api.github.com/repos/{owner}/{repo}/releases/latest");
    }
    url.to_string()
}

pub fn parse_version(ver: &str) -> Vec<u64> {
    let nums: Vec<u64> = version_part_re()
        .find_iter(ver)
        .filter_map(|m| m.as_str().parse::<u64>().ok())
        .collect();
    if nums.is_empty() { vec![0] } else { nums }
}

pub fn is_newer_version(latest: &str, current: &str) -> bool {
    let mut a = parse_version(latest);
    let mut b = parse_version(current);
    let width = a.len().max(b.len());
    a.resize(width, 0);
    b.resize(width, 0);
    a > b
}

fn build_client(proxy_settings: &ProxySettings, target_url: &str) -> Result<reqwest::Client, UpdateError> {
    let resolved = resolve_proxy_for_target(proxy_settings, ProxyTarget::Update, target_url);
    let builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(120))
        .user_agent("NovelVoice-Updater");
    let builder = resolved
        .apply_to_reqwest(builder)
        .map_err(UpdateError::Message)?;
    builder
        .build()
        .map_err(|e| UpdateError::Message(format!("初始化更新客户端失败：{e}")))
}

pub async fn check_remote_update(
    manifest_url: &str,
    current_version: &str,
    proxy_settings: &ProxySettings,
) -> Result<UpdateInfo, UpdateError> {
    check_remote_update_for_platform(
        manifest_url,
        current_version,
        proxy_settings,
        UpdatePlatform::detect(true),
    )
    .await
}

pub async fn check_remote_update_for_platform(
    manifest_url: &str,
    current_version: &str,
    proxy_settings: &ProxySettings,
    platform: UpdatePlatform,
) -> Result<UpdateInfo, UpdateError> {
    let url = normalize_update_url(manifest_url);
    let client = build_client(proxy_settings, &url)?;

    let resp = client
        .get(&url)
        .header("Accept", "application/vnd.github+json, application/json")
        .send()
        .await
        .map_err(|e| UpdateError::Message(format!("连接更新服务器失败：{e}")))?;

    let mut data: Value = if resp.status().as_u16() == 404 && url.trim_end_matches('/').ends_with("/releases/latest") {
        let fallback_url = format!(
            "{}?per_page=1",
            url.trim_end_matches('/').trim_end_matches("/latest")
        );
        let fb = client
            .get(&fallback_url)
            .header("Accept", "application/vnd.github+json, application/json")
            .send()
            .await
            .map_err(|e| UpdateError::Message(format!("查询 GitHub Releases 失败：{e}")))?;
        if !fb.status().is_success() {
            return Err(UpdateError::Message(
                "官方仓库暂未发布正式 Release 版本，请稍后再试或导入本地更新包。".to_string(),
            ));
        }
        let arr: Value = fb
            .json()
            .await
            .map_err(|e| UpdateError::Message(format!("更新清单解析失败：{e}")))?;
        arr.as_array()
            .and_then(|v| v.first())
            .cloned()
            .ok_or_else(|| UpdateError::Message("官方仓库暂未发布任何 Release 版本。".to_string()))?
    } else {
        if resp.status().as_u16() == 403 {
            return Err(UpdateError::Message(
                "GitHub API 请求达到频率限制（HTTP 403），请稍后再试或手动下载便携包更新。".to_string(),
            ));
        }
        if !resp.status().is_success() {
            return Err(UpdateError::Message(format!(
                "更新服务器返回错误（HTTP {}）",
                resp.status().as_u16()
            )));
        }
        resp.json()
            .await
            .map_err(|e| UpdateError::Message(format!("更新清单不是合法 JSON：{e}")))?
    };

    if let Some(arr) = data.as_array() {
        data = arr
            .first()
            .cloned()
            .ok_or_else(|| UpdateError::Message("更新清单为空，未找到可下载的发布版本。".to_string()))?;
    }

    let obj = data
        .as_object()
        .ok_or_else(|| UpdateError::Message("更新清单格式无效：根节点必须是 JSON 对象。".to_string()))?;

    // GitHub Releases 格式
    if obj.contains_key("tag_name") && !obj.contains_key("version") {
        let latest = obj
            .get("tag_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim_start_matches(['v', 'V'])
            .to_string();

        let assets = obj
            .get("assets")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let (selected_name, download_url) =
            select_release_asset(&assets, platform).unwrap_or_default();
        let can_auto_apply = platform.supports_in_app_zip_update()
            && !download_url.is_empty()
            && selected_name.to_ascii_lowercase().ends_with(".zip");

        let mut sha256_hex = String::new();
        if !selected_name.is_empty() {
            let target_sha = format!("{selected_name}.sha256").to_ascii_lowercase();
            if let Some(sha_url) = assets.iter().find_map(|a| {
                let n = a.get("name").and_then(Value::as_str)?;
                if n.to_ascii_lowercase() == target_sha {
                    a.get("browser_download_url").and_then(Value::as_str)
                } else {
                    None
                }
            })
                && let Ok(r) = client.get(sha_url).send().await
                    && r.status().is_success()
                        && let Ok(txt) = r.text().await
                            && let Some(cap) = sha256_re().captures(&txt) {
                                sha256_hex = cap[1].to_ascii_lowercase();
                            }
        }

        let notes: String = obj
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(1000)
            .collect();
        let html_url = obj
            .get("html_url")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_RELEASES_PAGE_URL)
            .to_string();

        return Ok(UpdateInfo {
            current_version: current_version.to_string(),
            latest_version: if latest.is_empty() {
                current_version.to_string()
            } else {
                latest.clone()
            },
            has_update: is_newer_version(&latest, current_version),
            download_url,
            sha256: sha256_hex,
            notes,
            html_url,
            asset_name: selected_name,
            can_auto_apply,
        });
    }

    // 自定义 JSON 清单
    let latest = obj
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_start_matches(['v', 'V'])
        .to_string();
    if latest.is_empty() {
        return Err(UpdateError::Message("更新清单缺少 version 字段。".to_string()));
    }
    let download_url = obj
        .get("download_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let asset_name = download_url
        .rsplit('/')
        .next()
        .unwrap_or("")
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_string();
    let can_auto_apply = platform.supports_in_app_zip_update()
        && !download_url.is_empty()
        && asset_name.to_ascii_lowercase().ends_with(".zip");
    Ok(UpdateInfo {
        current_version: current_version.to_string(),
        latest_version: latest.clone(),
        has_update: is_newer_version(&latest, current_version),
        download_url,
        sha256: obj
            .get("sha256")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase(),
        notes: obj
            .get("notes")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(1000)
            .collect(),
        html_url: obj
            .get("html_url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        asset_name,
        can_auto_apply,
    })
}

/// 通过当前代理配置下载在线更新 ZIP，并在提供 SHA-256 时强制校验文件完整性。
pub async fn download_update_zip(
    download_url: &str,
    expected_sha256: &str,
    dest_zip: &Path,
    proxy_settings: &ProxySettings,
) -> Result<PathBuf, UpdateError> {
    let url = download_url.trim();
    if url.is_empty() {
        return Err(UpdateError::Message(
            "当前发布版本未提供便携版 ZIP 下载地址，请前往 GitHub Release 页面手动下载。".to_string(),
        ));
    }
    let parsed_url = reqwest::Url::parse(url)
        .map_err(|e| UpdateError::Message(format!("更新包下载地址格式无效：{e}")))?;
    let is_local_http = parsed_url.scheme() == "http"
        && matches!(parsed_url.host_str(), Some("127.0.0.1" | "localhost"));
    if parsed_url.scheme() != "https" && !is_local_http {
        return Err(UpdateError::Message(
            "出于安全考虑，在线更新仅允许 HTTPS 下载地址。".to_string(),
        ));
    }

    let exp = expected_sha256.trim().to_ascii_lowercase();
    if exp.len() != 64 || !exp.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(UpdateError::Message(
            "缺少有效的 64 位 SHA-256 校验值，已拒绝在线自动安装（可前往 Release 页面手动核验后使用本地更新包）。"
                .to_string(),
        ));
    }

    let resolved = resolve_proxy_for_target(proxy_settings, ProxyTarget::Update, url);
    let builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(300))
        .user_agent("NovelVoice-Updater");
    let builder = resolved
        .apply_to_reqwest(builder)
        .map_err(UpdateError::Message)?;
    let client = builder
        .build()
        .map_err(|e| UpdateError::Message(format!("初始化更新下载客户端失败：{e}")))?;

    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| UpdateError::Message(format!("下载更新包失败（请检查网络或代理）：{e}")))?;

    if !resp.status().is_success() {
        return Err(UpdateError::Message(format!(
            "下载更新包失败（HTTP {}）",
            resp.status().as_u16()
        )));
    }

    let bytes = resp
        .bytes()
        .await
        .map_err(|e| UpdateError::Message(format!("读取更新包数据失败：{e}")))?;
    if bytes.len() < 1024 {
        return Err(UpdateError::Message(
            "下载的更新包体积异常过小，已中止更新。".to_string(),
        ));
    }
    const MAX_DOWNLOAD_ZIP_BYTES: usize = 256 * 1024 * 1024;
    if bytes.len() > MAX_DOWNLOAD_ZIP_BYTES {
        return Err(UpdateError::Message(
            "下载的更新包体积超出安全上限（256 MB），已中止更新。".to_string(),
        ));
    }

    let actual = hex::encode(Sha256::digest(&bytes));
    if actual != exp {
        let exp_short: String = exp.chars().take(12).collect();
        let act_short: String = actual.chars().take(12).collect();
        return Err(UpdateError::Message(format!(
            "在线更新包 SHA-256 校验失败（期望 {exp_short}...，实际 {act_short}...），已终止安装。"
        )));
    }

    if let Some(parent) = dest_zip.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(dest_zip, &bytes)?;
    Ok(dest_zip.to_path_buf())
}

fn is_valid_program_root(root: &Path) -> bool {
    root.join("NovelVoice.exe").is_file()
        || root.join("NovelVoice").is_file()
        || root.join("resources").is_dir()
        || root.join("src").join("novelvoice").is_dir()
}

fn sanitize_zip_relpath(raw: &str) -> Result<PathBuf, UpdateError> {
    let norm = raw.replace('\\', "/");
    if norm.is_empty() || norm.starts_with('/') {
        return Err(UpdateError::Message(format!("更新包包含非法路径：{raw}")));
    }
    let mut out = PathBuf::new();
    for comp in Path::new(&norm).components() {
        match comp {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return Err(UpdateError::Message(format!("更新包包含路径穿越：{raw}"))),
        }
    }
    Ok(out)
}

/// 安全解压更新 ZIP 到暂存目录，防范 Zip Slip，剥离 `data/` 并校验程序主体存在。
pub fn stage_update_zip(zip_path: &Path, staging_dir: &Path) -> Result<PathBuf, UpdateError> {
    stage_update_zip_inner(zip_path, staging_dir, 0)
}

fn stage_update_zip_inner(zip_path: &Path, staging_dir: &Path, depth: u8) -> Result<PathBuf, UpdateError> {
    if depth > 2 {
        return Err(UpdateError::Message("更新包嵌套压缩层级过深。".to_string()));
    }
    if !zip_path.is_file() {
        return Err(UpdateError::Message(format!("找不到更新包：{}", zip_path.display())));
    }
    if staging_dir.exists() {
        let _ = fs::remove_dir_all(staging_dir);
    }
    fs::create_dir_all(staging_dir)?;

    let file = File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|_| UpdateError::Message("所选文件不是有效的 ZIP 更新压缩包。".to_string()))?;

    const MAX_ZIP_ENTRIES: usize = 2_000;
    const MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(UpdateError::Message(format!(
            "更新包条目数超出安全上限（{} > {}），已中止解压。",
            archive.len(),
            MAX_ZIP_ENTRIES
        )));
    }
    let mut total_extracted: u64 = 0;

    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|e| UpdateError::Message(format!("读取更新包条目失败：{e}")))?;
        let rel = sanitize_zip_relpath(entry.name())?;
        if rel.as_os_str().is_empty() {
            continue;
        }
        let target = staging_dir.join(&rel);
        if entry.is_dir() || entry.name().ends_with('/') {
            fs::create_dir_all(&target)?;
        } else {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let remaining = MAX_ZIP_UNCOMPRESSED_BYTES.saturating_sub(total_extracted);
            let mut limited = entry.take(remaining.saturating_add(1));
            let mut out = File::create(&target)?;
            let copied = io::copy(&mut limited, &mut out)?;
            total_extracted = total_extracted.saturating_add(copied);
            if total_extracted > MAX_ZIP_UNCOMPRESSED_BYTES {
                let _ = fs::remove_dir_all(staging_dir);
                return Err(UpdateError::Message(
                    "更新包解压总大小超出安全上限（512 MB），已中止解压。".to_string(),
                ));
            }
        }
    }

    // 剥离单目录外包（如 NovelVoice/NovelVoice.exe -> NovelVoice/）
    let mut content_root = staging_dir.to_path_buf();
    for _ in 0..4 {
        if is_valid_program_root(&content_root) {
            break;
        }
        let entries: Vec<PathBuf> = fs::read_dir(&content_root)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()) != Some("__MACOSX"))
            .collect();
        if entries.len() == 1 && entries[0].is_dir() {
            content_root = entries[0].clone();
        } else {
            break;
        }
    }

    // 兼容 GitHub Actions 双层 Artifact ZIP
    if !is_valid_program_root(&content_root) {
        if let Some(nested) = find_nested_zip(&content_root) {
            verify_companion_sha256(&nested)?;
            let inner_stage = staging_dir.join(format!("_inner_stage_{}", depth + 1));
            return stage_update_zip_inner(&nested, &inner_stage, depth + 1);
        }
        return Err(UpdateError::Message(
            "更新包结构无效：未找到 NovelVoice.exe 或程序资源目录，已终止更新以保护现有安装。".to_string(),
        ));
    }

    // 双重保险：提前清除暂存目录内任何 data/
    let data_dir = content_root.join("data");
    if data_dir.exists() {
        let _ = fs::remove_dir_all(&data_dir);
    }

    Ok(content_root)
}

fn find_nested_zip(root: &Path) -> Option<PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    let mut candidates = Vec::new();
    while let Some(dir) = stack.pop() {
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.file_name().and_then(|n| n.to_str()) == Some("__MACOSX") {
                    continue;
                }
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("zip")) {
                    candidates.push(p);
                }
            }
        }
    }
    candidates.sort_by_key(|p| {
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let pri = if name.contains("novelvoice") || name.contains("portable") || name.contains("win") {
            0
        } else {
            1
        };
        (pri, p.components().count(), name)
    });
    candidates.into_iter().next()
}

fn verify_companion_sha256(zip_file: &Path) -> Result<(), UpdateError> {
    let Some(fname) = zip_file.file_name().and_then(|n| n.to_str()) else {
        return Ok(());
    };
    let sha_file = zip_file.with_file_name(format!("{fname}.sha256"));
    if !sha_file.is_file() {
        return Ok(());
    }
    let text = fs::read_to_string(&sha_file)?;
    let Some(cap) = sha256_re().captures(&text) else {
        return Ok(());
    };
    let expected = cap[1].to_ascii_lowercase();
    let mut fp = File::open(zip_file)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = fp.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual = hex::encode(hasher.finalize());
    if actual != expected {
        return Err(UpdateError::Message(format!(
            "更新包 SHA-256 校验失败（期望 {}...，实际 {}...）",
            &expected[..12],
            &actual[..12]
        )));
    }
    Ok(())
}

/// 就地替换非 data/ 的程序文件。
pub fn apply_staged_update_in_place(staged_root: &Path, app_root: &Path) -> Result<Vec<String>, UpdateError> {
    fs::create_dir_all(app_root)?;
    let mut updated = Vec::new();
    for entry in fs::read_dir(staged_root)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.eq_ignore_ascii_case("data") {
            continue;
        }
        let src = entry.path();
        let dst = app_root.join(&name);
        if src.is_dir() {
            copy_dir_recursive(&src, &dst)?;
        } else {
            fs::copy(&src, &dst)?;
        }
        updated.push(name);
    }
    Ok(updated)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let s = entry.path();
        let d = dst.join(entry.file_name());
        if s.is_dir() {
            copy_dir_recursive(&s, &d)?;
        } else {
            fs::copy(&s, &d)?;
        }
    }
    Ok(())
}

fn clean_windows_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let cleaned = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        stripped.to_string()
    } else {
        raw.into_owned()
    };
    cleaned.trim_end_matches(['\\', '/']).to_string()
}

fn ps_single_quote(s: &str) -> String {
    let mut escaped = String::with_capacity(s.len() + 2);
    escaped.push('\'');
    for ch in s.chars() {
        match ch {
            // PowerShell 将 ASCII 单引号与 Unicode 弯引号均视作单引号分隔符
            '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => {
                escaped.push(ch);
                escaped.push(ch);
            }
            '\r' | '\n' | '\0' => {}
            _ => escaped.push(ch),
        }
    }
    escaped.push('\'');
    escaped
}

/// 生成 Windows 静默后台无损更新 PowerShell 脚本：
/// - 彻底去除 `\\?\` 扩展路径前缀，完整支持中文/空格/特殊字符路径；
/// - 轮询等待旧进程退出，带重命名兜底与最多 20 秒文件锁重试，可靠替换 `NovelVoice.exe` 与 `resources/`；
/// - 严格跳过顶层 `data/` 目录；记录更新日志至 `data/logs/updater.log`；
/// - 校验新程序替换完成后自动重启并清理临时目录。
pub fn write_windows_deferred_update_script(
    staged_root: &Path,
    app_root: &Path,
    pid: u32,
    cleanup_dir: &Path,
    relaunch_exe: bool,
) -> Result<PathBuf, UpdateError> {
    let script_path = std::env::temp_dir().join(format!("novelvoice_update_{pid}.ps1"));
    let src_arg = clean_windows_path(staged_root);
    let dst_arg = clean_windows_path(app_root);
    let cleanup_arg = clean_windows_path(cleanup_dir);
    let exe_arg = format!(r"{dst_arg}\NovelVoice.exe");
    let log_arg = format!(r"{dst_arg}\data\logs\updater.log");

    let relaunch_flag = if relaunch_exe { "$true" } else { "$false" };

    let script = format!(
r#"$ErrorActionPreference = 'Stop'
$targetPid = {pid}
$srcRoot = {src_q}
$dstRoot = {dst_q}
$cleanupDir = {cleanup_q}
$exePath = {exe_q}
$logPath = {log_q}
$relaunch = {relaunch_flag}

function Write-Log([string]$msg) {{
    try {{
        $logDir = Split-Path -Parent $logPath
        if ($logDir -and -not (Test-Path -LiteralPath $logDir)) {{
            New-Item -ItemType Directory -Force -Path $logDir | Out-Null
        }}
        $ts = Get-Date -Format 'yyyy-MM-dd HH:mm:ss'
        Add-Content -LiteralPath $logPath -Value "[$ts] $msg" -Encoding UTF8
    }} catch {{}}
}}

function Copy-FileWithRetry([string]$srcFile, [string]$dstFile) {{
    $parent = Split-Path -Parent $dstFile
    if ($parent -and -not (Test-Path -LiteralPath $parent)) {{
        New-Item -ItemType Directory -Force -Path $parent | Out-Null
    }}
    $expectedLen = (Get-Item -LiteralPath $srcFile).Length
    for ($attempt = 1; $attempt -le 40; $attempt++) {{
        try {{
            Copy-Item -LiteralPath $srcFile -Destination $dstFile -Force
            if ((Test-Path -LiteralPath $dstFile) -and ((Get-Item -LiteralPath $dstFile).Length -eq $expectedLen)) {{
                return $true
            }}
        }} catch {{
            # 若目标 EXE 仍被杀软/WebView2 短暂占用，尝试改名腾位后重新复制
            try {{
                if (Test-Path -LiteralPath $dstFile) {{
                    $bak = "$dstFile.old"
                    if (Test-Path -LiteralPath $bak) {{
                        Remove-Item -LiteralPath $bak -Force -ErrorAction SilentlyContinue
                    }}
                    Move-Item -LiteralPath $dstFile -Destination $bak -Force -ErrorAction SilentlyContinue
                    Copy-Item -LiteralPath $srcFile -Destination $dstFile -Force
                    if ((Test-Path -LiteralPath $dstFile) -and ((Get-Item -LiteralPath $dstFile).Length -eq $expectedLen)) {{
                        Remove-Item -LiteralPath $bak -Force -ErrorAction SilentlyContinue
                        return $true
                    }}
                }}
            }} catch {{}}
        }}
        Start-Sleep -Milliseconds 500
    }}
    return $false
}}

Write-Log "Updater started. PID=$targetPid, src=$srcRoot, dst=$dstRoot"

# 规范化源路径为 .NET 完整路径，防止 Windows 8.3 短路径（如 ADMINI~1）导致 Substring 截断错位
$srcRoot = (Get-Item -LiteralPath $srcRoot).FullName.TrimEnd('\', '/')
if (-not (Test-Path -LiteralPath $dstRoot)) {{
    New-Item -ItemType Directory -Force -Path $dstRoot | Out-Null
}}
$dstRoot = (Get-Item -LiteralPath $dstRoot).FullName.TrimEnd('\', '/')
$exePath = Join-Path $dstRoot 'NovelVoice.exe'

# 1. 等待主程序进程完全退出（最长 30 秒）
for ($i = 0; $i -lt 120; $i++) {{
    $proc = Get-Process -Id $targetPid -ErrorAction SilentlyContinue
    if (-not $proc) {{ break }}
    Start-Sleep -Milliseconds 250
}}
Start-Sleep -Milliseconds 500

# 2. 递归复制除顶层 data/ 之外的全部程序文件
$failedCount = 0
$copiedCount = 0
try {{
    $topItems = Get-ChildItem -LiteralPath $srcRoot -Force
    foreach ($item in $topItems) {{
        if ($item.Name -ieq 'data') {{
            Write-Log "Skipped protected directory: data"
            continue
        }}
        if ($item.PSIsContainer) {{
            $files = Get-ChildItem -LiteralPath $item.FullName -File -Recurse -Force
            foreach ($f in $files) {{
                $rel = $f.FullName.Substring($srcRoot.Length).TrimStart('\', '/')
                $dest = Join-Path $dstRoot $rel
                if (Copy-FileWithRetry $f.FullName $dest) {{
                    $copiedCount++
                }} else {{
                    $failedCount++
                    Write-Log "FAILED to copy: $rel"
                }}
            }}
        }} else {{
            $dest = Join-Path $dstRoot $item.Name
            if (Copy-FileWithRetry $item.FullName $dest) {{
                $copiedCount++
            }} else {{
                $failedCount++
                Write-Log "FAILED to copy: $($item.Name)"
            }}
        }}
    }}
}} catch {{
    $failedCount++
    Write-Log "Updater exception: $($_.Exception.Message)"
}}

Write-Log "Copy finished: copied=$copiedCount, failed=$failedCount"

# 3. 清理暂存目录与旧备份
try {{
    $oldExe = "$exePath.old"
    if (Test-Path -LiteralPath $oldExe) {{
        Remove-Item -LiteralPath $oldExe -Force -ErrorAction SilentlyContinue
    }}
    if ($cleanupDir -and (Test-Path -LiteralPath $cleanupDir)) {{
        Remove-Item -LiteralPath $cleanupDir -Recurse -Force -ErrorAction SilentlyContinue
    }}
}} catch {{}}

# 4. 自动启动新版程序
if ($relaunch -and (Test-Path -LiteralPath $exePath)) {{
    Write-Log "Relaunching $exePath"
    Start-Process -FilePath $exePath -WorkingDirectory $dstRoot
}}

# 5. 自清理更新脚本
try {{
    Remove-Item -LiteralPath $MyInvocation.MyCommand.Path -Force -ErrorAction SilentlyContinue
}} catch {{}}
"#,
        pid = pid,
        src_q = ps_single_quote(&src_arg),
        dst_q = ps_single_quote(&dst_arg),
        cleanup_q = ps_single_quote(&cleanup_arg),
        exe_q = ps_single_quote(&exe_arg),
        log_q = ps_single_quote(&log_arg),
        relaunch_flag = relaunch_flag,
    );

    // 写入 UTF-8 with BOM，确保 Windows PowerShell 5.1 正确解析中文路径与注释
    let mut fp = File::create(&script_path)?;
    fp.write_all(&[0xEF, 0xBB, 0xBF])?;
    let crlf = script.replace("\r\n", "\n").replace('\n', "\r\n");
    fp.write_all(crlf.as_bytes())?;
    Ok(script_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use zip::write::SimpleFileOptions;

    #[test]
    fn compares_versions_and_normalizes_github_urls() {
        assert!(is_newer_version("2.0.0", "1.0.10"));
        assert!(!is_newer_version("1.0.10", "1.0.10"));
        assert_eq!(
            normalize_update_url("https://github.com/anone66/textToVideoTool/releases"),
            "https://api.github.com/repos/anone66/textToVideoTool/releases/latest"
        );
    }

    #[test]
    fn stages_zip_and_strictly_protects_data_dir() {
        let tmp = TempDir::new().unwrap();
        let zip_path = tmp.path().join("update.zip");
        let fp = File::create(&zip_path).unwrap();
        let mut zw = zip::ZipWriter::new(fp);
        let opts = SimpleFileOptions::default();
        zw.start_file("NovelVoice/NovelVoice.exe", opts).unwrap();
        zw.write_all(b"new-exe-binary").unwrap();
        zw.start_file("NovelVoice/data/config.json", opts).unwrap();
        zw.write_all(b"malicious-overwrite").unwrap();
        zw.finish().unwrap();

        let stage = tmp.path().join("stage");
        let staged_root = stage_update_zip(&zip_path, &stage).unwrap();
        assert!(staged_root.join("NovelVoice.exe").is_file());
        assert!(!staged_root.join("data").exists());

        let app_root = tmp.path().join("app");
        fs::create_dir_all(app_root.join("data")).unwrap();
        fs::write(app_root.join("data/config.json"), b"user-real-data").unwrap();
        let updated = apply_staged_update_in_place(&staged_root, &app_root).unwrap();
        assert_eq!(updated, vec!["NovelVoice.exe"]);
        assert_eq!(
            fs::read_to_string(app_root.join("data/config.json")).unwrap(),
            "user-real-data"
        );
    }

    #[test]
    fn windows_update_script_strips_verbatim_prefix_and_protects_data() {
        let staged = Path::new(r"\\?\C:\Users\demo\AppData\Local\Temp\nv_stage_1\NovelVoice");
        let app = Path::new(r"\\?\D:\工具\NovelVoice\");
        let cleanup = Path::new(r"\\?\C:\Users\demo\AppData\Local\Temp\nv_stage_1");
        let script = write_windows_deferred_update_script(staged, app, 424242, cleanup, true)
            .expect("should write ps1 script");
        let bytes = fs::read(&script).unwrap();
        let _ = fs::remove_file(&script);
        // UTF-8 BOM
        assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF]);
        let content = String::from_utf8(bytes[3..].to_vec()).unwrap();
        assert!(!content.contains(r"\\?\"));
        assert!(content.contains(r"'D:\工具\NovelVoice'"));
        assert!(content.contains(r"'D:\工具\NovelVoice\NovelVoice.exe'"));
        assert!(content.contains("-ieq 'data'"));
    }

    #[test]
    fn ps_single_quote_escapes_unicode_smart_quotes() {
        let quoted = ps_single_quote("C:\\demo‘test’path'1\n2");
        assert!(quoted.contains("‘‘"));
        assert!(quoted.contains("’’"));
        assert!(quoted.contains("''"));
        assert!(!quoted.contains('\n'));
    }

    #[tokio::test]
    async fn download_update_zip_enforces_https_and_sha256() {
        let tmp = TempDir::new().unwrap();
        let dest = tmp.path().join("pkg.zip");
        let proxy = ProxySettings::default();
        let fake_sha = "a".repeat(64);

        let err_http = download_update_zip("http://example.com/app.zip", &fake_sha, &dest, &proxy)
            .await
            .unwrap_err();
        assert!(err_http.to_string().contains("HTTPS"));

        let err_sha = download_update_zip("https://example.com/app.zip", "", &dest, &proxy)
            .await
            .unwrap_err();
        assert!(err_sha.to_string().contains("SHA-256"));
    }

    #[test]
    fn selects_platform_specific_release_assets_without_cross_os_mismatch() {
        let assets = vec![
            serde_json::json!({
                "name": "NovelVoice-win64-portable.zip",
                "browser_download_url": "https://example.com/NovelVoice-win64-portable.zip"
            }),
            serde_json::json!({
                "name": "NovelVoice-win64-portable.zip.sha256",
                "browser_download_url": "https://example.com/NovelVoice-win64-portable.zip.sha256"
            }),
            serde_json::json!({
                "name": "NovelVoice Studio_2.2.0_x64-setup.exe",
                "browser_download_url": "https://example.com/NovelVoice-setup.exe"
            }),
            serde_json::json!({
                "name": "NovelVoice-Studio_2.2.0_amd64.deb",
                "browser_download_url": "https://example.com/NovelVoice-Studio_2.2.0_amd64.deb"
            }),
            serde_json::json!({
                "name": "NovelVoice-Studio_2.2.0_amd64.deb.sha256",
                "browser_download_url": "https://example.com/NovelVoice-Studio_2.2.0_amd64.deb.sha256"
            }),
        ];

        let win_portable = select_release_asset(&assets, UpdatePlatform::WindowsPortable).unwrap();
        assert_eq!(win_portable.0, "NovelVoice-win64-portable.zip");
        assert!(UpdatePlatform::WindowsPortable.supports_in_app_zip_update());

        let win_inst = select_release_asset(&assets, UpdatePlatform::WindowsInstaller).unwrap();
        assert_eq!(win_inst.0, "NovelVoice Studio_2.2.0_x64-setup.exe");
        assert!(!UpdatePlatform::WindowsInstaller.supports_in_app_zip_update());

        let linux_deb = select_release_asset(&assets, UpdatePlatform::LinuxDeb).unwrap();
        assert_eq!(linux_deb.0, "NovelVoice-Studio_2.2.0_amd64.deb");
        assert!(!UpdatePlatform::LinuxDeb.supports_in_app_zip_update());

        // Linux client must NEVER pick a Windows .zip when no .deb exists
        let win_only = vec![serde_json::json!({
            "name": "NovelVoice-win64-portable.zip",
            "browser_download_url": "https://example.com/NovelVoice-win64-portable.zip"
        })];
        assert!(select_release_asset(&win_only, UpdatePlatform::LinuxDeb).is_none());
    }
}
