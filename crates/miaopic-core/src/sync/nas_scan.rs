//! NAS 共享目录无锁两阶段增量扫盘与跨平台确定性 ID。
//!
//! 断盘/空挂载点保护：扫盘前与标记离线前均强制校验 `.miaopic-sync/manifest.json` 的 `libraryId`，
//! 并在子目录 `read_dir` 失败时跳过该子树离线标记。

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::MiaoResult;
use crate::import::bundle::{
    file_mtime_ms, insert_asset_bundle, stored_ext, AssetBundle, DbAccess, DirectConn, FtsPayload,
    PooledDb,
};
use crate::media::format::{format_from_ext, ImageFormat, MAGIC_PROBE_LEN};
use crate::media::router::MediaMetadata;
use crate::media::{PaletteColor, Router};
use crate::sync::nas_manifest::verify_nas_manifest;

const MAX_SCAN_DEPTH: usize = 24;
/// 常规图片全量读盘提取色板阈值（超过则流式哈希 + 64 KB 文件头探测，避免 SMB 内存峰值）。
const MAX_NAS_FULL_READ_BYTES: u64 = 16 * 1024 * 1024;
/// PSD/PSB/TIFF/RAW/EXR 等重型专业格式在 SMB 上直接走流式哈希 + 头部探测的阈值。
const MAX_NAS_HEAVY_READ_BYTES: u64 = 4 * 1024 * 1024;

/// NAS 增量扫盘统计。
#[derive(Debug, Clone, Default)]
pub struct NasDiskScanStats {
    pub folders_added: u32,
    pub assets_added: u32,
    pub assets_updated: u32,
    pub assets_restored: u32,
    pub assets_marked_offline: u32,
}

/// 跨平台统一相对路径键：POSIX `/` 分隔、去除前导斜杠并统一小写。
pub fn normalize_rel_key(rel: &str) -> String {
    rel.replace('\\', "/").trim_start_matches('/').to_lowercase()
}

/// 基于 `(nas_library_id, kind, canonical_key)` 生成跨平台一致的确定性 ID。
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
    name.is_empty()
        || name.starts_with('.')
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "@eadir"
                | "#recycle"
                | "$recycle.bin"
                | "system volume information"
                | "__macosx"
                | "thumbs.db"
        )
}

