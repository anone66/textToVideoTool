//! 便携目录探测、资源定位与安全写入探测（与 v1.x data/ 目录结构 100% 一致）。

use std::fs;
use std::path::{Path, PathBuf};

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
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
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
        self.projects_dir().join(project_id)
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
        self.project_dir(project_id)
            .join("assets")
            .join("storyboards")
            .join(chapter_id)
    }

    pub fn ensure_dirs(&self) {
        for dir in [
            self.data_dir.clone(),
            self.bgm_dir(),
            self.prompts_dir(),
            self.logs_dir(),
            self.projects_dir(),
        ] {
            let _ = fs::create_dir_all(dir);
        }
    }
}
