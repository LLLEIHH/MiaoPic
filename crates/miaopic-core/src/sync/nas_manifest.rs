//! NAS 共享索引库清单（`.miaopic-sync/manifest.json`）管理与初始化。

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::db::indexed_fs::{
    detect_library_kind, is_external_eagle_root_path, nas_shared_root, normalize_path_key,
    persist_library_kind, primary_indexed_root, LibraryKind, LIB_KV_NAS_LIBRARY_ID,
    LIB_KV_PLUGIN_ID,
};
use crate::db::{plugin_store, pool, roots, Db, OpenMode};
use crate::db::roots::{NewLibraryRoot, RootMode};
use crate::db::util::replace_file_atomic;
use crate::error::{MiaoError, MiaoResult};
use crate::sync::backend::{FsSyncBackend, SyncBackend};
use crate::sync::engine::{encode_seed_checkpoint_bytes, CHECKPOINT_KEY};
use crate::sync::hlc::HlcClock;
use crate::sync::merge;
use crate::sync::oplog::{OpEntry, OpKind};
use crate::sync::tracker;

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
    pub seeded_from_local_db: bool,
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

    // 先完整落盘并 fsync 到唯一临时文件，再以 hard_link 原子发布，彻底杜绝 0 字节半写 manifest 死锁
    let tmp_path = sync_dir.join(format!("{NAS_MANIFEST_NAME}.tmp.{}", crate::db::ids::new_id()));
    {
        let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&tmp_path)?;
        if let Err(e) = f.write_all(body.as_bytes()).and_then(|()| f.sync_all()) {
            drop(f);
            let _ = fs::remove_file(&tmp_path);
            return Err(MiaoError::from(e));
        }
    }

    match fs::hard_link(&tmp_path, &manifest_path) {
        Ok(()) => {
            let _ = fs::remove_file(&tmp_path);
            Ok(manifest)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            // 等待可能的并发写入者完成发布（最多 150ms）
            for _ in 0..5 {
                if let Some(existing) = read_valid_manifest(&manifest_path) {
                    let _ = fs::remove_file(&tmp_path);
                    return Ok(existing);
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            // 若目标仍为空文件或已损坏（如历史异常中断遗留 0 字节文件），用当前完整临时文件原子覆盖恢复
            if (fs::metadata(&manifest_path).is_ok_and(|m| m.len() == 0)
                || read_valid_manifest(&manifest_path).is_none())
                && replace_file_atomic(&tmp_path, &manifest_path).is_ok()
            {
                return Ok(manifest);
            }
            let _ = fs::remove_file(&tmp_path);
            let raw = fs::read_to_string(&manifest_path)?;
            serde_json::from_str::<NasManifest>(&raw)
                .map_err(|err| MiaoError::Unknown(format!("读取 NAS 清单失败: {err}")))
        }
        Err(_) => {
            // 部分 SMB/NFS 文件系统不支持 hard_link：改用 create_new 排他建文件 + 冲突重读兜底
            if let Some(existing) = read_valid_manifest(&manifest_path) {
                let _ = fs::remove_file(&tmp_path);
                return Ok(existing);
            }
            match fs::OpenOptions::new().write(true).create_new(true).open(&manifest_path) {
                Ok(mut f) => {
                    let wr = f.write_all(body.as_bytes()).and_then(|()| f.sync_all());
                    drop(f);
                    let _ = fs::remove_file(&tmp_path);
                    wr?;
                    Ok(manifest)
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    for _ in 0..5 {
                        if let Some(existing) = read_valid_manifest(&manifest_path) {
                            let _ = fs::remove_file(&tmp_path);
                            return Ok(existing);
                        }
                        std::thread::sleep(std::time::Duration::from_millis(30));
                    }
                    if replace_file_atomic(&tmp_path, &manifest_path).is_ok() {
                        return Ok(manifest);
                    }
                    let _ = fs::remove_file(&tmp_path);
                    read_valid_manifest(&manifest_path).ok_or_else(|| {
                        MiaoError::Unknown("并发初始化 NAS 清单后读取失败".into())
                    })
                }
                Err(_) => {
                    if let Err(e) = replace_file_atomic(&tmp_path, &manifest_path) {
                        let _ = fs::remove_file(&tmp_path);
                        return Err(MiaoError::from(e));
                    }
                    Ok(manifest)
                }
            }
        }
    }
}

struct TempSeedDir(PathBuf);

impl Drop for TempSeedDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn has_sqlite_table(conn: &rusqlite::Connection, table: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
        [table],
        |_| Ok(true),
    )
    .unwrap_or(false)
}