struct ExistingAssetEntry {
    id: String,
    file_size: i64,
    mtime_ms: i64,
    file_hash: String,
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

enum PreparedNasAction {
    Restore {
        id: String,
        file_size: i64,
        mtime_ms: i64,
    },
    Update {
        id: String,
        actual_size: i64,
        hash: String,
        meta: MediaMetadata,
        palette: Vec<PaletteColor>,
        mtime_ms: i64,
        resurrect_trashed: bool,
    },
    Insert {
        rel_key: String,
        rel_path: String,
        dir_segs: Vec<String>,
        file_name: String,
        stored_ext: String,
        asset_id: String,
        actual_size: i64,
        hash: String,
        meta: MediaMetadata,
        palette: Vec<PaletteColor>,
        mtime_ms: i64,
    },
}

/// 无锁两阶段 NAS 增量扫盘（生产同步入口：短 RO 快照 → 零锁 SMB 扫盘/探测 → 200 条短 RW 事务提交）。
pub fn scan_nas_disk_pooled(
    db_path: &Path,
    root_id: &str,
    root_path: &Path,
    nas_library_id: &str,
) -> MiaoResult<NasDiskScanStats> {
    scan_nas_disk_inner(&mut PooledDb(db_path), root_id, root_path, nas_library_id)
}

/// 增量扫描 NAS 真实目录树（直接连接版本，供单测与工具复用）。
pub fn scan_nas_disk(
    conn: &mut Connection,
    root_id: &str,
    root_path: &Path,
    nas_library_id: &str,
) -> MiaoResult<NasDiskScanStats> {
    scan_nas_disk_inner(&mut DirectConn(conn), root_id, root_path, nas_library_id)
}

fn scan_nas_disk_inner(
    db: &mut impl DbAccess,
    root_id: &str,
    root_path: &Path,
    nas_library_id: &str,
) -> MiaoResult<NasDiskScanStats> {
    let mut stats = NasDiskScanStats::default();
    if !root_path.is_dir()
        || !verify_nas_manifest(root_path, nas_library_id)
        || fs::read_dir(root_path).is_err()
    {
        return Ok(stats);
    }

    // 阶段 1：短只读快照（池模式下立刻释放连接）
    let (mut folder_by_parent_name, mut existing_assets) = db.with_ro(|conn| {
        Ok((load_folder_parent_map(conn)?, load_existing_assets_map(conn, root_id)?))
    })?;

    // 阶段 2：零 SQLite 锁遍历目录树 + 对变化/新增文件执行 SMB 读盘、哈希与探针
    let mut discovered_dirs = Vec::new();
    let mut discovered_files = Vec::new();
    let mut failed_dir_prefixes = Vec::new();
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

    let mut seen_rel_keys = HashSet::with_capacity(discovered_files.len());
    let mut actions = Vec::new();
    for f in discovered_files {
        let rel_key = normalize_rel_key(&f.rel_path);
        seen_rel_keys.insert(rel_key.clone());

        if let Some(existing) = existing_assets.get(&rel_key) {
            if existing.is_trashed {
                // 回收站内原图未变化时保持回收站态；若磁盘同路径已被新内容替换（哈希变化），则自动复活为在线新资产
                if existing.file_size != f.file_size as i64 || existing.mtime_ms != f.mtime_ms {
                    if let Some((actual_size, hash, meta, palette)) =
                        read_and_probe(&f.abs_path, f.file_size, &f.ext)
                    {
                        if hash != existing.file_hash {
                            actions.push(PreparedNasAction::Update {
                                id: existing.id.clone(),
                                actual_size,
                                hash,
                                meta,
                                palette,
                                mtime_ms: f.mtime_ms,
                                resurrect_trashed: true,
                            });
                        }
                    }
                }
                continue;
            }
            if existing.is_offline {
                if existing.file_size != f.file_size as i64 || existing.mtime_ms != f.mtime_ms {
                    if let Some((actual_size, hash, meta, palette)) =
                        read_and_probe(&f.abs_path, f.file_size, &f.ext)
                    {
                        actions.push(PreparedNasAction::Update {
                            id: existing.id.clone(),
                            actual_size,
                            hash,
                            meta,
                            palette,
                            mtime_ms: f.mtime_ms,
                            resurrect_trashed: false,
                        });
                        continue;
                    }
                }
                actions.push(PreparedNasAction::Restore {
                    id: existing.id.clone(),
                    file_size: f.file_size as i64,
                    mtime_ms: f.mtime_ms,
                });
            } else if existing.file_size != f.file_size as i64 || existing.mtime_ms != f.mtime_ms {
                if let Some((actual_size, hash, meta, palette)) =
                    read_and_probe(&f.abs_path, f.file_size, &f.ext)
                {
                    actions.push(PreparedNasAction::Update {
                        id: existing.id.clone(),
                        actual_size,
                        hash,
                        meta,
                        palette,
                        mtime_ms: f.mtime_ms,
                        resurrect_trashed: false,
                    });
                }
            }
            continue;
        }

        let Some((actual_size, hash, meta, palette)) =
            read_and_probe(&f.abs_path, f.file_size, &f.ext)
        else {
            continue;
        };
        let file_name = f
            .abs_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| format!("unnamed.{}", f.ext));
        let ext = stored_ext(meta.format, &f.ext);
        let asset_id = deterministic_id(nas_library_id, "nasa", &f.rel_path);
        actions.push(PreparedNasAction::Insert {
            rel_key,
            rel_path: f.rel_path,
            dir_segs: f.dir_segs,
            file_name,
            stored_ext: ext,
            asset_id,
            actual_size,
            hash,
            meta,
            palette,
            mtime_ms: f.mtime_ms,
        });
    }

    let now = crate::db::migrate::now_ms();
    discovered_dirs.sort();
    let mut folder_id_by_rel = HashMap::new();

    // 阶段 3a：短 RW 锁确保目录存在
    if !discovered_dirs.is_empty() {
        db.with_rw(|conn| {
            let tx = conn.transaction()?;
            ensure_nas_folders_in_tx(
                &tx,
                &discovered_dirs,
                nas_library_id,
                now,
                &mut folder_by_parent_name,
                &mut folder_id_by_rel,
                &mut stats,
            )?;
            tx.commit()?;
            Ok(())
        })?;
    }

