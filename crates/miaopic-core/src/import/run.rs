//! 导入执行：两阶段并行流水线（Stage 1 锁外并发读盘/哈希/解码/dHash/主色调/分词 → Stage 2 短事务批量落库）。
//!
//! 类型定义见 [`super::types`]（从本文件拆出，控制单文件行数）。
//!
//! ## 两阶段流水线设计（阶段 3 / P1-A）
//!
//! - **Stage 1（受限 Rayon 并发，零 SQLite 写锁）**：按小分块（64 条）在独立受限线程池
//!   `clamp(N_CPU / 2, 2, 6)` 中并行执行读文件、单遍 BLAKE3、解码、64-bit dHash、8 色主色调、
//!   jieba FTS 预分词以及托管库物理复制；完成后立即释放原图字节与解码缓冲，峰值内存受控。
//! - **Stage 2（短 `BEGIN IMMEDIATE` 事务，纯 SQL 写入）**：仅执行预编译 `INSERT` +
//!   `fts::insert_new_row_tokenized`（跳过 `DELETE`）+ `palette::insert_new`，单批落库耗时
//!   控制在毫秒级，并发 UI 读取与写入绝不遭遇 `SQLITE_BUSY`。
//!
//! ## 取消语义
//!
//! 收到取消信号时**已提交批次保留**，未处理文件安全放弃，绝不回滚已入库成果。
//!
//! ## 进度节流
//!
//! 按时间节流（100ms），保证首尾事件完整且大目录导入期间界面有稳定心跳。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use rayon::prelude::*;
use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};
use crate::media::cache::content_hash;
use crate::media::Router;

use super::copy::{copy_into_library, copy_into_library_unique, managed_path, IMAGES_DIR};
use super::plan::{ImportMode, ImportPlan, PlannedFile};
use super::types::{
    CancelToken, DuplicatePolicy, ImportOutcome, ImportProgress, ImportStatus, ProgressSink,
};

/// 进度推送的最小间隔（100ms）。
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// 两阶段流水线每批处理条数：平衡吞吐、峰值内存与取消响应速度。
const PIPELINE_CHUNK_SIZE: usize = 64;

/// 失败原因样例上限（避免事件载荷膨胀）。
const MAX_ERRORS: usize = 20;

/// 新写入素材 ID 的回传上限（前端只用于「导入后选中前几张」）。
const MAX_ASSET_IDS: usize = 200;

/// 导入专用受限 Rayon 线程池：`clamp(N_CPU / 2, 2, 6)`，避免重 IO/解码任务挤爆内存或饿死 UI。
pub(crate) fn import_thread_pool() -> &'static rayon::ThreadPool {
    static POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| {
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let threads = (cpus / 2).clamp(2, 6);
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("miaopic-import-{i}"))
            .build()
            .expect("build import rayon pool")
    })
}

/// 统一直接连接与连接池两种 DB 访问方式，让 Stage 1 在池模式下也不占住 `pool.rw` 互斥锁。
trait ImportDbAccess {
    fn with_ro<T>(&mut self, f: impl FnOnce(&Connection) -> MiaoResult<T>) -> MiaoResult<T>;
    fn with_rw<T>(&mut self, f: impl FnOnce(&mut Connection) -> MiaoResult<T>) -> MiaoResult<T>;
}

struct DirectConn<'a>(&'a mut Connection);

impl ImportDbAccess for DirectConn<'_> {
    fn with_ro<T>(&mut self, f: impl FnOnce(&Connection) -> MiaoResult<T>) -> MiaoResult<T> {
        f(self.0)
    }

    fn with_rw<T>(&mut self, f: impl FnOnce(&mut Connection) -> MiaoResult<T>) -> MiaoResult<T> {
        f(self.0)
    }
}

struct PooledDb<'a>(&'a Path);

impl ImportDbAccess for PooledDb<'_> {
    fn with_ro<T>(&mut self, f: impl FnOnce(&Connection) -> MiaoResult<T>) -> MiaoResult<T> {
        crate::db::pool::with_ro(self.0, |db| f(db.conn()))
    }

    fn with_rw<T>(&mut self, f: impl FnOnce(&mut Connection) -> MiaoResult<T>) -> MiaoResult<T> {
        crate::db::pool::with_rw(self.0, |db| f(db.conn_mut()))
    }
}

