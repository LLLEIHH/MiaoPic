//! 导入执行：两阶段并行流水线（Stage 1 锁外并发读盘/单遍 BLAKE3/解码/dHash/主色调/分词 → Stage 2 短 `BEGIN IMMEDIATE` 事务批量落库）。

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use rayon::prelude::*;
use rusqlite::{params, Connection, ToSql};

use crate::db::util::{in_placeholders, with_savepoint, SQL_IN_CHUNK};
use crate::error::{MiaoError, MiaoResult};
use crate::media::cache::content_hash;
use crate::media::Router;

use super::bundle::{
    insert_asset_bundle, stored_ext, tokenize_optional_fts, AssetBundle, DbAccess, DirectConn,
    FtsPayload, PooledDb,
};
use super::copy::{
    copy_file_into_library_tracked, copy_file_into_library_unique_tracked,
    copy_into_library_tracked, copy_into_library_unique_tracked, managed_path, IMAGES_DIR,
};
use super::plan::{ImportMode, ImportPlan, PlannedFile};
use super::types::{
    CancelToken, DuplicatePolicy, ImportError, ImportOutcome, ImportProgress, ImportStatus,
    ProgressSink,
};

const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
const PIPELINE_CHUNK_SIZE: usize = 64;
const MAX_ERRORS: usize = 20;
const MAX_ASSET_IDS: usize = 200;
/// 超过此体积的大文件（百 MB PSD/PSB/TIFF/RAW/EXR）改走 64 KB 流式哈希 + 文件头探测 + 流式落盘，避免 6 路 Rayon 并发 OOM。
pub(crate) const MAX_INMEM_IMPORT_BYTES: u64 = 64 * 1024 * 1024;

/// 导入专用受限 Rayon 线程池：`clamp(N_CPU / 2, 2, 6)`，避免重 IO/解码任务挤爆内存或饿死 UI。
pub(crate) fn import_thread_pool() -> &'static rayon::ThreadPool {
    static POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| {
        let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        rayon::ThreadPoolBuilder::new()
            .num_threads((cpus / 2).clamp(2, 6))
            .thread_name(|i| format!("miaopic-import-{i}"))
            .build()
            .expect("build import rayon pool")
    })
}

/// 导入选项。
#[derive(Debug, Clone)]
pub struct ImportOptions {
    pub root_path: PathBuf,
    pub root_id: String,
    pub mode: ImportMode,
    pub duplicate_policy: DuplicatePolicy,
    pub target_folder_id: Option<String>,
    pub preserve_folder_structure: bool,
    pub copy_to_target_folder: bool,
}

impl ImportOptions {
    pub fn new(root_id: impl Into<String>, root_path: impl Into<PathBuf>) -> Self {
        Self {
            root_path: root_path.into(),
            root_id: root_id.into(),
            mode: ImportMode::Indexed,
            duplicate_policy: DuplicatePolicy::Skip,
            target_folder_id: None,
            preserve_folder_structure: false,
            copy_to_target_folder: false,
        }
    }
}

struct PreparedAsset {
    source_path: PathBuf,
    source_ext: String,
    asset_id: String,
    file_name: String,
    rel_path: String,
    stored_ext: String,
    actual_size: i64,
    hash: String,
    width: i64,
    height: i64,
    aspect_ratio: f64,
    color_mode: String,
    bit_depth: i64,
    icc_profile: Option<String>,
    hdr_type: String,
    phash: Option<i64>,
    mtime_ms: i64,
    palette: Vec<crate::media::PaletteColor>,
    fts_file_name_tok: String,
    fts_ocr_tok: String,
    fts_prompt_tok: String,
    parsed_meta: Option<crate::ingest_meta::ParsedAssetMetadata>,
    effective_folder_id: Option<String>,
    pending_copy_target_dir: Option<PathBuf>,
    /// 本次导入新创建在目标库磁盘上的文件路径（若后续被去重跳过或 Stage-2 落库失败则安全 unlink，绝不留孤儿文件）。
    created_disk_path: Option<PathBuf>,
}

enum Stage1Item {
    Ready(Box<PreparedAsset>),
    Failed { file_name: String, reason: String },
    Cancelled,
}

enum CommitAction {
    Duplicate { existing_asset_id: String, folder_id: Option<String> },
    Insert(Box<PreparedAsset>),
}

/// 执行导入（直接传入已打开的可写连接）。
pub fn run_import(
    conn: &mut Connection,
    plan: &ImportPlan,
    opts: &ImportOptions,
    cancel: Option<CancelToken>,
    sink: &dyn ProgressSink,
    task_id: &str,
) -> MiaoResult<ImportOutcome> {
    run_import_inner(&mut DirectConn(conn), plan, opts, cancel, sink, task_id)
}

/// 执行导入（连接池模式：Stage 1 完全零 RW 锁，Stage 2 短事务快速落库）。
pub fn run_import_pooled(
    db_path: &Path,
    plan: &ImportPlan,
    opts: &ImportOptions,
    cancel: Option<CancelToken>,
    sink: &dyn ProgressSink,
    task_id: &str,
) -> MiaoResult<ImportOutcome> {
    run_import_inner(&mut PooledDb(db_path), plan, opts, cancel, sink, task_id)
}

