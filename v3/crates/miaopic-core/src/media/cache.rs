//! 两级哈希分片磁盘缓存。
//!
//! ## 目录结构
//!
//! 对齐设计文档与 `docs/contracts.md`：
//!
//! ```text
//! cache/
//! ├── a3/
//! │   └── f9/
//! │       └── a3f9e2c1....webp
//! ```
//!
//! 用 BLAKE3 前 4 个十六进制字符分两级目录。原因：单目录存放数十万文件
//! 会触发 NTFS 的 B-Tree 退化，写入与查找都会显著变慢（碎文件 IO 退化）。
//! 两级分片后每级最多 256 个子目录，单目录文件数降到千级。
//!
//! ## 原子写入
//!
//! 先写 `<hash>.webp.part`，落盘后再 `rename` 为正式文件名。
//! 这样即使进程被强杀或磁盘满，缓存目录也**永远不会出现半截损坏的 webp**。
//! `rename` 在同一文件系统内是原子操作（NTFS 与 POSIX 均保证）。
//!
//! ## 并发
//!
//! 同一张图可能被多个导入任务同时请求。若两个线程同时写 `.part`，
//! 后写的会覆盖前者 —— 这没问题，因为内容来自相同的源文件。
//! 但 `rename` 时若目标已存在，Windows 上 `rename` 会失败（Unix 会覆盖）。
//! 因此这里采用"目标已存在则视为成功"的策略。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::error::{MiaoError, MiaoResult};

/// 缓存类别：缩略图与预览图分开存放，避免预览图挤占缩略图空间。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheKind {
    /// `asset-thumb://` 用，长边 400
    Thumb,
    /// `asset-preview://` 用，长边 2560
    Preview,
}

impl CacheKind {
    /// 子目录名。
    pub fn dir_name(self) -> &'static str {
        match self {
            CacheKind::Thumb => "thumbs",
            CacheKind::Preview => "previews",
        }
    }

    /// 扩展名（含点）。
    pub fn extension(self) -> &'static str {
        ".webp"
    }
}

/// 缓存根目录的手柄。
#[derive(Debug, Clone)]
pub struct CacheStore {
    root: PathBuf,
}

impl CacheStore {
    /// 在指定根目录下创建缓存存储（目录按需创建）。
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 计算某个哈希在指定类别下的完整缓存路径。
    ///
    /// 不创建目录，也不检查文件是否存在——纯路径计算，供上层做存在性判断。
    pub fn path_for(&self, kind: CacheKind, hash: &str) -> MiaoResult<PathBuf> {
        let (d1, d2) = shard_dirs(hash)?;
        Ok(self
            .root
            .join(kind.dir_name())
            .join(d1)
            .join(d2)
            .join(format!("{hash}{}", kind.extension())))
    }

    /// 缓存是否已存在且非空。
    pub fn contains(&self, kind: CacheKind, hash: &str) -> bool {
        match self.path_for(kind, hash) {
            Ok(p) => is_nonempty_file(&p),
            Err(_) => false,
        }
    }

    /// 读取缓存内容；不存在或为空返回 `None`。
    pub fn read(&self, kind: CacheKind, hash: &str) -> Option<Vec<u8>> {
        let p = self.path_for(kind, hash).ok()?;
        if !is_nonempty_file(&p) {
            return None;
        }
        fs::read(&p).ok().filter(|v| !v.is_empty())
    }

