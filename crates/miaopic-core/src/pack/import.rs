//! `.miaopack` 素材包导入：按素材包名在根目录或指定父文件夹下创建独立容器文件夹，
//! 完整还原嵌套子文件夹、原图文件（兼容托管库与本地索引库）、标签、星级、备注、来源 URL、主色调与图钉批注。

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection};
use serde::Serialize;

use crate::db::folders;
use crate::db::fractional;
use crate::db::indexed_fs;
use crate::db::migrate::now_ms;
use crate::db::roots::{self, NewLibraryRoot, RootMode};
use crate::db::util::{in_placeholders, replace_file_atomic, with_savepoint, SQL_IN_CHUNK};
use crate::error::{MiaoError, MiaoResult};
use crate::import::bundle::{
    insert_asset_bundle, normalize_dims, tokenize_optional_fts, AssetBundle, DbAccess, DirectConn,
    FtsPayload, PooledDb,
};
use crate::import::copy::{managed_path, managed_path_with_suffix, sanitize_ext};
use crate::import::rel_path_of;
use crate::import::types::{CancelToken, ImportProgress, ImportStatus, ProgressSink};
use crate::media::{PaletteColor, Router};

use super::zip_io::ZipReader;
use super::{PackAssetEntry, PackManifest, MANIFEST_ENTRY_NAME, PACK_FORMAT_VERSION};

const MAX_MANIFEST_BYTES: u64 = super::zip_io::MAX_JSON_ENTRY_BYTES;
const BATCH_SIZE: usize = 64;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// `.miaopack` 导入结果统计。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPackResult {
    pub task_id: String,
    pub pack_name: String,
    pub root_folder_id: String,
    pub root_folder_name: String,
    pub folders_created: usize,
    pub assets_created: usize,
    pub duplicates_linked: usize,
    pub assets_failed: usize,
    pub annotations_created: usize,
    pub tags_applied: usize,
    pub cancelled: bool,
    pub elapsed_ms: u64,
}

enum TargetRootMode {
    Managed { root_id: String, root_path: PathBuf },
    Indexed { root_id: String, root_path: PathBuf },
}

impl TargetRootMode {
    fn root_id(&self) -> &str {
        match self {
            Self::Managed { root_id, .. } | Self::Indexed { root_id, .. } => root_id,
        }
    }

    fn root_path(&self) -> &Path {
        match self {
            Self::Managed { root_path, .. } | Self::Indexed { root_path, .. } => root_path,
        }
    }

    fn is_indexed(&self) -> bool {
        matches!(self, Self::Indexed { .. })
    }
}

struct PreparedPackAsset {
    asset_id: String,
    rel_path: String,
    abs_path: PathBuf,
    cleanup_on_rollback: bool,
    file_name: String,
    ext: String,
    file_size: i64,
    file_hash: String,
    phash: Option<i64>,
    width: i64,
    height: i64,
    aspect_ratio: f64,
    color_mode: String,
    bit_depth: i64,
    icc_profile: Option<String>,
    hdr_type: String,
    rating: i64,
    note: String,
    source_url: String,
    mtime_ms: i64,
    folder_ids: Vec<String>,
    tags: Vec<String>,
    palette: Vec<PaletteColor>,
    annotations: Vec<super::PackAnnotationEntry>,
    fts_fn_tok: String,
    fts_note_tok: String,
    fts_tags_tok: String,
    fts_ocr_tok: String,
    fts_prompt_tok: String,
    parsed_meta: Option<crate::ingest_meta::ParsedAssetMetadata>,
}

enum BatchAction {
    Insert(Box<PreparedPackAsset>),
    LinkDuplicate {
        existing_asset_id: String,
        folder_ids: Vec<String>,
        tags: Vec<String>,
    },
}

/// 直接连接版本：导入 `.miaopack` 素材包。
pub fn import_pack(
    conn: &mut Connection,
    db_path: &Path,
    pack_path: &Path,
    parent_folder_id: Option<&str>,
    cancel: Option<CancelToken>,
    sink: &dyn ProgressSink,
    task_id: &str,
) -> MiaoResult<ImportPackResult> {
    import_pack_inner(
        &mut DirectConn(conn),
        db_path,
        pack_path,
        parent_folder_id,
        cancel,
        sink,
        task_id,
    )
}

/// 连接池版本：仅在建目录与分批落库时短暂持有 RW 锁，ZIP 解压与文件写入完全锁外执行。
pub fn import_pack_pooled(
    db_path: &Path,
    pack_path: &Path,
    parent_folder_id: Option<&str>,
    cancel: Option<CancelToken>,
    sink: &dyn ProgressSink,
    task_id: &str,
) -> MiaoResult<ImportPackResult> {
    import_pack_inner(
        &mut PooledDb(db_path),
        db_path,
        pack_path,
        parent_folder_id,
        cancel,
        sink,
        task_id,
    )
}

