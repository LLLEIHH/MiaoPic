//! NAS 共享索引素材库协同引擎（本地 DB 独享 + NAS 真实文件夹 + 隐藏 `.miaopic-sync/` 增量 OpLog 合并）。
//!
//! ## 核心架构
//! - **NAS 共享目录**（如 `Z:\团队素材\`）：原样保留真实文件夹与原图，不复制、不改名，也不放置 `library.db` 或 `.miaopic-lock`。
//! - **隐藏协同目录**（`<NAS目录>/.miaopic-sync/`）：
//!   - `manifest.json`：共享库唯一 `libraryId` 与显示名称（原子创建，多端首次连接自动对齐）。
//!   - `oplogs/{device_id}/*.jsonl`：仅追加的字段级 LWW 增量操作日志（设备隔离，多人同时写零冲突）。
//!   - `thumbs/`：共享 WebP 缩略图缓存（免去各同事重复解码 NAS 大图；绝不复制原图 `blobs/`）。
//! - **每台电脑本机工作区**：各自独享本地 `library.db` + `.cache/`，零锁冲突、本机 SSD 满速检索。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::db::indexed_fs::{
    normalize_path_key, LIB_KV_NAS_LIBRARY_ID, LIB_KV_PLUGIN_ID, LIB_KV_PRIMARY_INDEXED_ROOT,
};
use crate::db::plugin_store;
use crate::db::roots::{self, NewLibraryRoot, RootMode};
use crate::db::{Db, OpenMode};
use crate::error::{MiaoError, MiaoResult};
use crate::media::format::format_from_ext;
use crate::media::{CacheStore, Router};
use crate::sync::backend::SyncBackend;
use crate::sync::cas;
use crate::sync::hlc::{system_now_ms, HlcClock, HlcTimestamp};
use crate::sync::merge;
use crate::sync::oplog::{
    decode_jsonl, encode_jsonl, oplog_segment_key, AssetFieldValue, OpEntry, OpKind,
};
use crate::sync::SyncRunReport;

/// NAS 共享根目录内的隐藏协同文件夹名称。
pub const NAS_SYNC_DIR_NAME: &str = ".miaopic-sync";
/// 共享库清单文件名。
pub const NAS_MANIFEST_NAME: &str = "manifest.json";
/// 同步配置在 `plugin_kv` 中的命名空间（与 `miaopic-ffi/sync_ops.rs` 一致）。
const SYNC_KV_PLUGIN_ID: &str = "miaopic.sync";
const SYNC_KV_CONFIG_KEY: &str = "config";
/// 递归扫盘深度保护。
const MAX_SCAN_DEPTH: usize = 24;

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::Unknown(format!("NAS 协同 SQLite 错误: {e}"))
}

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

/// NAS 增量扫盘统计。
#[derive(Debug, Clone, Default)]
pub struct NasDiskScanStats {
    pub folders_added: u32,
    pub assets_added: u32,
    pub assets_updated: u32,
    pub assets_restored: u32,
    pub assets_marked_offline: u32,
}

/// 基于 `(nas_library_id, kind, normalized_key)` 生成跨设备一致的确定性 ID。
fn deterministic_id(nas_library_id: &str, kind: &str, key: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(nas_library_id.as_bytes());
    hasher.update(b":");
    hasher.update(kind.as_bytes());
    hasher.update(b":");
    #[cfg(windows)]
    hasher.update(key.to_ascii_lowercase().as_bytes());
    #[cfg(not(windows))]
    hasher.update(key.as_bytes());
    let hex = hasher.finalize().to_hex();
    format!("{kind}_{}", &hex[..22])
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

    let db = Db::open(db_path, OpenMode::ReadWrite)?;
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
    let existing_device_id = plugin_store::kv_get(db.conn(), SYNC_KV_PLUGIN_ID, SYNC_KV_CONFIG_KEY)?
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| v.get("deviceId").and_then(|d| d.as_str()).map(ToString::to_string))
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
    let _ = db.close();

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

fn should_skip_dir_name(name: &str) -> bool {
    if name.is_empty() || name.starts_with('.') {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "@eadir"
            | "#recycle"
            | "$recycle.bin"
            | "system volume information"
            | "__macosx"
            | "thumbs.db"
    )
}

