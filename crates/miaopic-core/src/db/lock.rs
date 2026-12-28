//! 库级互斥锁文件（`.miaopic-lock`）：原子 `create_new` 抢锁、同机死进程 TOCTOU 安全恢复、释放前回读防误删。

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{MiaoError, MiaoResult};

/// 锁文件名（放在库目录下，与 `.db` 同级）。
pub const LOCK_FILE_NAME: &str = ".miaopic-lock";

/// 写入锁文件的持有者信息。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LockOwner {
    pub pid: u32,
    pub host: String,
    pub locked_at: i64,
    pub app_version: String,
    /// 每次加锁生成的唯一随机令牌（防同进程同毫秒接管碰撞误删新锁）
    #[serde(default)]
    pub nonce: String,
}

impl LockOwner {
    pub fn current() -> Self {
        Self {
            pid: std::process::id(),
            host: hostname(),
            locked_at: super::migrate::now_ms(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            nonce: super::ids::new_id(),
        }
    }
}

#[cfg(windows)]
fn os_hostname() -> Option<String> {
    const COMPUTER_NAME_DNS_HOSTNAME: u32 = 1;
    extern "system" {
        fn GetComputerNameExW(name_type: u32, buffer: *mut u16, size: *mut u32) -> i32;
    }
    let mut len: u32 = 0;
    unsafe {
        let _ = GetComputerNameExW(COMPUTER_NAME_DNS_HOSTNAME, std::ptr::null_mut(), &mut len);
    }
    if len == 0 || len > 1024 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    let ok = unsafe { GetComputerNameExW(COMPUTER_NAME_DNS_HOSTNAME, buf.as_mut_ptr(), &mut len) };
    if ok == 0 || len == 0 {
        return None;
    }
    let s = String::from_utf16_lossy(&buf[..len as usize]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

#[cfg(unix)]
fn os_hostname() -> Option<String> {
    extern "C" {
        fn gethostname(name: *mut u8, len: usize) -> i32;
    }
    let mut buf = [0u8; 256];
    if unsafe { gethostname(buf.as_mut_ptr(), buf.len()) } != 0 {
        return None;
    }
    let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let s = String::from_utf8_lossy(&buf[..nul]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

#[cfg(not(any(windows, unix)))]
fn os_hostname() -> Option<String> {
    None
}

fn hostname() -> String {
    os_hostname()
        .or_else(|| {
            std::env::var("COMPUTERNAME")
                .or_else(|_| std::env::var("HOSTNAME"))
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "unknown".to_string())
}

/// 检测本机指定 PID 是否仍在运行（权限不足如 `ERROR_ACCESS_DENIED`/`EPERM` 保守判存活）。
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
    (unsafe { kill(pid as i32, 0) == 0 }) || std::io::Error::last_os_error().raw_os_error() == Some(1)
}

#[cfg(not(any(windows, unix)))]
fn is_local_pid_alive(_pid: u32) -> bool {
    true
}

/// 判断已有锁是否明确属于本机已退出的旧进程；绝不对 `"unknown"` 主机名触发自动清理。
fn is_stale_same_host_lock(holder: &LockOwner, current_host: &str) -> bool {
    holder.pid > 0
        && holder.pid != std::process::id()
        && !current_host.is_empty()
        && !current_host.eq_ignore_ascii_case("unknown")
        && !holder.host.eq_ignore_ascii_case("unknown")
        && holder.host.eq_ignore_ascii_case(current_host)
        && !is_local_pid_alive(holder.pid)
}

/// 判断 0 字节锁文件是否超过 5 秒未写入（`create_new` 后立即崩溃孤儿）。
fn is_orphaned_empty_lock(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    meta.len() == 0
        && meta
            .modified()
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age >= std::time::Duration::from_secs(5))
}

/// 一次成功加锁的句柄。`Drop` 时自动释放（先回读确认仍归属本句柄）。
#[derive(Debug)]
pub struct LibraryLock {
    path: PathBuf,
    owner: LockOwner,
    owned: bool,
}

impl LibraryLock {
    /// 尝试获取锁（`takeover = false` 遇活锁返回 `ERR_DB_LOCKED`；`takeover = true` 强制接管）。
    pub fn acquire(library_dir: impl AsRef<Path>, takeover: bool) -> MiaoResult<Self> {
        let dir = library_dir.as_ref();
        fs::create_dir_all(dir)?;
        let path = dir.join(LOCK_FILE_NAME);
        let owner = LockOwner::current();

        match Self::try_create_exclusive(&path, &owner) {
            Ok(()) => return Ok(Self { path, owner, owned: true }),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(MiaoError::from(e)),
        }

        if takeover {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(MiaoError::from(err)),
            }
            return match Self::try_create_exclusive(&path, &owner) {
                Ok(()) => Ok(Self { path, owner, owned: true }),
                Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                    Err(MiaoError::DbLocked(describe_holder(&Self::read_owner(&path))))
                }
                Err(err) => Err(MiaoError::from(err)),
            };
        }

        let holder = Self::read_owner(&path);
        let recovered = if let Some(stale) =
            holder.as_ref().filter(|h| is_stale_same_host_lock(h, &owner.host))
        {
            Self::try_claim_and_acquire(dir, &path, &owner, |p| Self::read_owner(p).as_ref() == Some(stale))
        } else if holder.is_none() && is_orphaned_empty_lock(&path) {
            Self::try_claim_and_acquire(dir, &path, &owner, |p| {
                fs::metadata(p).is_ok_and(|m| m.len() == 0)
            })
        } else {
            None
        };

        if let Some(lock) = recovered {
            return Ok(lock);
        }
        let current_holder = Self::read_owner(&path).or(holder);
        Err(MiaoError::DbLocked(describe_holder(&current_holder)))
    }

    /// 原子移走疑似残留锁到唯一临时路径后再二次校验内容，消除双进程并发抢锁 TOCTOU：
    /// 若移走的文件已不满足预期条件（说明竞态进程刚建了新活锁），立刻还原归位。
    fn try_claim_and_acquire(
        dir: &Path,
        path: &Path,
        owner: &LockOwner,
        verify_claimed: impl FnOnce(&Path) -> bool,
    ) -> Option<Self> {
        let claim_path = dir.join(format!("{LOCK_FILE_NAME}.stale.{}", super::ids::new_id()));
        fs::rename(path, &claim_path).ok()?;
        if verify_claimed(&claim_path) {
            let _ = fs::remove_file(&claim_path);
            Self::try_create_exclusive(path, owner)
                .ok()
                .map(|()| Self { path: path.to_path_buf(), owner: owner.clone(), owned: true })
        } else {
            // 仅当目标位尚未被新活锁占据时归位（hard_link 绝不覆写已存在文件，消除 Windows rename TOCTOU）
            if fs::hard_link(&claim_path, path).is_ok() {
                let _ = fs::remove_file(&claim_path);
            } else if !path.exists() {
                let _ = fs::rename(&claim_path, path);
            } else {
                let _ = fs::remove_file(&claim_path);
            }
            None
        }
    }

    /// 以 `create_new` 独占创建锁文件；写盘失败时回滚删文件避免残留 0 字节死锁。
    fn try_create_exclusive(path: &Path, owner: &LockOwner) -> std::io::Result<()> {
        let mut f = fs::OpenOptions::new().write(true).create_new(true).open(path)?;
        let json = serde_json::to_string_pretty(owner).unwrap_or_else(|_| "{}".into());
        if let Err(e) = f.write_all(json.as_bytes()).and_then(|()| f.sync_all()) {
            drop(f);
            let _ = fs::remove_file(path);
            return Err(e);
        }
        Ok(())
    }

    /// 读取锁文件内容；损坏或不存在返回 `None`。
    pub fn read_owner(path: &Path) -> Option<LockOwner> {
        serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
    }

    /// 检查目录是否已被占用，返回占用者信息（无锁返回 `None`）。
    pub fn inspect(library_dir: impl AsRef<Path>) -> Option<LockOwner> {
        let path = library_dir.as_ref().join(LOCK_FILE_NAME);
        path.exists().then(|| {
            Self::read_owner(&path).unwrap_or(LockOwner {
                pid: 0,
                host: "unknown".into(),
                locked_at: 0,
                app_version: "unknown".into(),
                nonce: String::new(),
            })
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn owner(&self) -> &LockOwner {
        &self.owner
    }

    /// 不持锁地借用（只读模式）：不创建也不删除文件。
    pub fn borrowed() -> Self {
        Self { path: PathBuf::new(), owner: LockOwner::current(), owned: false }
    }

    /// 仅当回读完整且严格属于本句柄写入的那一份时返回 `true`（遇 `None`/竞态写入保守跳过）。
    fn is_still_mine(&self) -> bool {
        matches!(Self::read_owner(&self.path), Some(ref cur) if cur == &self.owner)
    }

    /// 显式释放锁（被他人接管时绝不删除对方锁）。
    pub fn release(mut self) -> MiaoResult<()> {
        self.owned = false;
        if !self.is_still_mine() {
            return Ok(());
        }
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(MiaoError::from(e)),
        }
    }
}

impl Drop for LibraryLock {
    fn drop(&mut self) {
        if self.owned && self.is_still_mine() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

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
            nonce: "other-nonce".into(),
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
            app_version: "1.0.0".into(),
            nonce: "stale-nonce".into(),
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

    #[test]
    fn unknown_host_lock_is_never_auto_recovered() {
        let tmp = TempDir::new().unwrap();
        let foreign = LockOwner {
            pid: 999_991,
            host: "unknown".into(),
            locked_at: 1_700_000_000_000,
            app_version: "1.0.0".into(),
            nonce: "foreign-unknown".into(),
        };
        fs::write(
            tmp.path().join(LOCK_FILE_NAME),
            serde_json::to_string_pretty(&foreign).unwrap(),
        )
        .unwrap();

        let err = LibraryLock::acquire(tmp.path(), false).unwrap_err();
        assert_eq!(
            err.code(),
            crate::error::ERR_DB_LOCKED,
            "host='unknown' 不得视作本机死锁自动窃取"
        );
    }

    #[test]
    fn same_ms_takeover_nonce_prevents_old_drop_deleting_new_lock() {
        let tmp = TempDir::new().unwrap();
        let first = LibraryLock::acquire(tmp.path(), false).unwrap();
        let lock_path = first.path().to_path_buf();

        // 同进程同毫秒级立即强制接管：两份 LockOwner 的 ULID nonce 必然不同
        let second = LibraryLock::acquire(tmp.path(), true).unwrap();
        assert_ne!(first.owner().nonce, second.owner().nonce);

        drop(first);
        assert!(
            lock_path.exists(),
            "旧锁句柄 Drop 时因 nonce 不匹配，绝不得误删新接管者的锁文件"
        );
        let parsed = LibraryLock::read_owner(&lock_path).unwrap();
        assert_eq!(parsed.nonce, second.owner().nonce);
    }
}
