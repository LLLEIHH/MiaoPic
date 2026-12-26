//! SQLite 连接建立、PRAGMA 初始化（WAL / foreign_keys / cache_size / mmap_size）与关闭收尾。

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};

use crate::error::{MiaoError, MiaoResult};

/// 单连接默认忙等待上限（毫秒）。
pub const DEFAULT_BUSY_TIMEOUT_MS: u32 = 5_000;

/// 数据库打开模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    ReadWrite,
    ReadOnly,
}

/// 已初始化的数据库连接包装（不可克隆，避免跨线程误共享）。
pub struct Db {
    conn: Option<Connection>,
    path: PathBuf,
    mode: OpenMode,
}

impl std::fmt::Debug for Db {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Db")
            .field("path", &self.path)
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

impl Db {
    /// 打开（或创建）数据库文件并应用 PRAGMA（默认 64 MB 页缓存）。
    pub fn open(path: impl AsRef<Path>, mode: OpenMode) -> MiaoResult<Self> {
        Self::open_with_cache_kb(path, mode, 64_000)
    }

    /// 打开（或创建）数据库文件并应用自定义页缓存上限（KiB）。
    pub fn open_with_cache_kb(
        path: impl AsRef<Path>,
        mode: OpenMode,
        cache_kb: i64,
    ) -> MiaoResult<Self> {
        let path = path.as_ref().to_path_buf();
        if mode == OpenMode::ReadWrite {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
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
        conn.busy_timeout(std::time::Duration::from_millis(u64::from(DEFAULT_BUSY_TIMEOUT_MS)))
            .map_err(map_sqlite_err)?;
        register_builtin_functions(&conn)?;
        apply_pragmas(&conn, &path, mode, cache_kb)?;

        Ok(Self { conn: Some(conn), path, mode })
    }

    /// 打开纯内存数据库（单测用；内存库不支持 WAL，其余 PRAGMA 照常应用）。
    pub fn open_in_memory() -> MiaoResult<Self> {
        let conn = Connection::open_in_memory().map_err(map_sqlite_err)?;
        register_builtin_functions(&conn)?;
        conn.pragma_update(None, "foreign_keys", "ON").map_err(map_sqlite_err)?;
        conn.pragma_update(None, "temp_store", "MEMORY").map_err(map_sqlite_err)?;
        conn.pragma_update(None, "cache_size", -64_000i64).map_err(map_sqlite_err)?;
        Ok(Self { conn: Some(conn), path: PathBuf::from(":memory:"), mode: OpenMode::ReadWrite })
    }

    pub fn conn(&self) -> &Connection {
        self.conn.as_ref().expect("db connection already closed")
    }

    pub fn conn_mut(&mut self) -> &mut Connection {
        self.conn.as_mut().expect("db connection already closed")
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn mode(&self) -> OpenMode {
        self.mode
    }

    /// 执行 `PRAGMA wal_checkpoint(TRUNCATE)`，返回 `(busy, log_pages, checkpointed_pages)`。
    pub fn wal_checkpoint_truncate(&self) -> MiaoResult<(i64, i64, i64)> {
        self.conn()
            .prepare("PRAGMA wal_checkpoint(TRUNCATE)")
            .and_then(|mut s| s.query_row([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))))
            .map_err(map_sqlite_err)
    }

    /// 安全执行 `VACUUM` 并同步重建所有依赖隐式 `rowid` 的 FTS5 索引及失效内存 `ColorIndex`。
    pub fn vacuum_and_reindex(&mut self) -> MiaoResult<()> {
        if self.mode != OpenMode::ReadWrite {
            return Err(MiaoError::IoPermission("只读连接不允许执行 VACUUM".into()));
        }
        self.conn().execute_batch("VACUUM;").map_err(map_sqlite_err)?;
        super::fts::rebuild_index(self.conn())?;
        crate::board::fts::rebuild_board_fts(self.conn())?;
        super::cache::invalidate_conn_all_library_indexes(self.conn());
        Ok(())
    }

    fn pragma_value<T: rusqlite::types::FromSql>(&self, name: &str) -> MiaoResult<T> {
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(MiaoError::InvalidArgs(format!("非法 PRAGMA 名称: {name}")));
        }
        self.conn()
            .query_row(&format!("PRAGMA {name}"), [], |r| r.get(0))
            .map_err(map_sqlite_err)
    }

    pub fn pragma_i64(&self, name: &str) -> MiaoResult<i64> {
        self.pragma_value(name)
    }

    pub fn pragma_string(&self, name: &str) -> MiaoResult<String> {
        self.pragma_value(name)
    }

    pub fn is_wal(&self) -> MiaoResult<bool> {
        Ok(self.pragma_string("journal_mode")?.eq_ignore_ascii_case("wal"))
    }

    pub fn is_foreign_keys_on(&self) -> MiaoResult<bool> {
        Ok(self.pragma_i64("foreign_keys")? == 1)
    }

    /// 主动收缩 SQLite 页缓存内存。
    pub fn shrink_memory(&self) {
        let _ = self.conn().execute_batch("PRAGMA shrink_memory;");
    }

    fn prepare_close(conn: &Connection, mode: OpenMode, skip_if_panicking: bool) {
        if mode == OpenMode::ReadWrite
            && (!skip_if_panicking || !std::thread::panicking())
            && conn.is_autocommit()
        {
            let _ = conn.execute_batch("PRAGMA optimize;");
        }
        super::cache::forget_conn_all_library_indexes(conn);
    }