/// 导入选项。
#[derive(Debug, Clone)]
pub struct ImportOptions {
    /// 库根目录（`library_roots.root_path`）
    pub root_path: PathBuf,
    /// 目标根目录 ID（必须已存在于 `library_roots`）
    pub root_id: String,
    /// 存储模式
    pub mode: ImportMode,
    /// 去重策略
    pub duplicate_policy: DuplicatePolicy,
    /// 目标文件夹（可选；当 `preserve_folder_structure` 为 true 时表示导入文件夹的父层级，None 表示根层级）
    pub target_folder_id: Option<String>,
    /// 导入本地目录时是否按原目录层级自动创建并归类到对应文件夹树
    pub preserve_folder_structure: bool,
    /// 索引素材库模式：导入文件时自动复制到目标文件夹对应的实际磁盘目录中（若已在目标目录则零复制）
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

/// Stage 1 并行预处理完成后的轻量待落库记录（不含原图字节与 RGBA 缓冲）。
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
    effective_folder_id: Option<String>,
    /// `Indexed + copy_to_target_folder` 且源文件尚不在目标目录时，记下目标磁盘目录待复制。
    pending_copy_target_dir: Option<PathBuf>,
}

enum Stage1Item {
    Ready(Box<PreparedAsset>),
    Failed { file_name: String, reason: String },
    Cancelled,
}

/// 执行导入（直接传入已打开的可写 SQLite 连接，供单测与底层工具调用）。
///
/// `cancel` 为 `None` 表示不可取消（单测路径）。
pub fn run_import(
    conn: &mut Connection,
    plan: &ImportPlan,
    opts: &ImportOptions,
    cancel: Option<CancelToken>,
    sink: &dyn ProgressSink,
    task_id: &str,
) -> MiaoResult<ImportOutcome> {
    let mut access = DirectConn(conn);
    run_import_inner(&mut access, plan, opts, cancel, sink, task_id)
}

/// 执行导入（走全局 `db::pool`：Stage 1 并发预处理完全不占用连接池 RW 锁，Stage 2 短事务快速落库）。
pub fn run_import_pooled(
    db_path: &Path,
    plan: &ImportPlan,
    opts: &ImportOptions,
    cancel: Option<CancelToken>,
    sink: &dyn ProgressSink,
    task_id: &str,
) -> MiaoResult<ImportOutcome> {
    let mut access = PooledDb(db_path);
    run_import_inner(&mut access, plan, opts, cancel, sink, task_id)
}