fn file_mtime_ms(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

struct ExistingAssetEntry {
    id: String,
    file_size: i64,
    mtime_ms: i64,
    is_offline: bool,
    is_trashed: bool,
}

struct DiscoveredNasFile {
    abs_path: PathBuf,
    rel_path: String,
    dir_segs: Vec<String>,
    ext: String,
    file_size: u64,
    mtime_ms: i64,
}

/// 增量扫描 NAS 真实目录树：同步新增文件夹与图片、恢复上线文件、将已消失文件标离线。
pub fn scan_nas_disk(
    conn: &mut Connection,
    root_id: &str,
    root_path: &Path,
    nas_library_id: &str,
) -> MiaoResult<NasDiskScanStats> {
    let mut stats = NasDiskScanStats::default();
    if !root_path.is_dir() {
        return Ok(stats);
    }

    // 1. 加载现有文件夹（按 (parent_id, normalized_name) 索引，兼容规范 /{id}/ 路径与历史数据）与素材
    let mut folder_by_parent_name: HashMap<(Option<String>, String), (String, String)> = {
        let mut stmt = conn
            .prepare("SELECT id, parent_id, name, path FROM folders")
            .map_err(db_err)?;
        let rows: Vec<(String, Option<String>, String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        rows.into_iter()
            .map(|(id, pid, name, path)| {
                let norm = normalize_rel_key(&name);
                ((pid, norm), (id, path))
            })
            .collect()
    };
    let mut folder_id_by_rel: HashMap<String, String> = HashMap::new();

    let mut existing_assets: HashMap<String, ExistingAssetEntry> = {
        let mut stmt = conn
            .prepare(
                "SELECT id, rel_path, file_size, mtime_ms, is_offline, is_trashed
                 FROM assets WHERE root_id = ?1",
            )
            .map_err(db_err)?;
        let rows: Vec<(String, String, i64, i64, i64, i64)> = stmt
            .query_map(params![root_id], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        rows.into_iter()
            .map(|(id, rel, size, mtime, off, trash)| {
                let key = normalize_rel_key(&rel);
                (
                    key,
                    ExistingAssetEntry {
                        id,
                        file_size: size,
                        mtime_ms: mtime,
                        is_offline: off != 0,
                        is_trashed: trash != 0,
                    },
                )
            })
            .collect()
    };

    // 2. 递归遍历 NAS 目录（仅 stat，不读未变文件内容）
    let mut discovered_dirs: Vec<Vec<String>> = Vec::new();
    let mut discovered_files: Vec<DiscoveredNasFile> = Vec::new();
    walk_nas_dir(
        root_path,
        root_path,
        &mut Vec::new(),
        0,
        &mut discovered_dirs,
        &mut discovered_files,
    );

    let now = crate::db::migrate::now_ms();

    // 3. 确保磁盘子目录对应的文件夹存在（父先于子；严格遵循 `/{id}/` 物化路径与 Base62 分数索引）
    discovered_dirs.sort();
    {
        let tx = conn.transaction().map_err(db_err)?;
        for segs in &discovered_dirs {
            let mut cur_parent: Option<String> = None;
            let mut cur_parent_mat_path = String::from("/");
            let mut cur_rel_key = String::new();
            for seg in segs {
                cur_rel_key.push('/');
                cur_rel_key.push_str(seg);
                let lookup_key = (cur_parent.clone(), normalize_rel_key(seg));
                if let Some((existing_id, existing_path)) = folder_by_parent_name.get(&lookup_key) {
                    let mat = if existing_path.ends_with('/') {
                        existing_path.clone()
                    } else {
                        format!("{existing_path}/")
                    };
                    folder_id_by_rel.insert(cur_rel_key.clone(), existing_id.clone());
                    cur_parent = Some(existing_id.clone());
                    cur_parent_mat_path = mat;
                    continue;
                }
                let fid = deterministic_id(nas_library_id, "nasf", &cur_rel_key);
                let mat_path = format!("{cur_parent_mat_path}{fid}/");
                let last_sort: Option<String> = tx
                    .query_row(
                        "SELECT MAX(sort_order) FROM folders WHERE parent_id IS ?1",
                        params![cur_parent],
                        |r| r.get(0),
                    )
                    .optional()
                    .ok()
                    .flatten();
                let sort_order = crate::db::fractional::between(last_sort.as_deref(), None)
                    .unwrap_or_else(|_| "V".to_string());
                tx.execute(
                    "INSERT OR IGNORE INTO folders
                       (id, parent_id, name, path, sort_order, color, icon, created_at, updated_at, hlc_ts)
                     VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, ?6, ?6, '')",
                    params![fid, cur_parent, seg, mat_path, sort_order, now],
                )
                .map_err(db_err)?;
                folder_by_parent_name.insert(lookup_key, (fid.clone(), mat_path.clone()));
                folder_id_by_rel.insert(cur_rel_key.clone(), fid.clone());
                cur_parent = Some(fid);
                cur_parent_mat_path = mat_path;
                stats.folders_added += 1;
            }
        }
        tx.commit().map_err(db_err)?;
    }

    // 4. 增量入库新增文件 / 恢复上线文件 / 更新已改动文件（按 200 条事务合批，避免单文件 fsync）
    let mut seen_rel_keys: HashSet<String> = HashSet::with_capacity(discovered_files.len());
    for chunk in discovered_files.chunks(200) {
        let tx = conn.transaction().map_err(db_err)?;
        for DiscoveredNasFile {
            abs_path,
            rel_path,
            dir_segs,
            ext,
            file_size,
            mtime_ms,
        } in chunk
        {
            let file_size = *file_size;
            let mtime_ms = *mtime_ms;
            let rel_key = normalize_rel_key(rel_path);
            seen_rel_keys.insert(rel_key.clone());

            let folder_id: Option<String> = if dir_segs.is_empty() {
                None
            } else {
                let fkey = format!("/{}", dir_segs.join("/"));
                folder_id_by_rel.get(&fkey).cloned()
            };

            if let Some(existing) = existing_assets.get(&rel_key) {
                if existing.is_trashed {
                    continue;
                }
                if existing.is_offline {
                    tx.execute(
                        "UPDATE assets SET is_offline = 0, file_size = ?2, mtime_ms = ?3, updated_at = ?4
                         WHERE id = ?1",
                        params![existing.id, file_size as i64, mtime_ms, now],
                    )
                    .map_err(db_err)?;
                    stats.assets_restored += 1;
                } else if existing.file_size != file_size as i64 || existing.mtime_ms != mtime_ms {
                    // 文件被替换：刷新元信息、HDR 标识与哈希，保留原 ID 与标签/评分/备注，并递增变更计数以推送同事
                    if let Ok(bytes) = fs::read(abs_path) {
                        let hash = blake3::hash(&bytes).to_hex().to_string();
                        if let Ok((meta, palette)) = Router::probe_and_palette_from_bytes(abs_path, &bytes) {
                            tx.execute(
                                "UPDATE assets
                                 SET file_size = ?2, file_hash = ?3, natural_width = ?4, natural_height = ?5,
                                     aspect_ratio = ?6, color_mode = ?7, bit_depth = ?8,
                                     icc_profile = ?9, hdr_type = ?10, mtime_ms = ?11, updated_at = ?12
                                 WHERE id = ?1",
                                params![
                                    existing.id,
                                    bytes.len() as i64,
                                    hash,
                                    i64::from(meta.width),
                                    i64::from(meta.height),
                                    meta.aspect_ratio(),
                                    meta.color_mode,
                                    i64::from(meta.bit_depth),
                                    meta.icc_profile,
                                    meta.hdr_type,
                                    mtime_ms,
                                    now,
                                ],
                            )
                            .map_err(db_err)?;
                            if !palette.is_empty() {
                                let _ = crate::media::palette::store(&tx, &existing.id, &palette);
                            }
                            stats.assets_updated += 1;
                        }
                    }
                }
                continue;
            }

            // 全新文件：读取、探测尺寸与色板并写入本地 DB
            let Ok(bytes) = fs::read(abs_path) else {
                continue;
            };
            if bytes.is_empty() {
                continue;
            }
            let hash = blake3::hash(&bytes).to_hex().to_string();
            let Ok((meta, palette)) = Router::probe_and_palette_from_bytes(abs_path, &bytes) else {
                continue;
            };
            let actual_size = bytes.len() as i64;
            drop(bytes);

            let file_name = abs_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| format!("unnamed.{ext}"));
            let stored_ext = if meta.format.is_camera_raw() && !ext.is_empty() {
                ext.as_str()
            } else {
                meta.format.ext()
            };
            let asset_id = deterministic_id(nas_library_id, "nasa", rel_path);

            let inserted = tx
                .execute(
                    "INSERT OR IGNORE INTO assets
                     (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                      natural_width, natural_height, aspect_ratio,
                      color_mode, bit_depth, icc_profile, hdr_type, rating, note, source_url,
                      is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,0,'','',0,0,?15,?16,?16,'')",
                    params![
                        asset_id,
                        root_id,
                        rel_path,
                        file_name,
                        stored_ext,
                        actual_size,
                        hash,
                        i64::from(meta.width),
                        i64::from(meta.height),
                        meta.aspect_ratio(),
                        meta.color_mode,
                        i64::from(meta.bit_depth),
                        meta.icc_profile,
                        meta.hdr_type,
                        mtime_ms,
                        now,
                    ],
                )
                .map_err(db_err)?;

            if inserted > 0 {
                if let Some(ref fid) = folder_id {
                    let _ = tx.execute(
                        "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)",
                        params![asset_id, fid, now],
                    );
                }
                let _ = crate::db::fts::insert_row(&tx, &asset_id, &file_name, "", "");
                if !palette.is_empty() {
                    let _ = crate::media::palette::store(&tx, &asset_id, &palette);
                }
                existing_assets.insert(
                    rel_key,
                    ExistingAssetEntry {
                        id: asset_id,
                        file_size: actual_size,
                        mtime_ms,
                        is_offline: false,
                        is_trashed: false,
                    },
                );
                stats.assets_added += 1;
            }
        }
        tx.commit().map_err(db_err)?;
    }

    // 5. 标记已从 NAS 磁盘消失的在线素材为离线（绝不删除用户标签/评分/备注）
    {
        let tx = conn.transaction().map_err(db_err)?;
        for (rel_key, entry) in &existing_assets {
            if !entry.is_offline && !entry.is_trashed && !seen_rel_keys.contains(rel_key) {
                tx.execute(
                    "UPDATE assets SET is_offline = 1, updated_at = ?2 WHERE id = ?1",
                    params![entry.id, now],
                )
                .map_err(db_err)?;
                stats.assets_marked_offline += 1;
            }
        }
        tx.commit().map_err(db_err)?;
    }

    Ok(stats)
}

fn normalize_rel_key(rel: &str) -> String {
    let clean = rel.replace('\\', "/");
    let trimmed = clean.trim_start_matches('/');
    #[cfg(windows)]
    {
        trimmed.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_string()
    }
}

fn walk_nas_dir(
    root: &Path,
    dir: &Path,
    segs: &mut Vec<String>,
    depth: usize,
    out_dirs: &mut Vec<Vec<String>>,
    out_files: &mut Vec<DiscoveredNasFile>,
) {
    if depth > MAX_SCAN_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<_> = entries.filter_map(Result::ok).collect();
    items.sort_by_key(|e| e.file_name());

    for entry in items {
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            if should_skip_dir_name(&name) {
                continue;
            }
            segs.push(name);
            out_dirs.push(segs.clone());
            walk_nas_dir(root, &path, segs, depth + 1, out_dirs, out_files);
            segs.pop();
        } else if ft.is_file() {
            if name.starts_with('.') {
                continue;
            }
            let Some(ext) = path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .filter(|e| !e.is_empty())
            else {
                continue;
            };
            if format_from_ext(&ext).is_none() {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let size = meta.len();
            if size == 0 {
                continue;
            }
            let rel = path
                .strip_prefix(root)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| name.clone());
            out_files.push(DiscoveredNasFile {
                abs_path: path,
                rel_path: rel,
                dir_segs: segs.clone(),
                ext,
                file_size: size,
                mtime_ms: file_mtime_ms(&meta),
            });
        }
    }
}

