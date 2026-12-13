//! 内容寻址存储（CAS）与瘦客户端流式按需加载（单遍 BLAKE3 校验 + `.part` 原子替换）。

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;

use crate::db::util::replace_file_atomic;
use crate::error::{MiaoError, MiaoResult};
use crate::sync::backend::SyncBackend;

struct HashingWriter<W: Write> {
    inner: W,
    hasher: blake3::Hasher,
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn validate_hash(h: &str) -> MiaoResult<()> {
    if h.len() < 8 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(MiaoError::InvalidArgs(format!("非法 BLAKE3 哈希格式: {h}")));
    }
    Ok(())
}

fn is_nonempty_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

/// 构造原图远端 CAS 路径：`blobs/<h0:2>/<h2:4>/<hash>.<ext>`。
pub fn blob_key(file_hash: &str, ext: &str) -> MiaoResult<String> {
    validate_hash(file_hash)?;
    let clean = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let suffix = if clean.is_empty() { "bin" } else { clean.as_str() };
    Ok(format!("blobs/{}/{}/{file_hash}.{suffix}", &file_hash[0..2], &file_hash[2..4]))
}

/// 构造 WebP 缩略图远端路径（兼容旧版平铺路径）。
pub fn thumb_key(file_hash: &str) -> MiaoResult<String> {
    validate_hash(file_hash)?;
    Ok(format!("thumbs/{}/{}/{file_hash}.webp", &file_hash[0..2], &file_hash[2..4]))
}

/// 构造离散像素桶 WebP 缩略图远端路径：`thumbs/{384|512|768|1024}/{h0:2}/{hash}.webp`。
pub fn bucket_thumb_key(bucket: u32, file_hash: &str) -> MiaoResult<String> {
    validate_hash(file_hash)?;
    let b = crate::media::quantize_disk_bucket(bucket);
    Ok(format!("thumbs/{b}/{}/{file_hash}.webp", &file_hash[0..2]))
}

/// 流式校验本地文件的 BLAKE3 哈希是否与期望值一致（256 KB 缓冲，零整文件堆驻留）。
pub fn file_matches_hash(path: &Path, expected_hash: &str) -> MiaoResult<bool> {
    if !path.is_file() {
        return Ok(false);
    }
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 { break; }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_hex().as_str().eq_ignore_ascii_case(expected_hash))
}

/// 流式下载远端对象至 `.part`（可选单遍校验 BLAKE3）并原子替换到 `target`。
fn download_stream_atomic(
    backend: &dyn SyncBackend,
    key: &str,
    target: &Path,
    buf_cap: usize,
    expected_hash: Option<&str>,
) -> MiaoResult<bool> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = target.with_extension(format!("{}.part", crate::db::ids::new_id()));
    let run = (|| -> MiaoResult<Option<Option<String>>> {
        let mut hw = HashingWriter {
            inner: BufWriter::with_capacity(buf_cap, File::create(&tmp)?),
            hasher: blake3::Hasher::new(),
        };
        if !backend.get_to_writer(key, &mut hw)? {
            return Ok(None);
        }
        hw.flush()?;
        Ok(Some(expected_hash.map(|_| hw.hasher.finalize().to_hex().to_string())))
    })();

    let actual_hash = match run {
        Ok(Some(h)) => h,
        Ok(None) => {
            let _ = fs::remove_file(&tmp);
            return Ok(false);
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
    };

    if let (Some(exp), Some(act)) = (expected_hash, actual_hash) {
        if !act.eq_ignore_ascii_case(exp) {
            let _ = fs::remove_file(&tmp);
            return Err(MiaoError::IoPermission(format!(
                "远端原图校验失败 (期望 {exp}，实际 {act})"
            )));
        }
    }
    if let Err(e) = replace_file_atomic(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(MiaoError::from(e));
    }
    Ok(true)
}

/// 单遍原图上传/校验结果（供 `sync_managed_cas` 消除重复读盘）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlobUploadState {
    /// 本地文件在单遍流式拷贝中通过 BLAKE3 校验并原子落入远端 CAS
    Uploaded,
    /// 远端 CAS 已存在且本地文件 BLAKE3 匹配
    AlreadyRemote,
    /// 本地文件缺失或 BLAKE3 与期望值不符（需视策略从远端覆盖）
    LocalMismatch,
}

/// 单遍同步本地原图至远端 CAS：
/// - 远端不存在时：单遍流式拷贝至 `.part` 同时算 BLAKE3，匹配后原子重命名落入 CAS（1 次读盘替代 3 次）；
/// - 远端已存在时：单遍校验本地是否与期望哈希一致。
pub(crate) fn upload_blob_single_pass(
    backend: &dyn SyncBackend,
    file_hash: &str,
    ext: &str,
    local_path: &Path,
) -> MiaoResult<BlobUploadState> {
    if !local_path.is_file() {
        return Ok(BlobUploadState::LocalMismatch);
    }
    let key = blob_key(file_hash, ext)?;
    if backend.exists(&key)? {
        return if file_matches_hash(local_path, file_hash)? {
            Ok(BlobUploadState::AlreadyRemote)
        } else {
            Ok(BlobUploadState::LocalMismatch)
        };
    }
    if backend.put_file_verified_atomic(&key, local_path, file_hash)? {
        Ok(BlobUploadState::Uploaded)
    } else {
        Ok(BlobUploadState::LocalMismatch)
    }
}

