//! 同步兜底与库级生命周期管理：托管库相对路径校验/搬迁自适配、进程级 `.miaopic-lock` 注册表、WAL 截断。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use parking_lot::Mutex;
use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};

use super::conn::{Db, OpenMode};
use super::indexed_fs::normalize_path_key;
use super::lock::{LibraryLock, LockOwner};
use super::migrate::{migrate, now_ms};
use super::util::with_savepoint;

/// `PRAGMA wal_checkpoint(TRUNCATE)` 执行统计。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WalCheckpointStats {
    pub busy: i64,
    pub log_pages: i64,
    pub checkpointed_pages: i64,
    pub wal_size_bytes: u64,
}

/// 托管库相对路径体检报告。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagedPathReport {
    pub total_managed_assets: usize,
    pub valid_relative_paths: usize,
    pub violations: Vec<String>,
}

/// 打开库结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryOpenOutcome {
    pub db_path: String,
    pub read_only: bool,
    pub migrated_versions: Vec<i64>,
    pub lock_owner: Option<LockOwner>,
    pub rebound_managed_roots: usize,
}

struct HeldLibrary {
    db_path: PathBuf,
    read_only: bool,
    lock: LibraryLock,
}

fn registry() -> &'static Mutex<Option<HeldLibrary>> {
    static ACTIVE_LIBRARY: OnceLock<Mutex<Option<HeldLibrary>>> = OnceLock::new();
    ACTIVE_LIBRARY.get_or_init(|| Mutex::new(None))
}

fn release_held(prev: HeldLibrary) {
    super::pool::evict(&prev.db_path);
    if !prev.read_only && prev.db_path.exists() {
        let _ = checkpoint_truncate(&prev.db_path);
    }
    let _ = prev.lock.release();
}

fn swap_held(new_held: HeldLibrary) {
    let prev = registry().lock().replace(new_held);
    if let Some(p) = prev {
        release_held(p);
    }
}

/// 校验一个 `rel_path` 是否为严格的 POSIX 相对路径（禁止盘符、绝对路径、反斜杠、`..` 穿越）。
pub fn is_safe_relative_posix_path(rel: &str) -> bool {
    if rel.is_empty() || rel.starts_with('/') || rel.contains('\\') {
        return false;
    }
    let bytes = rel.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    !rel.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..")
}

/// 校验库中所有 `managed` 根目录下的素材路径是否严格为相对路径。
pub fn verify_managed_relative_paths(conn: &Connection) -> MiaoResult<ManagedPathReport> {
    let mut stmt = conn.prepare(
        "SELECT a.id, a.rel_path FROM assets a
         JOIN library_roots r ON r.id = a.root_id WHERE r.mode = 'managed'",
    )?;
    let mut report = ManagedPathReport::default();
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (id, rel) = row?;
        report.total_managed_assets += 1;
        if is_safe_relative_posix_path(&rel) {
            report.valid_relative_paths += 1;
        } else if report.violations.len() < 20 {
            report.violations.push(format!("{id}: {rel}"));
        }
    }
    Ok(report)
}

