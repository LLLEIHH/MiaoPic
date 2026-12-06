//! 导入执行：逐文件 probe → 落库 → 进度推送 → 响应取消。
//!
//! 类型定义见 [`super::types`]（从本文件拆出，控制单文件行数）。
//!
//! ## 取消语义（AGENTS.md 四.2）
//!
//! 收到取消信号时**已提交批次保留**，未处理文件安全放弃。
//! 绝不回滚 —— 用户点「取消」的语义是「别再往下导了」，
//! 而不是「把我刚导的 900 张退回去」。回滚会让大目录取消变得极慢，
//! 且让用户丢失已经看到的部分成果。
//!
//! ## 进度节流
//!
//! `ThreadsafeFunction` 调用会跨线程投递到 JS 主线程。每张图推一次
//! 在 3700 张的库上就是 3700 次跨线程唤醒，每次都要进 V8 ——
//! 实测会让渲染进程掉帧。因此按**时间**节流（100ms），
//! 与 AGENTS.md 四.2 一致。节流只看时间不看计数，保证「慢目录也有心跳」。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};
use crate::media::cache::content_hash;
use crate::media::Router;

use super::copy::{copy_into_library, IMAGES_DIR};
use super::plan::{ImportMode, ImportPlan, PlannedFile};
use super::types::{
    CancelToken, DuplicatePolicy, ImportOutcome, ImportProgress, ImportStatus, ProgressSink,
};

/// 进度推送的最小间隔（AGENTS.md 四.2 的 100ms）。
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// 每多少条提交一次事务。
const BATCH_SIZE: usize = 200;

/// 失败原因样例上限（避免事件载荷膨胀）。
const MAX_ERRORS: usize = 20;

/// 新写入素材 ID 的回传上限（前端只用于「导入后选中前几张」）。
const MAX_ASSET_IDS: usize = 200;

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

/// 执行导入。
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
    let started = Instant::now();
    let mut outcome = ImportOutcome::empty(plan.files.len());

    // 立刻推一次 0/N，让前端马上有进度条（否则大目录前几秒界面毫无反应）
    sink.emit(&snapshot(task_id, &outcome, "", ImportStatus::Running));

    let now = crate::db::migrate::now_ms();
    let mut since_commit = 0usize;
    let mut last_emit = Instant::now() - PROGRESS_INTERVAL;
    let mut folder_cache: HashMap<(Option<String>, String), String> = HashMap::new();

    // 保留目录层级模式：单事务批量创建所有被扫描到的目录树（含空子目录），确保即使空文件夹也能正确出现
    if opts.preserve_folder_structure && !plan.discovered_dirs.is_empty() {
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
            Ok(()) => commit_batch(conn)?,
            Err(e) => {
                rollback_batch(conn);
                return Err(e);
            }
        }
    }

    let mut in_batch = false;

    for file in &plan.files {
        // ---- 取消检查：已提交批次保留，未处理的直接放弃 ----
        if cancel.as_ref().is_some_and(|t| t.load(Ordering::Relaxed)) {
            outcome.cancelled = true;
            break;
        }

        if !in_batch {
            begin_batch(conn)?;
            in_batch = true;
        }

        // 单文件隔离点：某张损坏图落库中途失败时只回滚该文件，保留同批次其他有效素材
        let item_res = (|| -> MiaoResult<()> {
            conn.execute_batch("SAVEPOINT sp_import_item;")
                .map_err(db_err)?;
            match import_one(conn, file, opts, &mut outcome, now, &mut folder_cache) {
                Ok(()) => {
                    conn.execute_batch("RELEASE SAVEPOINT sp_import_item;")
                        .map_err(db_err)?;
                    Ok(())
                }
                Err(e) => {
                    let _ = conn.execute_batch(
                        "ROLLBACK TO SAVEPOINT sp_import_item; RELEASE SAVEPOINT sp_import_item;",
                    );
                    Err(e)
                }
            }
        })();

        if let Err(e) = item_res {
            // 回滚单文件 SAVEPOINT 可能撤销了新插入的 folders 行，清空内存缓存防脏 ID
            folder_cache.clear();
            outcome.failed += 1;
            eprintln!("[import] 跳过 {}: {e}", file.path.display());
            if outcome.errors.len() < MAX_ERRORS {
                outcome.errors.push(super::types::ImportError {
                    file_name: short_file_name(file),
                    reason: e.to_string(),
                });
            }
        }

        since_commit += 1;
        if since_commit >= BATCH_SIZE {
            if let Err(e) = commit_batch(conn) {
                rollback_batch(conn);
                return Err(e);
            }
            in_batch = false;
            since_commit = 0;
        }

        // ---- 节流推送 ----
        if last_emit.elapsed() >= PROGRESS_INTERVAL {
            sink.emit(&snapshot(
                task_id,
                &outcome,
                &short_file_name(file),
                ImportStatus::Running,
            ));
            last_emit = Instant::now();
        }
    }

    if in_batch {
        if let Err(e) = commit_batch(conn) {
            rollback_batch(conn);
            return Err(e);
        }
    }
    outcome.elapsed_ms = started.elapsed().as_millis();
    sink.emit(&snapshot(task_id, &outcome, "", outcome.status()));
    Ok(outcome)
}