fn push_failure(outcome: &mut ImportOutcome, file_name: String, reason: String) {
    outcome.failed += 1;
    if outcome.errors.len() < MAX_ERRORS {
        outcome.errors.push(ImportError { file_name, reason });
    }
}

fn is_cancelled(cancel: Option<&CancelToken>) -> bool {
    cancel.is_some_and(|t| t.load(Ordering::Relaxed))
}

fn with_immediate_tx<T>(
    conn: &mut Connection,
    f: impl FnOnce(&mut Connection) -> MiaoResult<T>,
) -> MiaoResult<T> {
    conn.execute_batch("BEGIN IMMEDIATE;")?;
    match f(conn) {
        Ok(v) => {
            if !conn.is_autocommit() {
                conn.execute_batch("COMMIT;")?;
            }
            Ok(v)
        }
        Err(e) => {
            if !conn.is_autocommit() {
                let _ = conn.execute_batch("ROLLBACK;");
            }
            Err(e)
        }
    }
}

fn run_import_inner(
    db: &mut impl DbAccess,
    plan: &ImportPlan,
    opts: &ImportOptions,
    cancel: Option<CancelToken>,
    sink: &dyn ProgressSink,
    task_id: &str,
) -> MiaoResult<ImportOutcome> {
    let started = Instant::now();
    let mut outcome = ImportOutcome::empty(plan.files.len());
    sink.emit(&snapshot(task_id, &outcome, "", ImportStatus::Running));

    let now = crate::db::migrate::now_ms();
    let mut last_emit = Instant::now() - PROGRESS_INTERVAL;
    let mut folder_cache: HashMap<(Option<String>, String), String> = HashMap::new();
    let mut target_dir_cache: HashMap<Option<String>, PathBuf> = HashMap::new();

    if opts.preserve_folder_structure && !plan.discovered_dirs.is_empty() {
        db.with_rw(|conn| {
            with_immediate_tx(conn, |c| {
                for segs in &plan.discovered_dirs {
                    let _ = ensure_folder_chain(c, opts.target_folder_id.as_deref(), segs, &mut folder_cache)?;
                }
                Ok(())
            })
        })?;
    }

    for chunk in plan.files.chunks(PIPELINE_CHUNK_SIZE) {
        if is_cancelled(cancel.as_ref()) {
            outcome.cancelled = true;
            break;
        }

        let chunk_folders = resolve_chunk_folders(db, chunk, opts, &mut folder_cache)?;
        let chunk_target_dirs = resolve_chunk_target_dirs(db, &chunk_folders, opts, &mut target_dir_cache)?;

        // Stage 1：锁外受限 Rayon 并行读盘 + 单遍 BLAKE3 + 解码 + dHash + 主色调 + FTS 预分词
        let cancel_ref = cancel.as_ref();
        let claimed_managed = parking_lot::Mutex::new(HashSet::<PathBuf>::new());
        let stage1_items: Vec<Stage1Item> = import_thread_pool().install(|| {
            chunk
                .par_iter()
                .enumerate()
                .map(|(i, file)| {
                    if is_cancelled(cancel_ref) {
                        return Stage1Item::Cancelled;
                    }
                    let target_dir = chunk_target_dirs.as_ref().map(|v| v[i].as_path());
                    match prepare_one_file(file, opts, chunk_folders[i].clone(), target_dir, &claimed_managed) {
                        Ok(prep) => Stage1Item::Ready(Box::new(prep)),
                        Err(e) => {
                            eprintln!("[import] 跳过 {}: {e}", file.path.display());
                            Stage1Item::Failed { file_name: short_file_name(file), reason: e.to_string() }
                        }
                    }
                })
                .collect()
        });

        let mut chunk_had_cancel = false;
        let mut ready_items = Vec::with_capacity(chunk.len());
        for item in stage1_items {
            match item {
                Stage1Item::Ready(p) => ready_items.push(*p),
                Stage1Item::Failed { file_name, reason } => push_failure(&mut outcome, file_name, reason),
                Stage1Item::Cancelled => chunk_had_cancel = true,
            }
        }

        if !ready_items.is_empty() {
            let (mut existing_hashes, mut occupied_rels) =
                match query_chunk_conflicts(db, &opts.root_id, opts, &ready_items) {
                    Ok(v) => v,
                    Err(e) => {
                        for prep in &ready_items {
                            if let Some(ref p) = prep.created_disk_path {
                                crate::watcher::suppress_path(p);
                                let _ = std::fs::remove_file(p);
                            }
                        }
                        return Err(e);
                    }
                };

            let mut commit_queue = Vec::with_capacity(ready_items.len());
            let mut orphan_cleanup_paths: Vec<PathBuf> = Vec::new();
            for mut prep in ready_items {
                if opts.duplicate_policy == DuplicatePolicy::Skip {
                    if let Some(existing_id) = existing_hashes.get(&prep.hash).cloned() {
                        if let Some(p) = prep.created_disk_path.take() {
                            orphan_cleanup_paths.push(p);
                        }
                        commit_queue.push(CommitAction::Duplicate {
                            existing_asset_id: existing_id,
                            folder_id: prep.effective_folder_id.clone(),
                        });
                        continue;
                    }
                    existing_hashes.insert(prep.hash.clone(), prep.asset_id.clone());
                }

                // Managed 路径碰撞：锁外按唯一后缀流式独立落盘，杜绝 UNIQUE(root_id, rel_path) 冲突与二次整文件读入
                if opts.mode == ImportMode::Managed && occupied_rels.contains(&prep.rel_path) {
                    if let Some(old_created) = prep.created_disk_path.take() {
                        orphan_cleanup_paths.push(old_created);
                    }
                    let suffix = &prep.asset_id[prep.asset_id.len().saturating_sub(8)..];
                    match copy_file_into_library_unique_tracked(
                        &opts.root_path,
                        &prep.hash,
                        &prep.source_ext,
                        suffix,
                        &prep.source_path,
                    ) {
                        Ok((target, newly_created)) => {
                            prep.rel_path = rel_path_of(&opts.root_path, &target);
                            prep.created_disk_path = newly_created.then_some(target);
                        }
                        Err(e) => {
                            eprintln!("[import] 跳过 {}: {e}", prep.source_path.display());
                            push_failure(&mut outcome, truncate_chars(&prep.file_name, 80), e.to_string());
                            continue;
                        }
                    }
                }
                if opts.mode == ImportMode::Managed {
                    occupied_rels.insert(prep.rel_path.clone());
                }

                // Indexed + copy_to_target_folder：同目录 Keep 冲突或跨目录导入走 unique_dest_path，杜绝 UNIQUE(root_id, rel_path) 崩溃
                if opts.mode == ImportMode::Indexed
                    && opts.copy_to_target_folder
                    && prep.pending_copy_target_dir.is_none()
                    && !prep.rel_path.is_empty()
                    && occupied_rels.contains(&prep.rel_path)
                {
                    if opts.duplicate_policy == DuplicatePolicy::Keep {
                        if let Some(parent_dir) = prep.source_path.parent() {
                            prep.pending_copy_target_dir = Some(parent_dir.to_path_buf());
                        }
                    } else if let Some(existing_id) = existing_hashes.get(&prep.hash).cloned() {
                        if let Some(p) = prep.created_disk_path.take() {
                            orphan_cleanup_paths.push(p);
                        }
                        commit_queue.push(CommitAction::Duplicate {
                            existing_asset_id: existing_id,
                            folder_id: prep.effective_folder_id.clone(),
                        });
                        continue;
                    } else {
                        // 已存在相同 (root_id, rel_path) 行且策略为 Skip：查出该行作为重复关联目标
                        let found_by_rel: Option<String> = db
                            .with_ro(|conn| {
                                Ok(conn
                                    .query_row(
                                        "SELECT id FROM assets WHERE root_id = ?1 AND rel_path = ?2 LIMIT 1",
                                        params![opts.root_id, prep.rel_path],
                                        |r| r.get::<_, String>(0),
                                    )
                                    .ok())
                            })
                            .unwrap_or(None);
                        if let Some(existing_id) = found_by_rel {
                            if let Some(p) = prep.created_disk_path.take() {
                                orphan_cleanup_paths.push(p);
                            }
                            commit_queue.push(CommitAction::Duplicate {
                                existing_asset_id: existing_id,
                                folder_id: prep.effective_folder_id.clone(),
                            });
                            continue;
                        }
                    }
                }

                // Indexed + copy_to_target_folder：锁外顺序复制，防同批同名竞争
                if let Some(target_dir) = prep.pending_copy_target_dir.take() {
                    match crate::db::indexed_fs::copy_file_to_dir(&prep.source_path, &target_dir, &prep.file_name) {
                        Ok(copied) => {
                            prep.rel_path = crate::db::indexed_fs::rel_path_from_root(&opts.root_path, &copied);
                            let final_name = copied
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| prep.file_name.clone());
                            if final_name != prep.file_name {
                                prep.fts_file_name_tok =
                                    crate::search::fts::tokenize_for_index(&final_name).unwrap_or_default();
                                prep.file_name = final_name;
                            }
                            prep.created_disk_path = Some(copied);
                        }
                        Err(e) => {
                            eprintln!("[import] 跳过 {}: {e}", prep.source_path.display());
                            push_failure(&mut outcome, truncate_chars(&prep.file_name, 80), e.to_string());
                            continue;
                        }
                    }
                }
                if opts.mode == ImportMode::Indexed && !prep.rel_path.is_empty() {
                    occupied_rels.insert(prep.rel_path.clone());
                }

                commit_queue.push(CommitAction::Insert(Box::new(prep)));
            }

            let mut committed_disk_keys: HashSet<String> = HashSet::new();
            if !commit_queue.is_empty() {
                let commit_res = db.with_rw(|conn| {
                    commit_prepared_batch(conn, opts, now, &commit_queue, &mut outcome)
                });
                match commit_res {
                    Ok((committed, failed_paths)) => {
                        committed_disk_keys = committed;
                        orphan_cleanup_paths.extend(failed_paths);
                    }
                    Err(e) => {
                        for action in &commit_queue {
                            if let CommitAction::Insert(prep) = action {
                                if let Some(ref p) = prep.created_disk_path {
                                    orphan_cleanup_paths.push(p.clone());
                                }
                            }
                        }
                        cleanup_orphan_paths(&orphan_cleanup_paths, &HashSet::new());
                        return Err(e);
                    }
                }
            }
            cleanup_orphan_paths(&orphan_cleanup_paths, &committed_disk_keys);
        }

        if last_emit.elapsed() >= PROGRESS_INTERVAL {
            let last_name = chunk.last().map(short_file_name).unwrap_or_default();
            sink.emit(&snapshot(task_id, &outcome, &last_name, ImportStatus::Running));
            last_emit = Instant::now();
        }
        if chunk_had_cancel || is_cancelled(cancel.as_ref()) {
            outcome.cancelled = true;
            break;
        }
    }

    outcome.elapsed_ms = started.elapsed().as_millis();
    sink.emit(&snapshot(task_id, &outcome, "", outcome.status()));
    Ok(outcome)
}

