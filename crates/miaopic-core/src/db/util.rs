//! SQLite 与文件系统通用共享原语（消除 db/search/sync/import/watcher 跨模块重复模板）。

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::Connection;

use crate::error::{MiaoError, MiaoResult};

/// SQLite `IN (?, ?, ...)` 单批安全上限（远低于默认 `SQLITE_MAX_VARIABLE_NUMBER = 999`）。
pub const SQL_IN_CHUNK: usize = 500;

/// 生成 `?,?,...` 占位符串（当 `start_idx == 0` 用 `?`，否则用 `?start,?start+1,...`）。
pub fn in_placeholders(start_idx: usize, count: usize) -> String {
    if count == 0 {
        return String::new();
    }
    if start_idx == 0 {
        let mut s = String::with_capacity(count * 2);
        for i in 0..count {
            if i > 0 {
                s.push(',');
            }
            s.push('?');
        }
        return s;
    }
    let mut s = String::with_capacity(count * 4);
    for i in 0..count {
        if i > 0 {
            s.push(',');
        }
        use std::fmt::Write as _;
        let _ = write!(s, "?{}", start_idx + i);
    }
    s
}

/// 在具名 `SAVEPOINT` 内执行写闭包；无论返回 `Err` 还是 panic 展开均自动 `ROLLBACK TO` + `RELEASE`。
pub fn with_savepoint<T>(
    conn: &Connection,
    name: &str,
    f: impl FnOnce() -> MiaoResult<T>,
) -> MiaoResult<T> {
    struct SpGuard<'a> {
        conn: &'a Connection,
        name: &'a str,
        committed: bool,
    }
    impl Drop for SpGuard<'_> {
        fn drop(&mut self) {
            if !self.committed {
                let _ = self.conn.execute_batch(&format!(
                    "ROLLBACK TO SAVEPOINT {0}; RELEASE SAVEPOINT {0};",
                    self.name
                ));
            }
        }
    }

    conn.execute_batch(&format!("SAVEPOINT {name};"))?;
    let mut guard = SpGuard { conn, name, committed: false };
    let out = f()?;
    conn.execute_batch(&format!("RELEASE SAVEPOINT {name};"))?;
    guard.committed = true;
    Ok(out)
}

/// 拼接根目录与相对路径（统一去除多余尾斜杠）。
pub fn join_root_rel(root_path: &str, rel_path: &str) -> String {
    if rel_path.is_empty() {
        root_path.to_string()
    } else {
        format!(
            "{}/{}",
            root_path.trim_end_matches(['/', '\\']),
            rel_path.trim_start_matches(['/', '\\'])
        )
    }
}

/// 计算字符串前缀范围查询的排他上界（替代 `LIKE 'prefix%'` 走索引范围扫描）。
pub fn prefix_upper_bound(prefix: &str) -> String {
    let mut bytes = prefix.as_bytes().to_vec();
    while let Some(last) = bytes.pop() {
        if last < 0xFF {
            bytes.push(last + 1);
            if let Ok(s) = String::from_utf8(bytes.clone()) {
                return s;
            }
        }
    }
    format!("{prefix}\u{10FFFF}")
}

const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// 清洗单个目录名或文件名片段，剔除 Windows 非法字符、尾点/尾空格与保留设备名。
pub fn sanitize_fs_component(raw: &str, fallback: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let invalid = matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            || ch.is_control();
        cleaned.push(if invalid { '_' } else { ch });
    }
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        return fallback.to_string();
    }
    let stem_upper = trimmed
        .split('.')
        .next()
        .unwrap_or(trimmed)
        .to_ascii_uppercase();
    if WINDOWS_RESERVED.contains(&stem_upper.as_str()) {
        format!("_{trimmed}")
    } else {
        trimmed.to_string()
    }
}

static PART_SEQ: AtomicU64 = AtomicU64::new(1);

/// 原子写盘（`.part` 写入 → `sync_data()` → 原子重命名替换，失败时自动清理 `.part`）。
pub fn write_part_atomic(dest: &Path, data: &[u8]) -> MiaoResult<()> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let seq = PART_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let tmp: PathBuf = dest.with_file_name(format!(".{file_name}.{pid}.{seq}.part"));

    let write_res = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_data()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(MiaoError::from(e));
    }

    if let Err(e) = replace_file_atomic(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(MiaoError::from(e));
    }
    Ok(())
}

#[cfg(windows)]
fn replace_file_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            use std::os::windows::ffi::OsStrExt;
            const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
            const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
            extern "system" {
                fn MoveFileExW(src: *const u16, dst: *const u16, flags: u32) -> i32;
            }
            let src_w: Vec<u16> = src.as_os_str().encode_wide().chain(Some(0)).collect();
            let dst_w: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();
            let ok = unsafe {
                MoveFileExW(
                    src_w.as_ptr(),
                    dst_w.as_ptr(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            };
            if ok != 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        }
    }
}

#[cfg(not(windows))]
fn replace_file_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::rename(src, dst)
}
