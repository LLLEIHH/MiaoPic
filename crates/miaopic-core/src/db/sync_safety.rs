//! Phase 1 同步兜底与库级生命周期管理（Step 1.7）。
//!
//! 严格对齐 `miaopic_v1_3.md §八.3` 与 `AGENTS.md §四.1`：
//! 1. **托管库强制相对路径校验 + 迁移自适配**：校验所有 `managed` 根下 `assets.rel_path`
//!    均不含盘符、前导斜杠或 `..` 穿越；当整个托管库目录通过网盘/NAS 搬迁到新路径时，
//!    自动将 `managed` 根的 `root_path` 绑定至当前库目录，确保跨机开箱即用。
//! 2. **进程级 `.miaopic-lock` 持有注册表**：Electron 主进程通过短连接 NAPI 访问 SQLite，
//!    由本模块统一持有活跃库的 [`LibraryLock`] 句柄，防止多端并发写冲突；进程退出或调用
//!    [`close_library`] 时自动安全释放（且不误删被他人接管的锁）。
//! 3. **`PRAGMA wal_checkpoint(TRUNCATE)`**：供退出收尾与空闲 1 分钟定时任务调用，
//!    将 `-wal` 刷回主库并截断为 0 字节，避免网盘同步半截 WAL 导致损坏。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use parking_lot::Mutex;
use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};

use super::conn::{Db, OpenMode};
use super::lock::{LibraryLock, LockOwner};
use super::migrate::{migrate, now_ms};

/// `PRAGMA wal_checkpoint(TRUNCATE)` 执行统计。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WalCheckpointStats {
    /// 非 0 表示有其它连接阻塞了完整截断
    pub busy: i64,
    /// checkpoint 前 WAL 中的总页数
    pub log_pages: i64,
    /// 成功刷回主库的页数
    pub checkpointed_pages: i64,
    /// checkpoint 后磁盘上 `-wal` 文件字节数（成功截断时为 0）
    pub wal_size_bytes: u64,
}

/// 托管库相对路径体检报告。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagedPathReport {
    pub total_managed_assets: usize,
    pub valid_relative_paths: usize,
    /// 违规样例（最多 20 条）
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

static ACTIVE_LIBRARY: OnceLock<Mutex<Option<HeldLibrary>>> = OnceLock::new();

fn registry() -> &'static Mutex<Option<HeldLibrary>> {
    ACTIVE_LIBRARY.get_or_init(|| Mutex::new(None))
}

/// 校验一个 `rel_path` 是否为严格的 POSIX 相对路径（禁止盘符、绝对路径、反斜杠、`..` 穿越）。
pub fn is_safe_relative_posix_path(rel: &str) -> bool {
    if rel.is_empty() {
        return false;
    }
    if rel.starts_with('/') || rel.contains('\\') {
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
    let mut stmt = conn
        .prepare(
            "SELECT a.id, a.rel_path
             FROM assets a
             JOIN library_roots r ON r.id = a.root_id
             WHERE r.mode = 'managed'",
        )
        .map_err(db_err)?;

    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(db_err)?;

    let mut report = ManagedPathReport::default();
    for row in rows {
        let (id, rel) = row.map_err(db_err)?;
        report.total_managed_assets += 1;
        if is_safe_relative_posix_path(&rel) {
            report.valid_relative_paths += 1;
        } else if report.violations.len() < 20 {
            report.violations.push(format!("{id}: {rel}"));
        }
    }
    Ok(report)
}

/// 当托管库目录被网盘/NAS 同步或整体搬迁到新路径时，自动重绑 `managed` 根的 `root_path`。
pub fn rebind_managed_roots_to_dir(conn: &Connection, library_dir: &Path) -> MiaoResult<usize> {
    if !library_dir.join(crate::import::copy::IMAGES_DIR).is_dir() {
        return Ok(0);
    }
    let has_table: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'library_roots' LIMIT 1",
            [],
            |_| Ok(true),
        )
        .unwrap_or(false);
    if !has_table {
        return Ok(0);
    }
    let normalized = library_dir.to_string_lossy().replace('\\', "/");
    let now = now_ms();
    let affected = conn
        .execute(
            "UPDATE library_roots
             SET root_path = ?1, is_offline = 0, updated_at = ?2
             WHERE mode = 'managed' AND REPLACE(root_path, '\\', '/') != ?1",
            params![normalized, now],
        )
        .map_err(db_err)?;
    Ok(affected)
}

/// 对指定 `.db` 执行 `PRAGMA wal_checkpoint(TRUNCATE)`，并回报剩余 `-wal` 字节数。
pub fn checkpoint_truncate(db_path: &Path) -> MiaoResult<WalCheckpointStats> {
    // 先释放该库的全部池化句柄，避免残留读连接阻塞 WAL 截断返回 busy=1
    super::pool::evict(db_path);
    if !db_path.exists() {
        return Ok(WalCheckpointStats::default());
    }
    let db = Db::open_with_cache_kb(db_path, OpenMode::ReadWrite, super::pool::POOL_RW_CACHE_KB)?;
    let (busy, log_pages, checkpointed_pages) = db.wal_checkpoint_truncate()?;
    db.close()?;

    let wal_path = wal_file_path(db_path);
    let wal_size_bytes = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
    Ok(WalCheckpointStats {
        busy,
        log_pages,
        checkpointed_pages,
        wal_size_bytes,
    })
}

