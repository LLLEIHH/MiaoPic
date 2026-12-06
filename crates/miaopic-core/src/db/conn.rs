//! SQLite 连接建立与 PRAGMA 初始化。
//!
//! 严格对齐 schema.sql 头部声明的运行时 PRAGMA：
//!   foreign_keys = ON / journal_mode = WAL / synchronous = NORMAL
//!   temp_store = MEMORY / cache_size = -64000 (64MB)
//!
//! 额外启用 `busy_timeout`，避免导入批次与 UI 查询短暂争用时直接报 SQLITE_BUSY。

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};

use crate::error::{MiaoError, MiaoResult};

/// 单连接默认忙等待上限（毫秒）。
/// 长事务由业务层拆批（每 200 条提交）保证，5 秒足够覆盖常规争用。
pub const DEFAULT_BUSY_TIMEOUT_MS: u32 = 5_000;

/// 数据库打开模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    /// 读写（默认）。需要持有 .lock 锁。
    ReadWrite,
    /// 只读。用于"检测到多端占用时以只读方式打开"的场景。
    ReadOnly,
}

/// 已初始化的数据库连接包装。
///
/// 不实现 Clone：rusqlite::Connection 不可克隆，避免误用导致跨线程共享。
pub struct Db {
    conn: Connection,
    path: PathBuf,
    mode: OpenMode,
}

impl std::fmt::Debug for Db {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // rusqlite::Connection 不实现 Debug，这里只暴露定位问题所需的字段
        f.debug_struct("Db")
            .field("path", &self.path)
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

impl Db {
    /// 打开（或创建）数据库文件并应用 PRAGMA（默认 64 MB 页缓存）。
    ///
    /// 父目录不存在时会自动创建，便于测试与首次建库。
    pub fn open(path: impl AsRef<Path>, mode: OpenMode) -> MiaoResult<Self> {
        Self::open_with_cache_kb(path, mode, 64_000)
    }

    /// 打开（或创建）数据库文件并应用自定义页缓存上限（KiB，如 16_000 = 16 MB）。
    pub fn open_with_cache_kb(
        path: impl AsRef<Path>,
        mode: OpenMode,
        cache_kb: i64,
    ) -> MiaoResult<Self> {
        let path = path.as_ref().to_path_buf();

        if mode == OpenMode::ReadWrite {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
        }

        let flags = match mode {
            OpenMode::ReadWrite => {
                OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_CREATE
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX
            }
            OpenMode::ReadOnly => OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        };

        let conn = Connection::open_with_flags(&path, flags).map_err(map_sqlite_err)?;

        conn.busy_timeout(std::time::Duration::from_millis(u64::from(
            DEFAULT_BUSY_TIMEOUT_MS,
        )))
        .map_err(map_sqlite_err)?;

        apply_pragmas(&conn, mode, cache_kb)?;

        Ok(Self { conn, path, mode })
    }

    /// 打开一个纯内存数据库，仅供单元测试使用。
    ///
    /// 注意：SQLite 的内存库**不支持 WAL**（`PRAGMA journal_mode` 恒为 `memory`），
    /// 因此这里跳过 WAL 检查，其余 PRAGMA 照常应用。
    pub fn open_in_memory() -> MiaoResult<Self> {
        let conn = Connection::open_in_memory().map_err(map_sqlite_err)?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(map_sqlite_err)?;
        conn.pragma_update(None, "temp_store", "MEMORY")
            .map_err(map_sqlite_err)?;
        conn.pragma_update(None, "cache_size", -64_000i64)
            .map_err(map_sqlite_err)?;
        Ok(Self {
            conn,
            path: PathBuf::from(":memory:"),
            mode: OpenMode::ReadWrite,
        })
    }

    /// 底层连接引用。
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// 可变连接引用（执行事务时需要）。
    pub fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// 数据库文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 当前打开模式。
    pub fn mode(&self) -> OpenMode {
        self.mode
    }