fn sanitize_seed_ops(ops: Vec<OpEntry>) -> Vec<OpEntry> {
    let mut dropped_assets: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(ops.len());
    for mut op in ops {
        if let OpKind::AssetUpsert { ref id, ref mut rel_path, .. } = op.kind {
            let norm = rel_path.replace('\\', "/");
            let trimmed = norm.trim_start_matches('/');
            if trimmed != rel_path.as_str() {
                *rel_path = trimmed.to_string();
            }
            if crate::sync::validate_safe_rel_path(rel_path).is_err() {
                dropped_assets.insert(id.clone());
                continue;
            }
        }
        out.push(op);
    }
    if dropped_assets.is_empty() {
        return out;
    }
    out.into_iter()
        .filter_map(|mut op| {
            let references_dropped = match &mut op.kind {
                OpKind::AssetSetField { asset_id, .. }
                | OpKind::AssetTagSet { asset_id, .. }
                | OpKind::AssetFolderSet { asset_id, .. }
                | OpKind::AnnotationUpsert { asset_id, .. }
                | OpKind::AnnotationDelete { asset_id, .. }
                | OpKind::PluginMetaSet { asset_id, .. }
                | OpKind::AssetExifSet { asset_id, .. }
                | OpKind::AssetAiMetaSet { asset_id, .. }
                | OpKind::StackItemSet { asset_id, .. }
                | OpKind::ReferencePackItemSet { asset_id, .. } => {
                    dropped_assets.contains(asset_id)
                }
                OpKind::BoardNodeUpsert { asset_id: Some(aid), .. } => {
                    dropped_assets.contains(aid)
                }
                OpKind::StackUpsert { cover_asset_id, .. } => {
                    if cover_asset_id.as_ref().is_some_and(|aid| dropped_assets.contains(aid)) {
                        *cover_asset_id = None;
                    }
                    false
                }
                _ => false,
            };
            (!references_dropped).then_some(op)
        })
        .collect()
}

fn publish_checkpoint_if_absent(checkpoint_path: &Path, bytes: &[u8]) -> MiaoResult<bool> {
    if fs::metadata(checkpoint_path).is_ok_and(|m| m.len() > 0) {
        return Ok(false);
    }
    if let Some(parent) = checkpoint_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_name = format!(
        "{}.tmp.{}",
        checkpoint_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("checkpoint.json"),
        crate::db::ids::new_id()
    );
    let tmp_path = checkpoint_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(tmp_name);
    {
        let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&tmp_path)?;
        if let Err(e) = f.write_all(bytes).and_then(|()| f.sync_all()) {
            drop(f);
            let _ = fs::remove_file(&tmp_path);
            return Err(MiaoError::from(e));
        }
    }

    match fs::hard_link(&tmp_path, checkpoint_path) {
        Ok(()) => {
            let _ = fs::remove_file(&tmp_path);
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            if fs::metadata(checkpoint_path).is_ok_and(|m| m.len() == 0)
                && replace_file_atomic(&tmp_path, checkpoint_path).is_ok()
            {
                return Ok(true);
            }
            let _ = fs::remove_file(&tmp_path);
            Ok(false)
        }
        Err(_) => {
            // 部分 SMB/NFS 挂载不支持 hard_link：确认尚无非空快照后原子重命名落盘，杜绝半写文件暴露
            if fs::metadata(checkpoint_path).is_ok_and(|m| m.len() > 0) {
                let _ = fs::remove_file(&tmp_path);
                return Ok(false);
            }
            if let Err(e) = replace_file_atomic(&tmp_path, checkpoint_path) {
                let _ = fs::remove_file(&tmp_path);
                return Err(MiaoError::from(e));
            }
            Ok(true)
        }
    }
}