    // 阶段 3b：分 200 条短 RW 事务提交变更
    for chunk in actions.chunks(200) {
        db.with_rw(|conn| {
            let tx = conn.transaction()?;
            for act in chunk {
                match act {
                    PreparedNasAction::Restore { id, file_size, mtime_ms } => {
                        tx.prepare_cached(
                            "UPDATE assets SET is_offline = 0, file_size = ?2, mtime_ms = ?3, updated_at = ?4
                             WHERE id = ?1",
                        )?
                        .execute(params![id, file_size, mtime_ms, now])?;
                        stats.assets_restored += 1;
                    }
                    PreparedNasAction::Update {
                        id,
                        actual_size,
                        hash,
                        meta,
                        palette,
                        mtime_ms,
                        resurrect_trashed,
                    } => {
                        if *resurrect_trashed {
                            tx.prepare_cached(
                                "UPDATE assets
                                 SET file_size = ?2, file_hash = ?3, natural_width = ?4, natural_height = ?5,
                                     aspect_ratio = ?6, color_mode = ?7, bit_depth = ?8,
                                     icc_profile = ?9, hdr_type = ?10, mtime_ms = ?11,
                                     is_offline = 0, is_trashed = 0, trashed_at = NULL, updated_at = ?12
                                 WHERE id = ?1",
                            )?
                            .execute(params![
                                id,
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
                            ])?;
                            let _ = crate::db::fts::refresh_for_assets(&tx, std::slice::from_ref(id));
                            stats.assets_restored += 1;
                        } else {
                            tx.prepare_cached(
                                "UPDATE assets
                                 SET file_size = ?2, file_hash = ?3, natural_width = ?4, natural_height = ?5,
                                     aspect_ratio = ?6, color_mode = ?7, bit_depth = ?8,
                                     icc_profile = ?9, hdr_type = ?10, mtime_ms = ?11,
                                     is_offline = 0, updated_at = ?12
                                 WHERE id = ?1",
                            )?
                            .execute(params![
                                id,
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
                            ])?;
                            stats.assets_updated += 1;
                        }
                        if !palette.is_empty() {
                            let _ = crate::media::palette::store(&tx, id, palette);
                        }
                    }
                    PreparedNasAction::Insert {
                        rel_key,
                        rel_path,
                        dir_segs,
                        file_name,
                        stored_ext,
                        asset_id,
                        actual_size,
                        hash,
                        meta,
                        palette,
                        mtime_ms,
                    } => {
                        let folder_id = (!dir_segs.is_empty())
                            .then(|| folder_id_by_rel.get(&format!("/{}", dir_segs.join("/"))).cloned())
                            .flatten();
                        let (inserted, _) = insert_asset_bundle(
                            &tx,
                            &AssetBundle {
                                id: asset_id,
                                root_id,
                                rel_path,
                                file_name,
                                ext: stored_ext,
                                file_size: *actual_size,
                                file_hash: hash,
                                phash: None,
                                width: i64::from(meta.width),
                                height: i64::from(meta.height),
                                aspect_ratio: meta.aspect_ratio(),
                                color_mode: &meta.color_mode,
                                bit_depth: i64::from(meta.bit_depth),
                                icc_profile: meta.icc_profile.as_deref(),
                                hdr_type: &meta.hdr_type,
                                rating: 0,
                                note: "",
                                source_url: "",
                                mtime_ms: *mtime_ms,
                                now_ms: now,
                                folder_ids: folder_id.as_slice(),
                                palette,
                                fts: FtsPayload::Raw { file_name, note: "", tags: "" },
                                ignore_conflict: true,
                                best_effort_extras: true,
                            },
                        )?;
                        if inserted {
                            existing_assets.insert(
                                rel_key.clone(),
                                ExistingAssetEntry {
                                    id: asset_id.clone(),
                                    file_size: *actual_size,
                                    mtime_ms: *mtime_ms,
                                    file_hash: hash.clone(),
                                    is_offline: false,
                                    is_trashed: false,
                                },
                            );
                            stats.assets_added += 1;
                        }
                    }
                }
            }
            tx.commit()?;
            Ok(())
        })?;
    }

    // 阶段 3c：再次核对哨兵完好后，标记已从磁盘消失的在线素材为离线（跳过读取失败子树）
    let offline_ids: Vec<String> = existing_assets
        .iter()
        .filter(|(rel_key, e)| {
            !e.is_offline
                && !e.is_trashed
                && !seen_rel_keys.contains(*rel_key)
                && !failed_dir_prefixes.iter().any(|p| rel_key.starts_with(p.as_str()))
        })
        .map(|(_, e)| e.id.clone())
        .collect();
    if !offline_ids.is_empty() && verify_nas_manifest(root_path, nas_library_id) {
        db.with_rw(|conn| {
            let tx = conn.transaction()?;
            {
                let mut upd = tx.prepare_cached("UPDATE assets SET is_offline = 1, updated_at = ?2 WHERE id = ?1")?;
                for aid in &offline_ids {
                    upd.execute(params![aid, now])?;
                    stats.assets_marked_offline += 1;
                }
            }
            tx.commit()?;
            Ok(())
        })?;
    }