/// 打开素材库会话：校验/获取 `.miaopic-lock` → 迁移 schema → 托管库相对路径重绑。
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

    let req_db_key = super::indexed_fs::normalize_path_key(db_path);
    let req_dir_key = super::indexed_fs::normalize_path_key(&library_dir);

    {
        let guard = registry().lock();
        if let Some(prev) = guard.as_ref() {
            if super::indexed_fs::normalize_path_key(&prev.db_path) == req_db_key
                && prev.read_only == read_only
            {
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

    // 切库保护：先对新库完成校验/拿锁，成功后再释放旧库锁（避免新库 ERR_DB_LOCKED 取消后旧库进入无锁裸奔态）
    let release_previous = |prev: HeldLibrary| {
        super::pool::evict(&prev.db_path);
        if !prev.read_only && prev.db_path.exists() {
            let _ = checkpoint_truncate(&prev.db_path);
        }
        let _ = prev.lock.release();
    };

    if read_only {
        let holder = LibraryLock::inspect(&library_dir);
        if db_path.exists() {
            let db = Db::open(db_path, OpenMode::ReadOnly)?;
            db.close()?;
        }
        let prev = {
            let mut guard = registry().lock();
            guard.replace(HeldLibrary {
                db_path: db_path.to_path_buf(),
                read_only: true,
                lock: LibraryLock::borrowed(),
            })
        };
        if let Some(p) = prev {
            release_previous(p);
        }
        return Ok(LibraryOpenOutcome {
            db_path: db_path.to_string_lossy().into_owned(),
            read_only: true,
            migrated_versions: Vec::new(),
            lock_owner: holder,
            rebound_managed_roots: 0,
        });
    }

    // 若同库从只读/其他状态切为读写，先释放同目录旧锁以防自锁；跨库则坚持“先拿新锁再释旧锁”
    let same_dir_prev = {
        let mut guard = registry().lock();
        let is_same_dir = guard
            .as_ref()
            .and_then(|p| p.db_path.parent())
            .is_some_and(|dir| super::indexed_fs::normalize_path_key(dir) == req_dir_key);
        if is_same_dir {
            guard.take()
        } else {
            None
        }
    };
    if let Some(p) = same_dir_prev {
        release_previous(p);
    }

    let lock = LibraryLock::acquire(&library_dir, force_takeover)?;
    let owner = lock.owner().clone();

    let (migrated_versions, rebound_managed_roots) = if db_path.exists() {
        let mut db = Db::open(db_path, OpenMode::ReadWrite)?;
        // 先重绑搬迁后的托管根目录，再执行 migrate()：确保 v5 等依赖磁盘路径的数据迁移读取到新位置文件
        let mut rebound = rebind_managed_roots_to_dir(db.conn(), &library_dir)?;
        let report = migrate(db.conn_mut())?;
        if rebound == 0 && report.changed() {
            rebound = rebind_managed_roots_to_dir(db.conn(), &library_dir)?;
        }
        if report.changed() || rebound > 0 {
            let _ = db.wal_checkpoint_truncate();
        }
        db.close()?;
        (report.applied, rebound)
    } else {
        (Vec::new(), 0)
    };

    let prev = {
        let mut guard = registry().lock();
        guard.replace(HeldLibrary {
            db_path: db_path.to_path_buf(),
            read_only: false,
            lock,
        })
    };
    if let Some(p) = prev {
        release_previous(p);
    }

    Ok(LibraryOpenOutcome {
        db_path: db_path.to_string_lossy().into_owned(),
        read_only: false,
        migrated_versions,
        lock_owner: Some(owner),
        rebound_managed_roots,
    })
}

/// 关闭当前库会话：先执行 `PRAGMA wal_checkpoint(TRUNCATE)`，再安全释放 `.miaopic-lock`。
pub fn close_library(db_path: Option<&Path>) -> MiaoResult<WalCheckpointStats> {
    let held = {
        let mut guard = registry().lock();
        guard.take()
    };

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

/// 检查指定库目录的 `.miaopic-lock` 占用者。
pub fn inspect_library_lock(db_path: &Path) -> Option<LockOwner> {
    let dir = db_path.parent()?;
    LibraryLock::inspect(dir)
}

fn wal_file_path(db_path: &Path) -> PathBuf {
    let mut os = db_path.as_os_str().to_os_string();
    os.push("-wal");
    PathBuf::from(os)
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}

#[cfg(test)]
#[path = "sync_safety_tests.rs"]
mod tests;