/// 当托管库目录被网盘/NAS 同步或整体搬迁到新路径时，自动重绑 `managed` 根的 `root_path`（兼容 `<lib>/images` 与历史 `<lib>/assets/images` 双布局）。
pub fn rebind_managed_roots_to_dir(conn: &Connection, library_dir: &Path) -> MiaoResult<usize> {
    let target_root = if library_dir.join(crate::import::copy::IMAGES_DIR).is_dir() {
        library_dir.to_path_buf()
    } else {
        let legacy_assets = library_dir.join("assets");
        if legacy_assets.join(crate::import::copy::IMAGES_DIR).is_dir() {
            legacy_assets
        } else {
            return Ok(0);
        }
    };
    let has_table = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'library_roots' LIMIT 1",
            [],
            |_| Ok(true),
        )
        .unwrap_or(false);
    if !has_table {
        return Ok(0);
    }
    let normalized = target_root.to_string_lossy().replace('\\', "/");
    let now = now_ms();
    with_savepoint(conn, "rebind_managed_roots", || {
        let affected = conn.execute(
            "UPDATE library_roots
             SET root_path = ?1, is_offline = 0, updated_at = ?2
             WHERE mode = 'managed' AND REPLACE(root_path, '\\', '/') != ?1",
            params![normalized, now],
        )?;
        // 同步清除已恢复在线的 managed 根下残留资产离线标记，保持 root <-> asset 状态一致
        conn.execute(
            "UPDATE assets SET is_offline = 0, updated_at = ?1
             WHERE is_offline != 0
               AND root_id IN (SELECT id FROM library_roots WHERE mode = 'managed' AND is_offline = 0)",
            params![now],
        )?;
        Ok(affected)
    })
}

/// 对指定 `.db` 执行 `PRAGMA wal_checkpoint(TRUNCATE)`，并回报剩余 `-wal` 字节数。
pub fn checkpoint_truncate(db_path: &Path) -> MiaoResult<WalCheckpointStats> {
    // 每库独占维护闸门下释放全部池化连接并执行截断，杜绝新读连接绕过导致 busy=1
    super::pool::with_exclusive_maintenance(db_path, || {
        if !db_path.exists() {
            return Ok(WalCheckpointStats::default());
        }
        let db = Db::open_with_cache_kb(db_path, OpenMode::ReadWrite, super::pool::POOL_RW_CACHE_KB)?;
        let (busy, log_pages, checkpointed_pages) = db.wal_checkpoint_truncate()?;
        db.close()?;

        let wal_size_bytes = std::fs::metadata(wal_file_path(db_path)).map(|m| m.len()).unwrap_or(0);
        Ok(WalCheckpointStats { busy, log_pages, checkpointed_pages, wal_size_bytes })
    })
}

/// 打开素材库会话：校验/获取 `.miaopic-lock` → 托管库搬迁重绑 → 迁移 schema → FTS5 自检。
pub fn open_library(
    db_path: &Path,
    read_only: bool,
    force_takeover: bool,
) -> MiaoResult<LibraryOpenOutcome> {
    let library_dir = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| MiaoError::InvalidArgs("db_path 缺少父目录".into()))?
        .to_path_buf();

    let req_db_key = normalize_path_key(db_path);
    let req_dir_key = normalize_path_key(&library_dir);

    {
        let guard = registry().lock();
        if let Some(prev) = guard.as_ref() {
            if normalize_path_key(&prev.db_path) == req_db_key && prev.read_only == read_only {
                let lock_owner = if prev.read_only {
                    LibraryLock::inspect(&library_dir)
                } else {
                    Some(prev.lock.owner().clone())
                };
                return Ok(LibraryOpenOutcome {
                    db_path: db_path.to_string_lossy().into_owned(),
                    read_only,
                    migrated_versions: Vec::new(),
                    lock_owner,
                    rebound_managed_roots: 0,
                });
            }
        }
    }

    if read_only {
        let holder = LibraryLock::inspect(&library_dir);
        if db_path.exists() {
            Db::open(db_path, OpenMode::ReadOnly)?.close()?;
        }
        swap_held(HeldLibrary {
            db_path: db_path.to_path_buf(),
            read_only: true,
            lock: LibraryLock::borrowed(),
        });
        return Ok(LibraryOpenOutcome {
            db_path: db_path.to_string_lossy().into_owned(),
            read_only: true,
            migrated_versions: Vec::new(),
            lock_owner: holder,
            rebound_managed_roots: 0,
        });
    }

    // 同目录切写先释放旧锁防自锁；跨库坚持“先拿新锁再释旧锁”，避免新库被拒后旧库裸奔
    let same_dir_prev = {
        let mut guard = registry().lock();
        let is_same_dir = guard
            .as_ref()
            .and_then(|p| p.db_path.parent())
            .is_some_and(|dir| normalize_path_key(dir) == req_dir_key);
        if is_same_dir { guard.take() } else { None }
    };
    if let Some(p) = same_dir_prev {
        release_held(p);
    }

    let lock = LibraryLock::acquire(&library_dir, force_takeover)?;
    let owner = lock.owner().clone();

    let (migrated_versions, rebound_managed_roots) = if db_path.exists() {
        let mut db = Db::open(db_path, OpenMode::ReadWrite)?;
        // 先重绑搬迁后的托管根目录，再执行 migrate() 确保 v5 等读取到新位置文件
        let mut rebound = rebind_managed_roots_to_dir(db.conn(), &library_dir)?;
        let report = migrate(db.conn_mut())?;
        if rebound == 0 && report.changed() {
            rebound = rebind_managed_roots_to_dir(db.conn(), &library_dir)?;
        }
        // 启动期 O(log N) 自检 FTS5 行数与边界 rowid 对齐（防外部 VACUUM 重排隐式 rowid 后检索归零/错删）
        let mut repaired = false;
        if super::fts::needs_rebuild(db.conn()).unwrap_or(false) {
            let _ = super::fts::rebuild_index(db.conn())?;
            repaired = true;
        }
        if crate::board::fts::needs_rebuild(db.conn()).unwrap_or(false) {
            let _ = crate::board::fts::rebuild_board_fts(db.conn())?;
            repaired = true;
        }
        if report.changed() || rebound > 0 || repaired {
            let _ = db.wal_checkpoint_truncate();
        }
        db.close()?;
        (report.applied, rebound)
    } else {
        (Vec::new(), 0)
    };

    swap_held(HeldLibrary { db_path: db_path.to_path_buf(), read_only: false, lock });

    Ok(LibraryOpenOutcome {
        db_path: db_path.to_string_lossy().into_owned(),
        read_only: false,
        migrated_versions,
        lock_owner: Some(owner),
        rebound_managed_roots,
    })
}