/// Stage 1 单文件并行预处理（零 SQLite 访问）。
fn prepare_one_file(
    file: &PlannedFile,
    opts: &ImportOptions,
    effective_folder_id: Option<String>,
    target_dir: Option<&Path>,
    claimed_managed_targets: &parking_lot::Mutex<HashSet<PathBuf>>,
) -> MiaoResult<PreparedAsset> {
    let indexed_direct_rel = if opts.mode == ImportMode::Indexed && !opts.copy_to_target_folder {
        Some(strict_rel_path_within_root(&opts.root_path, &file.path)?)
    } else {
        None
    };

    let fs_len = std::fs::metadata(&file.path)
        .map_err(|e| MiaoError::IoPermission(format!("读取 {} 失败: {e}", file.path.display())))?
        .len();
    if fs_len == 0 {
        return Err(MiaoError::DecodeFailed("文件为空".into()));
    }

    let orig_file_name = file
        .path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| format!("unnamed.{}", file.ext));
    let asset_id = crate::db::ids::new_id();

    let (
        meta,
        hash,
        palette,
        phash,
        ext,
        parsed_meta,
        rel_path,
        actual_size,
        pending_copy_target_dir,
        created_disk_path,
    ) = if fs_len > MAX_INMEM_IMPORT_BYTES {
        // 大文件（> 64 MiB）全程 64 KB 流式哈希 + 文件头轻探测 + 流式落盘，避免 6 路 Rayon 并发整文件读入
        let (actual_size, hash, meta) = crate::sync::disk_scan::stream_hash_and_probe_header(&file.path)
            .ok_or_else(|| {
                MiaoError::DecodeFailed(format!("无法识别大文件格式或文件为空: {}", file.path.display()))
            })?;
        let ext = stored_ext(meta.format, &file.ext);
        let (rel_path, actual_size, pending_copy_target_dir, created_disk_path) = match opts.mode {
            ImportMode::Managed => {
                let default_target = managed_path(&opts.root_path, &hash, &ext)?;
                let (target, newly_created) =
                    if claimed_managed_targets.lock().insert(default_target.clone()) {
                        copy_file_into_library_tracked(&opts.root_path, &hash, &ext, &file.path)?
                    } else if opts.duplicate_policy == DuplicatePolicy::Keep {
                        let suffix = &asset_id[asset_id.len().saturating_sub(8)..];
                        copy_file_into_library_unique_tracked(
                            &opts.root_path,
                            &hash,
                            &ext,
                            suffix,
                            &file.path,
                        )?
                    } else {
                        (default_target, false)
                    };
                (
                    rel_path_of(&opts.root_path, &target),
                    actual_size,
                    None,
                    newly_created.then_some(target),
                )
            }
            ImportMode::Indexed if opts.copy_to_target_folder => {
                let tdir = target_dir.ok_or_else(|| MiaoError::Unknown("缺少索引库目标目录".into()))?;
                let in_root_rel = strict_rel_path_within_root(&opts.root_path, &file.path).ok();
                let in_target = file.path.parent().is_some_and(|p| {
                    crate::db::indexed_fs::normalize_path_key(p)
                        == crate::db::indexed_fs::normalize_path_key(tdir)
                });
                if in_target {
                    (
                        crate::db::indexed_fs::rel_path_from_root(&opts.root_path, &file.path),
                        actual_size,
                        None,
                        None,
                    )
                } else if let Some(rel) =
                    in_root_rel.filter(|_| opts.duplicate_policy != DuplicatePolicy::Keep)
                {
                    (rel, actual_size, None, None)
                } else {
                    (String::new(), actual_size, Some(tdir.to_path_buf()), None)
                }
            }
            ImportMode::Indexed => (
                indexed_direct_rel.expect("validated above"),
                actual_size,
                None,
                None,
            ),
        };
        let parsed_meta = crate::ingest_meta::inspect_file_metadata(&asset_id, &file.path, &ext, &hash);
        (
            meta,
            hash,
            Vec::new(),
            None,
            ext,
            parsed_meta,
            rel_path,
            actual_size,
            pending_copy_target_dir,
            created_disk_path,
        )
    } else {
        let bytes = std::fs::read(&file.path)
            .map_err(|e| MiaoError::IoPermission(format!("读取 {} 失败: {e}", file.path.display())))?;
        if bytes.is_empty() {
            return Err(MiaoError::DecodeFailed("文件为空".into()));
        }

        // 单遍 BLAKE3，传给 analyze_for_import 复用
        let hash = content_hash(&bytes);
        let analyzed = Router::analyze_for_import(&file.path, &bytes, Some(hash.clone()))?;
        let meta = analyzed.meta;
        let ext = stored_ext(meta.format, &file.ext);
        let bytes_len = bytes.len() as i64;

        let (rel_path, actual_size, pending_copy_target_dir, created_disk_path) = match opts.mode {
            ImportMode::Managed => {
                let default_target = managed_path(&opts.root_path, &hash, &ext)?;
                let (target, newly_created) =
                    if claimed_managed_targets.lock().insert(default_target.clone()) {
                        copy_into_library_tracked(&opts.root_path, &hash, &ext, &bytes)?
                    } else if opts.duplicate_policy == DuplicatePolicy::Keep {
                        let suffix = &asset_id[asset_id.len().saturating_sub(8)..];
                        copy_into_library_unique_tracked(
                            &opts.root_path,
                            &hash,
                            &ext,
                            suffix,
                            &bytes,
                        )?
                    } else {
                        (default_target, false)
                    };
                (
                    rel_path_of(&opts.root_path, &target),
                    bytes_len,
                    None,
                    newly_created.then_some(target),
                )
            }
            ImportMode::Indexed if opts.copy_to_target_folder => {
                let tdir = target_dir.ok_or_else(|| MiaoError::Unknown("缺少索引库目标目录".into()))?;
                let in_root_rel = strict_rel_path_within_root(&opts.root_path, &file.path).ok();
                let in_target = file.path.parent().is_some_and(|p| {
                    crate::db::indexed_fs::normalize_path_key(p)
                        == crate::db::indexed_fs::normalize_path_key(tdir)
                });
                if in_target {
                    (
                        crate::db::indexed_fs::rel_path_from_root(&opts.root_path, &file.path),
                        file.size as i64,
                        None,
                        None,
                    )
                } else if let Some(rel) =
                    in_root_rel.filter(|_| opts.duplicate_policy != DuplicatePolicy::Keep)
                {
                    // 源文件已位于本索引库根目录内（如导入库内子目录）：原位建索引，绝不额外复制重复文件
                    (rel, file.size as i64, None, None)
                } else {
                    (String::new(), bytes_len, Some(tdir.to_path_buf()), None)
                }
            }
            ImportMode::Indexed => (
                indexed_direct_rel.expect("validated above"),
                file.size as i64,
                None,
                None,
            ),
        };
        let parsed_meta = crate::ingest_meta::inspect_bytes_metadata(&asset_id, &bytes, &ext, &hash);
        drop(bytes);
        (
            meta,
            hash,
            analyzed.palette,
            analyzed.phash,
            ext,
            parsed_meta,
            rel_path,
            actual_size,
            pending_copy_target_dir,
            created_disk_path,
        )
    };

    let final_file_name = if opts.mode == ImportMode::Managed && file.ext.is_empty() && !ext.is_empty() {
        let trimmed = orig_file_name.trim_end_matches('.');
        if trimmed.is_empty() {
            format!("unnamed.{ext}")
        } else {
            format!("{trimmed}.{ext}")
        }
    } else {
        orig_file_name
    };

    let aspect_ratio = meta.aspect_ratio();
    let fts_file_name_tok = crate::search::fts::tokenize_for_index(&final_file_name).unwrap_or_default();
    let (fts_ocr_tok, fts_prompt_tok) = match parsed_meta.as_ref() {
        Some(pm) => (
            tokenize_optional_fts(&pm.ai.ocr_text),
            tokenize_optional_fts(&pm.ai.positive_prompt),
        ),
        None => (String::new(), String::new()),
    };

    Ok(PreparedAsset {
        source_path: file.path.clone(),
        source_ext: ext.clone(),
        asset_id,
        file_name: final_file_name,
        rel_path,
        stored_ext: ext,
        actual_size,
        hash,
        width: i64::from(meta.width),
        height: i64::from(meta.height),
        aspect_ratio,
        color_mode: meta.color_mode,
        bit_depth: i64::from(meta.bit_depth),
        icc_profile: meta.icc_profile,
        hdr_type: meta.hdr_type,
        phash,
        mtime_ms: file.mtime_ms,
        palette,
        fts_file_name_tok,
        fts_ocr_tok,
        fts_prompt_tok,
        parsed_meta,
        effective_folder_id,
        pending_copy_target_dir,
        created_disk_path,
    })
}