fn import_pack_inner(
    db: &mut impl DbAccess,
    db_path: &Path,
    pack_path: &Path,
    parent_folder_id: Option<&str>,
    cancel: Option<CancelToken>,
    sink: &dyn ProgressSink,
    task_id: &str,
) -> MiaoResult<ImportPackResult> {
    let started = Instant::now();
    let parent_opt = parent_folder_id.map(str::trim).filter(|s| !s.is_empty());

    let mut reader = ZipReader::open(pack_path)?;
    let manifest_bytes = reader.read_entry_bytes(MANIFEST_ENTRY_NAME, MAX_MANIFEST_BYTES)?;
    let manifest: PackManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| MiaoError::InvalidArgs(format!("素材包清单 manifest.json 解析失败：{e}")))?;

    if manifest.format_version != PACK_FORMAT_VERSION {
        return Err(MiaoError::InvalidArgs(format!(
            "不支持的素材包格式版本 v{}（当前支持 v{}）",
            manifest.format_version, PACK_FORMAT_VERSION
        )));
    }

    let raw_pack_name = pack_path
        .file_stem()
        .map(|s| s.to_string_lossy().trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let trimmed = manifest.pack_name.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
        .unwrap_or_else(|| "导入素材包".to_string());

    let total_assets = manifest.assets.len();
    let now = now_ms();

    // 1) 单次短 RW 事务：解析目标根、创建素材包根文件夹及全部子文件夹、预建标签
    let (target_root, root_folder_id, root_folder_name, folder_id_map, mut tag_id_map, folder_disk_dirs) =
        db.with_rw(|conn| {
            let target_root = resolve_import_root(conn, db_path)?;
            if let Some(pid) = parent_opt {
                if folders::get(conn, pid)?.is_none() {
                    return Err(MiaoError::AssetNotFound(format!("目标父文件夹 {pid} 不存在")));
                }
            }

            let tx = conn.transaction()?;
            let unique_root_name = pick_unique_sibling_folder_name(&tx, parent_opt, &raw_pack_name)?;
            let root_folder = insert_folder_row(
                &tx,
                parent_opt,
                &unique_root_name,
                manifest.pack_color.as_deref(),
                manifest.pack_icon.as_deref(),
                now,
            )?;

            let mut id_map: HashMap<String, String> = HashMap::with_capacity(manifest.folders.len());
            for f in &manifest.folders {
                let new_parent = match f.parent_id.as_deref() {
                    Some(old_pid) => id_map
                        .get(old_pid)
                        .map(String::as_str)
                        .unwrap_or(root_folder.id.as_str()),
                    None => root_folder.id.as_str(),
                };
                let clean_name = f.name.trim();
                let fname = if clean_name.is_empty() { "未命名文件夹" } else { clean_name };
                let created = insert_folder_row(
                    &tx,
                    Some(new_parent),
                    fname,
                    f.color.as_deref(),
                    f.icon.as_deref(),
                    now,
                )?;
                id_map.insert(f.id.clone(), created.id);
            }

            let mut tag_map: HashMap<String, String> = HashMap::new();
            for t in &manifest.tags {
                let name = t.name.trim();
                if name.is_empty() {
                    continue;
                }
                let tid = find_or_create_tag_with_meta(
                    &tx,
                    name,
                    t.group_name.trim(),
                    t.color.as_deref(),
                    now,
                )?;
                tag_map.insert(name.to_lowercase(), tid);
            }

            let mut disk_dirs: HashMap<String, PathBuf> = HashMap::new();
            if target_root.is_indexed() {
                let rp = target_root.root_path();
                let root_disk = indexed_fs::folder_disk_dir(&tx, rp, Some(&root_folder.id))?;
                crate::watcher::suppress_tree(&root_disk);
                let _ = fs::create_dir_all(&root_disk);
                disk_dirs.insert(root_folder.id.clone(), root_disk);
                for new_fid in id_map.values() {
                    let sub_disk = indexed_fs::folder_disk_dir(&tx, rp, Some(new_fid))?;
                    crate::watcher::suppress_path(&sub_disk);
                    let _ = fs::create_dir_all(&sub_disk);
                    disk_dirs.insert(new_fid.clone(), sub_disk);
                }
            }

            tx.commit()?;
            Ok((target_root, root_folder.id, root_folder.name, id_map, tag_map, disk_dirs))
        })?;

    let folders_created = 1 + folder_id_map.len();
    let mut outcome = ImportPackResult {
        task_id: task_id.to_string(),
        pack_name: raw_pack_name,
        root_folder_id: root_folder_id.clone(),
        root_folder_name,
        folders_created,
        ..Default::default()
    };

    sink.emit(&pack_progress(
        task_id,
        total_assets,
        0,
        0,
        0,
        "",
        ImportStatus::Running,
    ));

    if !target_root.is_indexed() {
        let _ = fs::create_dir_all(target_root.root_path().join(crate::import::copy::IMAGES_DIR));
    }

    let mut last_emit = Instant::now() - PROGRESS_INTERVAL;
    let mut processed = 0usize;

    for chunk in manifest.assets.chunks(BATCH_SIZE) {
        if cancel.as_ref().is_some_and(|t| t.load(Ordering::Relaxed)) {
            outcome.cancelled = true;
            break;
        }

        // 短 RO 查询本批可能已存在的哈希与托管相对路径
        let (mut existing_hashes, mut occupied_rels) =
            query_chunk_state(db, target_root.root_id(), !target_root.is_indexed(), chunk)?;

        let mut actions: Vec<BatchAction> = Vec::with_capacity(chunk.len());
        let mut last_file = String::new();

        for entry in chunk {
            if cancel.as_ref().is_some_and(|t| t.load(Ordering::Relaxed)) {
                outcome.cancelled = true;
                break;
            }
            processed += 1;
            last_file = entry.file_name.clone();

            let target_fids = map_asset_folders(entry, &root_folder_id, &folder_id_map);

            if !entry.file_hash.is_empty() {
                if let Some(existing_id) = existing_hashes.get(&entry.file_hash).cloned() {
                    actions.push(BatchAction::LinkDuplicate {
                        existing_asset_id: existing_id,
                        folder_ids: target_fids,
                        tags: entry.tags.clone(),
                    });
                    continue;
                }
            }

            if !reader.contains(&entry.blob_path) {
                outcome.assets_failed += 1;
                continue;
            }

            match extract_and_prepare_asset(
                &mut reader,
                entry,
                &target_root,
                &target_fids,
                &folder_disk_dirs,
                &mut occupied_rels,
                now,
            ) {
                Ok(prep) => {
                    // 二次确认真实哈希是否撞库（防止 manifest.file_hash 为空或不同步）
                    if let Some(existing_id) = existing_hashes.get(&prep.file_hash).cloned() {
                        if prep.cleanup_on_rollback {
                            crate::watcher::suppress_path(&prep.abs_path);
                            let _ = fs::remove_file(&prep.abs_path);
                        }
                        actions.push(BatchAction::LinkDuplicate {
                            existing_asset_id: existing_id,
                            folder_ids: prep.folder_ids,
                            tags: prep.tags,
                        });
                    } else {
                        existing_hashes.insert(prep.file_hash.clone(), prep.asset_id.clone());
                        actions.push(BatchAction::Insert(Box::new(prep)));
                    }
                }
                Err(e) => {
                    eprintln!("[pack] 导入素材 {} 失败：{e}", entry.file_name);
                    outcome.assets_failed += 1;
                }
            }
        }

        if !actions.is_empty() {
            let commit_res = db.with_rw(|conn| {
                commit_pack_batch(
                    conn,
                    target_root.root_id(),
                    now,
                    &actions,
                    &mut tag_id_map,
                    &mut outcome,
                )
            });
            if let Err(e) = commit_res {
                for act in &actions {
                    if let BatchAction::Insert(p) = act {
                        if p.cleanup_on_rollback {
                            crate::watcher::suppress_path(&p.abs_path);
                            let _ = fs::remove_file(&p.abs_path);
                        }
                    }
                }
                return Err(e);
            }
        }

        if last_emit.elapsed() >= PROGRESS_INTERVAL {
            sink.emit(&pack_progress(
                task_id,
                total_assets,
                processed,
                outcome.assets_failed,
                outcome.duplicates_linked,
                &last_file,
                ImportStatus::Running,
            ));
            last_emit = Instant::now();
        }
        if outcome.cancelled {
            break;
        }
    }

    outcome.elapsed_ms = started.elapsed().as_millis() as u64;
    let final_status = if outcome.cancelled {
        ImportStatus::Cancelled
    } else {
        ImportStatus::Completed
    };
    sink.emit(&pack_progress(
        task_id,
        total_assets,
        processed,
        outcome.assets_failed,
        outcome.duplicates_linked,
        "",
        final_status,
    ));

    Ok(outcome)
}

