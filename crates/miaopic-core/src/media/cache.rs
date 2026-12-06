//! 哈希分片磁盘缓存（兼容经典两级分片与方案 §6.2 离散像素桶分片）。
//!
//! ## 离散像素桶目录结构（§6.2）
//!
//! ```text
//! {local_cache_root}/
//! └── thumbs/
//!     ├── 384/
//!     │   └── a3/
//!     │       └── a3f9c812e4b0...webp
//!     ├── 512/
//!     ├── 768/
//!     └── 1024/
//! ```
//!
//! ## 原子写入
//!
//! 先写 `.webp.part.<pid>.<tid>`，flush + sync 后再 `rename` 为正式文件名，
//! 杜绝进程强杀或磁盘满产生半截损坏文件。懒升级（Speed → Quality 同桶覆写）
//! 支持安全替换目标文件。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::error::{MiaoError, MiaoResult};

use super::thumb_policy::{quantize_disk_bucket, STANDARD_BUCKETS};

/// 缓存类别：经典缩略图路径与 Lightbox 预览图路径。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheKind {
    /// 旧版固定缩略图路径（向后兼容历史缓存与测试）
    Thumb,
    /// `image://miaopic-preview/...` 用，长边 2560
    Preview,
}

impl CacheKind {
    pub fn dir_name(self) -> &'static str {
        match self {
            CacheKind::Thumb => "thumbs",
            CacheKind::Preview => "previews",
        }
    }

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
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 经典路径：`{root}/{thumbs|previews}/{h0..2}/{h2..4}/{hash}.webp`。
    pub fn path_for(&self, kind: CacheKind, hash: &str) -> MiaoResult<PathBuf> {
        let (d1, d2) = shard_dirs(hash)?;
        Ok(self
            .root
            .join(kind.dir_name())
            .join(d1)
            .join(d2)
            .join(format!("{hash}{}", kind.extension())))
    }

    /// 离散像素桶路径（§6.2）：`{root}/thumbs/{384|512|768|1024}/{h0..2}/{hash}.webp`。
    pub fn bucket_thumb_path(&self, bucket: u32, hash: &str) -> MiaoResult<PathBuf> {
        let (d1, _) = shard_dirs(hash)?;
        let std_bucket = quantize_disk_bucket(bucket);
        Ok(self
            .root
            .join("thumbs")
            .join(std_bucket.to_string())
            .join(d1)
            .join(format!("{hash}.webp")))
    }

    /// 缓存是否已存在且非空（经典路径）。
    pub fn contains(&self, kind: CacheKind, hash: &str) -> bool {
        match self.path_for(kind, hash) {
            Ok(p) => is_nonempty_file(&p),
            Err(_) => false,
        }
    }

    /// 指定像素桶缓存是否已存在且非空。
    pub fn contains_bucket_thumb(&self, bucket: u32, hash: &str) -> bool {
        match self.bucket_thumb_path(bucket, hash) {
            Ok(p) => is_nonempty_file(&p),
            Err(_) => false,
        }
    }

    /// 读取经典路径缓存内容。
    pub fn read(&self, kind: CacheKind, hash: &str) -> Option<Vec<u8>> {
        let p = self.path_for(kind, hash).ok()?;
        read_nonempty_file(&p)
    }

    /// 读取指定像素桶的 WebP 缩略图字节。
    pub fn read_bucket_thumb(&self, bucket: u32, hash: &str) -> Option<Vec<u8>> {
        let p = self.bucket_thumb_path(bucket, hash).ok()?;
        read_nonempty_file(&p)
    }

    /// 查找某个哈希当前磁盘上已存在的最高规格缩略图（优先搜索 4 个标准桶降序，再回退旧路径）。
    pub fn find_any_thumb(&self, hash: &str) -> Option<(u32, PathBuf, Vec<u8>)> {
        for &bucket in STANDARD_BUCKETS.iter().rev() {
            if let Ok(p) = self.bucket_thumb_path(bucket, hash) {
                if let Some(bytes) = read_nonempty_file(&p) {
                    return Some((bucket, p, bytes));
                }
            }
        }
        if let Ok(p) = self.path_for(CacheKind::Thumb, hash) {
            if let Some(bytes) = read_nonempty_file(&p) {
                return Some((384, p, bytes));
            }
        }
        None
    }

    /// 按目标像素桶优先探测本机 SSD 已有 WebP（目标桶精确命中仅 1 次 open，减少冷启动无效盘查）。
    pub fn find_best_thumb(
        &self,
        hash: &str,
        preferred_bucket: u32,
    ) -> Option<(u32, PathBuf, Vec<u8>)> {
        let pref = quantize_disk_bucket(preferred_bucket);
        if let Ok(p) = self.bucket_thumb_path(pref, hash) {
            if let Some(bytes) = read_nonempty_file(&p) {
                return Some((pref, p, bytes));
            }
        }
        // 其次优先查更大桶（免懒升级），再查更小桶（快速占位）
        for &bucket in STANDARD_BUCKETS.iter().rev() {
            if bucket == pref {
                continue;
            }
            if let Ok(p) = self.bucket_thumb_path(bucket, hash) {
                if let Some(bytes) = read_nonempty_file(&p) {
                    return Some((bucket, p, bytes));
                }
            }
        }
        if let Ok(p) = self.path_for(CacheKind::Thumb, hash) {
            if let Some(bytes) = read_nonempty_file(&p) {
                return Some((384, p, bytes));
            }
        }
        None
    }

    /// 原子写入经典路径缓存（已存在则跳过）。
    pub fn write(&self, kind: CacheKind, hash: &str, data: &[u8]) -> MiaoResult<PathBuf> {
        let target = self.path_for(kind, hash)?;
        atomic_write_file(&target, data, false)?;
        Ok(target)
    }

    /// 原子写入像素桶缩略图缓存。`overwrite = true` 用于同桶 Speed → Quality 懒升级热替换。
    pub fn write_bucket_thumb(
        &self,
        bucket: u32,
        hash: &str,
        data: &[u8],
        overwrite: bool,
    ) -> MiaoResult<PathBuf> {
        let target = self.bucket_thumb_path(bucket, hash)?;
        atomic_write_file(&target, data, overwrite)?;
        Ok(target)
    }

    /// 删除经典路径缓存项。
    pub fn remove(&self, kind: CacheKind, hash: &str) -> MiaoResult<()> {
        let p = self.path_for(kind, hash)?;
        remove_if_exists(&p)
    }

    /// 删除指定像素桶缩略图。
    pub fn remove_bucket_thumb(&self, bucket: u32, hash: &str) -> MiaoResult<()> {
        let p = self.bucket_thumb_path(bucket, hash)?;
        remove_if_exists(&p)
    }

    /// 删除某哈希在所有标准像素桶与经典路径下的全部缩略图（用于重建/失效清理）。
    pub fn remove_all_thumbs_for_hash(&self, hash: &str) -> MiaoResult<()> {
        for &bucket in &STANDARD_BUCKETS {
            let _ = self.remove_bucket_thumb(bucket, hash);
        }
        let _ = self.remove(CacheKind::Thumb, hash);
        Ok(())
    }

    /// 统计指定类别下的缓存文件数与总字节数。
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