/// 尝试仅靠内存缓存解析整条文件夹链；任意一级未命中返回 `None`。
fn lookup_cached_chain(
    base_parent: Option<&str>,
    segments: &[String],
    cache: &HashMap<(Option<String>, String), String>,
) -> Option<Option<String>> {
    let mut cur = base_parent.filter(|s| !s.trim().is_empty()).map(ToString::to_string);
    for seg in segments.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        cur = Some(cache.get(&(cur, seg.to_string()))?.clone());
    }
    Some(cur)
}

fn resolve_chunk_folders(
    db: &mut impl DbAccess,
    chunk: &[PlannedFile],
    opts: &ImportOptions,
    folder_cache: &mut HashMap<(Option<String>, String), String>,
) -> MiaoResult<Vec<Option<String>>> {
    // 索引库导入已位于库根目录内的子目录文件时，优先按其真实相对子目录建立文件夹归属
    let mut in_root_segs: Vec<Option<Vec<String>>> = Vec::with_capacity(chunk.len());
    let mut any_in_root_segs = false;
    for f in chunk {
        if opts.mode == ImportMode::Indexed
            && opts.copy_to_target_folder
            && opts.duplicate_policy != DuplicatePolicy::Keep
            && opts.target_folder_id.is_none()
        {
            if let Ok(rel) = strict_rel_path_within_root(&opts.root_path, &f.path) {
                if let Some((dir_part, _)) = rel.rsplit_once('/') {
                    let segs: Vec<String> = dir_part
                        .split('/')
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                    if !segs.is_empty() {
                        any_in_root_segs = true;
                        in_root_segs.push(Some(segs));
                        continue;
                    }
                }
            }
        }
        in_root_segs.push(None);
    }

    if !opts.preserve_folder_structure && !any_in_root_segs {
        return Ok(vec![opts.target_folder_id.clone(); chunk.len()]);
    }
    let cached: Option<Vec<Option<String>>> = chunk
        .iter()
        .enumerate()
        .map(|(i, f)| {
            if let Some(segs) = &in_root_segs[i] {
                lookup_cached_chain(None, segs, folder_cache)
            } else if !opts.preserve_folder_structure || f.folder_segments.is_empty() {
                Some(opts.target_folder_id.clone())
            } else {
                lookup_cached_chain(opts.target_folder_id.as_deref(), &f.folder_segments, folder_cache)
            }
        })
        .collect();
    if let Some(resolved) = cached {
        return Ok(resolved);
    }

    db.with_rw(|conn| {
        with_immediate_tx(conn, |c| {
            chunk
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    if let Some(segs) = &in_root_segs[i] {
                        ensure_folder_chain(c, None, segs, folder_cache)
                    } else if !opts.preserve_folder_structure || f.folder_segments.is_empty() {
                        Ok(opts.target_folder_id.clone())
                    } else {
                        ensure_folder_chain(c, opts.target_folder_id.as_deref(), &f.folder_segments, folder_cache)
                    }
                })
                .collect()
        })
    })
}