fn resolve_import_root(conn: &Connection, db_path: &Path) -> MiaoResult<TargetRootMode> {
    if let Some(idx_root) = indexed_fs::primary_indexed_root(conn, db_path)? {
        return Ok(TargetRootMode::Indexed {
            root_id: idx_root.id,
            root_path: PathBuf::from(idx_root.root_path),
        });
    }
    if let Some(managed) = roots::list(conn)?
        .into_iter()
        .find(|r| r.mode == RootMode::Managed)
    {
        return Ok(TargetRootMode::Managed {
            root_id: managed.id,
            root_path: PathBuf::from(managed.root_path),
        });
    }
    let lib_dir = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| MiaoError::InvalidArgs("db_path 缺少父目录".into()))?;
    let name = lib_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "默认托管库".to_string());
    let root_str = lib_dir.to_string_lossy().replace('\\', "/");
    let created = roots::create(
        conn,
        NewLibraryRoot {
            name: &name,
            root_path: &root_str,
            volume_id: None,
            mode: RootMode::Managed,
        },
    )?;
    Ok(TargetRootMode::Managed {
        root_id: created.id,
        root_path: PathBuf::from(created.root_path),
    })
}

fn pick_unique_sibling_folder_name(
    conn: &Connection,
    parent_id: Option<&str>,
    desired: &str,
) -> MiaoResult<String> {
    let base = desired.trim();
    let base = if base.is_empty() { "导入素材包" } else { base };
    let siblings = folders::list_children(conn, parent_id)?;
    let used: HashSet<String> = siblings
        .into_iter()
        .map(|f| f.name.trim().to_lowercase())
        .collect();
    if !used.contains(&base.to_lowercase()) {
        return Ok(base.to_string());
    }
    for idx in 2usize.. {
        let cand = format!("{base} ({idx})");
        if !used.contains(&cand.to_lowercase()) {
            return Ok(cand);
        }
    }
    unreachable!()
}