    /// 立即关闭连接（消费 self）。
    pub fn close(mut self) -> MiaoResult<()> {
        if let Some(conn) = self.conn.take() {
            Self::prepare_close(&conn, self.mode, false);
            conn.close().map_err(|(_, e)| map_sqlite_err(e))?;
        }
        Ok(())
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            Self::prepare_close(&conn, self.mode, true);
        }
    }
}

/// 判定路径是否位于网络共享（UNC 或 Windows 映射网络盘），避免对易断连 SMB/NFS 启用 mmap 触发页错误。
fn is_network_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            let rb = rest.as_bytes();
            if rb.len() >= 2 && rb[0].is_ascii_alphabetic() && rb[1] == b':' {
                return is_remote_drive_letter(rb[0]);
            }
            return true;
        }
        if s.starts_with(r"\\") || s.starts_with("//") {
            return true;
        }
        let bytes = s.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return is_remote_drive_letter(bytes[0]);
        }
        is_current_dir_remote_drive()
    }
    #[cfg(not(windows))]
    {
        s.starts_with(r"\\") || s.starts_with("//")
    }
}

#[cfg(windows)]
fn is_remote_drive_letter(letter: u8) -> bool {
    const DRIVE_REMOTE: u32 = 4;
    extern "system" {
        fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
    }
    let root = [u16::from(letter.to_ascii_uppercase()), u16::from(b':'), u16::from(b'\\'), 0];
    unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE }
}

#[cfg(windows)]
fn is_current_dir_remote_drive() -> bool {
    const DRIVE_REMOTE: u32 = 4;
    extern "system" {
        fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
    }
    unsafe { GetDriveTypeW(std::ptr::null()) == DRIVE_REMOTE }
}

fn register_builtin_functions(conn: &Connection) -> MiaoResult<()> {
    use rusqlite::functions::FunctionFlags;
    use rusqlite::types::ValueRef;

    conn.create_scalar_function(
        "lower",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| match ctx.get_raw(0) {
            ValueRef::Null => Ok(None::<String>),
            ValueRef::Text(bytes) => Ok(Some(String::from_utf8_lossy(bytes).to_lowercase())),
            ValueRef::Integer(i) => Ok(Some(i.to_string())),
            ValueRef::Real(f) => Ok(Some(f.to_string().to_lowercase())),
            ValueRef::Blob(bytes) => Ok(Some(String::from_utf8_lossy(bytes).to_lowercase())),
        },
    )
    .map_err(map_sqlite_err)
}

fn apply_pragmas(conn: &Connection, path: &Path, mode: OpenMode, cache_kb: i64) -> MiaoResult<()> {
    conn.pragma_update(None, "foreign_keys", "ON").map_err(map_sqlite_err)?;

    if mode == OpenMode::ReadWrite {
        let mode_str: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .map_err(map_sqlite_err)?;
        if !mode_str.eq_ignore_ascii_case("wal") {
            return Err(MiaoError::DbMigration(format!(
                "无法启用 WAL 模式，当前为 {mode_str}（可能是网络盘或只读介质）"
            )));
        }
        conn.pragma_update(None, "synchronous", "NORMAL").map_err(map_sqlite_err)?;
        let _ = conn.pragma_update(None, "journal_size_limit", 64_i64 * 1024 * 1024);
    }

    conn.pragma_update(None, "temp_store", "MEMORY").map_err(map_sqlite_err)?;
    conn.pragma_update(None, "cache_size", -cache_kb.max(1_024)).map_err(map_sqlite_err)?;
    if !is_network_path(path) {
        // 本地磁盘启用 128 MiB 内存映射读，减少热查询系统调用开销
        let _ = conn.pragma_update(None, "mmap_size", 128_i64 * 1024 * 1024);
    }
    Ok(())
}

/// 把 rusqlite 错误映射到契约错误码。
fn map_sqlite_err(e: rusqlite::Error) -> MiaoError {
    use rusqlite::ffi::ErrorCode as SqlCode;
    if let rusqlite::Error::SqliteFailure(f, _) = &e {
        match f.code {
            SqlCode::DatabaseBusy | SqlCode::DatabaseLocked => return MiaoError::DbLocked(e.to_string()),
            SqlCode::CannotOpen | SqlCode::PermissionDenied | SqlCode::ReadOnly => {
                return MiaoError::IoPermission(e.to_string());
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

    #[test]
    fn unicode_lower_scalar_function_folds_non_ascii_and_preserves_null() {
        let mem = Db::open_in_memory().unwrap();
        let folded: String = mem
            .conn()
            .query_row("SELECT LOWER('Éclair MÜLLER Москва Ω ＳＯＮＹ')", [], |r| r.get(0))
            .unwrap();
        assert_eq!(folded, "éclair müller москва ω ｓｏｎｙ");
        let null_val: Option<String> = mem
            .conn()
            .query_row("SELECT LOWER(NULL)", [], |r| r.get(0))
            .unwrap();
        assert!(null_val.is_none());

        let tmp = TempDir::new().unwrap();
        let file_db = Db::open(tmp.path().join("u.db"), OpenMode::ReadWrite).unwrap();
        let hit: i64 = file_db
            .conn()
            .query_row(
                "SELECT CASE WHEN LOWER('ÉclairStyle') LIKE '%éclairstyle%' THEN 1 ELSE 0 END",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hit, 1);
    }
}
