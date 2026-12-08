//! 库级互斥锁文件（`.lock`）。
//!
//! 契约（AGENTS.md 四.1）：打开库时若检测到 `.lock` 且未传 forceTakeover / readOnly，
//! 直接返回 `ERR_DB_LOCKED` 交由前端弹窗决策；关闭库时删除 `.lock`。
//!
//! 锁文件内容为 JSON，记录持锁进程信息，便于提示"另一端由谁占用"。
//! 采用"原子创建（create_new）"避免两进程同时抢锁成功。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{MiaoError, MiaoResult};

/// 锁文件名（放在库目录下，与 .db 同级）。
pub const LOCK_FILE_NAME: &str = ".miaopic-lock";

/// 写入锁文件的持有者信息。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LockOwner {
    /// 进程 ID
    pub pid: u32,
    /// 主机名（多端 NAS 共享时用于区分设备）
    pub host: String,
    /// 加锁时间（Unix 毫秒）
    pub locked_at: i64,
    /// 应用版本，便于排查版本不一致
    pub app_version: String,
}

impl LockOwner {
    pub fn current() -> Self {
        Self {
            pid: std::process::id(),
            host: hostname(),
            locked_at: super::migrate::now_ms(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

/// 取主机名；拿不到时退化为 "unknown"，绝不 panic。
fn hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "unknown".to_string())
}

/// 检测本机指定 PID 是否仍在运行（仅用于同主机残留锁识别）。
#[cfg(windows)]
fn is_local_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    const ERROR_ACCESS_DENIED: u32 = 5;

    extern "system" {
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> *mut core::ffi::c_void;
        fn GetExitCodeProcess(process: *mut core::ffi::c_void, exit_code: *mut u32) -> i32;
        fn CloseHandle(object: *mut core::ffi::c_void) -> i32;
        fn GetLastError() -> u32;
    }

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            // 若因权限不足（例如提权进程/其他会话进程）无法打开句柄，说明该 PID 仍存活，绝不可误删其锁
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut exit_code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut exit_code);
        CloseHandle(handle);
        ok != 0 && exit_code == STILL_ACTIVE
    }
}

#[cfg(unix)]
fn is_local_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    if unsafe { kill(pid as i32, 0) } == 0 {
        return true;
    }
    // EPERM (1) 表示进程存在但当前用户无信号权限
    std::io::Error::last_os_error().raw_os_error() == Some(1)
}

#[cfg(not(any(windows, unix)))]
fn is_local_pid_alive(_pid: u32) -> bool {
    true
}

/// 判断已有锁是否明确属于本机已退出的旧进程（崩溃或强杀残留）。
fn is_stale_same_host_lock(holder: &LockOwner, current_host: &str) -> bool {
    holder.pid > 0
        && holder.pid != std::process::id()
        && !current_host.is_empty()
        && holder.host.eq_ignore_ascii_case(current_host)
        && !is_local_pid_alive(holder.pid)
}

/// 一次成功加锁的句柄。Drop 时自动释放锁文件。
#[derive(Debug)]
pub struct LibraryLock {
    path: PathBuf,
    owner: LockOwner,
    /// 借来的进程是否持锁（true 时 Drop 不删文件，避免误删他人锁）
    owned: bool,
}

