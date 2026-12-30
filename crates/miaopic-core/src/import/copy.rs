//! 托管模式物理落盘：`<root>/images/<h0:2>/<hash16>[_<suffix>].<ext>`（`.part` 原子替换 + Windows 并发退避）。

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::error::{MiaoError, MiaoResult};

static PART_SEQ: AtomicU64 = AtomicU64::new(0);

/// 库内素材子目录名。
pub const IMAGES_DIR: &str = "images";

fn managed_path_inner(
    root: &Path,
    hash: &str,
    ext: &str,
    suffix: Option<&str>,
) -> MiaoResult<PathBuf> {
    if hash.len() < 2 {
        return Err(MiaoError::InvalidArgs(format!("哈希过短: {hash:?}")));
    }
    if !hash.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err(MiaoError::InvalidArgs(format!("哈希含非法字符: {hash:?}")));
    }
    let ext = sanitize_ext(ext)?;
    let stem = &hash[..hash.len().min(16)];
    let name = match suffix {
        None => format!("{stem}.{ext}"),
        Some(raw) => {
            let clean: String = raw
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .take(16)
                .collect();
            if clean.is_empty() {
                return Err(MiaoError::InvalidArgs("唯一后缀不得为空".into()));
            }
            format!("{stem}_{clean}.{ext}")
        }
    };
    Ok(root.join(IMAGES_DIR).join(&hash[0..2]).join(name))
}

/// 计算托管模式下某个哈希的目标路径：`<root>/images/<h0:2>/<hash16>.<ext>`。
pub fn managed_path(root: &Path, hash: &str, ext: &str) -> MiaoResult<PathBuf> {
    managed_path_inner(root, hash, ext, None)
}

/// 计算托管模式下带唯一后缀的目标路径（`Keep` 副本或回收站碰撞用）。
pub fn managed_path_with_suffix(
    root: &Path,
    hash: &str,
    ext: &str,
    unique_suffix: &str,
) -> MiaoResult<PathBuf> {
    managed_path_inner(root, hash, ext, Some(unique_suffix))
}

/// 校验并规范化扩展名（仅允许 ASCII 字母数字，防路径穿越）。
pub fn sanitize_ext(ext: &str) -> MiaoResult<String> {
    let e = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    if e.is_empty() {
        return Err(MiaoError::InvalidArgs("扩展名不得为空".into()));
    }
    if !e.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(MiaoError::InvalidArgs(format!("扩展名含非法字符: {ext:?}")));
    }
    Ok(e)
}

/// 将内存中的源文件字节原子写入托管库路径。
pub fn copy_into_library(root: &Path, hash: &str, ext: &str, data: &[u8]) -> MiaoResult<PathBuf> {
    copy_into_library_tracked(root, hash, ext, data).map(|(p, _)| p)
}

/// 将源文件以唯一后缀原子写入托管库路径（`Keep` 独立副本）。
pub fn copy_into_library_unique(
    root: &Path,
    hash: &str,
    ext: &str,
    unique_suffix: &str,
    data: &[u8],
) -> MiaoResult<PathBuf> {
    copy_into_library_unique_tracked(root, hash, ext, unique_suffix, data).map(|(p, _)| p)
}

/// 同 [`copy_into_library`]，额外返回本次是否新创建了磁盘文件（供失败/去重回滚清理孤儿文件）。
pub(crate) fn copy_into_library_tracked(
    root: &Path,
    hash: &str,
    ext: &str,
    data: &[u8],
) -> MiaoResult<(PathBuf, bool)> {
    if data.is_empty() {
        return Err(MiaoError::InvalidArgs("拒绝复制空文件".into()));
    }
    write_atomic_target(&managed_path(root, hash, ext)?, data)
}

/// 同 [`copy_into_library_unique`]，额外返回本次是否新创建了磁盘文件。
pub(crate) fn copy_into_library_unique_tracked(
    root: &Path,
    hash: &str,
    ext: &str,
    unique_suffix: &str,
    data: &[u8],
) -> MiaoResult<(PathBuf, bool)> {
    if data.is_empty() {
        return Err(MiaoError::InvalidArgs("拒绝复制空文件".into()));
    }
    write_atomic_target(&managed_path_with_suffix(root, hash, ext, unique_suffix)?, data)
}

/// 流式原子复制大文件到托管库路径（零整文件读入内存），返回 `(目标路径, 是否本次新建)`。
pub(crate) fn copy_file_into_library_tracked(
    root: &Path,
    hash: &str,
    ext: &str,
    src_path: &Path,
) -> MiaoResult<(PathBuf, bool)> {
    write_atomic_file_target(&managed_path(root, hash, ext)?, src_path)
}

