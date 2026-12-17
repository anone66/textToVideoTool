//! 密钥安全存储：Windows 原生 DPAPI (`NVDPAPI1`) + 非 Windows 开发态回退 (`NVDEV001`)。
//! 二进制格式与 v1.x Python `secrets.py` 100% 字节级兼容。

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use tracing::warn;

const DPAPI_MAGIC: &[u8] = b"NVDPAPI1";
const DEV_MAGIC: &[u8] = b"NVDEV001";

#[cfg(windows)]
fn dpapi_protect(plaintext: &[u8]) -> Result<Vec<u8>, String> {
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    let mut in_buf = plaintext.to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: in_buf.len() as u32,
        pbData: in_buf.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // UTF-16 null-terminated description matching Python "NovelVoiceSecrets"
    let desc: Vec<u16> = "NovelVoiceSecrets\0".encode_utf16().collect();

    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            desc.as_ptr(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err("Windows DPAPI CryptProtectData 调用失败".to_string());
    }
    let result = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let v = slice.to_vec();
        LocalFree(out_blob.pbData as _);
        v
    };
    Ok(result)
}

#[cfg(windows)]
fn dpapi_unprotect(ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };

    let mut in_buf = ciphertext.to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: in_buf.len() as u32,
        pbData: in_buf.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };

    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            ptr::null_mut(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err("Windows DPAPI 解密失败（可能更换了电脑或 Windows 用户）".to_string());
    }
    let result = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let v = slice.to_vec();
        LocalFree(out_blob.pbData as _);
        v
    };
    Ok(result)
}

#[cfg(not(windows))]
fn dpapi_unprotect(_ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    Err("DPAPI 加密文件仅可在 Windows 同一用户下解密".to_string())
}

#[derive(Debug, Clone)]
pub struct SecretStore {
    secrets_file: PathBuf,
    cache: BTreeMap<String, String>,
    pub decryption_failed: bool,
}

impl SecretStore {
    pub fn open(secrets_file: impl AsRef<Path>) -> Self {
        let mut store = Self {
            secrets_file: secrets_file.as_ref().to_path_buf(),
            cache: BTreeMap::new(),
            decryption_failed: false,
        };
        store.load();
        store
    }

    fn load(&mut self) {
        if !self.secrets_file.is_file() {
            self.cache.clear();
            return;
        }
        let raw = match fs::read(&self.secrets_file) {
            Ok(bytes) if !bytes.is_empty() => bytes,
            Ok(_) => {
                self.cache.clear();
                return;
            }
            Err(e) => {
                warn!("读取密钥文件失败: {e}");
                self.decryption_failed = true;
                self.cache.clear();
                return;
            }
        };

        let decoded: Result<Vec<u8>, String> = if raw.starts_with(DPAPI_MAGIC) {
            dpapi_unprotect(&raw[DPAPI_MAGIC.len()..])
        } else if raw.starts_with(DEV_MAGIC) {
            BASE64
                .decode(&raw[DEV_MAGIC.len()..])
                .map_err(|e| format!("Base64 解码失败: {e}"))
        } else {
            Err("未知的密钥文件格式".to_string())
        };

        match decoded.and_then(|bytes| {
            serde_json::from_slice::<BTreeMap<String, String>>(&bytes)
                .map_err(|e| format!("密钥 JSON 解析失败: {e}"))
        }) {
            Ok(map) => {
                self.cache = map;
                self.decryption_failed = false;
            }
            Err(err) => {
                warn!("无法解密已有密钥文件，需要重新填写 API Key: {err}");
                self.decryption_failed = true;
                self.cache.clear();
            }
        }
    }

    fn save(&self) -> Result<(), String> {
        let payload =
            serde_json::to_vec(&self.cache).map_err(|e| format!("密钥序列化失败: {e}"))?;
        if let Some(parent) = self.secrets_file.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建密钥目录失败: {e}"))?;
        }

        let mut blob = Vec::new();
        #[cfg(windows)]
        {
            blob.extend_from_slice(DPAPI_MAGIC);
            blob.extend_from_slice(&dpapi_protect(&payload)?);
        }
        #[cfg(not(windows))]
        {
            blob.extend_from_slice(DEV_MAGIC);
            blob.extend_from_slice(BASE64.encode(&payload).as_bytes());
        }

        let tmp = self.secrets_file.with_extension("tmp");
        fs::write(&tmp, &blob).map_err(|e| format!("写入临时密钥文件失败: {e}"))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }

        fs::rename(&tmp, &self.secrets_file).map_err(|e| format!("替换密钥文件失败: {e}"))?;
        Ok(())
    }

    pub fn get(&self, name: &str) -> String {
        self.cache.get(name).cloned().unwrap_or_default()
    }

    pub fn set(&mut self, name: &str, value: &str) -> Result<(), String> {
        let cleaned = value.trim();
        if cleaned.is_empty() {
            self.cache.remove(name);
        } else {
            self.cache.insert(name.to_string(), cleaned.to_string());
        }
        self.decryption_failed = false;
        self.save()
    }

    pub fn delete(&mut self, name: &str) -> Result<(), String> {
        if self.cache.remove(name).is_some() {
            self.save()?;
        }
        Ok(())
    }

    pub fn has(&self, name: &str) -> bool {
        self.cache.get(name).is_some_and(|v| !v.is_empty())
    }

    pub fn all_values_for_masking(&self) -> Vec<String> {
        self.cache
            .values()
            .filter(|v| v.len() >= 6)
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn roundtrip_secret_store_matches_v1_format() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("secrets.bin");
        let mut store = SecretStore::open(&file);
        store.set("fish_api_key", "sk-test-12345678").unwrap();
        store.set("llm_deepseek_default", "  ds-secret-999999  ").unwrap();

        let reloaded = SecretStore::open(&file);
        assert!(!reloaded.decryption_failed);
        assert_eq!(reloaded.get("fish_api_key"), "sk-test-12345678");
        assert_eq!(reloaded.get("llm_deepseek_default"), "ds-secret-999999");
        assert_eq!(reloaded.all_values_for_masking().len(), 2);
    }
}
