//! 哈希分片磁盘缓存（兼容两级分片与离散像素桶分片 + 原子写入 + 64KB 流式 BLAKE3 哈希）。

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::error::{MiaoError, MiaoResult};

use super::thumb_policy::{quantize_disk_bucket, STANDARD_BUCKETS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheKind {
    Thumb,
    Preview,
}

impl CacheKind {
    pub fn dir_name(self) -> &'static str {
        match self {
            Self::Thumb => "thumbs",
            Self::Preview => "previews",
        }
    }

    pub fn extension(self) -> &'static str {
        ".webp"
    }
}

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

    pub fn path_for(&self, kind: CacheKind, hash: &str) -> MiaoResult<PathBuf> {
        let (d1, d2) = shard_dirs(hash)?;
        Ok(self.root.join(kind.dir_name()).join(d1).join(d2).join(format!("{hash}{}", kind.extension())))
    }

    pub fn bucket_thumb_path(&self, bucket: u32, hash: &str) -> MiaoResult<PathBuf> {
        let (d1, _) = shard_dirs(hash)?;
        Ok(self
            .root
            .join("thumbs")
            .join(quantize_disk_bucket(bucket).to_string())
            .join(d1)
            .join(format!("{hash}.webp")))
    }

    pub fn contains(&self, kind: CacheKind, hash: &str) -> bool {
        self.path_for(kind, hash).is_ok_and(|p| is_nonempty_file(&p))
    }

    pub fn contains_bucket_thumb(&self, bucket: u32, hash: &str) -> bool {
        self.bucket_thumb_path(bucket, hash).is_ok_and(|p| is_nonempty_file(&p))
    }

    pub fn read(&self, kind: CacheKind, hash: &str) -> Option<Vec<u8>> {
        read_nonempty_file(&self.path_for(kind, hash).ok()?)
    }

    pub fn read_bucket_thumb(&self, bucket: u32, hash: &str) -> Option<Vec<u8>> {
        read_nonempty_file(&self.bucket_thumb_path(bucket, hash).ok()?)
    }

    fn iter_thumb_candidates(&self, hash: &str, preferred: Option<u32>) -> Vec<(u32, PathBuf)> {
        let mut out = Vec::with_capacity(STANDARD_BUCKETS.len() + 1);
        let pref = preferred.map(quantize_disk_bucket);
        if let Some(pb) = pref {
            if let Ok(p) = self.bucket_thumb_path(pb, hash) {
                out.push((pb, p));
            }
        }
        for &b in STANDARD_BUCKETS.iter().rev() {
            if Some(b) != pref {
                if let Ok(p) = self.bucket_thumb_path(b, hash) {
                    out.push((b, p));
                }
            }
        }
        if let Ok(p) = self.path_for(CacheKind::Thumb, hash) {
            out.push((384, p));
        }
        out
    }

    /// 仅通过元数据 `stat` 查找磁盘上已存在的最高规格缩略图路径（零文件字节读取）。
    pub fn find_any_thumb_path(&self, hash: &str) -> Option<(u32, PathBuf)> {
        self.iter_thumb_candidates(hash, None)
            .into_iter()
            .find(|(_, p)| is_nonempty_file(p))
    }

    /// 查找磁盘上已存在的最高规格缩略图（标准桶降序，再回退旧路径）。
    pub fn find_any_thumb(&self, hash: &str) -> Option<(u32, PathBuf, Vec<u8>)> {
        self.find_thumb_ordered(hash, None)
    }

    /// 按目标像素桶优先探测本机 SSD 已有 WebP（目标桶精确命中仅 1 次 open）。
    pub fn find_best_thumb(&self, hash: &str, preferred_bucket: u32) -> Option<(u32, PathBuf, Vec<u8>)> {
        self.find_thumb_ordered(hash, Some(preferred_bucket))
    }

    fn find_thumb_ordered(&self, hash: &str, preferred: Option<u32>) -> Option<(u32, PathBuf, Vec<u8>)> {
        for (bucket, p) in self.iter_thumb_candidates(hash, preferred) {
            if let Some(bytes) = read_nonempty_file(&p) {
                return Some((bucket, p, bytes));
            }
        }
        None
    }

    pub fn write(&self, kind: CacheKind, hash: &str, data: &[u8]) -> MiaoResult<PathBuf> {
        let target = self.path_for(kind, hash)?;
        atomic_write_file(&target, data, false)?;
        Ok(target)
    }

    pub fn write_bucket_thumb(&self, bucket: u32, hash: &str, data: &[u8], overwrite: bool) -> MiaoResult<PathBuf> {
        let target = self.bucket_thumb_path(bucket, hash)?;
        atomic_write_file(&target, data, overwrite)?;
        Ok(target)
    }

    pub fn remove(&self, kind: CacheKind, hash: &str) -> MiaoResult<()> {
        remove_if_exists(&self.path_for(kind, hash)?)
    }

    pub fn remove_bucket_thumb(&self, bucket: u32, hash: &str) -> MiaoResult<()> {
        remove_if_exists(&self.bucket_thumb_path(bucket, hash)?)
    }

    pub fn remove_all_thumbs_for_hash(&self, hash: &str) -> MiaoResult<()> {
        for &bucket in &STANDARD_BUCKETS {
            let _ = self.remove_bucket_thumb(bucket, hash);
        }
        let _ = self.remove(CacheKind::Thumb, hash);
        Ok(())
    }

    pub fn stats(&self, kind: CacheKind) -> MiaoResult<CacheStats> {
        let dir = self.root.join(kind.dir_name());
        let mut stats = CacheStats::default();
        if dir.exists() {
            collect_stats(&dir, &mut stats)?;
        }
        Ok(stats)
    }
}