/// 流式原子复制大文件到带唯一后缀的托管库路径（零整文件读入内存），返回 `(目标路径, 是否本次新建)`。
pub(crate) fn copy_file_into_library_unique_tracked(
    root: &Path,
    hash: &str,
    ext: &str,
    unique_suffix: &str,
    src_path: &Path,
) -> MiaoResult<(PathBuf, bool)> {
    write_atomic_file_target(&managed_path_with_suffix(root, hash, ext, unique_suffix)?, src_path)
}

fn target_ready(target: &Path, len: u64) -> bool {
    std::fs::metadata(target).is_ok_and(|m| m.is_file() && m.len() == len)
}

fn is_transient_win_race(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::PermissionDenied | ErrorKind::AlreadyExists)
}

fn make_part_path(target: &Path) -> PathBuf {
    let seq = PART_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut part_os = target.as_os_str().to_os_string();
    part_os.push(format!(".{}.{}.part", std::process::id(), seq));
    PathBuf::from(part_os)
}

fn finalize_atomic_part(part: &Path, target: &Path, expected_len: u64) -> MiaoResult<(PathBuf, bool)> {
    let mut last_err = None;
    for attempt in 0..4u64 {
        match std::fs::rename(part, target) {
            Ok(()) => return Ok((target.to_path_buf(), true)),
            Err(e) => {
                if target_ready(target, expected_len) {
                    let _ = std::fs::remove_file(part);
                    return Ok((target.to_path_buf(), false));
                }
                let retry = attempt < 3 && is_transient_win_race(&e);
                last_err = Some(e);
                if retry {
                    std::thread::sleep(Duration::from_millis(2 * (attempt + 1)));
                    continue;
                }
                break;
            }
        }
    }
    let _ = std::fs::remove_file(part);
    if target_ready(target, expected_len) {
        return Ok((target.to_path_buf(), false));
    }
    Err(MiaoError::from(last_err.unwrap_or_else(|| std::io::Error::other("rename 失败"))))
}

fn write_atomic_target(target: &Path, data: &[u8]) -> MiaoResult<(PathBuf, bool)> {
    let expected_len = data.len() as u64;
    if target_ready(target, expected_len) {
        return Ok((target.to_path_buf(), false));
    }
    let dir = target
        .parent()
        .ok_or_else(|| MiaoError::Unknown("目标路径缺少父目录".into()))?;
    ensure_dir_all_concurrent(dir)?;

    let part = make_part_path(target);
    if let Err(e) = std::fs::write(&part, data) {
        let _ = std::fs::remove_file(&part);
        return Err(MiaoError::from(e));
    }
    finalize_atomic_part(&part, target, expected_len)
}

fn write_atomic_file_target(target: &Path, src_path: &Path) -> MiaoResult<(PathBuf, bool)> {
    const STREAM_BUF: usize = 256 * 1024;
    let src_len = std::fs::metadata(src_path)
        .map_err(|e| MiaoError::IoPermission(format!("读取 {} 失败: {e}", src_path.display())))?
        .len();
    if src_len == 0 {
        return Err(MiaoError::InvalidArgs("拒绝复制空文件".into()));
    }
    if target_ready(target, src_len) {
        return Ok((target.to_path_buf(), false));
    }
    let dir = target
        .parent()
        .ok_or_else(|| MiaoError::Unknown("目标路径缺少父目录".into()))?;
    ensure_dir_all_concurrent(dir)?;

    let part = make_part_path(target);
    let copy_res = (|| -> std::io::Result<u64> {
        use std::io::{BufReader, BufWriter, Write};
        let src = std::fs::File::open(src_path)?;
        let dst = std::fs::File::create(&part)?;
        let mut reader = BufReader::with_capacity(STREAM_BUF, src);
        let mut writer = BufWriter::with_capacity(STREAM_BUF, dst);
        let n = std::io::copy(&mut reader, &mut writer)?;
        writer.flush()?;
        Ok(n)
    })();
    let copied_len = match copy_res {
        Ok(n) if n > 0 => n,
        Ok(_) => {
            let _ = std::fs::remove_file(&part);
            return Err(MiaoError::InvalidArgs("拒绝复制空文件".into()));
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            return Err(MiaoError::IoPermission(format!(
                "流式复制 {} 失败: {e}",
                src_path.display()
            )));
        }
    };
    finalize_atomic_part(&part, target, copied_len)
}