fn run_import_inner(
    db: &mut impl ImportDbAccess,
    plan: &ImportPlan,
    opts: &ImportOptions,
    cancel: Option<CancelToken>,
    sink: &dyn ProgressSink,
    task_id: &str,
) -> MiaoResult<ImportOutcome> {
    let started = Instant::now();
    let mut outcome = ImportOutcome::empty(plan.files.len());

    // 立刻推一次 0/N，让前端马上有进度条（否则大目录前几秒界面毫无反应）
    sink.emit(&snapshot(task_id, &outcome, "", ImportStatus::Running));

    let now = crate::db::migrate::now_ms();
    let mut last_emit = Instant::now() - PROGRESS_INTERVAL;
    let mut folder_cache: HashMap<(Option<String>, String), String> = HashMap::new();
    let mut target_dir_cache: HashMap<Option<String>, PathBuf> = HashMap::new();

    // 保留目录层级模式：单事务批量创建所有被扫描到的目录树（含空子目录），确保即使空文件夹也能正确出现
    if opts.preserve_folder_structure && !plan.discovered_dirs.is_empty() {
        db.with_rw(|conn| {
            begin_batch(conn)?;
            let res = (|| -> MiaoResult<()> {
                for segs in &plan.discovered_dirs {
                    let _ = ensure_folder_chain(
                        conn,
                        opts.target_folder_id.as_deref(),
                        segs,
                        &mut folder_cache,
                    )?;
                }
                Ok(())
            })();
            match res {
                Ok(()) => commit_batch(conn),
                Err(e) => {
                    rollback_batch(conn);
                    Err(e)
                }
            }
        })?;
    }

    for chunk in plan.files.chunks(PIPELINE_CHUNK_SIZE) {
        if cancel.as_ref().is_some_and(|t| t.load(Ordering::Relaxed)) {
            outcome.cancelled = true;
            break;
        }

        // ---- 批次前置：解析本批文件夹归属与（可选）目标磁盘目录（极短 DB 访问）----
        let chunk_folders = resolve_chunk_folders(db, chunk, opts, &mut folder_cache)?;
        let chunk_target_dirs = resolve_chunk_target_dirs(
            db,
            &chunk_folders,
            opts,
            &mut target_dir_cache,
        )?;

        // ---- Stage 1：受限 Rayon 并发读盘 + 单遍 BLAKE3 + 解码 + dHash + 主色调 + FTS 预分词（零 DB 锁）----
        let cancel_ref = cancel.as_ref();
        let claimed_managed_targets: parking_lot::Mutex<HashSet<PathBuf>> =
            parking_lot::Mutex::new(HashSet::new());
        let stage1_items: Vec<Stage1Item> = import_thread_pool().install(|| {
            chunk
                .par_iter()
                .enumerate()
                .map(|(i, file)| {
                    if cancel_ref.is_some_and(|t| t.load(Ordering::Relaxed)) {
                        return Stage1Item::Cancelled;
                    }
                    let eff_folder = chunk_folders[i].clone();
                    let target_dir = chunk_target_dirs.as_ref().map(|v| v[i].as_path());
                    match prepare_one_file(
                        file,
                        opts,
                        eff_folder,
                        target_dir,
                        &claimed_managed_targets,
                    ) {
                        Ok(prep) => Stage1Item::Ready(Box::new(prep)),
                        Err(e) => {
                            eprintln!("[import] 跳过 {}: {e}", file.path.display());
                            Stage1Item::Failed {
                                file_name: short_file_name(file),
                                reason: e.to_string(),
                            }
                        }
                    }
                })
                .collect()
        });

        let mut chunk_had_cancel = false;
        let mut ready_items: Vec<PreparedAsset> = Vec::with_capacity(chunk.len());
        for item in stage1_items {
            match item {
                Stage1Item::Ready(p) => ready_items.push(*p),
                Stage1Item::Failed { file_name, reason } => {
                    outcome.failed += 1;
                    if outcome.errors.len() < MAX_ERRORS {
                        outcome.errors.push(super::types::ImportError { file_name, reason });
                    }
                }
                Stage1Item::Cancelled => {
                    chunk_had_cancel = true;
                }
            }
        }

        if !ready_items.is_empty() {
            // ---- Pre-Stage-2 极短 RO 探测：批量查询已存在哈希（Skip 去重）与已占用 rel_path（Managed 碰撞）----
            let (mut existing_hashes, mut occupied_rels) =
                query_chunk_conflicts(db, &opts.root_id, opts, &ready_items)?;

            // ---- 锁外物理副本定稿（Managed 碰撞唯一后缀副本 / Indexed copy_to_target_folder）----
            let mut commit_queue: Vec<CommitAction> = Vec::with_capacity(ready_items.len());
            for mut prep in ready_items {
                if opts.duplicate_policy == DuplicatePolicy::Skip {
                    if let Some(existing_id) = existing_hashes.get(&prep.hash).cloned() {
                        commit_queue.push(CommitAction::Duplicate {
                            existing_asset_id: existing_id,
                            folder_id: prep.effective_folder_id.clone(),
                        });
                        continue;
                    }
                    // 登记本批已占哈希，确保同批内两张相同图遵循 Skip 策略
                    existing_hashes.insert(prep.hash.clone(), prep.asset_id.clone());
                }

                // Managed 模式：若默认哈希路径已被 DB 占用（KeepBoth 或回收站同路径或同批同哈希），
                // 在 SQLite 写事务外按唯一后缀独立落盘，杜绝 UNIQUE(root_id, rel_path) 冲突。
                if opts.mode == ImportMode::Managed && occupied_rels.contains(&prep.rel_path) {
                    let suffix = &prep.asset_id[prep.asset_id.len().saturating_sub(8)..];
                    match std::fs::read(&prep.source_path).map_err(|e| {
                        MiaoError::IoPermission(format!(
                            "读取 {} 失败: {e}",
                            prep.source_path.display()
                        ))
                    }).and_then(|bytes| {
                        copy_into_library_unique(
                            &opts.root_path,
                            &prep.hash,
                            &prep.source_ext,
                            suffix,
                            &bytes,
                        )
                    }) {
                        Ok(target) => {
                            prep.rel_path = rel_path_of(&opts.root_path, &target);
                        }
                        Err(e) => {
                            eprintln!("[import] 跳过 {}: {e}", prep.source_path.display());
                            outcome.failed += 1;
                            if outcome.errors.len() < MAX_ERRORS {
                                outcome.errors.push(super::types::ImportError {
                                    file_name: truncate_chars(&prep.file_name, 80),
                                    reason: e.to_string(),
                                });
                            }
                            continue;
                        }
                    }
                }
                if opts.mode == ImportMode::Managed {
                    occupied_rels.insert(prep.rel_path.clone());
                }

                // Indexed + copy_to_target_folder：锁外顺序复制到目标目录，杜绝同批同名文件竞争
                if let Some(target_dir) = prep.pending_copy_target_dir.take() {
                    match crate::db::indexed_fs::copy_file_to_dir(
                        &prep.source_path,
                        &target_dir,
                        &prep.file_name,
                    ) {
                        Ok(copied) => {
                            prep.rel_path =
                                crate::db::indexed_fs::rel_path_from_root(&opts.root_path, &copied);
                            let final_name = copied
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| prep.file_name.clone());
                            if final_name != prep.file_name {
                                prep.fts_file_name_tok =
                                    crate::search::fts::tokenize_for_index(&final_name)
                                        .unwrap_or_default();
                                prep.file_name = final_name;
                            }
                        }
                        Err(e) => {
                            eprintln!("[import] 跳过 {}: {e}", prep.source_path.display());
                            outcome.failed += 1;
                            if outcome.errors.len() < MAX_ERRORS {
                                outcome.errors.push(super::types::ImportError {
                                    file_name: truncate_chars(&prep.file_name, 80),
                                    reason: e.to_string(),
                                });
                            }
                            continue;
                        }
                    }
                }

                commit_queue.push(CommitAction::Insert(Box::new(prep)));
            }

            // ---- Stage 2：短 BEGIN IMMEDIATE 事务纯 SQL 批量落库（零磁盘 IO / 零解码 / 零分词）----
            if !commit_queue.is_empty() {
                db.with_rw(|conn| commit_prepared_batch(conn, opts, now, &commit_queue, &mut outcome))?;
            }
        }

        let last_name = chunk.last().map(short_file_name).unwrap_or_default();
        if last_emit.elapsed() >= PROGRESS_INTERVAL {
            sink.emit(&snapshot(task_id, &outcome, &last_name, ImportStatus::Running));
            last_emit = Instant::now();
        }

        if chunk_had_cancel || cancel.as_ref().is_some_and(|t| t.load(Ordering::Relaxed)) {
            outcome.cancelled = true;
            break;
        }
    }

    outcome.elapsed_ms = started.elapsed().as_millis();
    sink.emit(&snapshot(task_id, &outcome, "", outcome.status()));
    Ok(outcome)
}