/// 首次初始化 NAS 共享库时，若目录内尚无任何同步快照/日志且存在本地索引库 `library.db`，
/// 则以纯只读拷贝方式导出初始 `snapshots/checkpoint.json`，完整继承文件夹顺序、颜色图标、
/// 多文件夹引用、标签、评分、注释与来源链接（绝不修改或加锁 NAS 原库 `library.db`）。
fn seed_checkpoint_from_local_indexed_db(
    nas_dir: &Path,
    sync_dir: &Path,
    manifest: &NasManifest,
    local_db_path: &Path,
) -> MiaoResult<bool> {
    let seed_src = nas_dir.join("library.db");
    if !seed_src.is_file() || normalize_path_key(&seed_src) == normalize_path_key(local_db_path) {
        return Ok(false);
    }

    let checkpoint_path = sync_dir.join(CHECKPOINT_KEY);
    if fs::metadata(&checkpoint_path).is_ok_and(|m| m.len() > 0) {
        return Ok(false);
    }
    let backend = FsSyncBackend::new(sync_dir)?;
    if !backend.list_prefix("oplogs")?.is_empty() {
        return Ok(false);
    }

    // 拷贝到本地临时目录后再打开并按需迁移/回放 WAL，确保对 SMB 上的原 library.db 零写入、零加锁
    let tmp_dir = TempSeedDir(
        std::env::temp_dir().join(format!("miaopic-nas-seed-{}", crate::db::ids::new_id())),
    );
    fs::create_dir_all(&tmp_dir.0)?;
    let tmp_db_path = tmp_dir.0.join("library.db");
    fs::copy(&seed_src, &tmp_db_path)?;
    let wal_src = nas_dir.join("library.db-wal");
    if fs::metadata(&wal_src).is_ok_and(|m| m.is_file() && m.len() > 0) {
        let _ = fs::copy(&wal_src, tmp_dir.0.join("library.db-wal"));
    }

    let Ok(mut seed_db) = Db::open(&tmp_db_path, OpenMode::ReadWrite) else {
        return Ok(false);
    };
    if !has_sqlite_table(seed_db.conn(), "library_roots")
        || !has_sqlite_table(seed_db.conn(), "folders")
        || !has_sqlite_table(seed_db.conn(), "assets")
    {
        let _ = seed_db.close();
        return Ok(false);
    }
    if crate::db::migrate::migrate(seed_db.conn_mut()).is_err() {
        let _ = seed_db.close();
        return Ok(false);
    }

    // 仅从本地索引库继承（托管库文件存放于 images/ 且目录为虚拟树，不可当作 NAS 索引目录树继承）
    if detect_library_kind(seed_db.conn())? != LibraryKind::LocalIndexed {
        let _ = seed_db.close();
        return Ok(false);
    }
    let Some(indexed_root) = primary_indexed_root(seed_db.conn(), &seed_src)?.or_else(|| {
        roots::list(seed_db.conn()).ok()?.into_iter().find(|r| {
            r.mode == RootMode::Indexed && !is_external_eagle_root_path(&r.root_path, Some(nas_dir))
        })
    }) else {
        let _ = seed_db.close();
        return Ok(false);
    };

    let folder_cnt: i64 = seed_db
        .conn()
        .query_row("SELECT COUNT(*) FROM folders", [], |r| r.get(0))
        .unwrap_or(0);
    let asset_cnt: i64 = seed_db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM assets WHERE root_id = ?1",
            rusqlite::params![&indexed_root.id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if folder_cnt <= 0 && asset_cnt <= 0 {
        let _ = seed_db.close();
        return Ok(false);
    }

    let seed_dev = format!(
        "seed-{}",
        &manifest.library_id[..manifest.library_id.len().min(12)].to_ascii_lowercase()
    );
    let mut clock = HlcClock::new(&seed_dev);
    let raw_ops =
        tracker::collect_bootstrap_ops(seed_db.conn(), &indexed_root.id, &mut clock, &seed_dev)?;
    let _ = seed_db.close();

    let ops = sanitize_seed_ops(raw_ops);
    if ops.is_empty() {
        return Ok(false);
    }

    let bytes = encode_seed_checkpoint_bytes(ops, manifest.created_at)?;
    if !backend.list_prefix("oplogs")?.is_empty() {
        return Ok(false);
    }
    publish_checkpoint_if_absent(&checkpoint_path, &bytes)
}

/// 初始化或加入一个 NAS 共享索引素材库（同一 `libraryId` 换盘符/UNC 路径重连时原地重定位而非新建重复根）。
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
        let root = if let Some((existing, existing_lib_id)) = nas_shared_root(db.conn())? {
            if existing_lib_id == manifest.library_id {
                if normalize_path_key(Path::new(&existing.root_path)) != normalize_path_key(nas_dir)
                    || existing.is_offline
                {
                    let now = crate::db::migrate::now_ms();
                    db.conn().execute(
                        "UPDATE library_roots SET root_path = ?2, is_offline = 0, updated_at = ?3 WHERE id = ?1",
                        rusqlite::params![existing.id, nas_root_str, now],
                    )?;
                }
                roots::get(db.conn(), &existing.id)?.unwrap_or(existing)
            } else {
                return Err(MiaoError::InvalidArgs(
                    "当前本地工作库已绑定另一个不同的 NAS 共享库，请通过「连接 NAS 共享库」重新接入"
                        .into(),
                ));
            }
        } else {
            match roots::list(db.conn())?.into_iter().find(|r| {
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
            }
        };

        persist_library_kind(db.conn(), LibraryKind::NasShared, Some(&root.id))?;
        plugin_store::kv_set(
            db.conn(),
            LIB_KV_PLUGIN_ID,
            LIB_KV_NAS_LIBRARY_ID,
            &json!(manifest.library_id).to_string(),
        )?;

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

    let seeded_from_local_db =
        seed_checkpoint_from_local_indexed_db(nas_dir, &sync_dir, &manifest, db_path)
            .unwrap_or(false);

    Ok(NasSharedInitResult {
        library_id: manifest.library_id,
        library_name: manifest.name,
        nas_root_path: nas_root_str,
        sync_dir_path: sync_dir_str,
        root_id: root.id,
        seeded_from_local_db,
    })
}

pub fn default_device_id() -> String {
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop".to_string());
    let clean: String = host
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(20)
        .collect();
    let uid = crate::db::ids::new_id().to_ascii_lowercase();
    let suffix = &uid[uid.len().saturating_sub(6)..];
    if clean.is_empty() {
        format!("miaopic-dev-{suffix}")
    } else {
        format!("dev-{}-{suffix}", clean.to_ascii_lowercase())
    }
}
