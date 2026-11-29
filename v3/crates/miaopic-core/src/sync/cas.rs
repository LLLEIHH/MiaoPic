//! 内容寻址存储（CAS）与瘦客户端按需加载（Phase 2.3）。
//!
//! 远端两级哈希分片路径对齐 `miaopic_v1_3.md §八.2.1`：
//! - 原图：`blobs/<h0:2>/<h2:4>/<hash>.<ext>`（不可变、BLAKE3 天然去重）
//! - 缩略图：`thumbs/<h0:2>/<h2:4>/<hash>.webp`（供瘦客户端离线 60fps 浏览）

use std::fs;
use std::path::Path;

use crate::error::{MiaoError, MiaoResult};
use crate::sync::backend::SyncBackend;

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

/// 构造 WebP 缩略图远端路径。
pub fn thumb_key(file_hash: &str) -> MiaoResult<String> {
    validate_hash(file_hash)?;
    Ok(format!(
        "thumbs/{}/{}/{file_hash}.webp",
        &file_hash[0..2],
        &file_hash[2..4]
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

/// 若远端尚无该原图则上传（天然内容去重）。返回 `true` 表示实际执行了上传。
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
    let bytes = fs::read(local_path)?;
    backend.put_atomic(&key, &bytes)?;
    Ok(true)
}

/// 瘦客户端按需下载原图：下载到 `.part` → 校验 BLAKE3 完整性 → 原子 rename 到目标路径。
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
    let bytes = backend.get(&key)?.ok_or_else(|| {
        MiaoError::AssetNotFound(format!("远端 CAS 缺少原图对象: {key}"))
    })?;

    // 完整校验 BLAKE3，防止传输损坏写坏本地原图
    let actual_hash = blake3::hash(&bytes).to_hex().to_string();
    if !actual_hash.eq_ignore_ascii_case(file_hash) {
        return Err(MiaoError::IoPermission(format!(
            "远端原图校验失败 (期望 {file_hash}，实际 {actual_hash})"
        )));
    }

    if let Some(parent) = target_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = target_path.with_extension(format!("{}.part", crate::db::ids::new_id()));
    fs::write(&tmp, &bytes)?;
    if let Err(e) = fs::rename(&tmp, target_path) {
        let _ = fs::remove_file(&tmp);
        return Err(MiaoError::from(e));
    }
    Ok(true)
}

/// 同步本地 WebP 缩略图至远端（若远端不存在）。
pub fn upload_thumb_if_missing(
    backend: &dyn SyncBackend,
    file_hash: &str,
    local_thumb_path: &Path,
) -> MiaoResult<bool> {
    if !local_thumb_path.is_file() {
        return Ok(false);
    }
    let key = thumb_key(file_hash)?;
    if backend.exists(&key)? {
        return Ok(false);
    }
    let bytes = fs::read(local_thumb_path)?;
    backend.put_atomic(&key, &bytes)?;
    Ok(true)
}

/// 从远端拉取 WebP 缩略图至本地缓存（若本地不存在）。
pub fn download_thumb_if_missing(
    backend: &dyn SyncBackend,
    file_hash: &str,
    local_thumb_path: &Path,
) -> MiaoResult<bool> {
    if local_thumb_path.is_file() {
        return Ok(false);
    }
    let key = thumb_key(file_hash)?;
    let Some(bytes) = backend.get(&key)? else {
        return Ok(false);
    };
    if let Some(parent) = local_thumb_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = local_thumb_path.with_extension(format!("{}.part", crate::db::ids::new_id()));
    fs::write(&tmp, &bytes)?;
    if let Err(e) = fs::rename(&tmp, local_thumb_path) {
        let _ = fs::remove_file(&tmp);
        return Err(MiaoError::from(e));
    }
    Ok(true)
}