enum CommitAction {
    Duplicate {
        existing_asset_id: String,
        folder_id: Option<String>,
    },
    Insert(Box<PreparedAsset>),
}

/// Stage 1 单文件并行预处理（纯文件 IO + CPU，不触碰任何 SQLite 连接）。
fn prepare_one_file(
    file: &PlannedFile,
    opts: &ImportOptions,
    effective_folder_id: Option<String>,
    target_dir: Option<&Path>,
    claimed_managed_targets: &parking_lot::Mutex<HashSet<PathBuf>>,
) -> MiaoResult<PreparedAsset> {
    // 索引直引模式先做越界路径校验，非法路径立刻快速失败，不浪费读盘与解码
    let indexed_direct_rel = if opts.mode == ImportMode::Indexed && !opts.copy_to_target_folder {
        Some(strict_rel_path_within_root(&opts.root_path, &file.path)?)
    } else {
        None
    };

    let bytes = std::fs::read(&file.path)
        .map_err(|e| MiaoError::IoPermission(format!("读取 {} 失败: {e}", file.path.display())))?;
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed("文件为空".into()));
    }

    // 严格单遍 BLAKE3，传给 analyze_for_import 复用，绝不二次全文件哈希
    let hash = content_hash(&bytes);
    let analyzed = Router::analyze_for_import(&file.path, &bytes, Some(hash.clone()))?;
    let meta = analyzed.meta;

    let orig_file_name = file
        .path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| format!("unnamed.{}", file.ext));

    let asset_id = crate::db::ids::new_id();
    let bytes_len = bytes.len() as i64;

    let (rel_path, actual_size, pending_copy_target_dir) = match opts.mode {
        ImportMode::Managed => {
            // 通过批内去重集合消除两线程并发 rename 同一默认哈希目标路径的 Windows 共享冲突：
            // 首个认领者写默认路径；同批后续同哈希在 Keep 模式下直接带唯一后缀独立落盘（零二次读盘），
            // Skip 模式下无需落盘（Stage 2 直接判重跳过）。
            let default_target = managed_path(&opts.root_path, &hash, &file.ext)?;
            let is_first_claimer = claimed_managed_targets.lock().insert(default_target.clone());
            let target = if is_first_claimer {
                copy_into_library(&opts.root_path, &hash, &file.ext, &bytes)?
            } else if opts.duplicate_policy == DuplicatePolicy::Keep {
                let suffix = &asset_id[asset_id.len().saturating_sub(8)..];
                copy_into_library_unique(&opts.root_path, &hash, &file.ext, suffix, &bytes)?
            } else {
                default_target
            };
            (rel_path_of(&opts.root_path, &target), bytes_len, None)
        }
        ImportMode::Indexed => {
            if opts.copy_to_target_folder {
                let tdir = target_dir
                    .ok_or_else(|| MiaoError::Unknown("缺少索引库目标目录".into()))?;
                let already_in_target = file.path.parent().is_some_and(|p| {
                    crate::db::indexed_fs::normalize_path_key(p)
                        == crate::db::indexed_fs::normalize_path_key(tdir)
                });
                if already_in_target {
                    let rel = crate::db::indexed_fs::rel_path_from_root(&opts.root_path, &file.path);
                    (rel, file.size as i64, None)
                } else {
                    (String::new(), bytes_len, Some(tdir.to_path_buf()))
                }
            } else {
                (
                    indexed_direct_rel.expect("validated above"),
                    file.size as i64,
                    None,
                )
            }
        }
    };

    // 尽早释放大文件字节缓冲
    drop(bytes);

    let aspect_ratio = meta.aspect_ratio();
    let stored_ext = if meta.format.is_camera_raw() && !file.ext.is_empty() {
        file.ext.to_ascii_lowercase()
    } else {
        meta.format.ext().to_ascii_lowercase()
    };
    let fts_file_name_tok =
        crate::search::fts::tokenize_for_index(&orig_file_name).unwrap_or_default();

    Ok(PreparedAsset {
        source_path: file.path.clone(),
        source_ext: file.ext.clone(),
        asset_id,
        file_name: orig_file_name,
        rel_path,
        stored_ext,
        actual_size,
        hash,
        width: i64::from(meta.width),
        height: i64::from(meta.height),
        aspect_ratio,
        color_mode: meta.color_mode,
        bit_depth: i64::from(meta.bit_depth),
        icc_profile: meta.icc_profile,
        hdr_type: meta.hdr_type,
        phash: analyzed.phash,
        mtime_ms: file.mtime_ms,
        palette: analyzed.palette,
        fts_file_name_tok,
        effective_folder_id,
        pending_copy_target_dir,
    })
}