static PART_SEQ: AtomicU64 = AtomicU64::new(1);

/// 并发安全的原子写盘（`.part` → `sync_data` → `rename`，支持 Windows 并发写竞态短重试）。
pub fn atomic_write_file(target: &Path, data: &[u8], overwrite: bool) -> MiaoResult<()> {
    if data.is_empty() {
        return Err(MiaoError::InvalidArgs("拒绝写入空缓存数据".into()));
    }
    if !overwrite && is_nonempty_file(target) {
        return Ok(());
    }
    let dir = target.parent().ok_or_else(|| MiaoError::Unknown("缓存路径缺少父目录".into()))?;
    for attempt in 0..5 {
        match fs::create_dir_all(dir) {
            Ok(()) => break,
            Err(_) if dir.is_dir() => break,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && attempt < 4 => {
                std::thread::sleep(Duration::from_millis(2 * (attempt as u64 + 1)));
            }
            Err(e) => return Err(MiaoError::from(e)),
        }
    }

    let part_path = target.with_extension(format!(
        "webp.part{}.{}",
        std::process::id(),
        PART_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&part_path)?;
        f.write_all(data)?;
        f.sync_data()
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&part_path);
        return Err(MiaoError::from(e));
    }

    let mut last_err = None;
    for attempt in 0..8 {
        match fs::rename(&part_path, target) {
            Ok(()) => return Ok(()),
            Err(_) if !overwrite && is_nonempty_file(target) => {
                let _ = fs::remove_file(&part_path);
                return Ok(());
            }
            Err(e)
                if matches!(e.kind(), std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::AlreadyExists)
                    && attempt < 7 =>
            {
                std::thread::sleep(Duration::from_millis(4 * (attempt as u64 + 1)));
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
    Err(MiaoError::from(last_err.unwrap_or_else(|| std::io::Error::other("缓存写入 rename 失败"))))
}

fn remove_if_exists(p: &Path) -> MiaoResult<()> {
    match fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(MiaoError::from(e)),
    }
}

fn read_nonempty_file(p: &Path) -> Option<Vec<u8>> {
    fs::read(p).ok().filter(|v| !v.is_empty())
}

fn is_nonempty_file(p: &Path) -> bool {
    fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0)
}

pub fn shard_dirs(hash: &str) -> MiaoResult<(String, String)> {
    if hash.len() < 4 {
        return Err(MiaoError::InvalidArgs(format!("缓存哈希过短：{hash:?}（至少需要 4 个字符）")));
    }
    if !hash.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err(MiaoError::InvalidArgs(format!("缓存哈希含非法字符：{hash:?}")));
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
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(MiaoError::from(e)),
        };
        if meta.is_dir() {
            collect_stats(&entry.path(), stats)?;
        } else if meta.is_file() {
            stats.file_count += 1;
            stats.total_bytes += meta.len();
        }
    }
    Ok(())
}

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

pub fn content_hash(data: &[u8]) -> String {
    blake3::hash(data).to_hex().to_string()
}

/// 64 KB 分块流式计算文件 BLAKE3 哈希、精确文件字节数与头部魔数探针。
pub fn content_hash_file(path: &Path, probe_len: usize) -> MiaoResult<(String, u64, Vec<u8>)> {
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
