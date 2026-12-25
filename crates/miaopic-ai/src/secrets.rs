//! 本机加密凭证存储：Windows 使用 DPAPI (`CryptProtectData` / `CryptUnprotectData`)，
//! 绝不将 API Key 或 MCP Bearer Token 写入 `library.db` 或明文配置。

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use rand::Rng;
use serde::{Deserialize, Serialize};

use miaopic_core::db::util::write_part_atomic;
use miaopic_core::error::{MiaoError, MiaoResult};

const SECRETS_FILE_NAME: &str = "ai-secrets.bin";

/// 进程级凭证读写互斥锁：串行化 `SecretStore` 的读取-修改-原子落盘，消除并发 RMW 竞态丢键。
static SECRET_STORE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

#[derive(Debug, Default, Serialize, Deserialize)]
struct SecretsEnvelope {
    version: u32,
    entries: BTreeMap<String, String>,
}

/// 隔离加密凭证库（存放在用户配置目录，不随素材库同步）。
pub struct SecretStore {
    path: PathBuf,
}

impl SecretStore {
    pub fn in_dir(config_dir: &Path) -> Self {
        Self { path: config_dir.join(SECRETS_FILE_NAME) }
    }

    pub fn get(&self, key: &str) -> MiaoResult<Option<String>> {
        let _guard = SECRET_STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let env = self.load_envelope()?;
        let Some(encoded) = env.entries.get(key) else {
            return Ok(None);
        };
        let raw = BASE64
            .decode(encoded.as_bytes())
            .map_err(|e| MiaoError::InvalidArgs(format!("凭证密文解码失败: {e}")))?;
        let plain = unprotect_bytes(&raw)?;
        let text = String::from_utf8(plain)
            .map_err(|e| MiaoError::InvalidArgs(format!("凭证 UTF-8 解析失败: {e}")))?;
        Ok(Some(text))
    }

    pub fn has(&self, key: &str) -> MiaoResult<bool> {
        let _guard = SECRET_STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let env = self.load_envelope()?;
        Ok(env.entries.contains_key(key))
    }

    /// 一次性读取所有已保存的凭证键名集合（单次读盘），供 `AiConfigStore::load()` 批量回填状态标记。
    pub fn list_keys(&self) -> MiaoResult<HashSet<String>> {
        let _guard = SECRET_STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let env = self.load_envelope()?;
        Ok(env.entries.into_keys().collect())
    }

    pub fn set(&self, key: &str, plaintext: &str) -> MiaoResult<()> {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            return Err(MiaoError::InvalidArgs("凭证键名不能为空".into()));
        }
        let _guard = SECRET_STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let mut env = self.load_envelope()?;
        env.version = 1;
        if plaintext.is_empty() {
            env.entries.remove(trimmed);
        } else {
            let cipher = protect_bytes(plaintext.as_bytes())?;
            env.entries.insert(trimmed.to_string(), BASE64.encode(cipher));
        }
        self.save_envelope(&env)
    }

    pub fn delete(&self, key: &str) -> MiaoResult<bool> {
        let _guard = SECRET_STORE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let mut env = self.load_envelope()?;
        let removed = env.entries.remove(key).is_some();
        if removed {
            self.save_envelope(&env)?;
        }
        Ok(removed)
    }

    fn load_envelope(&self) -> MiaoResult<SecretsEnvelope> {
        if !self.path.exists() {
            return Ok(SecretsEnvelope { version: 1, entries: BTreeMap::new() });
        }
        let raw = fs::read(&self.path)
            .map_err(|e| MiaoError::IoPermission(format!("读取加密凭证文件失败: {e}")))?;
        serde_json::from_slice(&raw)
            .map_err(|e| MiaoError::InvalidArgs(format!("加密凭证文件损坏: {e}")))
    }

    fn save_envelope(&self, env: &SecretsEnvelope) -> MiaoResult<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| MiaoError::IoPermission(format!("创建配置目录失败: {e}")))?;
        }
        let bytes = serde_json::to_vec_pretty(env)
            .map_err(|e| MiaoError::InvalidArgs(format!("序列化凭证信封失败: {e}")))?;
        write_part_atomic(&self.path, &bytes)
    }
}