    Ok(stats)
}

/// 64 KB 流式哈希 + 文件头轻探测（绝不整文件读入百 MB PSD/PSB/TIFF/RAW）。
pub(crate) fn stream_hash_and_probe_header(path: &Path) -> Option<(i64, String, MediaMetadata)> {
    let (hash, file_size, header) = crate::media::cache::content_hash_file(
        path,
        crate::media::mem_budget::HEADER_PRECHECK_BYTES,
    )
    .ok()?;
    if file_size == 0 || header.is_empty() {
        return None;
    }
    let probe_slice = &header[..header.len().min(MAGIC_PROBE_LEN)];
    let fmt = crate::media::format::detect_format(path, probe_slice).ok()?;
    let (width, height) = probe_dimensions_lightweight(path, fmt, &header).unwrap_or((0, 0));
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let hdr_meta = crate::media::hdr::probe_hdr_metadata(fmt, &ext, &header);
    let (color_mode, bit_depth, hdr_type, icc_profile) =
        crate::media::router::color_meta(fmt, &header, hdr_meta.as_ref());
    let meta = MediaMetadata {
        hash: hash.clone(),
        format: fmt,
        width,
        height,
        color_mode,
        bit_depth,
        hdr_type,
        icc_profile,
    };
    Some((file_size as i64, hash, meta))
}

fn probe_dimensions_lightweight(path: &Path, fmt: ImageFormat, header: &[u8]) -> Option<(u32, u32)> {
    if let Some(dims) = crate::media::decode::probe_fast_dimensions(fmt, header)
        .filter(|&(w, h)| w > 0 && h > 0)
    {
        return Some(dims);
    }
    match fmt {
        ImageFormat::PsdRgb8 => crate::media::psd::header::parse_header_bytes(header)
            .ok()
            .filter(|h| h.width > 0 && h.height > 0)
            .map(|h| (h.width, h.height)),
        ImageFormat::Tiff => {
            let file = File::open(path).ok()?;
            let mut dec = tiff::decoder::Decoder::new(BufReader::new(file)).ok()?;
            let (w, h) = dec.dimensions().ok()?;
            if w == 0 || h == 0 {
                return None;
            }
            if matches!(crate::media::decode::extract_exif_orientation(ImageFormat::Tiff, header), 5..=8) {
                Some((h, w))
            } else {
                Some((w, h))
            }
        }
        _ => {
            let pre = crate::media::mem_budget::precheck_image_header_bytes(fmt, header);
            (pre.width > 0 && pre.height > 0).then_some((pre.width, pre.height))
        }
    }
}

fn read_and_probe(
    path: &Path,
    known_size: u64,
    ext: &str,
) -> Option<(i64, String, MediaMetadata, Vec<PaletteColor>)> {
    let is_heavy = matches!(
        format_from_ext(ext),
        Some(ImageFormat::PsdRgb8 | ImageFormat::Tiff | ImageFormat::CameraRaw | ImageFormat::Exr)
    );
    let threshold = if is_heavy { MAX_NAS_HEAVY_READ_BYTES } else { MAX_NAS_FULL_READ_BYTES };
    if known_size > threshold {
        let (actual_size, hash, meta) = stream_hash_and_probe_header(path)?;
        return Some((actual_size, hash, meta, Vec::new()));
    }
    let bytes = fs::read(path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let hash = blake3::hash(&bytes).to_hex().to_string();
    let analyzed = Router::analyze_for_import(path, &bytes, Some(hash.clone())).ok()?;
    Some((bytes.len() as i64, hash, analyzed.meta, analyzed.palette))
}

type FolderParentMap = HashMap<(Option<String>, String), (String, String)>;

fn load_folder_parent_map(conn: &Connection) -> MiaoResult<FolderParentMap> {
    let mut stmt = conn.prepare_cached("SELECT id, parent_id, name, path FROM folders")?;
    let rows = stmt
        .query_map([], |r| {
            let name: String = r.get(2)?;
            Ok(((r.get(1)?, normalize_rel_key(&name)), (r.get(0)?, r.get(3)?)))
        })?
        .collect::<Result<FolderParentMap, _>>()?;
    Ok(rows)
}

fn load_existing_assets_map(
    conn: &Connection,
    root_id: &str,
) -> MiaoResult<HashMap<String, ExistingAssetEntry>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, rel_path, file_size, mtime_ms, file_hash, is_offline, is_trashed FROM assets WHERE root_id = ?1",
    )?;
    let rows = stmt
        .query_map(params![root_id], |r| {
            let rel: String = r.get(1)?;
            Ok((
                normalize_rel_key(&rel),
                ExistingAssetEntry {
                    id: r.get(0)?,
                    file_size: r.get(2)?,
                    mtime_ms: r.get(3)?,
                    file_hash: r.get(4)?,
                    is_offline: r.get::<_, i64>(5)? != 0,
                    is_trashed: r.get::<_, i64>(6)? != 0,
                },
            ))
        })?
        .collect::<Result<HashMap<_, _>, _>>()?;
    Ok(rows)
}