/// 处理单个文件：读内容 → 哈希 → 去重 → probe → 落库。
fn import_one(
    conn: &Connection,
    file: &PlannedFile,
    opts: &ImportOptions,
    outcome: &mut ImportOutcome,
    now: i64,
    folder_cache: &mut HashMap<(Option<String>, String), String>,
) -> MiaoResult<()> {
    let effective_folder_id = if opts.preserve_folder_structure && !file.folder_segments.is_empty()
    {
        ensure_folder_chain(
            conn,
            opts.target_folder_id.as_deref(),
            &file.folder_segments,
            folder_cache,
        )?
    } else {
        opts.target_folder_id.clone()
    };

    let bytes = std::fs::read(&file.path)
        .map_err(|e| MiaoError::IoPermission(format!("读取 {} 失败: {e}", file.path.display())))?;
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed("文件为空".into()));
    }

    let hash = content_hash(&bytes);

    // ---- 去重 ----
    if opts.duplicate_policy == DuplicatePolicy::Skip {
        let existing: Option<String> = conn
            .query_row(
                "SELECT id FROM assets WHERE root_id = ?1 AND file_hash = ?2 AND is_trashed = 0 LIMIT 1",
                params![opts.root_id, hash],
                |r| r.get(0),
            )
            .ok();
        if let Some(id) = existing {
            outcome.duplicates += 1;
            // 已经在了：若指定了目标文件夹，仍把归属补上（幂等）
            if let Some(folder) = &effective_folder_id {
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at)
                     VALUES (?1, ?2, ?3)",
                    params![id, folder, now],
                );
            }
            return Ok(());
        }
    }

    // ---- probe 元数据 + 主色调（单次解码，零额外常驻内存）----
    // probe 失败就当作一条失败：尺寸未知的素材在瀑布流里只能按 1:1 占位，
    // 用户点开还是坏的。不如明确告诉他这条没导进去。
    // 同时在同一次解码内顺手提取 8 色主色调，避免重复解码整图。
    let (meta, palette) = Router::probe_and_palette_from_bytes(&file.path, &bytes)?;

    let orig_file_name = file
        .path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| format!("unnamed.{}", file.ext));

    let (rel_path, actual_size, file_name) = match opts.mode {
        ImportMode::Managed => {
            let target = copy_into_library(&opts.root_path, &hash, &file.ext, &bytes)?;
            let rel = rel_path_of(&opts.root_path, &target);
            (rel, bytes.len() as i64, orig_file_name)
        }
        ImportMode::Indexed => {
            if opts.copy_to_target_folder {
                let target_dir = crate::db::indexed_fs::folder_disk_dir(
                    conn,
                    &opts.root_path,
                    effective_folder_id.as_deref(),
                )?;
                let already_in_target = file.path.parent().is_some_and(|p| {
                    crate::db::indexed_fs::normalize_path_key(p)
                        == crate::db::indexed_fs::normalize_path_key(&target_dir)
                });
                if already_in_target {
                    let rel = crate::db::indexed_fs::rel_path_from_root(&opts.root_path, &file.path);
                    (rel, file.size as i64, orig_file_name)
                } else {
                    let copied = crate::db::indexed_fs::copy_file_to_dir(
                        &file.path,
                        &target_dir,
                        &orig_file_name,
                    )?;
                    let rel = crate::db::indexed_fs::rel_path_from_root(&opts.root_path, &copied);
                    let final_name = copied
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or(orig_file_name);
                    (rel, bytes.len() as i64, final_name)
                }
            } else {
                let rel = rel_path_of(&opts.root_path, &file.path);
                (rel, file.size as i64, orig_file_name)
            }
        }
    };
    // 尽早释放大 buffer（单文件最大见过 36 MB）
    drop(bytes);

    let aspect = meta.aspect_ratio();
    let asset_id = crate::db::ids::new_id();

    let stored_ext = if meta.format.is_camera_raw() && !file.ext.is_empty() {
        file.ext.as_str()
    } else {
        meta.format.ext()
    };

    conn.execute(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash,
          natural_width, natural_height, aspect_ratio,
          color_mode, bit_depth, icc_profile, hdr_type, rating, note, source_url,
          is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,0,'','',0,0,?15,?16,?16,'')",
        params![
            asset_id,
            opts.root_id,
            rel_path,
            file_name,
            stored_ext,
            actual_size,
            hash,
            i64::from(meta.width),
            i64::from(meta.height),
            aspect,
            meta.color_mode,
            i64::from(meta.bit_depth),
            meta.icc_profile,
            meta.hdr_type,
            file.mtime_ms,
            now,
        ],
    )
    .map_err(db_err)?;

    if let Some(folder) = &effective_folder_id {
        conn.execute(
            "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1,?2,?3)",
            params![asset_id, folder, now],
        )
        .map_err(db_err)?;
    }

    // FTS：统一走 `db::fts::insert_row`（Step 1.4 起分词是必要步骤，
    // 各写入点自己拼 SQL 会漏掉 jieba，导致该来源的素材永远搜不到）
    crate::db::fts::insert_row(conn, &asset_id, &file_name, "", "")?;

    // 主色调落库（提取失败时 palette 为空，等于「没有色卡」，不是错误）
    if !palette.is_empty() {
        crate::media::palette::store(conn, &asset_id, &palette)?;
    }

    outcome.created += 1;
    if outcome.asset_ids.len() < MAX_ASSET_IDS {
        outcome.asset_ids.push(asset_id);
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