fn resolve_chunk_folders(
    db: &mut impl ImportDbAccess,
    chunk: &[PlannedFile],
    opts: &ImportOptions,
    folder_cache: &mut HashMap<(Option<String>, String), String>,
) -> MiaoResult<Vec<Option<String>>> {
    if !opts.preserve_folder_structure {
        return Ok(vec![opts.target_folder_id.clone(); chunk.len()]);
    }
    let needs_db = chunk.iter().any(|f| {
        if f.folder_segments.is_empty() {
            return false;
        }
        let mut cur = opts
            .target_folder_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(ToString::to_string);
        for raw_seg in &f.folder_segments {
            let seg = raw_seg.trim();
            if seg.is_empty() {
                continue;
            }
            match folder_cache.get(&(cur.clone(), seg.to_string())) {
                Some(id) => cur = Some(id.clone()),
                None => return true,
            }
        }
        false
    });

    if !needs_db {
        let mut out = Vec::with_capacity(chunk.len());
        for f in chunk {
            if f.folder_segments.is_empty() {
                out.push(opts.target_folder_id.clone());
            } else {
                let mut cur = opts
                    .target_folder_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(ToString::to_string);
                for raw_seg in &f.folder_segments {
                    let seg = raw_seg.trim();
                    if seg.is_empty() {
                        continue;
                    }
                    if let Some(id) = folder_cache.get(&(cur.clone(), seg.to_string())) {
                        cur = Some(id.clone());
                    }
                }
                out.push(cur);
            }
        }
        return Ok(out);
    }

    db.with_rw(|conn| {
        begin_batch(conn)?;
        let res = (|| -> MiaoResult<Vec<Option<String>>> {
            let mut out = Vec::with_capacity(chunk.len());
            for f in chunk {
                if f.folder_segments.is_empty() {
                    out.push(opts.target_folder_id.clone());
                } else {
                    out.push(ensure_folder_chain(
                        conn,
                        opts.target_folder_id.as_deref(),
                        &f.folder_segments,
                        folder_cache,
                    )?);
                }
            }
            Ok(out)
        })();
        match res {
            Ok(v) => {
                commit_batch(conn)?;
                Ok(v)
            }
            Err(e) => {
                rollback_batch(conn);
                Err(e)
            }
        }
    })
}