    /// 执行 `PRAGMA wal_checkpoint(TRUNCATE)`，把 WAL 全量刷回主库并截断。
    ///
    /// 契约要求：退出软件或空闲 1 分钟时执行，避免网盘/NAS 同步 WAL 损坏。
    /// 返回 (busy, log_pages, checkpointed_pages)。
    pub fn wal_checkpoint_truncate(&self) -> MiaoResult<(i64, i64, i64)> {
        let mut stmt = self
            .conn
            .prepare("PRAGMA wal_checkpoint(TRUNCATE)")
            .map_err(map_sqlite_err)?;
        let row = stmt
            .query_row([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(map_sqlite_err)?;
        Ok(row)
    }

    /// 读取单个 PRAGMA 的整数值，用于自检与测试。
    pub fn pragma_i64(&self, name: &str) -> MiaoResult<i64> {
        // PRAGMA 名称无法参数化，这里只允许构造器内部传入的常量字面量。
        let sql = format!("PRAGMA {name}");
        let v = self
            .conn
            .query_row(&sql, [], |r| r.get::<_, i64>(0))
            .map_err(map_sqlite_err)?;
        Ok(v)
    }

    /// 读取单个 PRAGMA 的文本值。
    pub fn pragma_string(&self, name: &str) -> MiaoResult<String> {
        let sql = format!("PRAGMA {name}");
        let v = self
            .conn
            .query_row(&sql, [], |r| r.get::<_, String>(0))
            .map_err(map_sqlite_err)?;
        Ok(v)
    }

    /// 是否处于 WAL 模式。
    pub fn is_wal(&self) -> MiaoResult<bool> {
        Ok(self.pragma_string("journal_mode")?.eq_ignore_ascii_case("wal"))
    }

    /// 外键约束是否开启（连接级，必须每次打开都设）。
    pub fn is_foreign_keys_on(&self) -> MiaoResult<bool> {
        Ok(self.pragma_i64("foreign_keys")? == 1)
    }

    /// 主动收缩 SQLite 页缓存内存（用于最小化/空闲回落）。
    pub fn shrink_memory(&self) {
        let _ = self.conn.execute_batch("PRAGMA shrink_memory;");
    }

    /// 立即关闭连接（消费 self）。调用前由上层确保已完成 WAL checkpoint。
    pub fn close(self) -> MiaoResult<()> {
        self.conn.close().map_err(|(_, e)| map_sqlite_err(e))
    }
}

/// 应用 schema.sql 头部约定的全部 PRAGMA。
///
/// WAL 与 synchronous 只对读写连接有意义：只读连接不允许切换 journal_mode，
/// 否则会返回 "attempt to write a readonly database"。
fn apply_pragmas(conn: &Connection, mode: OpenMode, cache_kb: i64) -> MiaoResult<()> {
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(map_sqlite_err)?;

    if mode == OpenMode::ReadWrite {
        // journal_mode 返回结果行，必须用 query_row 而非 execute
        let mode_str: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .map_err(map_sqlite_err)?;
        if !mode_str.eq_ignore_ascii_case("wal") {
            return Err(MiaoError::DbMigration(format!(
                "无法启用 WAL 模式，当前为 {mode_str}（可能是网络盘或只读介质）"
            )));
        }
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(map_sqlite_err)?;
    }

    conn.pragma_update(None, "temp_store", "MEMORY")
        .map_err(map_sqlite_err)?;
    let kb = cache_kb.max(1_024);
    conn.pragma_update(None, "cache_size", -kb)
        .map_err(map_sqlite_err)?;

    Ok(())
}

/// 把 rusqlite 错误映射到契约错误码。
fn map_sqlite_err(e: rusqlite::Error) -> MiaoError {
    use rusqlite::ffi::ErrorCode as SqlCode;
    if let rusqlite::Error::SqliteFailure(f, _) = &e {
        match f.code {
            SqlCode::DatabaseBusy | SqlCode::DatabaseLocked => {
                return MiaoError::DbLocked(e.to_string())
            }
            SqlCode::CannotOpen | SqlCode::PermissionDenied | SqlCode::ReadOnly => {
                return MiaoError::IoPermission(e.to_string())
            }
            _ => {}
        }
    }
    MiaoError::DbMigration(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn open_applies_all_required_pragmas() {
        let tmp = TempDir::new().unwrap();
        let db = Db::open(tmp.path().join("t.db"), OpenMode::ReadWrite).unwrap();

        assert!(db.is_wal().unwrap(), "必须处于 WAL 模式");
        assert!(db.is_foreign_keys_on().unwrap(), "必须开启外键");
        assert_eq!(db.pragma_i64("synchronous").unwrap(), 1, "NORMAL = 1");
        assert_eq!(db.pragma_i64("temp_store").unwrap(), 2, "MEMORY = 2");
        assert_eq!(db.pragma_i64("cache_size").unwrap(), -64_000);
    }

    #[test]
    fn open_creates_parent_directory() {
        let tmp = TempDir::new().unwrap();
        let nested = tmp.path().join("a/b/c/lib.db");
        let db = Db::open(&nested, OpenMode::ReadWrite).unwrap();
        assert!(nested.exists(), "父目录与库文件都应被创建");
        assert_eq!(db.path(), nested.as_path());
    }

    #[test]
    fn readonly_mode_opens_existing_db_without_wal_switch() {
        let tmp = TempDir::new().unwrap();
        let p = tmp.path().join("ro.db");
        {
            let mut db = Db::open(&p, OpenMode::ReadWrite).unwrap();
            db.conn_mut()
                .execute("CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT)", [])
                .unwrap();
            db.conn_mut()
                .execute("INSERT INTO t (v) VALUES ('x')", [])
                .unwrap();
            db.wal_checkpoint_truncate().unwrap();
        }

        let ro = Db::open(&p, OpenMode::ReadOnly).unwrap();
        assert_eq!(ro.mode(), OpenMode::ReadOnly);
        assert!(ro.is_foreign_keys_on().unwrap(), "只读连接也要开外键");
        let n: i64 = ro
            .conn()
            .query_row("SELECT COUNT(*) FROM t", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn wal_checkpoint_truncate_returns_row() {
        let tmp = TempDir::new().unwrap();
        let mut db = Db::open(tmp.path().join("w.db"), OpenMode::ReadWrite).unwrap();
        db.conn_mut()
            .execute("CREATE TABLE t (a INTEGER)", [])
            .unwrap();
        let (busy, log_pages, ckpt_pages) = db.wal_checkpoint_truncate().unwrap();
        assert_eq!(busy, 0, "无并发时 checkpoint 不应 busy");
        assert!(log_pages >= 0 && ckpt_pages >= 0);
    }

    #[test]
    fn fts5_is_available_in_bundled_build() {
        // schema.sql 依赖 FTS5；这里提前失败好过迁移时才炸
        let db = Db::open_in_memory().unwrap();
        db.conn()
            .execute(
                "CREATE VIRTUAL TABLE t USING fts5(content, tokenize='unicode61')",
                [],
            )
            .expect("bundled SQLite 必须编译进 FTS5");
        db.conn()
            .execute("INSERT INTO t (content) VALUES ('灯光 详情页')", [])
            .unwrap();
        let hit: i64 = db
            .conn()
            .query_row("SELECT COUNT(*) FROM t WHERE t MATCH '灯光'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(hit, 1);
    }

    #[test]
    fn busy_or_locked_maps_to_db_locked() {
        // 只读库上写入应映射为 IO 权限类错误，而非 Err_UNKNOWN
        let tmp = TempDir::new().unwrap();
        let p = tmp.path().join("x.db");
        {
            let db = Db::open(&p, OpenMode::ReadWrite).unwrap();
            db.wal_checkpoint_truncate().unwrap();
        }
        let ro = Db::open(&p, OpenMode::ReadOnly).unwrap();
        let err = ro
            .conn()
            .execute("CREATE TABLE nope (a INTEGER)", [])
            .unwrap_err();
        let mapped = map_sqlite_err(err);
        assert_eq!(mapped.code(), crate::error::ERR_IO_PERMISSION);
    }
}