/// 当前本地库同步状态快照（实体键 -> 规范 JSON 状态 + 对应 OpKind），用于精确增量 Diff。
struct LocalEntitySnapshot {
    states: HashMap<String, String>,
    ops: HashMap<String, OpKind>,
    order: Vec<String>,
}

fn collect_local_snapshot(conn: &Connection, root_id: &str) -> MiaoResult<LocalEntitySnapshot> {
    let mut states = HashMap::new();
    let mut ops = HashMap::new();
    let mut order = Vec::new();

    let mut record = |key: String, kind: OpKind| {
        let state_json = serde_json::to_string(&kind).unwrap_or_default();
        if !states.contains_key(&key) {
            order.push(key.clone());
        }
        states.insert(key.clone(), state_json);
        ops.insert(key, kind);
    };

    // 1. 文件夹（按 path 升序确保父目录先于子目录）
    {
        let mut stmt = conn
            .prepare(
                "SELECT id, parent_id, name, path, sort_order, color, icon
                 FROM folders ORDER BY path ASC",
            )
            .map_err(db_err)?;
        let rows: Vec<OpKind> = stmt
            .query_map([], |r| {
                Ok(OpKind::FolderUpsert {
                    id: r.get(0)?,
                    parent_id: r.get(1)?,
                    name: r.get(2)?,
                    path: r.get(3)?,
                    sort_order: r.get(4)?,
                    color: r.get(5)?,
                    icon: r.get(6)?,
                })
            })
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        for op in rows {
            if let OpKind::FolderUpsert { ref id, .. } = op {
                record(format!("folder:{id}"), op);
            }
        }
    }

    // 2. 素材基础信息与可并发字段（显式包含 rating=0 / note="" 等清零状态，确保删改同步）
    struct AssetRow {
        id: String,
        base: OpKind,
        rating: i64,
        note: String,
        source_url: String,
        is_trashed: bool,
        trashed_at: Option<i64>,
    }
    {
        let mut stmt = conn
            .prepare(
                "SELECT id, rel_path, file_name, ext, file_size, file_hash,
                        natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                        imported_at, mtime_ms, rating, note, source_url, is_trashed, trashed_at
                 FROM assets WHERE root_id = ?1 ORDER BY id ASC",
            )
            .map_err(db_err)?;
        let rows: Vec<AssetRow> = stmt
            .query_map(params![root_id], |r| {
                let id: String = r.get(0)?;
                Ok(AssetRow {
                    id: id.clone(),
                    base: OpKind::AssetUpsert {
                        id,
                        rel_path: r.get(1)?,
                        file_name: r.get(2)?,
                        ext: r.get(3)?,
                        file_size: r.get(4)?,
                        file_hash: r.get(5)?,
                        natural_width: r.get(6)?,
                        natural_height: r.get(7)?,
                        aspect_ratio: r.get(8)?,
                        color_mode: r.get(9)?,
                        bit_depth: r.get(10)?,
                        imported_at: r.get(11)?,
                        mtime_ms: r.get(12)?,
                    },
                    rating: r.get(13)?,
                    note: r.get(14)?,
                    source_url: r.get(15)?,
                    is_trashed: r.get::<_, i64>(16)? != 0,
                    trashed_at: r.get(17)?,
                })
            })
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;

        for row in rows {
            record(format!("asset:{}", row.id), row.base);
            record(
                format!("asset_rating:{}", row.id),
                OpKind::AssetSetField {
                    asset_id: row.id.clone(),
                    change: AssetFieldValue::Rating(row.rating),
                },
            );
            record(
                format!("asset_note:{}", row.id),
                OpKind::AssetSetField {
                    asset_id: row.id.clone(),
                    change: AssetFieldValue::Note(row.note),
                },
            );
            record(
                format!("asset_url:{}", row.id),
                OpKind::AssetSetField {
                    asset_id: row.id.clone(),
                    change: AssetFieldValue::SourceUrl(row.source_url),
                },
            );
            record(
                format!("asset_trash:{}", row.id),
                OpKind::AssetSetField {
                    asset_id: row.id,
                    change: AssetFieldValue::Trashed {
                        is_trashed: row.is_trashed,
                        trashed_at: row.trashed_at,
                    },
                },
            );
        }
    }

    // 3. 标签关联
    {
        let mut stmt = conn
            .prepare(
                "SELECT at.asset_id, t.name
                 FROM asset_tags at
                 JOIN tags t ON t.id = at.tag_id
                 JOIN assets a ON a.id = at.asset_id
                 WHERE a.root_id = ?1
                 ORDER BY at.asset_id ASC, t.name ASC",
            )
            .map_err(db_err)?;
        let rows: Vec<(String, String)> = stmt
            .query_map(params![root_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        for (asset_id, tag_name) in rows {
            let key = format!("asset_tag:{asset_id}:{}", tag_name.trim().to_lowercase());
            record(
                key,
                OpKind::AssetTagSet {
                    asset_id,
                    tag_name,
                    present: true,
                },
            );
        }
    }

    // 4. 一图多分组关联
    {
        let mut stmt = conn
            .prepare(
                "SELECT af.asset_id, af.folder_id
                 FROM asset_folders af
                 JOIN assets a ON a.id = af.asset_id
                 WHERE a.root_id = ?1
                 ORDER BY af.asset_id ASC, af.folder_id ASC",
            )
            .map_err(db_err)?;
        let rows: Vec<(String, String)> = stmt
            .query_map(params![root_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        for (asset_id, folder_id) in rows {
            let key = format!("asset_folder:{asset_id}:{folder_id}");
            record(
                key,
                OpKind::AssetFolderSet {
                    asset_id,
                    folder_id,
                    present: true,
                },
            );
        }
    }

    // 5. 白板与节点
    {
        let mut stmt = conn
            .prepare(
                "SELECT id, name, folder_id, viewport_x, viewport_y, viewport_zoom, bg_style
                 FROM boards ORDER BY id ASC",
            )
            .map_err(db_err)?;
        let rows: Vec<OpKind> = stmt
            .query_map([], |r| {
                Ok(OpKind::BoardUpsert {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    folder_id: r.get(2)?,
                    viewport_x: r.get(3)?,
                    viewport_y: r.get(4)?,
                    viewport_zoom: r.get(5)?,
                    bg_style: r.get(6)?,
                })
            })
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        for op in rows {
            if let OpKind::BoardUpsert { ref id, .. } = op {
                record(format!("board:{id}"), op);
            }
        }
    }
    {
        let mut stmt = conn
            .prepare(
                "SELECT id, board_id, parent_id, type, asset_id, x, y, width, height, rotation, z_index, props_json
                 FROM board_nodes
                 ORDER BY CASE WHEN parent_id IS NULL THEN 0 ELSE 1 END, z_index ASC",
            )
            .map_err(db_err)?;
        let rows: Vec<OpKind> = stmt
            .query_map([], |r| {
                Ok(OpKind::BoardNodeUpsert {
                    id: r.get(0)?,
                    board_id: r.get(1)?,
                    parent_id: r.get(2)?,
                    node_type: r.get(3)?,
                    asset_id: r.get(4)?,
                    x: r.get(5)?,
                    y: r.get(6)?,
                    width: r.get(7)?,
                    height: r.get(8)?,
                    rotation: r.get(9)?,
                    z_index: r.get(10)?,
                    props_json: r.get(11)?,
                })
            })
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        for op in rows {
            if let OpKind::BoardNodeUpsert { ref id, .. } = op {
                record(format!("board_node:{id}"), op);
            }
        }
    }

    Ok(LocalEntitySnapshot { states, ops, order })
}

fn load_last_exported(conn: &Connection) -> MiaoResult<HashMap<String, String>> {
    let mut stmt = conn
        .prepare("SELECT entity_key, state_json FROM sync_last_exported")
        .map_err(db_err)?;
    let rows: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    Ok(rows.into_iter().collect())
}

fn save_last_exported(conn: &mut Connection, states: &HashMap<String, String>) -> MiaoResult<()> {
    let tx = conn.transaction().map_err(db_err)?;
    tx.execute("DELETE FROM sync_last_exported", [])
        .map_err(db_err)?;
    {
        let mut stmt = tx
            .prepare("INSERT INTO sync_last_exported (entity_key, state_json) VALUES (?1, ?2)")
            .map_err(db_err)?;
        for (k, v) in states {
            stmt.execute(params![k, v]).map_err(db_err)?;
        }
    }
    tx.commit().map_err(db_err)?;
    Ok(())
}

/// 对比当前本地状态与上次导出快照，仅生成发生新增/变更/删除的 OpEntry。
fn diff_to_ops(
    current: &LocalEntitySnapshot,
    previous: &HashMap<String, String>,
    clock: &mut HlcClock,
    device_id: &str,
) -> Vec<OpEntry> {
    let now = system_now_ms();
    let mut out = Vec::new();
    let mut push = |kind: OpKind| {
        out.push(OpEntry {
            op_id: crate::db::ids::new_id(),
            hlc: clock.tick(now).to_canonical(),
            device_id: device_id.to_string(),
            kind,
        });
    };

    let is_initial = previous.is_empty();

    // 1. 新增与修改
    for key in &current.order {
        let cur_json = &current.states[key];
        if previous.get(key) == Some(cur_json) {
            continue;
        }
        if let Some(op) = current.ops.get(key) {
            // 首次同步时跳过默认值（rating=0、空备注、空 URL、未进回收站），避免无谓噪音并防止覆盖同事已有值
            if is_initial {
                match op {
                    OpKind::AssetSetField {
                        change: AssetFieldValue::Rating(0),
                        ..
                    }
                    | OpKind::AssetSetField {
                        change: AssetFieldValue::Trashed { is_trashed: false, .. },
                        ..
                    } => continue,
                    OpKind::AssetSetField {
                        change: AssetFieldValue::Note(s),
                        ..
                    }
                    | OpKind::AssetSetField {
                        change: AssetFieldValue::SourceUrl(s),
                        ..
                    } if s.is_empty() => continue,
                    _ => {}
                }
            }
            push(op.clone());
        }
    }

    // 2. 删除（上次已导出但本次已不存在）
    let mut removed_keys: Vec<&String> = previous
        .keys()
        .filter(|k| !current.states.contains_key(*k))
        .collect();
    removed_keys.sort();
    for key in removed_keys {
        let prev_json = &previous[key];
        let Ok(prev_op) = serde_json::from_str::<OpKind>(prev_json) else {
            continue;
        };
        match prev_op {
            OpKind::FolderUpsert { id, .. } => {
                push(OpKind::FolderDelete { id });
            }
            OpKind::AssetTagSet {
                asset_id, tag_name, ..
            } => {
                push(OpKind::AssetTagSet {
                    asset_id,
                    tag_name,
                    present: false,
                });
            }
            OpKind::AssetFolderSet {
                asset_id,
                folder_id,
                ..
            } => {
                push(OpKind::AssetFolderSet {
                    asset_id,
                    folder_id,
                    present: false,
                });
            }
            OpKind::BoardNodeUpsert { id, board_id, .. } => {
                push(OpKind::BoardNodeDelete {
                    board_id,
                    node_id: id,
                });
            }
            _ => {}
        }
    }

    out
}

/// 执行一次完整的 NAS 共享索引库协同同步：
/// 提取本机增量改动 → 拉取并 LWW 合并同事 OpLog → 增量扫盘发现 NAS 新文件/目录
/// → 仅在有实际变更时推送紧凑 OpLog → 共享 WebP 缩略图（绝不复制原图）。
pub fn sync_nas_indexed_now(
    db_path: &Path,
    cache_root: &Path,
    backend: &dyn SyncBackend,
    device_id: &str,
) -> MiaoResult<SyncRunReport> {
    let dev = device_id.trim();
    if dev.is_empty() {
        return Err(MiaoError::InvalidArgs("device_id 不得为空".into()));
    }
    let started = Instant::now();
    let mut db = Db::open(db_path, OpenMode::ReadWrite)?;
    merge::ensure_sync_tables(db.conn())?;

    let (nas_root, nas_library_id) = crate::db::indexed_fs::nas_shared_root(db.conn())?
        .ok_or_else(|| {
            MiaoError::InvalidArgs("当前库未绑定 NAS 共享索引根目录".into())
        })?;

    let mut report = SyncRunReport {
        device_id: dev.to_string(),
        thin_client: false,
        ..Default::default()
    };
    let mut clock = HlcClock::new(dev);
    merge::seed_hlc_clock(db.conn(), &mut clock);

    // ---- 1. 先捕获拉取前的本机增量编辑，并将本机新 HLC 提前登记进 sync_field_hlc ----
    // 这样在 Pull 合并同事更旧的并发编辑时，LWW 严格保住本机更新值，彻底杜绝双端永久分叉！
    let prev_exported = load_last_exported(db.conn())?;
    let pre_pull_snap = collect_local_snapshot(db.conn(), &nas_root.id)?;
    let mut local_delta_ops = diff_to_ops(&pre_pull_snap, &prev_exported, &mut clock, dev);
    if !local_delta_ops.is_empty() {
        let tx = db.conn_mut().transaction().map_err(db_err)?;
        merge::record_local_op_watermarks(&tx, &local_delta_ops)?;
        tx.commit().map_err(db_err)?;
    }

    // ---- 2. Pull：拉取其他同事尚未应用的 OpLog 分片，按 HLC 全序 LWW 合并 ----
    let remote_logs = backend.list_prefix("oplogs")?;
    let mut pending_ops: Vec<(String, Vec<OpEntry>)> = Vec::new();
    for key in remote_logs {
        if !key.ends_with(".jsonl") {
            continue;
        }
        let already: Option<i64> = db
            .conn()
            .query_row(
                "SELECT 1 FROM sync_applied_logs WHERE segment_key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        if already.is_some() {
            continue;
        }
        if let Some(bytes) = backend.get(&key)? {
            let entries = decode_jsonl(&bytes)?;
            report.pulled_segments += 1;
            report.pulled_ops += entries.len() as u32;
            pending_ops.push((key, entries));
        }
    }

    if !pending_ops.is_empty() {
        let now_ms = system_now_ms();
        let tx = db.conn_mut().transaction().map_err(db_err)?;
        let mut flat: Vec<OpEntry> = Vec::new();
        let mut seg_keys: Vec<String> = Vec::new();
        for (k, entries) in pending_ops {
            seg_keys.push(k);
            flat.extend(entries);
        }
        flat.sort_by(|a, b| HlcTimestamp::compare_canonical(&a.hlc, &b.hlc));
        for op in &flat {
            if let Ok(parsed) = op.hlc.parse::<HlcTimestamp>() {
                clock.receive(&parsed, now_ms);
            }
            if merge::apply_op(&tx, &nas_root.id, op)? {
                report.applied_ops += 1;
            }
        }
        for k in &seg_keys {
            tx.execute(
                "INSERT OR IGNORE INTO sync_applied_logs (segment_key, applied_at) VALUES (?1, ?2)",
                params![k, now_ms as i64],
            )
            .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)?;
    }

    // 仅在 Pull 有实际合并时才重拍 post_pull_snap，空闲轮询直接复用 pre_pull_snap 省一次全库快照
    let disk_stats = scan_nas_disk(
        db.conn_mut(),
        &nas_root.id,
        Path::new(&nas_root.root_path),
        &nas_library_id,
    )?;
    report.disk_folders_added = disk_stats.folders_added;
    report.disk_added = disk_stats.assets_added;
    report.disk_restored = disk_stats.assets_restored;
    report.disk_offline = disk_stats.assets_marked_offline;

    let disk_mutated = disk_stats.folders_added > 0
        || disk_stats.assets_added > 0
        || disk_stats.assets_updated > 0;
    let any_state_change = !local_delta_ops.is_empty()
        || report.applied_ops > 0
        || disk_mutated
        || disk_stats.assets_restored > 0
        || disk_stats.assets_marked_offline > 0
        || prev_exported.is_empty();

    let final_snap_opt = if any_state_change {
        let post_pull_states = if report.applied_ops > 0 {
            collect_local_snapshot(db.conn(), &nas_root.id)?.states
        } else {
            pre_pull_snap.states
        };
        let final_snap = collect_local_snapshot(db.conn(), &nas_root.id)?;
        // 若扫盘发现了 NAS 上新增或外部修改的源文件/目录，一并纳入本次推送并写水位
        if disk_mutated {
            let scan_delta = diff_to_ops(&final_snap, &post_pull_states, &mut clock, dev);
            if !scan_delta.is_empty() {
                let tx = db.conn_mut().transaction().map_err(db_err)?;
                merge::record_local_op_watermarks(&tx, &scan_delta)?;
                tx.commit().map_err(db_err)?;
                local_delta_ops.extend(scan_delta);
            }
        }
        Some(final_snap)
    } else {
        None
    };

    // ---- 3. Push：仅当存在真实本地增量时才写入紧凑 OpLog 分片（严格递增段序号防同毫秒覆盖）----
    let now_ms = system_now_ms();
    if !local_delta_ops.is_empty() {
        let seq = merge::next_segment_seq(db.conn(), dev, now_ms);
        let seg_key = oplog_segment_key(dev, now_ms, seq);
        let bytes = encode_jsonl(&local_delta_ops)?;
        backend.put_atomic(&seg_key, &bytes)?;
        db.conn()
            .execute(
                "INSERT OR IGNORE INTO sync_applied_logs (segment_key, applied_at) VALUES (?1, ?2)",
                params![seg_key, now_ms as i64],
            )
            .map_err(db_err)?;
        db.conn()
            .execute(
                "INSERT INTO sync_state (device_id, last_oplog_key, last_synced_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(device_id) DO UPDATE SET
                   last_oplog_key = excluded.last_oplog_key,
                   last_synced_at = excluded.last_synced_at",
                params![dev, seg_key, now_ms as i64],
            )
            .map_err(db_err)?;
        report.pushed_ops = local_delta_ops.len() as u32;
    } else {
        // 即使本次无新增操作，也刷新本机心跳时间戳以便界面显示“刚刚已同步”
        db.conn()
            .execute(
                "INSERT INTO sync_state (device_id, last_oplog_key, last_synced_at)
                 VALUES (?1, COALESCE((SELECT last_oplog_key FROM sync_state WHERE device_id = ?1), ''), ?2)
                 ON CONFLICT(device_id) DO UPDATE SET
                   last_synced_at = excluded.last_synced_at",
                params![dev, now_ms as i64],
            )
            .map_err(db_err)?;
    }

    if let Some(final_snap) = final_snap_opt {
        save_last_exported(db.conn_mut(), &final_snap.states)?;
    }

    // ---- 4. 增量补齐未上云的本地桶缩略图（依托 sync_pushed_thumbs 跳过已同步项，空闲轮询 0 次 SMB / 0 次 SSD 读盘）----
    const MAX_SYNC_THUMB_PROBES: u32 = 64;
    let cache = CacheStore::new(cache_root);

    let unpushed_hashes: Vec<String> = {
        let mut stmt = db
            .conn()
            .prepare(
                "SELECT DISTINCT a.file_hash
                 FROM assets a
                 LEFT JOIN sync_pushed_thumbs s ON s.file_hash = a.file_hash
                 WHERE a.root_id = ?1 AND a.is_trashed = 0 AND a.is_offline = 0
                   AND a.file_hash != '' AND s.file_hash IS NULL
                 ORDER BY a.imported_at DESC
                 LIMIT ?2",
            )
            .map_err(db_err)?;
        let rows: Vec<String> = stmt
            .query_map(params![nas_root.id, i64::from(MAX_SYNC_THUMB_PROBES)], |r| r.get(0))
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        rows
    };

    if !unpushed_hashes.is_empty() {
        let mut newly_recorded: Vec<(String, u32)> = Vec::new();
        for hash in unpushed_hashes {
            // 仅探测本地是否存在已生成桶（零读盘），有则尝试增量上传至 NAS L2.5；
            // 下载方向由视口 L2.5 按需回填 + 后台低并发配额预热统一接管，绝不在此阻塞 OpLog 同步
            let mut local_best: Option<(u32, PathBuf)> = None;
            for &b in crate::media::STANDARD_BUCKETS.iter().rev() {
                if cache.contains_bucket_thumb(b, &hash) {
                    if let Ok(p) = cache.bucket_thumb_path(b, &hash) {
                        local_best = Some((b, p));
                        break;
                    }
                }
            }
            if let Some((local_bucket, local_path)) = local_best {
                if let Ok(uploaded) =
                    cas::upload_bucket_thumb_if_missing(backend, local_bucket, &hash, &local_path)
                {
                    if uploaded {
                        report.thumbs_uploaded += 1;
                    }
                    newly_recorded.push((hash, local_bucket));
                }
            }
        }
        if !newly_recorded.is_empty() {
            let tx = db.conn_mut().transaction().map_err(db_err)?;
            {
                let mut ins = tx
                    .prepare(
                        "INSERT INTO sync_pushed_thumbs (file_hash, bucket) VALUES (?1, ?2)
                         ON CONFLICT(file_hash) DO UPDATE SET bucket = MAX(bucket, excluded.bucket)",
                    )
                    .map_err(db_err)?;
                for (h, b) in newly_recorded {
                    let _ = ins.execute(params![h, i64::from(b)]);
                }
            }
            tx.commit().map_err(db_err)?;
        }
    }

    report.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{folders, tags, LibrarySession, OpenOptions};
    use crate::sync::backend::FsSyncBackend;
    use tempfile::TempDir;

    fn tiny_png_bytes(r: u8, g: u8, b: u8) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(4, 4, image::Rgb([r, g, b]));
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    }

    #[test]
    fn two_colleagues_collaborate_on_shared_nas_indexed_library_without_lock_conflict() {
        let nas_dir = TempDir::new().unwrap();
        let alice_local = TempDir::new().unwrap();
        let alice_cache = TempDir::new().unwrap();
        let bob_local = TempDir::new().unwrap();
        let bob_cache = TempDir::new().unwrap();

        // NAS 上已有的真实目录和原始图片
        let char_dir = nas_dir.path().join("角色");
        fs::create_dir_all(&char_dir).unwrap();
        fs::write(char_dir.join("hero.png"), tiny_png_bytes(240, 80, 40)).unwrap();

        // 1. Alice 与 Bob 分别用各自本机 DB 同时打开并绑定同一个 NAS 文件夹（零锁冲突！）
        let alice_session = LibrarySession::open(OpenOptions::new(alice_local.path())).unwrap();
        let bob_session = LibrarySession::open(OpenOptions::new(bob_local.path())).unwrap();
        let alice_db = alice_session.db_path().to_path_buf();
        let bob_db = bob_session.db_path().to_path_buf();

        let init_a = init_nas_shared_library(&alice_db, nas_dir.path(), Some("团队素材")).unwrap();
        let init_b = init_nas_shared_library(&bob_db, nas_dir.path(), None).unwrap();
        assert_eq!(init_a.library_id, init_b.library_id, "双端必须共享同一 libraryId");
        assert_eq!(init_b.library_name, "团队素材");

        let backend = FsSyncBackend::new(&init_a.sync_dir_path).unwrap();

        // 2. 两人各自首次同步（同时打开，不释放各自的本地锁！）
        let rep_a1 = sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
        assert_eq!(rep_a1.disk_folders_added, 1);
        assert_eq!(rep_a1.disk_added, 1);

        let rep_b1 = sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();
        assert_eq!(rep_b1.pulled_segments, 1);
        assert!(rep_b1.applied_ops >= 2);
        assert_eq!(rep_b1.disk_added, 0, "Bob 已通过 OpLog 拿到 hero.png，扫盘不重复入库");

        // 3. Alice 给 hero.png 打标 + 5 星；Bob 同时给 hero.png 写备注 + 直接往 NAS 放第二张图
        let hero_id: String = alice_session
            .db()
            .conn()
            .query_row("SELECT id FROM assets WHERE file_name = 'hero.png'", [], |r| r.get(0))
            .unwrap();
        let tag_id = tags::find_or_create(alice_session.db().conn(), "主角").unwrap();
        alice_session
            .db()
            .conn()
            .execute(
                "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1, ?2, 100)",
                params![hero_id, tag_id],
            )
            .unwrap();
        alice_session
            .db()
            .conn()
            .execute("UPDATE assets SET rating = 5 WHERE id = ?1", params![hero_id])
            .unwrap();

        bob_session
            .db()
            .conn()
            .execute(
                "UPDATE assets SET note = '二稿光影不错' WHERE id = ?1",
                params![hero_id],
            )
            .unwrap();
        let scene_dir = nas_dir.path().join("场景");
        fs::create_dir_all(&scene_dir).unwrap();
        fs::write(scene_dir.join("forest.png"), tiny_png_bytes(40, 180, 90)).unwrap();

        // 双方同步：字段级 LWW 合并 + 增量发现新图
        let rep_a2 = sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
        assert!(rep_a2.pushed_ops >= 2);
        let rep_b2 = sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();
        assert!(rep_b2.applied_ops >= 2);
        let _rep_a3 = sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();

        // 验证双端最终完全一致：2 张图、2 个文件夹、5 星、备注、标签全部保留！
        for s in [&alice_session, &bob_session] {
            let count: i64 = s
                .db()
                .conn()
                .query_row("SELECT COUNT(*) FROM assets WHERE is_trashed = 0", [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, 2);
            let (rating, note): (i64, String) = s
                .db()
                .conn()
                .query_row(
                    "SELECT rating, note FROM assets WHERE id = ?1",
                    params![hero_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(rating, 5);
            assert_eq!(note, "二稿光影不错");
            let tag_list = tags::tags_of_asset(s.db().conn(), &hero_id).unwrap();
            assert_eq!(tag_list.len(), 1);
            assert_eq!(tag_list[0].name, "主角");
            assert_eq!(folders::list_all(s.db().conn()).unwrap().len(), 2);
        }

        // 4. Alice 移除标签“主角”，Bob 同步后该标签也同步消失；无变更再次同步推 0 条
        alice_session
            .db()
            .conn()
            .execute("DELETE FROM asset_tags WHERE asset_id = ?1", params![hero_id])
            .unwrap();
        let rep_a4 = sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
        assert_eq!(rep_a4.pushed_ops, 1, "只推送移除标签这 1 条增量");

        let rep_b3 = sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();
        assert!(rep_b3.applied_ops >= 1);
        assert!(tags::tags_of_asset(bob_session.db().conn(), &hero_id).unwrap().is_empty());

        let rep_noop = sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();
        assert_eq!(rep_noop.pushed_ops, 0, "无变更时应推送 0 条 OpLog");
        assert_eq!(rep_noop.pulled_segments, 0);

        alice_session.close().unwrap();
        bob_session.close().unwrap();
    }

    #[test]
    fn concurrent_edit_lww_converges_and_canonical_folder_paths_and_sort_orders() {
        let nas_dir = TempDir::new().unwrap();
        let alice_local = TempDir::new().unwrap();
        let alice_cache = TempDir::new().unwrap();
        let bob_local = TempDir::new().unwrap();
        let bob_cache = TempDir::new().unwrap();

        // 创建 14 个子目录，验证扫盘生成的 folders.path 规范为 /{id}/ 且 sort_order 为严格递增 Base62 键
        for i in 0..14 {
            let sub = nas_dir.path().join(format!("dir_{i:02}"));
            fs::create_dir_all(&sub).unwrap();
            if i == 0 {
                fs::write(sub.join("shared.png"), tiny_png_bytes(100, 140, 200)).unwrap();
            }
        }

        let alice_session = LibrarySession::open(OpenOptions::new(alice_local.path())).unwrap();
        let bob_session = LibrarySession::open(OpenOptions::new(bob_local.path())).unwrap();
        let alice_db = alice_session.db_path().to_path_buf();
        let bob_db = bob_session.db_path().to_path_buf();

        let init_a = init_nas_shared_library(&alice_db, nas_dir.path(), Some("收敛测试")).unwrap();
        let _init_b = init_nas_shared_library(&bob_db, nas_dir.path(), None).unwrap();
        let backend = FsSyncBackend::new(&init_a.sync_dir_path).unwrap();

        sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
        sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();

        // 验证文件夹路径格式与 sort_order 单调唯一性（支持 >12 个目录）
        let all_folders = folders::list_children(alice_session.db().conn(), None).unwrap();
        assert_eq!(all_folders.len(), 14);
        let mut prev_sort = String::new();
        for f in &all_folders {
            assert_eq!(f.path, format!("/{}/", f.id), "文件夹 path 必须使用规范 /{{id}}/ 格式");
            assert!(
                f.sort_order > prev_sort,
                "sort_order 必须严格递增无冲突：prev={prev_sort:?}, cur={:?}",
                f.sort_order
            );
            prev_sort = f.sort_order.clone();
        }

        let asset_id: String = alice_session
            .db()
            .conn()
            .query_row("SELECT id FROM assets WHERE file_name = 'shared.png'", [], |r| r.get(0))
            .unwrap();

        // 并发编辑同一字段 note：Alice 先改并推送，15ms 后 Bob 本地改为更新值再同步
        alice_session
            .db()
            .conn()
            .execute(
                "UPDATE assets SET note = 'alice-older' WHERE id = ?1",
                params![asset_id],
            )
            .unwrap();
        sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();

        std::thread::sleep(std::time::Duration::from_millis(15));
        bob_session
            .db()
            .conn()
            .execute(
                "UPDATE assets SET note = 'bob-newer' WHERE id = ?1",
                params![asset_id],
            )
            .unwrap();

        // Bob 同步（拉取 Alice 较旧 Op，但本地 LWW 水位较新应保留并推送 bob-newer）
        sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();
        // Alice 再同步 -> 双方必须收敛到同一个最新值 'bob-newer'，绝不永久分叉
        sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();

        let alice_note: String = alice_session
            .db()
            .conn()
            .query_row("SELECT note FROM assets WHERE id = ?1", params![asset_id], |r| r.get(0))
            .unwrap();
        let bob_note: String = bob_session
            .db()
            .conn()
            .query_row("SELECT note FROM assets WHERE id = ?1", params![asset_id], |r| r.get(0))
            .unwrap();
        assert_eq!(bob_note, "bob-newer");
        assert_eq!(alice_note, "bob-newer", "双端并发编辑后 LWW 必须最终收敛一致");

        alice_session.close().unwrap();
        bob_session.close().unwrap();
    }
}
