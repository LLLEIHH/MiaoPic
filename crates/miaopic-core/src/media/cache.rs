//! 哈希分片磁盘缓存（兼容两级分片与离散像素桶分片 + 原子写入 + 64KB 流式 BLAKE3 哈希）。

use std::collections::VecDeque;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

use parking_lot::{Condvar, Mutex};

use crate::error::{MiaoError, MiaoResult};

use super::thumb_policy::{
    normalize_storage_bucket, quantize_disk_bucket, LEGACY_DISK_BUCKET_1024, STANDARD_BUCKETS,
};

/// `previews/` 磁盘缓存独立配额（512 MiB）与淘汰低水位（~410 MiB）。
pub const DEFAULT_PREVIEW_QUOTA_BYTES: u64 = 512 * 1024 * 1024;
pub const DEFAULT_PREVIEW_WATERMARK_BYTES: u64 = 410 * 1024 * 1024;
const PREVIEW_EVICT_CHECK_INTERVAL_WRITES: u64 = 16;
const PREVIEW_EVICT_CHECK_INTERVAL_BYTES: u64 = 16 * 1024 * 1024;
const PREVIEW_EVICT_QUEUE_CAP: usize = 8;

#[derive(Debug, Default)]
struct PreviewEvictState {
    writes_since_check: AtomicU64,
    bytes_since_check: AtomicU64,
    evict_running: AtomicBool,
}

struct PreviewEvictGuard(Arc<PreviewEvictState>);
impl Drop for PreviewEvictGuard {
    fn drop(&mut self) {
        self.0.evict_running.store(false, Ordering::Release);
    }
}

struct PreviewEvictWorker {
    queue: Mutex<VecDeque<CacheStore>>,
    cv: Condvar,
}

fn preview_evict_worker() -> &'static Arc<PreviewEvictWorker> {
    static WORKER: OnceLock<Arc<PreviewEvictWorker>> = OnceLock::new();
    WORKER.get_or_init(|| {
        let w = Arc::new(PreviewEvictWorker {
            queue: Mutex::new(VecDeque::with_capacity(PREVIEW_EVICT_QUEUE_CAP)),
            cv: Condvar::new(),
        });
        let bg = Arc::clone(&w);
        let _ = std::thread::Builder::new()
            .name("miaopic-preview-evict".into())
            .spawn(move || loop {
                let store = {
                    let mut q = bg.queue.lock();
                    while q.is_empty() {
                        bg.cv.wait(&mut q);
                    }
                    q.pop_front()
                };
                let Some(store) = store else { continue };
                let _guard = PreviewEvictGuard(Arc::clone(&store.evict_state));
                let _ = store.evict_previews_to_quota(
                    DEFAULT_PREVIEW_QUOTA_BYTES,
                    DEFAULT_PREVIEW_WATERMARK_BYTES,
                );
            });
        w
    })
}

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
    evict_state: Arc<PreviewEvictState>,
}

fn shared_preview_evict_state(root: &Path) -> Arc<PreviewEvictState> {
    static STATES: OnceLock<Mutex<std::collections::HashMap<String, Arc<PreviewEvictState>>>> =
        OnceLock::new();
    let key = crate::db::util::normalize_path_key(root);
    let map = STATES.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    Arc::clone(map.lock().entry(key).or_default())
}