fn resolve_chunk_target_dirs(
    db: &mut impl DbAccess,
    chunk_folders: &[Option<String>],
    opts: &ImportOptions,
    cache: &mut HashMap<Option<String>, PathBuf>,
) -> MiaoResult<Option<Vec<PathBuf>>> {
    if opts.mode != ImportMode::Indexed || !opts.copy_to_target_folder {
        return Ok(None);
    }
    let missing: Vec<Option<String>> = chunk_folders
        .iter()
        .filter(|fid| !cache.contains_key(*fid))
        .cloned()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if !missing.is_empty() {
        let resolved = db.with_ro(|conn| {
            missing
                .iter()
                .map(|fid| Ok((fid.clone(), crate::db::indexed_fs::folder_disk_dir(conn, &opts.root_path, fid.as_deref())?)))
                .collect::<MiaoResult<Vec<_>>>()
        })?;
        cache.extend(resolved);
    }
    Ok(Some(
        chunk_folders
            .iter()
            .map(|fid| cache.get(fid).cloned().unwrap_or_else(|| opts.root_path.clone()))
            .collect(),
    ))
}

fn query_chunk_conflicts(
    db: &mut impl DbAccess,
    root_id: &str,
    opts: &ImportOptions,
    items: &[PreparedAsset],
) -> MiaoResult<(HashMap<String, String>, HashSet<String>)> {
    let need_hashes = opts.duplicate_policy == DuplicatePolicy::Skip;
    let need_rels = opts.mode == ImportMode::Managed
        || (opts.mode == ImportMode::Indexed && opts.copy_to_target_folder);
    if !need_hashes && !need_rels {
        return Ok((HashMap::new(), HashSet::new()));
    }

    db.with_ro(|conn| {
        let mut existing_hashes = HashMap::new();
        if need_hashes {
            let unique: Vec<&str> = items.iter().map(|p| p.hash.as_str()).collect::<HashSet<_>>().into_iter().collect();
            for chunk in unique.chunks(SQL_IN_CHUNK) {
                let ph = in_placeholders(2, chunk.len());
                let mut binds: Vec<&dyn ToSql> = Vec::with_capacity(chunk.len() + 1);
                binds.push(&root_id);
                for h in chunk { binds.push(h); }
                let mut stmt = conn.prepare(&format!(
                    "SELECT file_hash, id FROM assets WHERE root_id = ?1 AND is_trashed = 0 AND file_hash IN ({ph})"
                ))?;
                for row in stmt.query_map(binds.as_slice(), |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
                    let (h, id) = row?;
                    existing_hashes.entry(h).or_insert(id);
                }
            }
        }

        let mut occupied_rels = HashSet::new();
        if need_rels {
            let unique: Vec<&str> = items
                .iter()
                .map(|p| p.rel_path.as_str())
                .filter(|s| !s.is_empty())
                .collect::<HashSet<_>>()
                .into_iter()
                .collect();
            for chunk in unique.chunks(SQL_IN_CHUNK) {
                let ph = in_placeholders(2, chunk.len());
                let mut binds: Vec<&dyn ToSql> = Vec::with_capacity(chunk.len() + 1);
                binds.push(&root_id);
                for r in chunk { binds.push(r); }
                let mut stmt = conn.prepare(&format!(
                    "SELECT rel_path FROM assets WHERE root_id = ?1 AND rel_path IN ({ph})"
                ))?;
                for row in stmt.query_map(binds.as_slice(), |r| r.get::<_, String>(0))? {
                    occupied_rels.insert(row?);
                }
            }
        }
        Ok((existing_hashes, occupied_rels))
    })
}