fn insert_folder_row(
    conn: &Connection,
    parent_id: Option<&str>,
    name: &str,
    color: Option<&str>,
    icon: Option<&str>,
    now: i64,
) -> MiaoResult<folders::Folder> {
    let parent_path = match parent_id {
        Some(pid) => conn
            .query_row("SELECT path FROM folders WHERE id = ?1", [pid], |r| {
                r.get::<_, String>(0)
            })
            .map_err(|_| MiaoError::AssetNotFound(format!("父文件夹 {pid} 不存在")))?,
        None => "/".to_string(),
    };
    let last_sort: Option<String> = match parent_id {
        Some(pid) => conn
            .query_row(
                "SELECT sort_order FROM folders WHERE parent_id = ?1 ORDER BY sort_order DESC LIMIT 1",
                [pid],
                |r| r.get(0),
            )
            .ok(),
        None => conn
            .query_row(
                "SELECT sort_order FROM folders WHERE parent_id IS NULL ORDER BY sort_order DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .ok(),
    };
    let sort_order = fractional::between(last_sort.as_deref(), None)?;
    let id = crate::db::ids::new_id();
    let path = format!("{parent_path}{id}/");
    let clean_color = color
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let clean_icon = icon
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    conn.prepare_cached(
        "INSERT INTO folders
         (id, parent_id, name, path, sort_order, color, icon, created_at, updated_at, hlc_ts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, '')",
    )?
    .execute(params![
        id,
        parent_id,
        name,
        path,
        sort_order,
        clean_color,
        clean_icon,
        now
    ])?;

    Ok(folders::Folder {
        id,
        parent_id: parent_id.map(str::to_string),
        name: name.to_string(),
        path,
        sort_order,
        color: clean_color,
        icon: clean_icon,
        created_at: now,
        updated_at: now,
    })
}

fn find_or_create_tag_with_meta(
    conn: &Connection,
    name: &str,
    group_name: &str,
    color: Option<&str>,
    now: i64,
) -> MiaoResult<String> {
    if let Ok(existing) = conn.query_row(
        "SELECT id FROM tags WHERE name = ?1 COLLATE NOCASE",
        [name],
        |r| r.get::<_, String>(0),
    ) {
        return Ok(existing);
    }
    let id = crate::db::ids::new_id();
    let clean_color = color.map(str::trim).filter(|s| !s.is_empty());
    match conn.execute(
        "INSERT INTO tags (id, group_name, name, color, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
        params![id, group_name, name, clean_color, now],
    ) {
        Ok(_) => Ok(id),
        Err(_) => crate::db::tags::find_or_create(conn, name),
    }
}

fn map_asset_folders(
    entry: &PackAssetEntry,
    root_folder_id: &str,
    folder_id_map: &HashMap<String, String>,
) -> Vec<String> {
    let mut out = Vec::new();
    if entry.in_pack_root {
        out.push(root_folder_id.to_string());
    }
    for old_fid in &entry.folder_ids {
        if let Some(new_fid) = folder_id_map.get(old_fid) {
            if !out.contains(new_fid) {
                out.push(new_fid.clone());
            }
        }
    }
    if out.is_empty() {
        out.push(root_folder_id.to_string());
    }
    out
}

fn query_chunk_state(
    db: &mut impl DbAccess,
    root_id: &str,
    is_managed: bool,
    chunk: &[PackAssetEntry],
) -> MiaoResult<(HashMap<String, String>, HashSet<String>)> {
    let hashes: Vec<&str> = chunk
        .iter()
        .map(|a| a.file_hash.as_str())
        .filter(|h| !h.is_empty())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    db.with_ro(|conn| {
        let mut existing = HashMap::new();
        for hc in hashes.chunks(SQL_IN_CHUNK) {
            let ph = in_placeholders(2, hc.len());
            let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(hc.len() + 1);
            binds.push(&root_id);
            for h in hc {
                binds.push(h);
            }
            let mut stmt = conn.prepare(&format!(
                "SELECT file_hash, id FROM assets WHERE root_id = ?1 AND is_trashed = 0 AND file_hash IN ({ph})"
            ))?;
            for row in stmt.query_map(binds.as_slice(), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })? {
                let (h, id) = row?;
                existing.entry(h).or_insert(id);
            }
        }

        let mut occupied = HashSet::new();
        if is_managed {
            let mut rels_to_check: Vec<String> = Vec::new();
            for a in chunk {
                if a.file_hash.len() >= 16 {
                    if let Ok(ext) = sanitize_ext(&a.ext) {
                        rels_to_check.push(format!(
                            "{}/{}/{}.{ext}",
                            crate::import::copy::IMAGES_DIR,
                            &a.file_hash[0..2],
                            &a.file_hash[..16]
                        ));
                    }
                }
            }
            for rc in rels_to_check.chunks(SQL_IN_CHUNK) {
                let ph = in_placeholders(2, rc.len());
                let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(rc.len() + 1);
                binds.push(&root_id);
                for r in rc {
                    binds.push(r);
                }
                let mut stmt = conn.prepare(&format!(
                    "SELECT rel_path FROM assets WHERE root_id = ?1 AND rel_path IN ({ph})"
                ))?;
                for row in stmt.query_map(binds.as_slice(), |r| r.get::<_, String>(0))? {
                    occupied.insert(row?);
                }
            }
        }
        Ok((existing, occupied))
    })
}

