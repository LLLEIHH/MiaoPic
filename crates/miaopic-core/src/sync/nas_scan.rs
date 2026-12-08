//! NAS 共享目录增量扫盘与跨平台确定性 ID（从 `nas_indexed.rs` 按职责拆分）。
//!
//! ## Phase 5 修复
//! - 跨 OS 统一的 `deterministic_id` / `normalize_rel_key`：Windows / macOS / Linux 均按
//!   POSIX 分隔符 + 统一小写归一化计算哈希，根除跨平台大小写分裂重复入库；
//! - 空挂载点与目录读取故障保护：扫盘前强制校验 `.miaopic-sync/manifest.json` 与 `library_id`
//!   及根目录可读性，并在子目录 `read_dir` 失败时跳过该子树离线标记，彻底防止断盘误标全库离线。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{MiaoError, MiaoResult};
use crate::media::format::format_from_ext;
use crate::media::Router;
use crate::sync::nas_manifest::verify_nas_manifest;

/// 递归扫盘深度保护。
const MAX_SCAN_DEPTH: usize = 24;

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::Unknown(format!("NAS 扫盘 SQLite 错误: {e}"))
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

/// 跨平台统一相对路径键：Windows / macOS / Linux 均转换为 POSIX `/` 分隔、去除前导斜杠并统一小写。
pub fn normalize_rel_key(rel: &str) -> String {
    let clean = rel.replace('\\', "/");
    let trimmed = clean.trim_start_matches('/');
    trimmed.to_lowercase()
}

/// 基于 `(nas_library_id, kind, canonical_key)` 生成跨平台（Windows / macOS / Linux）完全一致的确定性 ID。
pub fn deterministic_id(nas_library_id: &str, kind: &str, key: &str) -> String {
    let canonical = key.replace('\\', "/").to_lowercase();
    let mut hasher = blake3::Hasher::new();
    hasher.update(nas_library_id.as_bytes());
    hasher.update(b":");
    hasher.update(kind.as_bytes());
    hasher.update(b":");
    hasher.update(canonical.as_bytes());
    let hex = hasher.finalize().to_hex();
    format!("{kind}_{}", &hex[..22])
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
///
/// ## 断盘 / 空挂载点保护
/// 在遍历与标记离线前强制校验：
/// 1. `root_path` 为可读目录；
/// 2. `<root_path>/.miaopic-sync/manifest.json` 存在且 `libraryId == nas_library_id`；
/// 3. 若某子目录发生瞬时 I/O 读取错误，绝不将该子目录下的已有素材误标离线。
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
    // 哨兵校验：空挂载点或挂载错卷时直接安全中止，绝不将全库误标离线
    if !verify_nas_manifest(root_path, nas_library_id) {
        return Ok(stats);
    }
    if fs::read_dir(root_path).is_err() {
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

    // 2. 递归遍历 NAS 目录（仅 stat，不读未变文件内容），记录发生 I/O 失败的子目录前缀
    let mut discovered_dirs: Vec<Vec<String>> = Vec::new();
    let mut discovered_files: Vec<DiscoveredNasFile> = Vec::new();
    let mut failed_dir_prefixes: Vec<String> = Vec::new();
    let mut root_read_failed = false;
    walk_nas_dir(
        root_path,
        root_path,
        &mut Vec::new(),
        0,
        &mut discovered_dirs,
        &mut discovered_files,
        &mut failed_dir_prefixes,
        &mut root_read_failed,
    );
    if root_read_failed {
        return Ok(stats);
    }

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
                    // 文件被替换：刷新元信息、HDR 标识、主色调与哈希，保留原 ID 与标签/评分/备注
                    if let Ok(bytes) = fs::read(abs_path) {
                        let hash = blake3::hash(&bytes).to_hex().to_string();
                        if let Ok((meta, palette)) =
                            Router::probe_and_palette_from_bytes(abs_path, &bytes)
                        {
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

    // 5. 标记已从 NAS 磁盘消失的在线素材为离线（再次确认哨兵完好，且跳过读取出错的子目录）
    if verify_nas_manifest(root_path, nas_library_id) {
        let tx = conn.transaction().map_err(db_err)?;
        for (rel_key, entry) in &existing_assets {
            if entry.is_offline || entry.is_trashed || seen_rel_keys.contains(rel_key) {
                continue;
            }
            if failed_dir_prefixes
                .iter()
                .any(|p| rel_key.starts_with(p.as_str()))
            {
                continue;
            }
            tx.execute(
                "UPDATE assets SET is_offline = 1, updated_at = ?2 WHERE id = ?1",
                params![entry.id, now],
            )
            .map_err(db_err)?;
            stats.assets_marked_offline += 1;
        }
        tx.commit().map_err(db_err)?;
    }

    Ok(stats)
}

#[allow(clippy::too_many_arguments)]
fn walk_nas_dir(
    root: &Path,
    dir: &Path,
    segs: &mut Vec<String>,
    depth: usize,
    out_dirs: &mut Vec<Vec<String>>,
    out_files: &mut Vec<DiscoveredNasFile>,
    failed_dir_prefixes: &mut Vec<String>,
    root_read_failed: &mut bool,
) {
    if depth > MAX_SCAN_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        if segs.is_empty() {
            *root_read_failed = true;
        } else {
            let prefix = format!("{}/", normalize_rel_key(&segs.join("/")));
            failed_dir_prefixes.push(prefix);
        }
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
            walk_nas_dir(
                root,
                &path,
                segs,
                depth + 1,
                out_dirs,
                out_files,
                failed_dir_prefixes,
                root_read_failed,
            );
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
