//! NAS 共享索引库清单（`.miaopic-sync/manifest.json`）管理与初始化。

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

pub const NAS_SYNC_DIR_NAME: &str = ".miaopic-sync";
pub const NAS_MANIFEST_NAME: &str = "manifest.json";
const SYNC_KV_PLUGIN_ID: &str = "miaopic.sync";
const SYNC_KV_CONFIG_KEY: &str = "config";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NasManifest {
    pub library_id: String,
    pub name: String,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct NasSharedInitResult {
    pub library_id: String,
    pub library_name: String,
    pub nas_root_path: String,
    pub sync_dir_path: String,
    pub root_id: String,
}

fn read_valid_manifest(path: &Path) -> Option<NasManifest> {
    let raw = fs::read_to_string(path).ok()?;
    let parsed = serde_json::from_str::<NasManifest>(&raw).ok()?;
    (!parsed.library_id.trim().is_empty()).then_some(parsed)
}

/// 校验 `<nas_dir>/.miaopic-sync/manifest.json` 可读且 `library_id` 一致（防空挂载点误标全库离线）。
pub fn verify_nas_manifest(nas_dir: &Path, expected_library_id: &str) -> bool {
    read_valid_manifest(&nas_dir.join(NAS_SYNC_DIR_NAME).join(NAS_MANIFEST_NAME))
        .is_some_and(|m| m.library_id == expected_library_id)
}

/// 原子确保 `<nas_dir>/.miaopic-sync/manifest.json` 存在（并发创建冲突时读回对方已建清单）。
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
    if let Some(existing) = read_valid_manifest(&manifest_path) {
        return Ok(existing);
    }

    let chosen_name = name_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            nas_dir
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| "NAS 共享素材库".to_string());

    let manifest = NasManifest {
        library_id: crate::db::ids::new_id(),
        name: chosen_name,
        created_at: crate::db::migrate::now_ms(),
    };
    let body = serde_json::to_string_pretty(&manifest)
        .map_err(|e| MiaoError::Unknown(format!("序列化 NAS 清单失败: {e}")))?;

    match fs::OpenOptions::new().write(true).create_new(true).open(&manifest_path) {
        Ok(mut f) => {
            f.write_all(body.as_bytes())?;
            f.sync_all()?;
            Ok(manifest)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let raw = fs::read_to_string(&manifest_path)?;
            serde_json::from_str::<NasManifest>(&raw)
                .map_err(|err| MiaoError::Unknown(format!("读取 NAS 清单失败: {err}")))
        }
        Err(e) => Err(MiaoError::from(e)),
    }
}

/// 初始化或加入一个 NAS 共享索引素材库。
pub fn init_nas_shared_library(
    db_path: &Path,
    nas_dir: &Path,
    name_hint: Option<&str>,
) -> MiaoResult<NasSharedInitResult> {
    let manifest = ensure_nas_manifest(nas_dir, name_hint)?;
    let nas_root_str = nas_dir.to_string_lossy().replace('\\', "/");
    let sync_dir_str = nas_dir.join(NAS_SYNC_DIR_NAME).to_string_lossy().replace('\\', "/");

    let root = pool::with_rw(db_path, |db| {
        merge::ensure_sync_tables(db.conn())?;
        let root = match roots::list(db.conn())?.into_iter().find(|r| {
            r.mode == RootMode::Indexed
                && normalize_path_key(Path::new(&r.root_path)) == normalize_path_key(nas_dir)
        }) {
            Some(existing) => existing,
            None => roots::create(
                db.conn(),
                NewLibraryRoot {
                    name: &manifest.name,
                    root_path: &nas_root_str,
                    volume_id: None,
                    mode: RootMode::Indexed,
                },
            )?,
        };

        plugin_store::kv_set(db.conn(), LIB_KV_PLUGIN_ID, LIB_KV_PRIMARY_INDEXED_ROOT, &json!(root.id).to_string())?;
        plugin_store::kv_set(db.conn(), LIB_KV_PLUGIN_ID, LIB_KV_NAS_LIBRARY_ID, &json!(manifest.library_id).to_string())?;

        let device_id = plugin_store::kv_get(db.conn(), SYNC_KV_PLUGIN_ID, SYNC_KV_CONFIG_KEY)?
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .and_then(|v| v.get("deviceId").and_then(|d| d.as_str()).map(ToString::to_string))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(default_device_id);

        let cfg = json!({
            "backendType": "fs",
            "remotePath": sync_dir_str,
            "deviceId": device_id,
            "thinClient": false,
            "autoSync": true,
        })
        .to_string();
        plugin_store::kv_set(db.conn(), SYNC_KV_PLUGIN_ID, SYNC_KV_CONFIG_KEY, &cfg)?;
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

pub fn default_device_id() -> String {
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop".to_string());
    let clean: String = host
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect();
    if clean.is_empty() { "miaopic-dev".into() } else { format!("dev-{}", clean.to_ascii_lowercase()) }
}