fn cleanup_orphan_paths(candidates: &[PathBuf], committed_keys: &HashSet<String>) {
    for p in candidates {
        let key = crate::db::indexed_fs::normalize_path_key(p);
        if !committed_keys.contains(&key) {
            crate::watcher::suppress_path(p);
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Stage 2：短 `BEGIN IMMEDIATE` 事务批量落库，单条失败借 `SAVEPOINT` 隔离不影响整批。
fn commit_prepared_batch(
    conn: &mut Connection,
    opts: &ImportOptions,
    now: i64,
    actions: &[CommitAction],
    outcome: &mut ImportOutcome,
) -> MiaoResult<(HashSet<String>, Vec<PathBuf>)> {
    let mut committed_disk_keys: HashSet<String> = HashSet::new();
    let mut failed_disk_paths: Vec<PathBuf> = Vec::new();
    with_immediate_tx(conn, |c| {
        for action in actions {
            match action {
                CommitAction::Duplicate { existing_asset_id, folder_id } => {
                    outcome.duplicates += 1;
                    if outcome.resolved_asset_ids.len() < MAX_ASSET_IDS
                        && !outcome.resolved_asset_ids.iter().any(|id| id == existing_asset_id)
                    {
                        outcome.resolved_asset_ids.push(existing_asset_id.clone());
                    }
                    if let Some(folder) = folder_id {
                        let _ = c
                            .prepare_cached(
                                "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1,?2,?3)",
                            )
                            .and_then(|mut s| s.execute(params![existing_asset_id, folder, now]));
                    }
                }
                CommitAction::Insert(prep) => {
                    let folders: &[String] = prep.effective_folder_id.as_slice();
                    let res = with_savepoint(c, "sp_import_item", || {
                        insert_asset_bundle(
                            c,
                            &AssetBundle {
                                id: &prep.asset_id,
                                root_id: &opts.root_id,
                                rel_path: &prep.rel_path,
                                file_name: &prep.file_name,
                                ext: &prep.stored_ext,
                                file_size: prep.actual_size,
                                file_hash: &prep.hash,
                                phash: prep.phash,
                                width: prep.width,
                                height: prep.height,
                                aspect_ratio: prep.aspect_ratio,
                                color_mode: &prep.color_mode,
                                bit_depth: prep.bit_depth,
                                icc_profile: prep.icc_profile.as_deref(),
                                hdr_type: &prep.hdr_type,
                                rating: 0,
                                note: "",
                                source_url: "",
                                mtime_ms: prep.mtime_ms,
                                now_ms: now,
                                folder_ids: folders,
                                palette: &prep.palette,
                                fts: FtsPayload::Tokenized {
                                    file_name: &prep.fts_file_name_tok,
                                    note: "",
                                    tags: "",
                                    ocr: &prep.fts_ocr_tok,
                                    ai_prompt: &prep.fts_prompt_tok,
                                },
                                ignore_conflict: false,
                                best_effort_extras: false,
                            },
                        )?;
                        if let Some(ref pm) = prep.parsed_meta {
                            crate::ingest_meta::persist_parsed_metadata(c, pm, false)?;
                        }
                        Ok(())
                    });
                    match res {
                        Ok(_) => {
                            outcome.created += 1;
                            if !prep.rel_path.is_empty() {
                                let abs = crate::db::util::join_root_rel_path(
                                    &opts.root_path.to_string_lossy(),
                                    &prep.rel_path,
                                );
                                committed_disk_keys
                                    .insert(crate::db::indexed_fs::normalize_path_key(&abs));
                            }
                            if let Some(ref p) = prep.created_disk_path {
                                committed_disk_keys
                                    .insert(crate::db::indexed_fs::normalize_path_key(p));
                            }
                            if outcome.asset_ids.len() < MAX_ASSET_IDS {
                                outcome.asset_ids.push(prep.asset_id.clone());
                            }
                            if outcome.resolved_asset_ids.len() < MAX_ASSET_IDS
                                && !outcome.resolved_asset_ids.iter().any(|id| id == &prep.asset_id)
                            {
                                outcome.resolved_asset_ids.push(prep.asset_id.clone());
                            }
                        }
                        Err(e) => {
                            eprintln!("[import] 落库跳过 {}: {e}", prep.source_path.display());
                            if let Some(ref p) = prep.created_disk_path {
                                failed_disk_paths.push(p.clone());
                            }
                            push_failure(outcome, truncate_chars(&prep.file_name, 80), e.to_string());
                        }
                    }
                }
            }
        }
        Ok(())
    })?;
    Ok((committed_disk_keys, failed_disk_paths))
}

fn snapshot(task_id: &str, outcome: &ImportOutcome, current: &str, status: ImportStatus) -> ImportProgress {
    ImportProgress {
        task_id: task_id.to_string(),
        total: outcome.total,
        done: outcome.done(),
        failed: outcome.failed,
        duplicates: outcome.duplicates,
        current_file: current.to_string(),
        status,
        errors: outcome.errors.iter().map(|e| format!("{}: {}", e.file_name, e.reason)).collect(),
    }
}

fn short_file_name(file: &PlannedFile) -> String {
    let name = file.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    truncate_chars(&name, 80)
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect::<String>() + "…"
    }
}

/// 严格校验 `file` 位于索引库根目录 `root` 之下并返回规范 POSIX 相对路径；越界明确拒绝。
fn strict_rel_path_within_root(root: &Path, file: &Path) -> MiaoResult<String> {
    let rel_from_stripped = |stripped: &Path| -> Option<String> {
        let mut parts = Vec::new();
        for c in stripped.components() {
            match c {
                Component::Normal(s) => parts.push(s.to_string_lossy().to_string()),
                Component::CurDir => {}
                _ => return None,
            }
        }
        (!parts.is_empty()).then(|| parts.join("/"))
    };

    if let Some(rel) = file.strip_prefix(root).ok().and_then(rel_from_stripped) {
        return Ok(rel);
    }

    // 兼容 Windows 大小写/分隔符差异（如 C:\Lib vs c:/lib）
    let root_norm = crate::db::indexed_fs::normalize_path_key(root);
    let file_raw = file.to_string_lossy().replace('\\', "/");
    let prefix = format!("{root_norm}/");
    if !root_norm.is_empty() && crate::db::indexed_fs::normalize_path_key(file).starts_with(&prefix) {
        let tail = file_raw.get(prefix.len()..).unwrap_or("").trim_start_matches('/');
        if !tail.is_empty() && !tail.split('/').any(|s| s.is_empty() || s == "." || s == "..") {
            return Ok(tail.to_string());
        }
    }

    // 符号链接或 8.3 短路径兜底
    if let (Ok(c_root), Ok(c_file)) = (std::fs::canonicalize(root), std::fs::canonicalize(file)) {
        if let Some(rel) = c_file.strip_prefix(&c_root).ok().and_then(rel_from_stripped) {
            return Ok(rel);
        }
    }

    Err(MiaoError::InvalidArgs(format!(
        "索引模式源文件不在库根目录 {} 下: {}",
        root.display(),
        file.display()
    )))
}

/// 计算相对 `root` 的 POSIX 风格路径（跳过 `Prefix` / `RootDir` / `CurDir`）。
pub fn rel_path_of(root: &Path, file: &Path) -> String {
    let rel = file.strip_prefix(root).unwrap_or(file);
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_string()),
            Component::ParentDir => Some("..".to_string()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// 确保库内的 `images/` 子目录存在。
pub fn ensure_images_dir(root: &Path) -> MiaoResult<()> {
    std::fs::create_dir_all(root.join(IMAGES_DIR))?;
    Ok(())
}

/// 按目录层级链在 `folders` 表中逐级复用或创建文件夹，返回最末级文件夹 ID。
fn ensure_folder_chain(
    conn: &Connection,
    base_parent: Option<&str>,
    segments: &[String],
    cache: &mut HashMap<(Option<String>, String), String>,
) -> MiaoResult<Option<String>> {
    let mut current = base_parent.filter(|s| !s.trim().is_empty()).map(ToString::to_string);
    for seg in segments.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let key = (current.clone(), seg.to_string());
        if let Some(id) = cache.get(&key) {
            current = Some(id.clone());
            continue;
        }
        let existing_db: Option<String> = conn
            .query_row(
                "SELECT id FROM folders WHERE parent_id IS ?1 AND name = ?2 LIMIT 1",
                params![current, seg],
                |r| r.get(0),
            )
            .ok();
        let next_id = match existing_db {
            Some(id) => id,
            None => crate::db::folders::create(conn, current.as_deref(), seg)?.id,
        };
        cache.insert(key, next_id.clone());
        current = Some(next_id);
    }
    Ok(current)
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "run_tests2.rs"]
mod tests2;
