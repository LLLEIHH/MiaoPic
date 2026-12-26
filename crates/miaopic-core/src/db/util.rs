//! SQLite 与文件系统通用共享原语（消除 db/search/sync/import/watcher 跨模块重复模板）。

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::Connection;

use crate::error::{MiaoError, MiaoResult};

/// SQLite `IN (?, ?, ...)` 单批安全上限（远低于默认 `SQLITE_MAX_VARIABLE_NUMBER = 999`）。
pub const SQL_IN_CHUNK: usize = 500;

/// 规范化路径用于跨斜杠与大小写（Windows）比较。
pub fn normalize_path_key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let trimmed = s.trim_end_matches('/');
    #[cfg(windows)]
    {
        trimmed.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_string()
    }
}

/// 转义 SQLite `LIKE ... ESCAPE '\'` 模式字面量中的 `%`、`_`、`\` 通配与转义字符（不附加首尾 `%`）。
pub fn escape_like(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// 生成 SQLite `LIKE ? ESCAPE '\'` 子串包含模式（`%escaped%`）。
pub fn escape_like_contains(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('%');
    for ch in raw.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('%');
    out
}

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

/// 可变连接版 `SAVEPOINT` 包装器：允许闭包内部继续调用需要 `&mut Connection` 的子方法（如 `conn.savepoint()`），
/// 出错或 panic 时在 `Drop` 中自动回滚并释放外层保存点。
pub fn with_savepoint_mut<T, F>(conn: &mut Connection, name: &str, f: F) -> MiaoResult<T>
where
    F: FnOnce(&mut Connection) -> MiaoResult<T>,
{
    struct SpMutGuard<'a> {
        conn: &'a mut Connection,
        name: &'a str,
        committed: bool,
    }
    impl Drop for SpMutGuard<'_> {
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
    let mut guard = SpMutGuard { conn, name, committed: false };
    let out = f(guard.conn)?;
    guard.conn.execute_batch(&format!("RELEASE SAVEPOINT {name};"))?;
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

/// 拼接根目录与相对路径为 `PathBuf`（安全处理 Windows 盘符根 `D:\` 与绝对路径 `rel_path`）。
pub fn join_root_rel_path(root_path: &str, rel_path: &str) -> PathBuf {
    if rel_path.is_empty() {
        PathBuf::from(root_path)
    } else if Path::new(rel_path).is_absolute() {
        PathBuf::from(rel_path)
    } else {
        Path::new(root_path).join(rel_path.trim_start_matches(['/', '\\']))
    }
}

/// 计算字符串前缀范围查询的最小严格排他上界（按 Unicode 标量递增，兼容 UTF-8 尾字节 `0xBF` 如“画板”）。
pub fn prefix_upper_bound(prefix: &str) -> String {
    let mut chars: Vec<char> = prefix.chars().collect();
    while let Some(last) = chars.pop() {
        let code = last as u32;
        if let Some(next_ch) = char::from_u32(code + 1).or_else(|| {
            // 跳过 UTF-16 代理区 U+D800..=U+DFFF
            (code == 0xD7FF).then_some('\u{E000}')
        }) {
            chars.push(next_ch);
            return chars.into_iter().collect();
        }
    }
    format!("{prefix}\u{10FFFF}")
}

const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// 判断文件名或目录名片段是否命中 Windows 保留设备名（如 `CON`、`NUL`、`COM1.png`）。
pub fn is_windows_reserved_name(name: &str) -> bool {
    let stem_upper = name
        .trim()
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    WINDOWS_RESERVED.contains(&stem_upper.as_str())
}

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
    if is_windows_reserved_name(trimmed) {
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

/// 跨平台原子替换目标文件（Windows 在普通 `fs::rename` 失败时回退 `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`）。
#[cfg(windows)]
pub fn replace_file_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::Storage::FileSystem::{
                MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
            };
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

/// 跨平台原子替换目标文件。
#[cfg(not(windows))]
pub fn replace_file_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::rename(src, dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_upper_bound_handles_utf8_0xbf_tail_cjk_prefixes() {
        // '板' = U+677F -> UTF-8 [0xE6, 0x9D, 0xBF]（末字节 0xBF）
        for prefix in ["画板", "画板/", "/画板/子目录", "a", "abc\u{10FFFF}"] {
            let bound = prefix_upper_bound(prefix);
            assert!(
                bound.as_str() > prefix,
                "bound {bound:?} must be strictly greater than {prefix:?}"
            );
            let child = format!("{prefix}任意后缀");
            assert!(
                child.as_str() >= prefix && child.as_str() < bound.as_str(),
                "child {child:?} must fall within [{prefix:?}, {bound:?})"
            );
        }
        // 非匹配前缀（如 '松' = U+677E < '板'，'极' = U+6781 > '板'）不得落入 "画板" 区间
        let bound = prefix_upper_bound("画板");
        assert!("画松" < "画板");
        assert!("画极" >= bound.as_str());
    }
}
