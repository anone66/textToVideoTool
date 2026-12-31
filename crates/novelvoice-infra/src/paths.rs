//! 便携目录探测、资源定位与安全写入探测（与 v1.x data/ 目录结构 100% 一致）。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

/// 校验路径分段 ID（project_id / chapter_id / character_id / prompt 名称），防止路径穿越与绝对路径注入。
pub fn validate_safe_id<'a>(id: &'a str, label: &str) -> Result<&'a str, String> {
    let trimmed = id.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(format!("非法 {label}：长度必须在 1~128 之间"));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(format!(
            "非法 {label}：仅允许 ASCII 字母、数字、下划线或连字符"
        ));
    }
    Ok(trimmed)
}

/// 生成同目录唯一临时文件路径（带 PID 与单调递增序号），避免并发写入冲突。
pub fn unique_temp_path(target: &Path, suffix: &str) -> PathBuf {
    let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let clean_suffix = suffix.trim_start_matches('.');
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp_name = if clean_suffix.is_empty() {
        format!(".{file_name}.{pid}.{seq}.tmp")
    } else {
        format!(".{file_name}.{pid}.{seq}.{clean_suffix}.tmp")
    };
    target.with_file_name(tmp_name)
}

/// 跨平台原子替换目标文件（兼容 Windows 下目标已存在时 `fs::rename` 报 AlreadyExists 的限制）。
pub fn replace_file_atomic(tmp: &Path, dst: &Path) -> io::Result<()> {
    match fs::rename(tmp, dst) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            #[cfg(windows)]
            {
                if dst.exists() {
                    let _ = fs::remove_file(dst);
                    if fs::rename(tmp, dst).is_ok() {
                        return Ok(());
                    }
                }
            }
            let _ = fs::remove_file(tmp);
            Err(first_err)
        }
    }
}

/// 去除 Windows `fs::canonicalize()` 产生的 `\\?\` 扩展路径前缀，避免 robocopy / PowerShell / 外部工具和 UI 路径异常。
pub fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(stripped);
    }
    path
}

fn canonicalize_clean(path: &Path) -> PathBuf {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_windows_verbatim_prefix(resolved)
}

fn is_writable_dir(path: &Path) -> bool {
    if fs::create_dir_all(path).is_err() {
        return false;
    }
    let probe = path.join(".write_probe");
    if fs::write(&probe, b"ok").is_err() {
        return false;
    }
    let _ = fs::remove_file(&probe);
    true
}

fn has_valid_resources(dir: &Path) -> bool {
    dir.join("config").join("fish_models.json").is_file()
}

#[cfg(unix)]
fn is_unix_system_install_dir(path: &Path) -> bool {
    matches!(
        path.to_str(),
        Some("/bin" | "/sbin" | "/usr/bin" | "/usr/sbin" | "/usr/local/bin" | "/usr/local/sbin")
    ) || path.starts_with("/usr/")
        || path.starts_with("/opt/")
}

fn is_system_install_layout(app_root: &Path, resources_dir: &Path) -> bool {
    #[cfg(unix)]
    {
        if is_unix_system_install_dir(app_root) {
            return true;
        }
        if has_valid_resources(resources_dir) && !resources_dir.starts_with(app_root) {
            return true;
        }
        false
    }
    #[cfg(windows)]
    {
        let _ = resources_dir;
        // NSIS 安装版在安装目录生成 uninstall.exe；便携版不含卸载程序
        app_root.join("uninstall.exe").is_file()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (app_root, resources_dir);
        false
    }
}

fn detect_resources_dir(app_root: &Path, resource_dir_hint: Option<&Path>) -> PathBuf {
    if let Some(hint) = resource_dir_hint {
        let nested = hint.join("resources");
        if has_valid_resources(&nested) {
            return canonicalize_clean(&nested);
        }
        if has_valid_resources(hint) {
            return canonicalize_clean(hint);
        }
    }

    let local = app_root.join("resources");
    if has_valid_resources(&local) {
        return local;
    }

    #[cfg(unix)]
    {
        let mut prefixes: Vec<PathBuf> = Vec::new();
        if let Some(parent) = app_root.parent() {
            prefixes.push(parent.to_path_buf());
        }
        for fixed in ["/usr", "/usr/local"] {
            let p = PathBuf::from(fixed);
            if !prefixes.contains(&p) {
                prefixes.push(p);
            }
        }
        const APP_RESOURCE_DIRS: &[&str] = &[
            "NovelVoice Studio",
            "novelvoice-studio",
            "novelvoice-desktop",
            "NovelVoice",
        ];
        for prefix in prefixes {
            for base in ["lib", "share"] {
                for name in APP_RESOURCE_DIRS {
                    let cand_nested = prefix.join(base).join(name).join("resources");
                    if has_valid_resources(&cand_nested) {
                        return canonicalize_clean(&cand_nested);
                    }
                    let cand_direct = prefix.join(base).join(name);
                    if has_valid_resources(&cand_direct) {
                        return canonicalize_clean(&cand_direct);
                    }
                }
            }
        }
    }

    local
}

