//! NAS 共享索引库清单管理与初始化（从 `nas_indexed.rs` 按职责拆分）。

use std::fs;
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::db::indexed_fs::{
    normalize_path_key, LIB_KV_NAS_LIBRARY_ID, LIB_KV_PLUGIN_ID, LIB_KV_PRIMARY_INDEXED_ROOT,
};
use crate::db::plugin_store;
use crate::db::pool;
use crate::db::roots::{self, NewLibraryRoot, RootMode};
use crate::error::{MiaoError, MiaoResult};
use crate::sync::merge;

/// NAS 共享根目录内的隐藏协同文件夹名称。
pub const NAS_SYNC_DIR_NAME: &str = ".miaopic-sync";
/// 共享库清单文件名。
pub const NAS_MANIFEST_NAME: &str = "manifest.json";
/// 同步配置在 `plugin_kv` 中的命名空间（与 `miaopic-ffi/sync_ops.rs` 一致）。
const SYNC_KV_PLUGIN_ID: &str = "miaopic.sync";
const SYNC_KV_CONFIG_KEY: &str = "config";

/// 存放在 `<NAS目录>/.miaopic-sync/manifest.json` 的团队共享库清单。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NasManifest {
    pub library_id: String,
    pub name: String,
    pub created_at: i64,
}

/// 初始化/加入 NAS 共享索引库的结果。
#[derive(Debug, Clone)]
pub struct NasSharedInitResult {
    pub library_id: String,
    pub library_name: String,
    pub nas_root_path: String,
    pub sync_dir_path: String,
    pub root_id: String,
}

/// 校验 `<nas_dir>/.miaopic-sync/manifest.json` 可读且 `library_id` 与预期完全一致。
/// 用于防止 NAS 挂载点断开后残留空目录（如 `/Volumes/TeamNAS`）导致全库素材被误标离线。
pub fn verify_nas_manifest(nas_dir: &Path, expected_library_id: &str) -> bool {
    let manifest_path = nas_dir.join(NAS_SYNC_DIR_NAME).join(NAS_MANIFEST_NAME);
    let Ok(raw) = fs::read_to_string(&manifest_path) else {
        return false;
    };
    let Ok(parsed) = serde_json::from_str::<NasManifest>(&raw) else {
        return false;
    };
    !parsed.library_id.trim().is_empty() && parsed.library_id == expected_library_id
}

/// 原子确保 `<nas_dir>/.miaopic-sync/manifest.json` 存在；已存在则直接读取同事已创建的清单。
pub fn ensure_nas_manifest(nas_dir: &Path, name_hint: Option<&str>) -> MiaoResult<NasManifest> {
    if !nas_dir.is_dir() {
        return Err(MiaoError::InvalidArgs(format!(
            "NAS 共享目录不存在或不可访问: {}",
            nas_dir.display()
        )));
    }
    let sync_dir = nas_dir.join(NAS_SYNC_DIR_NAME);
    fs::create_dir_all(&sync_dir)?;
    let manifest_path = sync_dir.join(NAS_MANIFEST_NAME);

    if let Ok(raw) = fs::read_to_string(&manifest_path) {
        if let Ok(parsed) = serde_json::from_str::<NasManifest>(&raw) {
            if !parsed.library_id.trim().is_empty() {
                return Ok(parsed);
            }
        }
    }

    let default_name = nas_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "NAS 共享素材库".to_string());
    let chosen_name = name_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or(default_name);

    let manifest = NasManifest {
        library_id: crate::db::ids::new_id(),
        name: chosen_name,
        created_at: crate::db::migrate::now_ms(),
    };
    let body = serde_json::to_string_pretty(&manifest)
        .map_err(|e| MiaoError::Unknown(format!("序列化 NAS 清单失败: {e}")))?;

    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&manifest_path)
    {
        Ok(mut f) => {
            f.write_all(body.as_bytes())?;
            f.sync_all()?;
            Ok(manifest)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            // 同事在同一毫秒创建了 manifest，读取对方创建的那份确保 libraryId 完全一致
            let raw = fs::read_to_string(&manifest_path)?;
            serde_json::from_str::<NasManifest>(&raw)
                .map_err(|err| MiaoError::Unknown(format!("读取 NAS 清单失败: {err}")))
        }
        Err(e) => Err(MiaoError::from(e)),
    }
}

/// 初始化或加入一个 NAS 共享索引素材库（本地 `db_path` 绑定 NAS 共享根目录 `nas_dir`）。
pub fn init_nas_shared_library(
    db_path: &Path,
    nas_dir: &Path,
    name_hint: Option<&str>,
) -> MiaoResult<NasSharedInitResult> {
    let manifest = ensure_nas_manifest(nas_dir, name_hint)?;
    let nas_root_str = nas_dir.to_string_lossy().replace('\\', "/");
    let sync_dir = nas_dir.join(NAS_SYNC_DIR_NAME);
    let sync_dir_str = sync_dir.to_string_lossy().replace('\\', "/");

    let root = pool::with_rw(db_path, |db| {
        merge::ensure_sync_tables(db.conn())?;

        let all_roots = roots::list(db.conn())?;
        let root = if let Some(existing) = all_roots.into_iter().find(|r| {
            r.mode == RootMode::Indexed
                && normalize_path_key(Path::new(&r.root_path)) == normalize_path_key(nas_dir)
        }) {
            existing
        } else {
            roots::create(
                db.conn(),
                NewLibraryRoot {
                    name: &manifest.name,
                    root_path: &nas_root_str,
                    volume_id: None,
                    mode: RootMode::Indexed,
                },
            )?
        };

        plugin_store::kv_set(
            db.conn(),
            LIB_KV_PLUGIN_ID,
            LIB_KV_PRIMARY_INDEXED_ROOT,
            &json!(root.id).to_string(),
        )?;
        plugin_store::kv_set(
            db.conn(),
            LIB_KV_PLUGIN_ID,
            LIB_KV_NAS_LIBRARY_ID,
            &json!(manifest.library_id).to_string(),
        )?;

        // 自动写入默认同步配置（保留已有的本机 deviceId，开启自动后台同步）
        let existing_device_id =
            plugin_store::kv_get(db.conn(), SYNC_KV_PLUGIN_ID, SYNC_KV_CONFIG_KEY)?
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                .and_then(|v| {
                    v.get("deviceId")
                        .and_then(|d| d.as_str())
                        .map(ToString::to_string)
                })
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(default_device_id);

        let cfg_json = json!({
            "backendType": "fs",
            "remotePath": sync_dir_str,
            "deviceId": existing_device_id,
            "thinClient": false,
            "autoSync": true,
        })
        .to_string();
        plugin_store::kv_set(db.conn(), SYNC_KV_PLUGIN_ID, SYNC_KV_CONFIG_KEY, &cfg_json)?;
        Ok(root)
    })?;

    Ok(NasSharedInitResult {
        library_id: manifest.library_id,
        library_name: manifest.name,
        nas_root_path: nas_root_str,
        sync_dir_path: sync_dir_str,
        root_id: root.id,
    })
}

fn default_device_id() -> String {
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop".to_string());
    let clean: String = host
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect();
    if clean.is_empty() {
        "miaopic-dev".to_string()
    } else {
        format!("dev-{}", clean.to_ascii_lowercase())
    }
}
