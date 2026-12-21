//! 单句音频内容寻址缓存（SHA-256），与 v1.x Python `cache.py` 哈希算法字节级一致，
//! 确保老项目已合成的语音片段 100% 命中复用。

use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ClipCacheKeyInput<'a> {
    pub rendered_text: &'a str,
    pub reference_id: &'a str,
    pub fish_model: &'a str,
    pub speed: f64,
    pub volume_db: f64,
    pub latency: &'a str,
    pub normalize: bool,
    pub audio_format: &'a str,
    pub mp3_bitrate: u32,
    pub sample_rate: u32,
    pub dict_hash: &'a str,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
}

pub fn compute_clip_cache_key(input: &ClipCacheKeyInput<'_>) -> String {
    let mut parts = vec![
        input.rendered_text.to_string(),
        input.reference_id.to_string(),
        input.fish_model.to_string(),
        format!(
            "{:.2}:{:.1}:{}:{}",
            input.speed,
            input.volume_db,
            input.latency,
            if input.normalize { 1 } else { 0 }
        ),
        format!(
            "{}:{}:{}",
            input.audio_format, input.mp3_bitrate, input.sample_rate
        ),
        input.dict_hash.to_string(),
    ];

    if input.temperature.is_some() || input.top_p.is_some() {
        let t_val = input.temperature.unwrap_or(0.65);
        let p_val = input.top_p.unwrap_or(0.70);
        parts.push(format!("t={t_val:.2}:p={p_val:.2}"));
    }

    let raw = parts.join("|");
    let mut hasher = Sha256::new();
    hasher.update(raw.as_bytes());
    hex::encode(hasher.finalize())
}

#[derive(Debug, Clone)]
pub struct ClipCache {
    pub cache_root: PathBuf,
}

impl ClipCache {
    pub fn open(cache_root: impl AsRef<Path>) -> Self {
        let root = cache_root.as_ref().to_path_buf();
        let _ = fs::create_dir_all(&root);
        Self { cache_root: root }
    }

    pub fn path_for(&self, cache_key: &str, ext: &str) -> PathBuf {
        let prefix = &cache_key[..cache_key.len().min(2)];
        let clean_ext = ext.trim_start_matches('.');
        self.cache_root
            .join(prefix)
            .join(format!("{cache_key}.{clean_ext}"))
    }

    pub fn get(&self, cache_key: &str, ext: &str) -> Option<PathBuf> {
        let path = self.path_for(cache_key, ext);
        let meta = fs::metadata(&path).ok()?;
        if meta.is_file() && meta.len() > 0 {
            Some(path)
        } else {
            None
        }
    }

    pub fn put_bytes(&self, cache_key: &str, audio_bytes: &[u8], ext: &str) -> std::io::Result<PathBuf> {
        let path = self.path_for(cache_key, ext);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let clean_ext = ext.trim_start_matches('.');
        let tmp = path.with_extension(format!("{clean_ext}.tmp"));
        fs::write(&tmp, audio_bytes)?;
        fs::rename(&tmp, &path)?;
        Ok(path)
    }

    pub fn delete(&self, cache_key: &str, ext: &str) {
        let _ = fs::remove_file(self.path_for(cache_key, ext));
    }

    pub fn total_size_bytes(&self) -> u64 {
        fn walk(dir: &Path) -> u64 {
            let Ok(entries) = fs::read_dir(dir) else {
                return 0;
            };
            let mut sum = 0u64;
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    sum += walk(&p);
                } else if let Ok(m) = entry.metadata() {
                    sum += m.len();
                }
            }
            sum
        }
        if self.cache_root.exists() {
            walk(&self.cache_root)
        } else {
            0
        }
    }

    pub fn clear_all(&self) -> std::io::Result<()> {
        if self.cache_root.exists() {
            fs::remove_dir_all(&self.cache_root)?;
        }
        fs::create_dir_all(&self.cache_root)
    }
}