impl CacheStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let evict_state = shared_preview_evict_state(&root);
        Self { root, evict_state }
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
            .join(normalize_storage_bucket(bucket).to_string())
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
        let mut out = Vec::with_capacity(STANDARD_BUCKETS.len() + 2);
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
        if let Ok(p) = self.bucket_thumb_path(LEGACY_DISK_BUCKET_1024, hash) {
            out.push((LEGACY_DISK_BUCKET_1024, p));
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
        if kind == CacheKind::Preview {
            self.maybe_evict_previews(data.len() as u64);
        }
        Ok(target)
    }

    /// 节流巡检 `previews/` 磁盘缓存：累计写入达到周期阈值时异步投递至后台线程按最旧 mtime 淘汰至 ~410 MiB 水位（绝不阻塞写盘热路径）。
    pub fn maybe_evict_previews(&self, written_bytes: u64) {
        let writes = self.evict_state.writes_since_check.fetch_add(1, Ordering::Relaxed) + 1;
        let bytes = self.evict_state.bytes_since_check.fetch_add(written_bytes, Ordering::Relaxed)
            + written_bytes;
        if writes < PREVIEW_EVICT_CHECK_INTERVAL_WRITES && bytes < PREVIEW_EVICT_CHECK_INTERVAL_BYTES {
            return;
        }
        if self
            .evict_state
            .evict_running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        self.evict_state.writes_since_check.store(0, Ordering::Relaxed);
        self.evict_state.bytes_since_check.store(0, Ordering::Relaxed);

        let worker = preview_evict_worker();
        let mut q = worker.queue.lock();
        if q.len() >= PREVIEW_EVICT_QUEUE_CAP {
            self.evict_state.evict_running.store(false, Ordering::Release);
            return;
        }
        q.push_back(self.clone());
        worker.cv.notify_one();
    }

    /// 对 `previews/` 目录执行独立 LRU（最旧 mtime 优先）配额淘汰：
    /// 超过 `quota_bytes` 时依次删除最旧文件直至总字节降至 `watermark_bytes` 以下，返回 `(evicted_files, freed_bytes)`。
    pub fn evict_previews_to_quota(&self, quota_bytes: u64, watermark_bytes: u64) -> MiaoResult<(u64, u64)> {
        if quota_bytes == 0 {
            return Ok((0, 0));
        }
        let dir = self.root.join(CacheKind::Preview.dir_name());
        if !dir.is_dir() {
            return Ok((0, 0));
        }
        let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
        let mut total_bytes: u64 = 0;
        collect_evictable_files(&dir, &mut files, &mut total_bytes)?;
        if total_bytes <= quota_bytes {
            return Ok((0, 0));
        }

        let target = watermark_bytes.min(quota_bytes);
        files.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));

        let mut evicted_files: u64 = 0;
        let mut freed_bytes: u64 = 0;
        for (path, len, _) in files {
            if total_bytes <= target {
                break;
            }
            if remove_if_exists(&path).is_ok() {
                total_bytes = total_bytes.saturating_sub(len);
                evicted_files += 1;
                freed_bytes = freed_bytes.saturating_add(len);
            }
        }
        Ok((evicted_files, freed_bytes))
    }

    pub fn write_bucket_thumb(&self, bucket: u32, hash: &str, data: &[u8], overwrite: bool) -> MiaoResult<PathBuf> {
        let target = self.bucket_thumb_path(quantize_disk_bucket(bucket), hash)?;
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
        let _ = self.remove_bucket_thumb(LEGACY_DISK_BUCKET_1024, hash);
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

/// 并发安全的原子写盘（`.part` → `rename`，可再生缓存跳过 `sync_data`/`FlushFileBuffers` 以免写放大，支持 Windows 并发写竞态短重试）。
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
        f.write_all(data)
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

fn collect_evictable_files(
    dir: &Path,
    out: &mut Vec<(PathBuf, u64, SystemTime)>,
    total_bytes: &mut u64,
) -> MiaoResult<()> {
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
            collect_evictable_files(&path, out, total_bytes)?;
        } else if meta.is_file() {
            if entry.file_name().to_string_lossy().contains(".part") {
                continue;
            }
            let len = meta.len();
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            *total_bytes = total_bytes.saturating_add(len);
            out.push((path, len, mtime));
        }
    }
    Ok(())
}

/// 仅读取 WebP 文件前 32 字节解析尺寸头与文件长度（零全量读盘，供后台预生成校验复用）。
pub fn read_webp_header_dims_and_len(path: &Path) -> Option<(u32, u32, u64)> {
    let mut f = fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len < 25 {
        return None;
    }
    let mut head = [0u8; 32];
    let n = f.read(&mut head).ok()?;
    let (w, h) = super::router::webp_dimensions(&head[..n])?;
    Some((w, h, len))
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