fn resolve_chunk_target_dirs(
    db: &mut impl ImportDbAccess,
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
            let mut pairs = Vec::with_capacity(missing.len());
            for fid in &missing {
                let dir = crate::db::indexed_fs::folder_disk_dir(
                    conn,
                    &opts.root_path,
                    fid.as_deref(),
                )?;
                pairs.push((fid.clone(), dir));
            }
            Ok(pairs)
        })?;
        for (fid, dir) in resolved {
            cache.insert(fid, dir);
        }
    }
    Ok(Some(
        chunk_folders
            .iter()
            .map(|fid| cache.get(fid).cloned().unwrap_or_else(|| opts.root_path.clone()))
            .collect(),
    ))
}

fn query_chunk_conflicts(
    db: &mut impl ImportDbAccess,
    root_id: &str,
    opts: &ImportOptions,
    items: &[PreparedAsset],
) -> MiaoResult<(HashMap<String, String>, HashSet<String>)> {
    let need_hashes = opts.duplicate_policy == DuplicatePolicy::Skip;
    let need_rels = opts.mode == ImportMode::Managed;
    if !need_hashes && !need_rels {
        return Ok((HashMap::new(), HashSet::new()));
    }

    db.with_ro(|conn| {
        let mut existing_hashes = HashMap::new();
        if need_hashes {
            let unique_hashes: Vec<&str> = items
                .iter()
                .map(|p| p.hash.as_str())
                .collect::<HashSet<_>>()
                .into_iter()
                .collect();
            for hchunk in unique_hashes.chunks(400) {
                let ph = (2..=(hchunk.len() + 1))
                    .map(|i| format!("?{i}"))
                    .collect::<Vec<_>>()
                    .join(",");
                let sql = format!(
                    "SELECT file_hash, id FROM assets
                     WHERE root_id = ?1 AND is_trashed = 0 AND file_hash IN ({ph})"
                );
                let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(hchunk.len() + 1);
                binds.push(&root_id);
                for h in hchunk {
                    binds.push(h);
                }
                let mut stmt = conn.prepare(&sql).map_err(db_err)?;
                let rows = stmt
                    .query_map(binds.as_slice(), |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })
                    .map_err(db_err)?;
                for row in rows {
                    let (h, id) = row.map_err(db_err)?;
                    existing_hashes.entry(h).or_insert(id);
                }
            }
        }

        let mut occupied_rels = HashSet::new();
        if need_rels {
            let unique_rels: Vec<&str> = items
                .iter()
                .map(|p| p.rel_path.as_str())
                .filter(|s| !s.is_empty())
                .collect::<HashSet<_>>()
                .into_iter()
                .collect();
            for rchunk in unique_rels.chunks(400) {
                let ph = (2..=(rchunk.len() + 1))
                    .map(|i| format!("?{i}"))
                    .collect::<Vec<_>>()
                    .join(",");
                let sql = format!(
                    "SELECT rel_path FROM assets WHERE root_id = ?1 AND rel_path IN ({ph})"
                );
                let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(rchunk.len() + 1);
                binds.push(&root_id);
                for r in rchunk {
                    binds.push(r);
                }
                let mut stmt = conn.prepare(&sql).map_err(db_err)?;
                let rows = stmt
                    .query_map(binds.as_slice(), |r| r.get::<_, String>(0))
                    .map_err(db_err)?;
                for row in rows {
                    occupied_rels.insert(row.map_err(db_err)?);
                }
            }
        }

        Ok((existing_hashes, occupied_rels))
    })
}