impl LibraryLock {
    /// 尝试获取锁。
    ///
    /// - 成功：原子创建锁文件并写入 owner
    /// - 已存在且 `takeover = false`：返回 `ERR_DB_LOCKED`，附带占用者信息
    /// - 已存在且 `takeover = true`：覆盖旧锁（强制接管）
    pub fn acquire(library_dir: impl AsRef<Path>, takeover: bool) -> MiaoResult<Self> {
        let dir = library_dir.as_ref();
        fs::create_dir_all(dir)?;
        let path = dir.join(LOCK_FILE_NAME);
        let owner = LockOwner::current();

        match Self::try_create_exclusive(&path, &owner) {
            Ok(()) => Ok(Self {
                path,
                owner,
                owned: true,
            }),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if takeover {
                    // 强制接管：移除旧锁（容忍另一进程刚好先一步释放产生的 NotFound 竞态），再独占创建
                    match fs::remove_file(&path) {
                        Ok(()) => {}
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                        Err(err) => return Err(MiaoError::from(err)),
                    }
                    match Self::try_create_exclusive(&path, &owner) {
                        Ok(()) => Ok(Self {
                            path,
                            owner,
                            owned: true,
                        }),
                        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                            let holder = Self::read_owner(&path);
                            Err(MiaoError::DbLocked(describe_holder(&holder)))
                        }
                        Err(err) => Err(MiaoError::from(err)),
                    }
                } else {
                    let holder = Self::read_owner(&path);
                    if let Some(ref existing) = holder {
                        if is_stale_same_host_lock(existing, &owner.host) {
                            // 同主机且持锁进程已退出（强杀/崩溃残留）：自动清理旧锁并重新独占创建
                            let _ = fs::remove_file(&path);
                            if Self::try_create_exclusive(&path, &owner).is_ok() {
                                return Ok(Self {
                                    path,
                                    owner,
                                    owned: true,
                                });
                            }
                        }
                    }
                    Err(MiaoError::DbLocked(describe_holder(&holder)))
                }
            }
            Err(e) => Err(MiaoError::from(e)),
        }
    }

    /// 以 create_new 方式独占创建锁文件。
    fn try_create_exclusive(path: &Path, owner: &LockOwner) -> std::io::Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        let json = serde_json::to_string_pretty(owner).unwrap_or_else(|_| "{}".into());
        f.write_all(json.as_bytes())?;
        f.sync_all()?;
        Ok(())
    }

    /// 读取锁文件内容；损坏或不存在返回 None。
    pub fn read_owner(path: &Path) -> Option<LockOwner> {
        let text = fs::read_to_string(path).ok()?;
        serde_json::from_str::<LockOwner>(&text).ok()
    }

    /// 检查目录是否已被占用，返回占用者信息（无锁返回 None）。
    pub fn inspect(library_dir: impl AsRef<Path>) -> Option<LockOwner> {
        let path = library_dir.as_ref().join(LOCK_FILE_NAME);
        if !path.exists() {
            return None;
        }
        Some(Self::read_owner(&path).unwrap_or(LockOwner {
            pid: 0,
            host: "unknown".into(),
            locked_at: 0,
            app_version: "unknown".into(),
        }))
    }

    /// 锁文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 持有者信息。
    pub fn owner(&self) -> &LockOwner {
        &self.owner
    }

    /// 不持锁地"借用"（只读模式）：不创建也不删除文件。
    pub fn borrowed() -> Self {
        Self {
            path: PathBuf::new(),
            owner: LockOwner::current(),
            owned: false,
        }
    }

    /// 显式释放锁（等价于 Drop，但可捕获错误）。
    ///
    /// 同样做"是否仍属于自己"的校验：被他人接管时不删除对方锁。
    pub fn release(mut self) -> MiaoResult<()> {
        self.owned = false;

        // 仅当能够确凿读回并核对“锁文件仍属于本句柄”时才删除；
        // 若 read_owner 返回 None（锁已不存在，或正被接管者新建尚未写完 JSON），绝不误删！
        match Self::read_owner(&self.path) {
            Some(ref current) if current == &self.owner => {}
            _ => return Ok(()),
        }

        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(MiaoError::from(e)),
        }
    }
}

impl Drop for LibraryLock {
    fn drop(&mut self) {
        if !self.owned {
            return;
        }

        // 关键安全点：只有当锁文件仍完整可读且严格属于「本句柄写入的那一份」时才删除。
        // 若 read_owner 返回 None（例如另一进程刚接管 create_new 尚未写完 JSON，或文件已消失），
        // 必须保守跳过，杜绝误删新持有者的锁文件。
        match Self::read_owner(&self.path) {
            Some(ref current) if current == &self.owner => {}
            _ => return,
        }

        let _ = fs::remove_file(&self.path);
    }
}