fn detect_app_root() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        if has_valid_resources(&dir.join("resources")) || dir.join("resources").is_dir() {
            return dir.to_path_buf();
        }
        // 开发态：target/debug/NovelVoice -> 上溯找 resources/
        for ancestor in dir.ancestors() {
            if has_valid_resources(&ancestor.join("resources")) || ancestor.join("resources").is_dir()
            {
                return ancestor.to_path_buf();
            }
        }
        return dir.to_path_buf();
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

#[derive(Debug, Clone)]
pub struct PortablePaths {
    pub app_root: PathBuf,
    pub resources_dir: PathBuf,
    pub data_dir: PathBuf,
    pub is_portable_mode: bool,
}

impl PortablePaths {
    pub fn resolve(base_dir: Option<&Path>, force_data_dir: Option<&Path>) -> Self {
        Self::resolve_with_resource_dir(base_dir, force_data_dir, None)
    }

    pub fn resolve_with_resource_dir(
        base_dir: Option<&Path>,
        force_data_dir: Option<&Path>,
        resource_dir_hint: Option<&Path>,
    ) -> Self {
        let app_root = base_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(detect_app_root);
        let app_root = canonicalize_clean(&app_root);
        let resources_dir = detect_resources_dir(&app_root, resource_dir_hint);

        let paths = if let Some(forced) = force_data_dir {
            let _ = fs::create_dir_all(forced);
            let data_dir = canonicalize_clean(forced);
            Self {
                app_root,
                resources_dir,
                data_dir,
                is_portable_mode: true,
            }
        } else {
            let portable_data = app_root.join("data");
            let allow_portable = !is_system_install_layout(&app_root, &resources_dir);
            if allow_portable && is_writable_dir(&portable_data) {
                Self {
                    app_root,
                    resources_dir,
                    data_dir: portable_data,
                    is_portable_mode: true,
                }
            } else {
                let fallback_root = if cfg!(windows) {
                    std::env::var_os("LOCALAPPDATA")
                        .filter(|v| !v.is_empty())
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("."))
                } else {
                    std::env::var_os("XDG_DATA_HOME")
                        .filter(|v| !v.is_empty())
                        .map(PathBuf::from)
                        .or_else(|| {
                            std::env::var_os("HOME")
                                .filter(|v| !v.is_empty())
                                .map(|h| PathBuf::from(h).join(".local/share"))
                        })
                        .unwrap_or_else(|| PathBuf::from("."))
                };
                Self {
                    app_root,
                    resources_dir,
                    data_dir: fallback_root.join("NovelVoice").join("data"),
                    is_portable_mode: false,
                }
            }
        };

