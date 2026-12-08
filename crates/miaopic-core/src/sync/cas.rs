//! 内容寻址存储（CAS）与瘦客户端流式按需加载（Phase 2.3 + Phase 5 流式传输）。
//!
//! 远端两级哈希分片路径：
//! - 原图：`blobs/<h0:2>/<h2:4>/<hash>.<ext>`（不可变、BLAKE3 天然去重）
//! - 缩略图：`thumbs/<h0:2>/<h2:4>/<hash>.webp` 或 `thumbs/{bucket}/<h0:2>/<hash>.webp`

use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::Path;

use crate::error::{MiaoError, MiaoResult};
use crate::sync::backend::SyncBackend;

/// 写入磁盘缓冲的同时单遍计算 BLAKE3，避免大原图整文件常驻内存。
struct HashingWriter<W: Write> {
    inner: W,
    hasher: blake3::Hasher,
    written: u64,
}

impl<W: Write> HashingWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: blake3::Hasher::new(),
            written: 0,
        }
    }
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// 构造原图远端 CAS 路径。
pub fn blob_key(file_hash: &str, ext: &str) -> MiaoResult<String> {
    validate_hash(file_hash)?;
    let clean_ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let suffix = if clean_ext.is_empty() {
        "bin".to_string()
    } else {
        clean_ext
    };
    Ok(format!(
        "blobs/{}/{}/{file_hash}.{suffix}",
        &file_hash[0..2],
        &file_hash[2..4]
    ))
}

/// 构造 WebP 缩略图远端路径（兼容旧版平铺路径）。
pub fn thumb_key(file_hash: &str) -> MiaoResult<String> {
    validate_hash(file_hash)?;
    Ok(format!(
        "thumbs/{}/{}/{file_hash}.webp",
        &file_hash[0..2],
        &file_hash[2..4]
    ))
}

/// 构造离散像素桶 WebP 缩略图远端路径：`thumbs/{384|512|768|1024}/{h0..2}/{hash}.webp`。
pub fn bucket_thumb_key(bucket: u32, file_hash: &str) -> MiaoResult<String> {
    validate_hash(file_hash)?;
    let std_bucket = crate::media::quantize_disk_bucket(bucket);
    Ok(format!(
        "thumbs/{std_bucket}/{}/{file_hash}.webp",
        &file_hash[0..2]
    ))
}

fn validate_hash(h: &str) -> MiaoResult<()> {
    if h.len() < 8 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(MiaoError::InvalidArgs(format!(
            "非法 BLAKE3 哈希格式: {h}"
        )));
    }
    Ok(())
}

/// 若远端尚无该原图则流式上传（天然内容去重、零整文件堆驻留）。返回 `true` 表示实际执行了上传。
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
    backend.put_file_atomic(&key, local_path)?;
    Ok(true)
}