/// Stage 2：在单次极短 `BEGIN IMMEDIATE` 事务内批量落库所有预处理完成的记录。
fn commit_prepared_batch(
    conn: &mut Connection,
    opts: &ImportOptions,
    now: i64,
    actions: &[CommitAction],
    outcome: &mut ImportOutcome,
) -> MiaoResult<()> {
    begin_batch(conn)?;
    let batch_res = (|| -> MiaoResult<()> {
        for action in actions {
            match action {
                CommitAction::Duplicate {
                    existing_asset_id,
                    folder_id,
                } => {
                    outcome.duplicates += 1;
                    if let Some(folder) = folder_id {
                        let _ = conn
                            .prepare_cached(
                                "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at)
                                 VALUES (?1, ?2, ?3)",
                            )
                            .and_then(|mut s| s.execute(params![existing_asset_id, folder, now]));
                    }
                }
                CommitAction::Insert(prep) => {
                    conn.execute_batch("SAVEPOINT sp_import_item;")
                        .map_err(db_err)?;
                    let item_res = insert_prepared_asset(conn, opts, now, prep);
                    match item_res {
                        Ok(()) => {
                            conn.execute_batch("RELEASE SAVEPOINT sp_import_item;")
                                .map_err(db_err)?;
                            outcome.created += 1;
                            if outcome.asset_ids.len() < MAX_ASSET_IDS {
                                outcome.asset_ids.push(prep.asset_id.clone());
                            }
                        }
                        Err(e) => {
                            let _ = conn.execute_batch(
                                "ROLLBACK TO SAVEPOINT sp_import_item; RELEASE SAVEPOINT sp_import_item;",
                            );
                            outcome.failed += 1;
                            eprintln!("[import] 落库跳过 {}: {e}", prep.source_path.display());
                            if outcome.errors.len() < MAX_ERRORS {
                                outcome.errors.push(super::types::ImportError {
                                    file_name: truncate_chars(&prep.file_name, 80),
                                    reason: e.to_string(),
                                });
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    })();

    match batch_res {
        Ok(()) => commit_batch(conn),
        Err(e) => {
            rollback_batch(conn);
            Err(e)
        }
    }
}

fn insert_prepared_asset(
    conn: &Connection,
    opts: &ImportOptions,
    now: i64,
    prep: &PreparedAsset,
) -> MiaoResult<()> {
    conn.prepare_cached(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash, phash,
          natural_width, natural_height, aspect_ratio,
          color_mode, bit_depth, icc_profile, hdr_type, rating, note, source_url,
          is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,0,'','',0,0,?16,?17,?17,'')",
    )
    .map_err(db_err)?
    .execute(params![
        prep.asset_id,
        opts.root_id,
        prep.rel_path,
        prep.file_name,
        prep.stored_ext,
        prep.actual_size,
        prep.hash,
        prep.phash,
        prep.width,
        prep.height,
        prep.aspect_ratio,
        prep.color_mode,
        prep.bit_depth,
        prep.icc_profile,
        prep.hdr_type,
        prep.mtime_ms,
        now,
    ])
    .map_err(db_err)?;

    let asset_rowid = conn.last_insert_rowid();

    if let Some(folder) = &prep.effective_folder_id {
        conn.prepare_cached(
            "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1,?2,?3)",
        )
        .map_err(db_err)?
        .execute(params![prep.asset_id, folder, now])
        .map_err(db_err)?;
    }

    // FTS 直插：复用 Stage 1 预分词结果并绑定 assets.rowid，跳过全表 DELETE
    crate::db::fts::insert_new_row_tokenized(
        conn,
        asset_rowid,
        &prep.asset_id,
        &prep.fts_file_name_tok,
        "",
        "",
    )?;

    // 主色调直插（跳过无意义的 DELETE）
    if !prep.palette.is_empty() {
        crate::media::palette::insert_new(conn, &prep.asset_id, &prep.palette)?;
    }

    Ok(())
}

/// 开启 200 条显式写事务（`BEGIN IMMEDIATE` 避免中途升级锁死锁）。
fn begin_batch(conn: &mut Connection) -> MiaoResult<()> {
    conn.execute_batch("BEGIN IMMEDIATE;").map_err(db_err)
}

/// 提交当前导入批次事务。
fn commit_batch(conn: &mut Connection) -> MiaoResult<()> {
    if !conn.is_autocommit() {
        conn.execute_batch("COMMIT;").map_err(db_err)?;
    }
    Ok(())
}

/// 异常中止时回滚未提交批次，保证连接返回干净的自动提交态。
fn rollback_batch(conn: &mut Connection) {
    if !conn.is_autocommit() {
        let _ = conn.execute_batch("ROLLBACK;");
    }
}

fn snapshot(
    task_id: &str,
    outcome: &ImportOutcome,
    current: &str,
    status: ImportStatus,
) -> ImportProgress {
    ImportProgress {
        task_id: task_id.to_string(),
        total: outcome.total,
        done: outcome.done(),
        failed: outcome.failed,
        duplicates: outcome.duplicates,
        current_file: current.to_string(),
        status,
        errors: outcome
            .errors
            .iter()
            .map(|e| format!("{}: {}", e.file_name, e.reason))
            .collect(),
    }
}

/// 取文件名并截断到 80 字符（事件载荷里不需要完整路径）。
fn short_file_name(file: &PlannedFile) -> String {
    let name = file
        .path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    truncate_chars(&name, 80)
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars().take(max).collect::<String>() + "…"
}

/// 严格校验 `file` 必须位于索引库根目录 `root` 之下，返回规范 POSIX 相对路径；
/// 若路径越界（如跨盘符或位于库外目录），明确报错拒绝，杜绝剥离盘符后写入无法打开的脏 `rel_path`。
fn strict_rel_path_within_root(root: &Path, file: &Path) -> MiaoResult<String> {
    let rel_from_stripped = |stripped: &Path| -> Option<String> {
        let mut parts = Vec::new();
        for c in stripped.components() {
            match c {
                std::path::Component::Normal(s) => parts.push(s.to_string_lossy().to_string()),
                std::path::Component::CurDir => {}
                _ => return None,
            }
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("/"))
        }
    };

    if let Ok(stripped) = file.strip_prefix(root) {
        if let Some(rel) = rel_from_stripped(stripped) {
            return Ok(rel);
        }
    }

    // 兼容 Windows 大小写/分隔符差异（如 C:\Lib vs c:/lib）
    let root_norm = crate::db::indexed_fs::normalize_path_key(root);
    let file_raw = file.to_string_lossy().replace('\\', "/");
    let file_norm = crate::db::indexed_fs::normalize_path_key(file);
    let prefix = format!("{root_norm}/");
    if !root_norm.is_empty() && file_norm.starts_with(&prefix) {
        let tail = file_raw
            .get(prefix.len()..)
            .unwrap_or("")
            .trim_start_matches('/');
        if !tail.is_empty()
            && !tail
                .split('/')
                .any(|seg| seg.is_empty() || seg == "." || seg == "..")
        {
            return Ok(tail.to_string());
        }
    }

    // 符号链接或 8.3 短路径兜底：尝试 canonicalize 后再校验
    if let (Ok(c_root), Ok(c_file)) = (std::fs::canonicalize(root), std::fs::canonicalize(file)) {
        if let Ok(stripped) = c_file.strip_prefix(&c_root) {
            if let Some(rel) = rel_from_stripped(stripped) {
                return Ok(rel);
            }
        }
    }

    Err(MiaoError::InvalidArgs(format!(
        "索引模式源文件不在库根目录 {} 下: {}",
        root.display(),
        file.display()
    )))
}

/// 计算相对 `root` 的 POSIX 风格路径（与 `eagle::import` 同一套规则）。
///
/// 用 `components()` 逐段拼接而非整串替换：契约要求 `rel_path`
/// 始终是 POSIX 风格，而 Windows 原生的 `to_string_lossy()` 会保留 `\`。
pub fn rel_path_of(root: &Path, file: &Path) -> String {
    let rel: PathBuf = file
        .strip_prefix(root)
        .map(Path::to_path_buf)
        .unwrap_or_else(|_| file.to_path_buf());
    rel.components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().to_string()),
            // 防御：极深路径可能把 .. 留在中间，保留以示相对关系
            std::path::Component::ParentDir => Some("..".to_string()),
            // Prefix / RootDir / CurDir 都无法安全表达为相对路径，丢弃
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// 确保库内的 `images/` 子目录存在（首次托管导入时创建）。
pub fn ensure_images_dir(root: &Path) -> MiaoResult<()> {
    std::fs::create_dir_all(root.join(IMAGES_DIR))?;
    Ok(())
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}

/// 按目录层级链在 `folders` 表中逐级复用或创建文件夹，返回最末级文件夹 ID。
fn ensure_folder_chain(
    conn: &Connection,
    base_parent: Option<&str>,
    segments: &[String],
    cache: &mut HashMap<(Option<String>, String), String>,
) -> MiaoResult<Option<String>> {
    let mut current: Option<String> = base_parent
        .filter(|s| !s.trim().is_empty())
        .map(ToString::to_string);

    for raw_seg in segments {
        let seg = raw_seg.trim();
        if seg.is_empty() {
            continue;
        }
        let key = (current.clone(), seg.to_string());
        if let Some(existing_id) = cache.get(&key) {
            current = Some(existing_id.clone());
            continue;
        }
        let existing_db: Option<String> = match &current {
            None => conn
                .query_row(
                    "SELECT id FROM folders WHERE parent_id IS NULL AND name = ?1 LIMIT 1",
                    params![seg],
                    |r| r.get(0),
                )
                .ok(),
            Some(pid) => conn
                .query_row(
                    "SELECT id FROM folders WHERE parent_id = ?1 AND name = ?2 LIMIT 1",
                    params![pid, seg],
                    |r| r.get(0),
                )
                .ok(),
        };
        let next_id = if let Some(id) = existing_db {
            id
        } else {
            crate::db::folders::create(conn, current.as_deref(), seg)?.id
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