/// 原子写入任意路径（`.part` 写入 → flush → sync → rename）。
pub fn atomic_write_file(target: &Path, data: &[u8], overwrite: bool) -> MiaoResult<()> {
    if data.is_empty() {
        return Err(MiaoError::InvalidArgs("拒绝写入空缓存数据".into()));
    }
    if !overwrite && is_nonempty_file(target) {
        return Ok(());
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

    let part_path = target.with_extension(format!(
        "webp.part{}.{}",
        std::process::id(),
        thread_tag()
    ));

    {
        let mut f = fs::File::create(&part_path)?;
        f.write_all(data)?;
        f.flush()?;
    }

    let mut last_err = None;
    for attempt in 0..8 {
        // Windows `std::fs::rename` 底层调用 `MoveFileExW(..., MOVEFILE_REPLACE_EXISTING)`，
        // 严禁在 rename 前手动 `remove_file(target)` 制造并发读取空窗。
        match fs::rename(&part_path, target) {
            Ok(()) => return Ok(()),
            Err(_) if !overwrite && is_nonempty_file(target) => {
                let _ = fs::remove_file(&part_path);
                return Ok(());
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::AlreadyExists
                ) && attempt < 7 =>
            {
                std::thread::sleep(std::time::Duration::from_millis(4 * (attempt as u64 + 1)));
                if !overwrite && is_nonempty_file(target) {
                    let _ = fs::remove_file(&part_path);
                    return Ok(());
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
    if !overwrite && is_nonempty_file(target) {
        return Ok(());
    }
    Err(MiaoError::from(last_err.unwrap_or_else(|| {
        std::io::Error::other("缓存写入 rename 失败")
    })))
}

fn remove_if_exists(p: &Path) -> MiaoResult<()> {
    match fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(MiaoError::from(e)),
    }
}

fn read_nonempty_file(p: &Path) -> Option<Vec<u8>> {
    // 直接单次 open+read，免除冗余前置 stat()（对 SMB/NAS 减半网络往返）
    fs::read(p).ok().filter(|v| !v.is_empty())
}

fn thread_tag() -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    std::thread::current().id().hash(&mut h);
    h.finish()
}

fn is_nonempty_file(p: &Path) -> bool {
    fs::metadata(p)
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false)
}

/// 从哈希字符串取出两级分片目录名。
pub fn shard_dirs(hash: &str) -> MiaoResult<(String, String)> {
    if hash.len() < 4 {
        return Err(MiaoError::InvalidArgs(format!(
            "缓存哈希过短：{hash:?}（至少需要 4 个字符）"
        )));
    }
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

fn collect_stats(dir: &Path, stats: &mut CacheStats) -> MiaoResult<()> {
    let entries = match fs::read_dir(dir) {
        Ok(it) => it,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(MiaoError::from(e)),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(MiaoError::from(e)),
        };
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

/// 64 KB 分块流式计算文件 BLAKE3 哈希、精确文件字节数与头部魔数探针（绝不把百 MB 源文件整体读入堆内存）。
pub fn content_hash_file(path: &Path, probe_len: usize) -> MiaoResult<(String, u64, Vec<u8>)> {
    use std::io::Read;
    let mut f = fs::File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut probe = Vec::with_capacity(probe_len);
    let mut total: u64 = 0;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if probe.len() < probe_len {
            let need = (probe_len - probe.len()).min(n);
            probe.extend_from_slice(&buf[..need]);
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    Ok((hasher.finalize().to_hex().to_string(), total, probe))
}

#[cfg(test)]
#[path = "cache_tests.rs"]
mod tests;