/// 单遍流式复制源字节到 `dst_part`：同时计算全文件 BLAKE3 哈希并截取前 `header_cap` 字节头部缓冲（零整文件堆占用、零二次读盘）。
pub(crate) fn stream_copy_hash_and_sniff_header(
    src_path: &Path,
    dst_part: &Path,
    header_cap: usize,
) -> MiaoResult<(u64, String, Vec<u8>)> {
    use std::io::{BufReader, BufWriter, Read, Write};
    const STREAM_BUF: usize = 256 * 1024;
    let copy_res = (|| -> std::io::Result<(u64, String, Vec<u8>)> {
        let src = std::fs::File::open(src_path)?;
        let dst = std::fs::File::create(dst_part)?;
        let mut reader = BufReader::with_capacity(STREAM_BUF, src);
        let mut writer = BufWriter::with_capacity(STREAM_BUF, dst);
        let mut hasher = blake3::Hasher::new();
        let mut header = Vec::with_capacity(header_cap.min(8192));
        let mut buf = vec![0u8; STREAM_BUF];
        let mut total = 0u64;
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            let slice = &buf[..n];
            hasher.update(slice);
            if header.len() < header_cap {
                let take = (header_cap - header.len()).min(n);
                header.extend_from_slice(&slice[..take]);
            }
            writer.write_all(slice)?;
            total += n as u64;
        }
        writer.flush()?;
        Ok((total, hasher.finalize().to_hex().to_string(), header))
    })();

    match copy_res {
        Ok((n, hash, header)) if n > 0 => Ok((n, hash, header)),
        Ok(_) => {
            let _ = std::fs::remove_file(dst_part);
            Err(MiaoError::InvalidArgs("拒绝复制空文件".into()))
        }
        Err(e) => {
            let _ = std::fs::remove_file(dst_part);
            Err(MiaoError::IoPermission(format!(
                "单遍流式复制 {} 失败: {e}",
                src_path.display()
            )))
        }
    }
}

/// 在托管库 `images/` 同卷暂存单遍流式副本，同时返回 `(暂存 .part 路径, 字节数, BLAKE3, 头部字节)`。
pub(crate) fn stage_file_in_library_single_pass(
    root: &Path,
    src_path: &Path,
    header_cap: usize,
) -> MiaoResult<(PathBuf, u64, String, Vec<u8>)> {
    let images_dir = root.join(IMAGES_DIR);
    ensure_dir_all_concurrent(&images_dir)?;
    let seq = PART_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage_part = images_dir.join(format!(".stage.{}.{}.part", std::process::id(), seq));
    let (len, hash, header) = stream_copy_hash_and_sniff_header(src_path, &stage_part, header_cap)?;
    Ok((stage_part, len, hash, header))
}

/// 将单遍暂存的 `.part` 原子重命名至托管库目标分片路径（若已存在同长目标则清理暂存并返回 `created = false`）。
pub(crate) fn finalize_staged_in_library(
    root: &Path,
    stage_part: &Path,
    hash: &str,
    ext: &str,
    unique_suffix: Option<&str>,
    expected_len: u64,
) -> MiaoResult<(PathBuf, bool)> {
    let target = match unique_suffix {
        Some(sfx) => managed_path_with_suffix(root, hash, ext, sfx)?,
        None => managed_path(root, hash, ext)?,
    };
    if target_ready(&target, expected_len) {
        let _ = std::fs::remove_file(stage_part);
        return Ok((target, false));
    }
    let dir = target
        .parent()
        .ok_or_else(|| MiaoError::Unknown("目标路径缺少父目录".into()))?;
    ensure_dir_all_concurrent(dir)?;
    finalize_atomic_part(stage_part, &target, expected_len)
}

fn ensure_dir_all_concurrent(dir: &Path) -> std::io::Result<()> {
    let mut last_err = None;
    for attempt in 0..6u64 {
        if dir.is_dir() {
            return Ok(());
        }
        match std::fs::create_dir_all(dir) {
            Ok(()) => return Ok(()),
            Err(_) if dir.is_dir() => return Ok(()),
            Err(e) if attempt < 5 && is_transient_win_race(&e) => {
                std::thread::sleep(Duration::from_millis(2 * (attempt + 1)));
                last_err = Some(e);
            }
            Err(e) => return Err(e),
        }
    }
    if dir.is_dir() {
        Ok(())
    } else {
        Err(last_err.unwrap_or_else(|| std::io::Error::other("create_dir_all 失败")))
    }
}

#[cfg(test)]
#[path = "copy_tests.rs"]
mod tests;