/// 瘦客户端流式按需下载原图：流式写入 `.part` 同时单遍校验 BLAKE3 → 原子 rename 到目标路径。
/// 若本地文件已存在则直接命中返回 `false`（未触发网络/远端下载）。
pub fn download_blob_on_demand(
    backend: &dyn SyncBackend,
    file_hash: &str,
    ext: &str,
    target_path: &Path,
) -> MiaoResult<bool> {
    if target_path.is_file() {
        return Ok(false);
    }
    let key = blob_key(file_hash, ext)?;
    if let Some(parent) = target_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = target_path.with_extension(format!("{}.part", crate::db::ids::new_id()));

    let actual_hash = {
        let file = File::create(&tmp)?;
        let mut hw = HashingWriter::new(BufWriter::with_capacity(256 * 1024, file));
        let found = match backend.get_to_writer(&key, &mut hw) {
            Ok(v) => v,
            Err(e) => {
                drop(hw);
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
        };
        if !found {
            drop(hw);
            let _ = fs::remove_file(&tmp);
            return Err(MiaoError::AssetNotFound(format!(
                "远端 CAS 缺少原图对象: {key}"
            )));
        }
        if let Err(e) = hw.flush() {
            drop(hw);
            let _ = fs::remove_file(&tmp);
            return Err(MiaoError::from(e));
        }
        hw.hasher.finalize().to_hex().to_string()
    };

    // 完整校验 BLAKE3，防止传输损坏写坏本地原图
    if !actual_hash.eq_ignore_ascii_case(file_hash) {
        let _ = fs::remove_file(&tmp);
        return Err(MiaoError::IoPermission(format!(
            "远端原图校验失败 (期望 {file_hash}，实际 {actual_hash})"
        )));
    }

    if let Err(e) = fs::rename(&tmp, target_path) {
        let _ = fs::remove_file(&tmp);
        return Err(MiaoError::from(e));
    }
    Ok(true)
}

/// 流式同步本地 WebP 缩略图至远端（若远端不存在）。
pub fn upload_thumb_if_missing(
    backend: &dyn SyncBackend,
    file_hash: &str,
    local_thumb_path: &Path,
) -> MiaoResult<bool> {
    let Ok(meta) = fs::metadata(local_thumb_path) else {
        return Ok(false);
    };
    if !meta.is_file() || meta.len() == 0 {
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
    if let Some(parent) = local_thumb_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = local_thumb_path.with_extension(format!("{}.part", crate::db::ids::new_id()));
    let found = {
        let file = File::create(&tmp)?;
        let mut writer = BufWriter::with_capacity(64 * 1024, file);
        let res = backend.get_to_writer(&key, &mut writer);
        match res {
            Ok(true) => {
                if let Err(e) = writer.flush() {
                    drop(writer);
                    let _ = fs::remove_file(&tmp);
                    return Err(MiaoError::from(e));
                }
                true
            }
            Ok(false) => false,
            Err(e) => {
                drop(writer);
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
        }
    };
    if !found {
        let _ = fs::remove_file(&tmp);
        return Ok(false);
    }
    if let Err(e) = fs::rename(&tmp, local_thumb_path) {
        let _ = fs::remove_file(&tmp);
        return Err(MiaoError::from(e));
    }
    Ok(true)
}

/// 将本机像素桶 WebP 流式上传至远端分桶路径（若远端已存在 ≥ 同桶缩略图则跳过，防降质与重复写）。
pub fn upload_bucket_thumb_if_missing(
    backend: &dyn SyncBackend,
    bucket: u32,
    file_hash: &str,
    local_thumb_path: &Path,
) -> MiaoResult<bool> {
    let Ok(meta) = fs::metadata(local_thumb_path) else {
        return Ok(false);
    };
    if !meta.is_file() || meta.len() == 0 {
        return Ok(false);
    }
    let std_bucket = crate::media::quantize_disk_bucket(bucket);
    for &b in crate::media::STANDARD_BUCKETS.iter().rev() {
        if b >= std_bucket {
            let k = bucket_thumb_key(b, file_hash)?;
            if backend.exists(&k)? {
                return Ok(false);
            }
        }
    }
    let key = bucket_thumb_key(std_bucket, file_hash)?;
    backend.put_file_atomic(&key, local_thumb_path)?;
    Ok(true)
}

/// 从远端优先按高到低像素桶（1024→768→512→384，兼容历史平铺路径）拉取一份缩略图写入本地分桶缓存。
pub fn download_any_remote_thumb_to_cache(
    backend: &dyn SyncBackend,
    local_cache: &crate::media::CacheStore,
    file_hash: &str,
) -> MiaoResult<Option<(u32, std::path::PathBuf, Vec<u8>)>> {
    for &b in crate::media::STANDARD_BUCKETS.iter().rev() {
        let key = bucket_thumb_key(b, file_hash)?;
        if let Some(bytes) = backend.get(&key)? {
            if !bytes.is_empty() {
                let local_path = local_cache.write_bucket_thumb(b, file_hash, &bytes, false)?;
                return Ok(Some((b, local_path, bytes)));
            }
        }
    }
    // 向后兼容历史平铺路径 `thumbs/{h0}/{h2}/{hash}.webp`
    let legacy_key = thumb_key(file_hash)?;
    if let Some(bytes) = backend.get(&legacy_key)? {
        if !bytes.is_empty() {
            let local_path = local_cache.write_bucket_thumb(384, file_hash, &bytes, false)?;
            return Ok(Some((384, local_path, bytes)));
        }
    }
    Ok(None)
}