        paths.ensure_dirs();
        paths
    }

    pub fn config_file(&self) -> PathBuf {
        self.data_dir.join("config.json")
    }

    pub fn secrets_file(&self) -> PathBuf {
        self.data_dir.join("secrets.bin")
    }

    pub fn voices_file(&self) -> PathBuf {
        self.data_dir.join("voices.json")
    }

    pub fn global_dict_file(&self) -> PathBuf {
        self.data_dir.join("global_dict.json")
    }

    pub fn bgm_dir(&self) -> PathBuf {
        self.data_dir.join("bgm")
    }

    pub fn bgm_index_file(&self) -> PathBuf {
        self.bgm_dir().join("bgm_index.json")
    }

    pub fn prompts_dir(&self) -> PathBuf {
        self.data_dir.join("prompts")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    pub fn voice_samples_dir(&self) -> PathBuf {
        self.data_dir.join("cache").join("voice_samples")
    }

    pub fn projects_dir(&self) -> PathBuf {
        self.data_dir.join("projects")
    }

    pub fn project_dir(&self, project_id: &str) -> PathBuf {
        let safe = validate_safe_id(project_id, "project_id").unwrap_or("_invalid_project");
        self.projects_dir().join(safe)
    }

    pub fn safe_project_dir(&self, project_id: &str) -> Result<PathBuf, String> {
        let safe = validate_safe_id(project_id, "project_id")?;
        Ok(self.projects_dir().join(safe))
    }

    pub fn project_image_cache_dir(&self, project_id: &str) -> PathBuf {
        self.project_dir(project_id).join("cache").join("images")
    }

    pub fn project_character_images_dir(&self, project_id: &str) -> PathBuf {
        self.project_dir(project_id)
            .join("assets")
            .join("characters")
    }

    pub fn project_storyboard_images_dir(&self, project_id: &str, chapter_id: &str) -> PathBuf {
        let safe_ch = validate_safe_id(chapter_id, "chapter_id").unwrap_or("_invalid_chapter");
        self.project_dir(project_id)
            .join("assets")
            .join("storyboards")
            .join(safe_ch)
    }

    pub fn safe_project_storyboard_images_dir(
        &self,
        project_id: &str,
        chapter_id: &str,
    ) -> Result<PathBuf, String> {
        let pdir = self.safe_project_dir(project_id)?;
        let safe_ch = validate_safe_id(chapter_id, "chapter_id")?;
        Ok(pdir.join("assets").join("storyboards").join(safe_ch))
    }

    pub fn ensure_dirs(&self) {
        for dir in [
            self.data_dir.clone(),
            self.bgm_dir(),
            self.prompts_dir(),
            self.logs_dir(),
            self.voice_samples_dir(),
            self.projects_dir(),
        ] {
            let _ = fs::create_dir_all(dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn validate_safe_id_rejects_traversal_and_abs_paths() {
        assert!(validate_safe_id("prj_a1b2c3-01", "project_id").is_ok());
        assert!(validate_safe_id("", "project_id").is_err());
        assert!(validate_safe_id("../etc", "project_id").is_err());
        assert!(validate_safe_id("/tmp/evil", "project_id").is_err());
        assert!(validate_safe_id("a\\b", "project_id").is_err());
        assert!(validate_safe_id("bad id", "project_id").is_err());
    }

    #[test]
    fn resolve_keeps_portable_mode_for_writable_app_dir_with_local_resources() {
        let tmp = TempDir::new().unwrap();
        let res_cfg = tmp.path().join("resources").join("config");
        fs::create_dir_all(&res_cfg).unwrap();
        fs::write(res_cfg.join("fish_models.json"), r#"{"models":[]}"#).unwrap();

        let paths = PortablePaths::resolve_with_resource_dir(Some(tmp.path()), None, None);
        assert!(paths.is_portable_mode);
        assert_eq!(paths.resources_dir, canonicalize_clean(&tmp.path().join("resources")));
        assert_eq!(paths.data_dir, canonicalize_clean(&tmp.path().join("data")));
    }

    #[test]
    fn resolve_finds_bundled_resources_from_tauri_resource_dir_hint() {
        let tmp = TempDir::new().unwrap();
        let bin_dir = tmp.path().join("bin");
        let bundled_root = tmp.path().join("lib").join("NovelVoice Studio");
        let bundled_cfg = bundled_root.join("resources").join("config");
        let user_data = tmp.path().join("user_data");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&bundled_cfg).unwrap();
        fs::write(bundled_cfg.join("fish_models.json"), r#"{"models":[]}"#).unwrap();

        let paths = PortablePaths::resolve_with_resource_dir(
            Some(&bin_dir),
            Some(&user_data),
            Some(&bundled_root),
        );
        assert_eq!(
            paths.resources_dir,
            canonicalize_clean(&bundled_root.join("resources"))
        );
        assert_eq!(paths.data_dir, canonicalize_clean(&user_data));
    }

    #[cfg(unix)]
    #[test]
    fn resolve_disables_portable_mode_when_resources_live_outside_app_root() {
        let tmp = TempDir::new().unwrap();
        let bin_dir = tmp.path().join("usr_bin");
        let lib_dir = tmp.path().join("usr_lib").join("NovelVoice Studio");
        let res_cfg = lib_dir.join("resources").join("config");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&res_cfg).unwrap();
        fs::write(res_cfg.join("fish_models.json"), r#"{"models":[]}"#).unwrap();

        let paths = PortablePaths::resolve_with_resource_dir(Some(&bin_dir), None, Some(&lib_dir));
        assert!(!paths.is_portable_mode);
        assert!(!paths.data_dir.starts_with(&bin_dir));
        assert_eq!(
            paths.resources_dir,
            canonicalize_clean(&lib_dir.join("resources"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn detect_resources_dir_discovers_unix_lib_layout_without_hint() {
        let tmp = TempDir::new().unwrap();
        let bin_dir = tmp.path().join("bin");
        let res_cfg = tmp
            .path()
            .join("lib")
            .join("NovelVoice Studio")
            .join("resources")
            .join("config");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&res_cfg).unwrap();
        fs::write(res_cfg.join("fish_models.json"), r#"{"models":[]}"#).unwrap();

        let detected = detect_resources_dir(&bin_dir, None);
        assert_eq!(
            detected,
            canonicalize_clean(
                &tmp.path()
                    .join("lib")
                    .join("NovelVoice Studio")
                    .join("resources")
            )
        );
    }
}