/// 计算本地文件内容的 SHA-256 十六进制摘要（用于参考图变更检测与缓存失效）。
pub fn hash_file_sha256(path: &Path) -> std::io::Result<String> {
    let bytes = fs::read(path)?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Ok(hex::encode(hasher.finalize()))
}

#[derive(Debug, Clone)]
pub struct ImageCacheKeyInput<'a> {
    pub api_format: &'a str,
    pub model: &'a str,
    pub aspect_ratio: &'a str,
    pub quality: &'a str,
    pub visual_style_prompt: &'a str,
    pub negative_prompt: &'a str,
    pub prompt: &'a str,
    /// 有序参考图标识及内容哈希（label, sha256）
    pub reference_hashes: &'a [(String, String)],
}

pub fn compute_image_cache_key(input: &ImageCacheKeyInput<'_>) -> String {
    let mut hasher = Sha256::new();
    for part in [
        input.api_format,
        input.model,
        input.aspect_ratio,
        input.quality,
        input.visual_style_prompt,
        input.negative_prompt,
        input.prompt,
    ] {
        hasher.update(part.as_bytes());
        hasher.update(b"\x1f");
    }
    for (label, h) in input.reference_hashes {
        hasher.update(label.as_bytes());
        hasher.update(b"=");
        hasher.update(h.as_bytes());
        hasher.update(b"\x1e");
    }
    hex::encode(hasher.finalize())
}

/// 分镜与定妆照图片内容寻址缓存（SHA-256 分桶存储，原子写入）。
#[derive(Debug, Clone)]
pub struct ImageCache {
    pub cache_root: PathBuf,
}

impl ImageCache {
    pub fn open(cache_root: impl AsRef<Path>) -> Self {
        let root = cache_root.as_ref().to_path_buf();
        let _ = fs::create_dir_all(&root);
        Self { cache_root: root }
    }

    pub fn path_for(&self, cache_key: &str, ext: &str) -> PathBuf {
        let prefix = &cache_key[..cache_key.len().min(2)];
        let clean_ext = ext.trim_start_matches('.');
        self.cache_root
            .join(prefix)
            .join(format!("{cache_key}.{clean_ext}"))
    }

    pub fn get_any_ext(&self, cache_key: &str) -> Option<PathBuf> {
        for ext in ["png", "jpg", "jpeg", "webp"] {
            let p = self.path_for(cache_key, ext);
            if fs::metadata(&p).map(|m| m.is_file() && m.len() > 0).unwrap_or(false) {
                return Some(p);
            }
        }
        None
    }

    pub fn put_bytes(&self, cache_key: &str, image_bytes: &[u8], ext: &str) -> std::io::Result<PathBuf> {
        let path = self.path_for(cache_key, ext);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let clean_ext = ext.trim_start_matches('.');
        let tmp = path.with_extension(format!("{clean_ext}.tmp"));
        fs::write(&tmp, image_bytes)?;
        fs::rename(&tmp, &path)?;
        Ok(path)
    }

    pub fn delete_all_ext(&self, cache_key: &str) {
        for ext in ["png", "jpg", "jpeg", "webp"] {
            let _ = fs::remove_file(self.path_for(cache_key, ext));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_cache_key_matches_python_implementation_exact_sha256() {
        // 与 Python compute_clip_cache_key 产出完全相同的 SHA-256
        let key = compute_clip_cache_key(&ClipCacheKeyInput {
            rendered_text: "你好世界",
            reference_id: "ref_001",
            fish_model: "s3-pro-free",
            speed: 1.0,
            volume_db: 0.0,
            latency: "normal",
            normalize: true,
            audio_format: "mp3",
            mp3_bitrate: 192,
            sample_rate: 44100,
            dict_hash: "",
            temperature: Some(0.65),
            top_p: Some(0.70),
        });
        assert_eq!(key.len(), 64);
        let expected_raw = "你好世界|ref_001|s3-pro-free|1.00:0.0:normal:1|mp3:192:44100||t=0.65:p=0.70";
        let expected = hex::encode(Sha256::digest(expected_raw.as_bytes()));
        assert_eq!(key, expected);
    }
}