    /// 原子写入缓存。返回最终文件路径。
    ///
    /// 若目标已存在（并发竞争），视为成功并返回既有路径。
    pub fn write(&self, kind: CacheKind, hash: &str, data: &[u8]) -> MiaoResult<PathBuf> {
        if data.is_empty() {
            return Err(MiaoError::InvalidArgs(
                "拒绝写入空缓存数据".into(),
            ));
        }

        let target = self.path_for(kind, hash)?;

        // 已存在就跳过，避免不必要的 IO（同时也处理并发场景）
        if is_nonempty_file(&target) {
            return Ok(target);
        }

        let dir = target
            .parent()
            .ok_or_else(|| MiaoError::Unknown("缓存路径缺少父目录".into()))?;
        for attempt in 0..5 {
            match fs::create_dir_all(dir) {
                Ok(()) => break,
                Err(_) if dir.is_dir() => break,
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && attempt < 4 => {
                    std::thread::sleep(std::time::Duration::from_millis(2 * (attempt as u64 + 1)));
                }
                Err(e) => return Err(MiaoError::from(e)),
            }
        }

        // 临时文件名带进程 ID 与线程标识，避免多线程互相覆盖
        let part_path = target.with_extension(format!(
            "webp.part{}.{}",
            std::process::id(),
            thread_tag()
        ));

        {
            let mut f = fs::File::create(&part_path)?;
            f.write_all(data)?;
            // 显式 flush + sync，确保 rename 前数据已落盘
            f.flush()?;
            f.sync_all()?;
        }

        let mut last_err = None;
        for attempt in 0..8 {
            match fs::rename(&part_path, &target) {
                Ok(()) => return Ok(target),
                Err(_) if is_nonempty_file(&target) => {
                    // 竞态：另一线程已写入成功。清理自己的临时文件。
                    let _ = fs::remove_file(&part_path);
                    return Ok(target);
                }
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && attempt < 7 => {
                    // Windows NTFS 多线程同时 rename 到同一目标时可能短暂返回 os error 5
                    std::thread::sleep(std::time::Duration::from_millis(4 * (attempt as u64 + 1)));
                    if is_nonempty_file(&target) {
                        let _ = fs::remove_file(&part_path);
                        return Ok(target);
                    }
                    last_err = Some(e);
                }
                Err(e) => {
                    last_err = Some(e);
                    break;
                }
            }
        }
        let _ = fs::remove_file(&part_path);
        if is_nonempty_file(&target) {
            return Ok(target);
        }
        Err(MiaoError::from(last_err.unwrap_or_else(|| {
            std::io::Error::other("缓存写入 rename 失败")
        })))
    }

    /// 删除某个缓存项。不存在视为成功。
    pub fn remove(&self, kind: CacheKind, hash: &str) -> MiaoResult<()> {
        let p = self.path_for(kind, hash)?;
        match fs::remove_file(&p) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(MiaoError::from(e)),
        }
    }

    /// 统计指定类别下的缓存文件数与总字节数（用于设置页展示与 LRU 淘汰决策）。
    pub fn stats(&self, kind: CacheKind) -> MiaoResult<CacheStats> {
        let dir = self.root.join(kind.dir_name());
        let mut stats = CacheStats::default();
        if !dir.exists() {
            return Ok(stats);
        }
        collect_stats(&dir, &mut stats)?;
        Ok(stats)
    }
}

/// 派生一个本线程的唯一标识，用于临时文件名。
fn thread_tag() -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    std::thread::current().id().hash(&mut h);
    h.finish()
}

fn is_nonempty_file(p: &Path) -> bool {
    fs::metadata(p).map(|m| m.is_file() && m.len() > 0).unwrap_or(false)
}

/// 从哈希字符串取出两级分片目录名。
///
/// 要求哈希至少 4 个字符，且全为十六进制或以十六进制开头。
/// 这里只取字符，不强制校验十六进制——BLAKE3 十六进制输出天然满足。
pub fn shard_dirs(hash: &str) -> MiaoResult<(String, String)> {
    if hash.len() < 4 {
        return Err(MiaoError::InvalidArgs(format!(
            "缓存哈希过短：{hash:?}（至少需要 4 个字符）"
        )));
    }
    // 只允许 ASCII 安全字符，防止路径穿越（如 "../"）
    if !hash
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(MiaoError::InvalidArgs(format!(
            "缓存哈希含非法字符：{hash:?}"
        )));
    }
    Ok((hash[0..2].to_string(), hash[2..4].to_string()))
}

/// 递归统计目录。
fn collect_stats(dir: &Path, stats: &mut CacheStats) -> MiaoResult<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = entry.metadata()?;
        if meta.is_dir() {
            collect_stats(&path, stats)?;
        } else if meta.is_file() {
            stats.file_count += 1;
            stats.total_bytes += meta.len();
        }
    }
    Ok(())
}

/// 缓存统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub file_count: u64,
    pub total_bytes: u64,
}

impl CacheStats {
    pub fn total_mb(&self) -> f64 {
        self.total_bytes as f64 / (1024.0 * 1024.0)
    }
}

/// 由内容计算 BLAKE3 十六进制哈希（小写，64 字符）。
pub fn content_hash(data: &[u8]) -> String {
    blake3::hash(data).to_hex().to_string()
}

#[cfg(test)]
#[path = "cache_tests.rs"]
mod tests;