fn extract_and_prepare_asset(
    reader: &mut ZipReader,
    entry: &PackAssetEntry,
    target_root: &TargetRootMode,
    target_fids: &[String],
    folder_disk_dirs: &HashMap<String, PathBuf>,
    occupied_rels: &mut HashSet<String>,
    now: i64,
) -> MiaoResult<PreparedPackAsset> {
    let asset_id = crate::db::ids::new_id();
    let ext = sanitize_ext(&entry.ext).unwrap_or_else(|_| "bin".to_string());
    let file_name = if entry.file_name.trim().is_empty() {
        format!("asset_{}.{ext}", &asset_id[asset_id.len().saturating_sub(8)..])
    } else {
        entry.file_name.trim().to_string()
    };

    // 先流式解压到目标目录临时 .part，校验 CRC-32 与 BLAKE3 后原子重命名落盘
    let (staging_dir, final_target_hint) = match target_root {
        TargetRootMode::Managed { root_path, .. } => {
            let dir = if entry.file_hash.len() >= 2
                && entry
                    .file_hash
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                root_path
                    .join(crate::import::copy::IMAGES_DIR)
                    .join(&entry.file_hash[0..2])
            } else {
                root_path.join(crate::import::copy::IMAGES_DIR)
            };
            (dir, None)
        }
        TargetRootMode::Indexed { root_path, .. } => {
            let dir = target_fids
                .first()
                .and_then(|fid| folder_disk_dirs.get(fid))
                .cloned()
                .unwrap_or_else(|| root_path.clone());
            let dest = indexed_fs::unique_dest_path(&dir, &file_name);
            (dir, Some(dest))
        }
    };

    fs::create_dir_all(&staging_dir)
        .map_err(|e| MiaoError::IoPermission(format!("创建目标目录失败：{e}")))?;
    let tmp_path = staging_dir.join(format!(".pack_{}_{}.part", std::process::id(), asset_id));
    crate::watcher::suppress_path(&tmp_path);

    let extract_res = (|| -> MiaoResult<(u64, String)> {
        let out_file = File::create(&tmp_path)
            .map_err(|e| MiaoError::IoPermission(format!("创建临时解包文件失败：{e}")))?;
        let mut bw = BufWriter::with_capacity(256 * 1024, out_file);
        let res = reader.extract_entry_to_writer(&entry.blob_path, &mut bw)?;
        use std::io::Write as _;
        bw.flush()?;
        let inner_file = bw
            .into_inner()
            .map_err(|e| MiaoError::IoPermission(format!("刷新临时解包文件失败：{}", e.into_error())))?;
        inner_file
            .sync_data()
            .map_err(|e| MiaoError::IoPermission(format!("同步临时解包文件落盘失败：{e}")))?;
        Ok(res)
    })();

    let (actual_len, actual_hash) = match extract_res {
        Ok(v) => v,
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(e);
        }
    };

    if !entry.file_hash.is_empty() && !entry.file_hash.eq_ignore_ascii_case(&actual_hash) {
        let _ = fs::remove_file(&tmp_path);
        return Err(MiaoError::InvalidArgs(format!(
            "素材 {} 内容哈希不匹配，素材包可能损坏",
            entry.file_name
        )));
    }

    let (abs_path, rel_path, final_name, cleanup_on_rollback) = match target_root {
        TargetRootMode::Managed { root_path, .. } => {
            let default_dst = managed_path(root_path, &actual_hash, &ext)?;
            let default_rel = rel_path_of(root_path, &default_dst);
            let dst = if occupied_rels.contains(&default_rel) {
                let suffix = &asset_id[asset_id.len().saturating_sub(8)..];
                managed_path_with_suffix(root_path, &actual_hash, &ext, suffix)?
            } else {
                default_dst
            };
            if let Some(p) = dst.parent() {
                fs::create_dir_all(p)?;
            }
            let already_existed = dst.is_file();
            if already_existed && fs::metadata(&dst).is_ok_and(|m| m.len() == actual_len) {
                let _ = fs::remove_file(&tmp_path);
            } else {
                crate::watcher::suppress_path(&dst);
                if let Err(e) = replace_file_atomic(&tmp_path, &dst) {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(MiaoError::IoPermission(format!("写入托管原图失败：{e}")));
                }
            }
            let rel = rel_path_of(root_path, &dst);
            occupied_rels.insert(rel.clone());
            (dst, rel, file_name, !already_existed)
        }
        TargetRootMode::Indexed { root_path, .. } => {
            let dst = final_target_hint.expect("indexed target path set");
            crate::watcher::suppress_path(&dst);
            if let Err(e) = replace_file_atomic(&tmp_path, &dst) {
                let _ = fs::remove_file(&tmp_path);
                return Err(MiaoError::IoPermission(format!("写入索引目录原图失败：{e}")));
            }
            let rel = indexed_fs::rel_path_from_root(root_path, &dst);
            let final_fn = dst
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or(file_name);
            (dst, rel, final_fn, true)
        }
    };

    // 若清单缺失宽高或主色，自动回退媒体探测补齐；清单完整时零重复解码极速入库
    let mut width = entry.natural_width;
    let mut height = entry.natural_height;
    let mut phash = entry.phash;
    let mut color_mode = entry.color_mode.clone();
    let mut bit_depth = entry.bit_depth.max(1);
    let mut icc_profile = entry.icc_profile.clone();
    let mut hdr_type = entry.hdr_type.clone();
    let mut palette: Vec<PaletteColor> = entry
        .colors
        .iter()
        .take(crate::media::palette::MAX_PALETTE)
        .map(|c| PaletteColor {
            hex: c.hex.clone(),
            lab_l: c.lab_l,
            lab_a: c.lab_a,
            lab_b: c.lab_b,
            ratio: c.ratio,
        })
        .collect();

    if width <= 0 || height <= 0 || palette.is_empty() {
        if actual_len <= crate::import::run::MAX_INMEM_IMPORT_BYTES {
            if let Ok(bytes) = fs::read(&abs_path) {
                if let Ok(analyzed) =
                    Router::analyze_for_import(&abs_path, &bytes, Some(actual_hash.clone()))
                {
                    if width <= 0 || height <= 0 {
                        width = i64::from(analyzed.meta.width);
                        height = i64::from(analyzed.meta.height);
                        color_mode = analyzed.meta.color_mode;
                        bit_depth = i64::from(analyzed.meta.bit_depth);
                        icc_profile = analyzed.meta.icc_profile;
                        hdr_type = analyzed.meta.hdr_type;
                    }
                    if phash.is_none() {
                        phash = analyzed.phash;
                    }
                    if palette.is_empty() {
                        palette = analyzed.palette;
                    }
                }
            }
        } else if width <= 0 || height <= 0 {
            // 超大文件（> 64 MiB）严禁 fs::read 整文件入内存，仅读取首部 64 KB 流式探测宽高与色彩头信息
            if let Some(meta) =
                crate::sync::disk_scan::probe_header_meta_only(&abs_path, &actual_hash)
            {
                width = i64::from(meta.width);
                height = i64::from(meta.height);
                color_mode = meta.color_mode;
                bit_depth = i64::from(meta.bit_depth);
                icc_profile = meta.icc_profile;
                hdr_type = meta.hdr_type;
            }
        }
    }

    let (aspect_ratio, width, height) = normalize_dims(width, height);
    let parsed_meta =
        crate::ingest_meta::inspect_file_metadata(&asset_id, &abs_path, &ext, &actual_hash);

    let tags: Vec<String> = entry
        .tags
        .iter()
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .map(ToString::to_string)
        .collect();
    let fts_fn_tok = crate::search::fts::tokenize_for_index(&final_name).unwrap_or_default();
    let fts_note_tok = crate::search::fts::tokenize_for_index(&entry.note).unwrap_or_default();
    let fts_tags_tok = crate::search::fts::tokenize_for_index(&tags.join(" ")).unwrap_or_default();
    let (fts_ocr_tok, fts_prompt_tok) = match parsed_meta.as_ref() {
        Some(pm) => (
            tokenize_optional_fts(&pm.ai.ocr_text),
            tokenize_optional_fts(&pm.ai.positive_prompt),
        ),
        None => (String::new(), String::new()),
    };

    Ok(PreparedPackAsset {
        asset_id,
        rel_path,
        abs_path,
        cleanup_on_rollback,
        file_name: final_name,
        ext,
        file_size: actual_len as i64,
        file_hash: actual_hash,
        phash,
        width,
        height,
        aspect_ratio,
        color_mode,
        bit_depth,
        icc_profile,
        hdr_type,
        rating: entry.rating.clamp(0, 5),
        note: entry.note.clone(),
        source_url: entry.source_url.clone(),
        mtime_ms: if entry.mtime_ms > 0 { entry.mtime_ms } else { now },
        folder_ids: target_fids.to_vec(),
        tags,
        palette,
        annotations: entry.annotations.clone(),
        fts_fn_tok,
        fts_note_tok,
        fts_tags_tok,
        fts_ocr_tok,
        fts_prompt_tok,
        parsed_meta,
    })
}