/// 关闭当前库会话：驱逐连接池 → `PRAGMA wal_checkpoint(TRUNCATE)` → 释放 `.miaopic-lock`。
pub fn close_library(db_path: Option<&Path>) -> MiaoResult<WalCheckpointStats> {
    let held = registry().lock().take();
    let (target_db, should_checkpoint, lock) = match held {
        Some(h) => (Some(h.db_path), !h.read_only, Some(h.lock)),
        None => (db_path.map(Path::to_path_buf), true, None),
    };
    if let Some(path) = target_db.as_deref() {
        super::pool::evict(path);
    }
    let stats = match (target_db.as_deref(), should_checkpoint) {
        (Some(path), true) if path.exists() => checkpoint_truncate(path)?,
        _ => WalCheckpointStats::default(),
    };
    if let Some(l) = lock {
        l.release()?;
    }
    Ok(stats)
}

/// 查询当前进程是否以只读模式持有库。
pub fn is_current_read_only() -> bool {
    registry().lock().as_ref().is_some_and(|h| h.read_only)
}

/// 按库路径精确查询目标库是否处于只读模式（避免切库窗口全局布尔误伤跨库写请求）。
pub fn is_read_only_for(db_path: &Path) -> bool {
    let target = normalize_path_key(db_path);
    registry()
        .lock()
        .as_ref()
        .is_some_and(|h| h.read_only && normalize_path_key(&h.db_path) == target)
}

/// 检查指定库目录的 `.miaopic-lock` 占用者。
pub fn inspect_library_lock(db_path: &Path) -> Option<LockOwner> {
    LibraryLock::inspect(db_path.parent()?)
}

fn wal_file_path(db_path: &Path) -> PathBuf {
    let mut os = db_path.as_os_str().to_os_string();
    os.push("-wal");
    PathBuf::from(os)
}

#[cfg(test)]
#[path = "sync_safety_tests.rs"]
mod tests;
