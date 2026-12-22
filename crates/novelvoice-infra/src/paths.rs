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

fn detect_app_root() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent() {
            if dir.join("resources").is_dir() {
                return dir.to_path_buf();
            }
            // 开发态：target/debug/NovelVoice -> 上溯找 resources/
            for ancestor in dir.ancestors() {
                if ancestor.join("resources").is_dir() {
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
        let app_root = base_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(detect_app_root);
        let app_root = canonicalize_clean(&app_root);
        let resources_dir = app_root.join("resources");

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
            if is_writable_dir(&portable_data) {
                Self {
                    app_root,
                    resources_dir,
                    data_dir: portable_data,
                    is_portable_mode: true,
                }
            } else {
                let fallback_root = if cfg!(windows) {
                    std::env::var_os("LOCALAPPDATA")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("."))
                } else {
                    std::env::var_os("XDG_DATA_HOME")
                        .map(PathBuf::from)
                        .or_else(|| {
                            std::env::var_os("HOME")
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

    #[test]
    fn validate_safe_id_rejects_traversal_and_abs_paths() {
        assert!(validate_safe_id("prj_a1b2c3-01", "project_id").is_ok());
        assert!(validate_safe_id("", "project_id").is_err());
        assert!(validate_safe_id("../etc", "project_id").is_err());
        assert!(validate_safe_id("/tmp/evil", "project_id").is_err());
        assert!(validate_safe_id("a\\b", "project_id").is_err());
        assert!(validate_safe_id("bad id", "project_id").is_err());
    }
}