fn ensure_nas_folders_in_tx(
    tx: &Connection,
    discovered_dirs: &[Vec<String>],
    nas_library_id: &str,
    now: i64,
    folder_by_parent_name: &mut FolderParentMap,
    folder_id_by_rel: &mut HashMap<String, String>,
    stats: &mut NasDiskScanStats,
) -> MiaoResult<()> {
    for segs in discovered_dirs {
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
            // 防碰撞：若原确定性 ID 已被改名或移位的其他目录占用，则按确定性碰撞序号派生新 ID，避免把新目录文件错归旧目录
            let mut fid = deterministic_id(nas_library_id, "nasf", &cur_rel_key);
            let target_norm = normalize_rel_key(seg);
            for salt in 1..=64u32 {
                let clash: Option<(Option<String>, String)> = tx
                    .prepare_cached("SELECT parent_id, name FROM folders WHERE id = ?1")?
                    .query_row(params![&fid], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()?;
                match clash {
                    None => break,
                    Some((p, n)) if p == cur_parent && normalize_rel_key(&n) == target_norm => {
                        break;
                    }
                    Some(_) => {
                        let salted = format!("{cur_rel_key}#c{salt}");
                        fid = deterministic_id(nas_library_id, "nasf", &salted);
                    }
                }
            }
            let mat_path = format!("{cur_parent_mat_path}{fid}/");
            let last_sort: Option<String> = tx
                .query_row("SELECT MAX(sort_order) FROM folders WHERE parent_id IS ?1", params![cur_parent], |r| r.get(0))
                .optional()
                .ok()
                .flatten();
            let sort_order = crate::db::fractional::between(last_sort.as_deref(), None)
                .unwrap_or_else(|_| "V".to_string());
            let inserted = tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO folders
                       (id, parent_id, name, path, sort_order, color, icon, created_at, updated_at, hlc_ts)
                     VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, ?6, ?6, '')",
                )?
                .execute(params![fid, cur_parent, seg, mat_path, sort_order, now])?;
            let (actual_id, actual_path) = if inserted > 0 {
                stats.folders_added += 1;
                (fid, mat_path)
            } else {
                tx.prepare_cached("SELECT id, path FROM folders WHERE id = ?1 OR path = ?2 LIMIT 1")?
                    .query_row(params![&fid, &mat_path], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })
                    .optional()?
                    .unwrap_or((fid, mat_path))
            };
            let actual_mat = if actual_path.ends_with('/') {
                actual_path
            } else {
                format!("{actual_path}/")
            };
            folder_by_parent_name.insert(lookup_key, (actual_id.clone(), actual_mat.clone()));
            folder_id_by_rel.insert(cur_rel_key.clone(), actual_id.clone());
            cur_parent = Some(actual_id);
            cur_parent_mat_path = actual_mat;
        }
    }
    Ok(())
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
            failed_dir_prefixes.push(format!("{}/", normalize_rel_key(&segs.join("/"))));
        }
        return;
    };
    let mut items: Vec<_> = entries.filter_map(Result::ok).collect();
    items.sort_by_key(|e| e.file_name());

    for entry in items {
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            if should_skip_dir_name(&name) {
                continue;
            }
            segs.push(name);
            out_dirs.push(segs.clone());
            walk_nas_dir(root, &path, segs, depth + 1, out_dirs, out_files, failed_dir_prefixes, root_read_failed);
            segs.pop();
        } else if ft.is_file() && !name.starts_with('.') {
            let Some(ext) = path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .filter(|e| !e.is_empty() && format_from_ext(e).is_some())
            else {
                continue;
            };
            let Ok(meta) = entry.metadata() else { continue };
            if meta.len() == 0 {
                continue;
            }
            let rel = path
                .strip_prefix(root)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or(name);
            out_files.push(DiscoveredNasFile {
                abs_path: path,
                rel_path: rel,
                dir_segs: segs.clone(),
                ext,
                file_size: meta.len(),
                mtime_ms: file_mtime_ms(&meta),
            });
        }
    }
}