/// 生成密码学安全的随机令牌（如 `mp_mcp_<48 hex>`）。
pub fn generate_secure_token(prefix: &str) -> String {
    let mut bytes = [0u8; 24];
    rand::rng().fill_bytes(&mut bytes);
    let mut hex = String::with_capacity(prefix.len() + 48);
    hex.push_str(prefix);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

#[cfg(windows)]
fn protect_bytes(plain: &[u8]) -> MiaoResult<Vec<u8>> {
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let mut in_buf = plain.to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: in_buf.len() as u32,
        pbData: in_buf.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB { cbData: 0, pbData: ptr::null_mut() };

    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(MiaoError::IoPermission("Windows DPAPI 加密凭证失败".into()));
    }
    let out = if out_blob.pbData.is_null() || out_blob.cbData == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec() }
    };
    if !out_blob.pbData.is_null() {
        unsafe {
            LocalFree(out_blob.pbData as _);
        }
    }
    Ok(out)
}

#[cfg(windows)]
fn unprotect_bytes(cipher: &[u8]) -> MiaoResult<Vec<u8>> {
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let mut in_buf = cipher.to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: in_buf.len() as u32,
        pbData: in_buf.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB { cbData: 0, pbData: ptr::null_mut() };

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
        return Err(MiaoError::IoPermission("Windows DPAPI 解密凭证失败（可能来自其他 Windows 用户）".into()));
    }
    let out = if out_blob.pbData.is_null() || out_blob.cbData == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec() }
    };
    if !out_blob.pbData.is_null() {
        unsafe {
            LocalFree(out_blob.pbData as _);
        }
    }
    Ok(out)
}

#[cfg(not(windows))]
fn protect_bytes(plain: &[u8]) -> MiaoResult<Vec<u8>> {
    Ok(plain.to_vec())
}

#[cfg(not(windows))]
fn unprotect_bytes(cipher: &[u8]) -> MiaoResult<Vec<u8>> {
    Ok(cipher.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn dpapi_secret_roundtrip_and_token_generation() {
        let tmp = TempDir::new().unwrap();
        let store = SecretStore::in_dir(tmp.path());
        assert!(!store.has("provider:demo").unwrap());
        store.set("provider:demo", "sk-secret-value-12345").unwrap();
        assert!(store.has("provider:demo").unwrap());
        assert_eq!(store.get("provider:demo").unwrap().as_deref(), Some("sk-secret-value-12345"));

        // 确保落盘文件内容不包含明文
        let raw = fs::read_to_string(tmp.path().join(SECRETS_FILE_NAME)).unwrap();
        #[cfg(windows)]
        assert!(!raw.contains("sk-secret-value-12345"), "DPAPI 落盘文件不得含明文密钥");

        assert!(store.delete("provider:demo").unwrap());
        assert_eq!(store.get("provider:demo").unwrap(), None);

        let tok = generate_secure_token("mp_mcp_");
        assert!(tok.starts_with("mp_mcp_"));
        assert_eq!(tok.len(), "mp_mcp_".len() + 48);
    }

    #[test]
    fn dpapi_empty_bytes_roundtrip_is_safe() {
        let cipher = protect_bytes(&[]).unwrap();
        let plain = unprotect_bytes(&cipher).unwrap();
        assert!(plain.is_empty());
    }

    #[test]
    fn concurrent_secret_store_writes_preserve_all_keys() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().to_path_buf();
        let mut handles = Vec::new();
        for i in 0..8 {
            let d = dir.clone();
            handles.push(std::thread::spawn(move || {
                let store = SecretStore::in_dir(&d);
                store.set(&format!("provider:p{i}"), &format!("secret-{i}")).unwrap();
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let store = SecretStore::in_dir(&dir);
        let keys = store.list_keys().unwrap();
        assert_eq!(keys.len(), 8, "并发写入 SecretStore 不得因 RMW 竞态丢键: {keys:?}");
        for i in 0..8 {
            assert_eq!(
                store.get(&format!("provider:p{i}")).unwrap().as_deref(),
                Some(format!("secret-{i}").as_str())
            );
        }
    }
}