/// 组装给前端的可读提示。
fn describe_holder(holder: &Option<LockOwner>) -> String {
    match holder {
        Some(o) => format!(
            "素材库已被占用（主机 {}，PID {}）。可选择只读打开或强制接管。",
            o.host, o.pid
        ),
        None => "素材库已被占用（锁文件内容无法解析）。可选择只读打开或强制接管。".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn acquire_creates_lock_file() {
        let tmp = TempDir::new().unwrap();
        let lock = LibraryLock::acquire(tmp.path(), false).unwrap();

        assert!(lock.path().exists(), "锁文件应被创建");
        assert_eq!(lock.path().file_name().unwrap(), LOCK_FILE_NAME);
        assert_eq!(lock.owner().pid, std::process::id());

        let content = fs::read_to_string(lock.path()).unwrap();
        let parsed: LockOwner = serde_json::from_str(&content).unwrap();
        assert_eq!(parsed.pid, std::process::id());
        assert!(parsed.locked_at > 0);
    }

    #[test]
    fn second_acquire_without_takeover_is_rejected() {
        let tmp = TempDir::new().unwrap();
        let _first = LibraryLock::acquire(tmp.path(), false).unwrap();

        let err = LibraryLock::acquire(tmp.path(), false).unwrap_err();
        assert_eq!(err.code(), crate::error::ERR_DB_LOCKED);
        assert!(
            err.to_string().contains("已被占用"),
            "错误信息应说明占用情况: {err}"
        );
    }

    #[test]
    fn takeover_overrides_existing_lock() {
        let tmp = TempDir::new().unwrap();
        let first = LibraryLock::acquire(tmp.path(), false).unwrap();
        assert!(first.path().exists());

        // 接管：会先删除旧锁再独占创建
        let second = LibraryLock::acquire(tmp.path(), true).unwrap();
        assert!(second.path().exists(), "接管后应有新锁文件");
        assert_eq!(second.owner().pid, std::process::id());

        // 被接管的旧句柄释放时不得破坏新锁
        first.release().unwrap();
        assert!(second.path().exists(), "旧句柄释放后新锁必须仍存在");

        // 新句柄仍能正常读到自己
        let holder = LibraryLock::inspect(tmp.path()).unwrap();
        assert_eq!(holder.pid, std::process::id());
    }

    /// takeover 后旧句柄的 Drop 不能误删新锁 —— 这是数据安全要点：
    /// 否则两个进程会同时认为自己是库的唯一所有者。
    #[test]
    fn dropping_taken_over_lock_does_not_remove_new_lock() {
        let tmp = TempDir::new().unwrap();

        let stale = LibraryLock::acquire(tmp.path(), false).unwrap();
        let lock_path = stale.path().to_path_buf();

        // 模拟"另一个进程接管"：写入不同的 owner 内容
        let new_owner = LockOwner {
            pid: 999_999,
            host: "other-host".into(),
            locked_at: 1,
            app_version: "9.9.9".into(),
        };
        fs::write(
            &lock_path,
            serde_json::to_string_pretty(&new_owner).unwrap(),
        )
        .unwrap();

        // 旧句柄 Drop：必须识别出"已不是自己的锁"并保留文件
        drop(stale);

        assert!(
            lock_path.exists(),
            "被接管后旧句柄不得删除新持有者的锁文件"
        );
        let after = LibraryLock::read_owner(&lock_path).unwrap();
        assert_eq!(after.pid, 999_999, "新持有者信息应完好");
    }

    /// 反例：锁仍属于自己时必须正常清理。
    #[test]
    fn dropping_own_lock_removes_file() {
        let tmp = TempDir::new().unwrap();
        let path;
        {
            let lock = LibraryLock::acquire(tmp.path(), false).unwrap();
            path = lock.path().to_path_buf();
        }
        assert!(!path.exists(), "自己的锁在 Drop 时应被删除");
    }

    #[test]
    fn drop_releases_lock_file() {
        let tmp = TempDir::new().unwrap();
        let path;
        {
            let lock = LibraryLock::acquire(tmp.path(), false).unwrap();
            path = lock.path().to_path_buf();
            assert!(path.exists());
        }
        assert!(!path.exists(), "Drop 后锁文件必须被删除");
    }

    #[test]
    fn explicit_release_removes_file() {
        let tmp = TempDir::new().unwrap();
        let lock = LibraryLock::acquire(tmp.path(), false).unwrap();
        let path = lock.path().to_path_buf();
        lock.release().unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn release_is_idempotent_on_missing_file() {
        let tmp = TempDir::new().unwrap();
        let lock = LibraryLock::acquire(tmp.path(), false).unwrap();
        fs::remove_file(lock.path()).unwrap();
        lock.release().unwrap(); // 不应报错
    }

    #[test]
    fn inspect_reports_holder_or_none() {
        let tmp = TempDir::new().unwrap();
        assert!(LibraryLock::inspect(tmp.path()).is_none());

        let lock = LibraryLock::acquire(tmp.path(), false).unwrap();
        let holder = LibraryLock::inspect(tmp.path()).unwrap();
        assert_eq!(holder.pid, lock.owner().pid);
    }

    #[test]
    fn corrupt_lock_file_still_blocks_and_reports() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join(LOCK_FILE_NAME), b"not-json").unwrap();

        let err = LibraryLock::acquire(tmp.path(), false).unwrap_err();
        assert_eq!(err.code(), crate::error::ERR_DB_LOCKED);

        // 损坏的锁也可以用 takeover 清掉
        let lock = LibraryLock::acquire(tmp.path(), true).unwrap();
        assert!(lock.path().exists());
    }

    #[test]
    fn borrowed_lock_owns_nothing() {
        let tmp = TempDir::new().unwrap();
        {
            let _b = LibraryLock::borrowed();
        }
        assert!(
            !tmp.path().join(LOCK_FILE_NAME).exists(),
            "借用模式不应创建锁文件"
        );
    }

    #[test]
    fn acquire_creates_missing_directory() {
        let tmp = TempDir::new().unwrap();
        let nested = tmp.path().join("libs/a/b");
        let lock = LibraryLock::acquire(&nested, false).unwrap();
        assert!(lock.path().exists());
    }

    #[test]
    fn stale_same_host_dead_pid_lock_is_auto_recovered() {
        let tmp = TempDir::new().unwrap();
        let stale = LockOwner {
            pid: 999_991,
            host: hostname(),
            locked_at: 1_700_000_000_000,
            app_version: "3.0.0".into(),
        };
        fs::write(
            tmp.path().join(LOCK_FILE_NAME),
            serde_json::to_string_pretty(&stale).unwrap(),
        )
        .unwrap();

        let lock = LibraryLock::acquire(tmp.path(), false).unwrap();
        assert_eq!(lock.owner().pid, std::process::id());
    }

    #[test]
    fn drop_and_release_do_not_delete_unparseable_or_partially_written_lock() {
        let tmp = TempDir::new().unwrap();
        let stale = LibraryLock::acquire(tmp.path(), false).unwrap();
        let lock_path = stale.path().to_path_buf();

        // 模拟另一进程刚 create_new 锁文件尚未写完 JSON（空文件 / 半截 JSON）
        fs::write(&lock_path, b"{\"pid\":").unwrap();
        drop(stale);
        assert!(
            lock_path.exists(),
            "Drop 遇到 read_owner() == None 时不得误删并发新建中的锁文件"
        );

        let stale2 = LibraryLock::acquire(tmp.path(), true).unwrap();
        fs::write(&lock_path, b"").unwrap();
        stale2.release().unwrap();
        assert!(
            lock_path.exists(),
            "release() 遇到空锁文件（写入竞态窗口）时也不得误删"
        );
    }
}