fn commit_pack_batch(
    conn: &mut Connection,
    root_id: &str,
    now: i64,
    actions: &[BatchAction],
    tag_id_map: &mut HashMap<String, String>,
    outcome: &mut ImportPackResult,
) -> MiaoResult<()> {
    let tx = conn.transaction()?;
    let mut colors_dirty = false;
    let mut fts_refresh_ids: Vec<String> = Vec::new();

    for act in actions {
        match act {
            BatchAction::LinkDuplicate {
                existing_asset_id,
                folder_ids,
                tags,
            } => {
                let mut af_stmt = tx.prepare_cached(
                    "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)",
                )?;
                for fid in folder_ids {
                    let _ = af_stmt.execute(params![existing_asset_id, fid, now]);
                }
                let mut added_tag = false;
                if !tags.is_empty() {
                    let mut at_stmt = tx.prepare_cached(
                        "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1, ?2, ?3)",
                    )?;
                    for tname in tags {
                        let key = tname.trim().to_lowercase();
                        if key.is_empty() {
                            continue;
                        }
                        let tid = match tag_id_map.get(&key) {
                            Some(id) => id.clone(),
                            None => {
                                let id = crate::db::tags::find_or_create(&tx, tname.trim())?;
                                tag_id_map.insert(key, id.clone());
                                id
                            }
                        };
                        if at_stmt.execute(params![existing_asset_id, tid, now])? > 0 {
                            added_tag = true;
                            outcome.tags_applied += 1;
                        }
                    }
                }
                if added_tag {
                    fts_refresh_ids.push(existing_asset_id.clone());
                }
                outcome.duplicates_linked += 1;
            }
            BatchAction::Insert(item) => {
                let res = with_savepoint(&tx, "sp_pack_asset", || {
                    let (_, colors_n) = insert_asset_bundle(
                        &tx,
                        &AssetBundle {
                            id: &item.asset_id,
                            root_id,
                            rel_path: &item.rel_path,
                            file_name: &item.file_name,
                            ext: &item.ext,
                            file_size: item.file_size,
                            file_hash: &item.file_hash,
                            phash: item.phash,
                            width: item.width,
                            height: item.height,
                            aspect_ratio: item.aspect_ratio,
                            color_mode: &item.color_mode,
                            bit_depth: item.bit_depth,
                            icc_profile: item.icc_profile.as_deref(),
                            hdr_type: &item.hdr_type,
                            rating: item.rating,
                            note: &item.note,
                            source_url: &item.source_url,
                            mtime_ms: item.mtime_ms,
                            now_ms: now,
                            folder_ids: &item.folder_ids,
                            palette: &item.palette,
                            fts: FtsPayload::Tokenized {
                                file_name: &item.fts_fn_tok,
                                note: &item.fts_note_tok,
                                tags: &item.fts_tags_tok,
                                ocr: &item.fts_ocr_tok,
                                ai_prompt: &item.fts_prompt_tok,
                            },
                            ignore_conflict: false,
                            best_effort_extras: false,
                        },
                    )?;

                    let mut newly_tags = Vec::new();
                    let mut tags_n = 0usize;
                    if !item.tags.is_empty() {
                        let mut at_stmt = tx.prepare_cached(
                            "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1, ?2, ?3)",
                        )?;
                        for tname in &item.tags {
                            let key = tname.to_lowercase();
                            let tid = match tag_id_map.get(&key) {
                                Some(id) => id.clone(),
                                None => {
                                    let id = crate::db::tags::find_or_create(&tx, tname)?;
                                    newly_tags.push((key, id.clone()));
                                    id
                                }
                            };
                            if at_stmt.execute(params![item.asset_id, tid, now])? > 0 {
                                tags_n += 1;
                            }
                        }
                    }

                    let mut anns_n = 0usize;
                    if !item.annotations.is_empty() {
                        let mut an_stmt = tx.prepare_cached(
                            "INSERT INTO asset_annotations
                             (id, asset_id, x_norm, y_norm, content, color, created_at, updated_at)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
                        )?;
                        for ann in &item.annotations {
                            let content = ann.content.trim();
                            if content.is_empty() || !ann.x_norm.is_finite() || !ann.y_norm.is_finite() {
                                continue;
                            }
                            let col = if ann.color.trim().is_empty() {
                                "#FF5A1F"
                            } else {
                                ann.color.trim()
                            };
                            an_stmt.execute(params![
                                crate::db::ids::new_id(),
                                item.asset_id,
                                ann.x_norm.clamp(0.0, 1.0),
                                ann.y_norm.clamp(0.0, 1.0),
                                content,
                                col,
                                now
                            ])?;
                            anns_n += 1;
                        }
                    }

                    if let Some(ref pm) = item.parsed_meta {
                        crate::ingest_meta::persist_parsed_metadata(&tx, pm, false)?;
                    }
                    Ok((colors_n, tags_n, anns_n, newly_tags))
                });

                match res {
                    Ok((colors_n, tags_n, anns_n, newly_tags)) => {
                        tag_id_map.extend(newly_tags);
                        if colors_n > 0 {
                            colors_dirty = true;
                        }
                        outcome.assets_created += 1;
                        outcome.tags_applied += tags_n;
                        outcome.annotations_created += anns_n;
                    }
                    Err(e) => {
                        eprintln!("[pack] 素材 {} 落库失败：{e}", item.file_name);
                        if item.cleanup_on_rollback {
                            crate::watcher::suppress_path(&item.abs_path);
                            let _ = fs::remove_file(&item.abs_path);
                        }
                        outcome.assets_failed += 1;
                    }
                }
            }
        }
    }

    if !fts_refresh_ids.is_empty() {
        let _ = crate::db::fts::refresh_for_assets(&tx, &fts_refresh_ids);
    }
    tx.commit()?;
    if colors_dirty {
        crate::color::index::invalidate_conn(conn);
    }
    Ok(())
}

fn pack_progress(
    task_id: &str,
    total: usize,
    done: usize,
    failed: usize,
    duplicates: usize,
    current_file: &str,
    status: ImportStatus,
) -> ImportProgress {
    ImportProgress {
        task_id: task_id.to_string(),
        total,
        done,
        created: done.saturating_sub(failed + duplicates),
        failed,
        duplicates,
        folders_ready: true,
        current_file: current_file.to_string(),
        status,
        errors: Vec::new(),
    }
}