/// 若远端尚无该原图则单遍流式拷贝至临时文件同时校验 BLAKE3（防 CAS 投毒）再原子落盘。
pub fn upload_blob_if_missing(
    backend: &dyn SyncBackend,
    file_hash: &str,
    ext: &str,
    local_path: &Path,
) -> MiaoResult<bool> {
    if !local_path.is_file() {
        return Ok(false);
    }
    let key = blob_key(file_hash, ext)?;
    if backend.exists(&key)? {
        return Ok(false);
    }
    backend.put_file_verified_atomic(&key, local_path, file_hash)
}

/// 瘦客户端流式按需下载原图：仅当本地文件存在且 BLAKE3 匹配时短路返回 `false`。
pub fn download_blob_on_demand(
    backend: &dyn SyncBackend,
    file_hash: &str,
    ext: &str,
    target_path: &Path,
) -> MiaoResult<bool> {
    if target_path.is_file() && file_matches_hash(target_path, file_hash)? {
        return Ok(false);
    }
    let key = blob_key(file_hash, ext)?;
    if !download_stream_atomic(backend, &key, target_path, 256 * 1024, Some(file_hash))? {
        return Err(MiaoError::AssetNotFound(format!("远端 CAS 缺少原图对象: {key}")));
    }
    Ok(true)
}

/// 流式同步本地 WebP 缩略图至远端（若远端不存在）。
pub fn upload_thumb_if_missing(
    backend: &dyn SyncBackend,
    file_hash: &str,
    local_thumb_path: &Path,
) -> MiaoResult<bool> {
    if !is_nonempty_file(local_thumb_path) {
        return Ok(false);
    }
    let key = thumb_key(file_hash)?;
    if backend.exists(&key)? {
        return Ok(false);
    }
    backend.put_file_atomic(&key, local_thumb_path)?;
    Ok(true)
}

/// 从远端流式拉取 WebP 缩略图至本地缓存（若本地不存在）。
pub fn download_thumb_if_missing(
    backend: &dyn SyncBackend,
    file_hash: &str,
    local_thumb_path: &Path,
) -> MiaoResult<bool> {
    if local_thumb_path.is_file() {
        return Ok(false);
    }
    let key = thumb_key(file_hash)?;
    if !backend.exists(&key)? {
        return Ok(false);
    }
    download_stream_atomic(backend, &key, local_thumb_path, 64 * 1024, None)
}

/// 将本机像素桶 WebP 流式上传至远端分桶路径（若远端已有 >= 同桶则跳过防降质）。
pub fn upload_bucket_thumb_if_missing(
    backend: &dyn SyncBackend,
    bucket: u32,
    file_hash: &str,
    local_thumb_path: &Path,
) -> MiaoResult<bool> {
    if !is_nonempty_file(local_thumb_path) {
        return Ok(false);
    }
    let std_bucket = crate::media::quantize_disk_bucket(bucket);
    for &b in crate::media::STANDARD_BUCKETS.iter().rev().filter(|&&b| b >= std_bucket) {
        if backend.exists(&bucket_thumb_key(b, file_hash)?)? {
            return Ok(false);
        }
    }
    backend.put_file_atomic(&bucket_thumb_key(std_bucket, file_hash)?, local_thumb_path)?;
    Ok(true)
}

/// 从远端按高到低像素桶（1024→768→512→384，兼容历史平铺路径）拉取缩略图写入本地分桶缓存。
pub fn download_any_remote_thumb_to_cache(
    backend: &dyn SyncBackend,
    local_cache: &crate::media::CacheStore,
    file_hash: &str,
) -> MiaoResult<Option<(u32, std::path::PathBuf, Vec<u8>)>> {
    for &b in crate::media::STANDARD_BUCKETS.iter().rev() {
        if let Some(bytes) = backend.get(&bucket_thumb_key(b, file_hash)?)?.filter(|v| !v.is_empty()) {
            let p = local_cache.write_bucket_thumb(b, file_hash, &bytes, false)?;
            return Ok(Some((b, p, bytes)));
        }
    }
    if let Some(bytes) = backend.get(&thumb_key(file_hash)?)?.filter(|v| !v.is_empty()) {
        let p = local_cache.write_bucket_thumb(384, file_hash, &bytes, false)?;
        return Ok(Some((384, p, bytes)));
    }
    Ok(None)
}
