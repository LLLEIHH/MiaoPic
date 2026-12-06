//! 托管模式的物理搬运：把源文件复制进库目录。
//!
//! ## 命名策略
//!
//! 目标文件名 = `<内容哈希前 16 位>.<ext>`，放在 `<root>/images/<h0:2>/` 下。
//!
//! 为什么用哈希而不是原名：
//! - 天然去重：同一张图导入两次只会占一份磁盘
//! - 无冲突：两张 `1.png` 不会互相覆盖
//! - 无非法字符：原文件名里的 `:`、`?`、`/` 在 Windows 上是雷区
//!
//! 原名仍然保留在 `assets.file_name` 里，用户界面上看到的还是原名。
//!
//! ## 为什么分两级目录
//!
//! 与媒体缓存同理（`media/cache.rs`）：单目录数十万文件会触发 NTFS
//! B-Tree 退化。这里只用一级（256 个桶），因为素材数量级（万）远小于
//! 缩略图缓存（每个素材可能有多份）。
//!
//! ## 原子性
//!
//! 先复制到 `<target>.part`，完成后 `rename`。这样数据库里登记的路径
//! 永远指向一个**完整**文件 —— 即使复制中途断电，库目录里也只有
//! 一个残留的 `.part`（下次导入会被覆盖），不会有半截图片。

use std::path::{Path, PathBuf};

use crate::error::{MiaoError, MiaoResult};

/// 库内素材子目录名（与 Eagle 的 `images/` 保持一致的直觉）。
pub const IMAGES_DIR: &str = "images";

/// 计算托管模式下某个哈希的目标路径：`<root>/images/<h0:2>/<hash>.<ext>`。
pub fn managed_path(root: &Path, hash: &str, ext: &str) -> MiaoResult<PathBuf> {
    if hash.len() < 2 {
        return Err(MiaoError::InvalidArgs(format!("哈希过短: {hash:?}")));
    }
    if !hash
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(MiaoError::InvalidArgs(format!("哈希含非法字符: {hash:?}")));
    }

    let ext = sanitize_ext(ext)?;
    // 取前 16 位就足够避免碰撞（64 位十六进制里取 16 位 ≈ 2^64 空间），
    // 同时让文件名保持在 25 字符左右，便于人眼核对。
    let stem = &hash[..hash.len().min(16)];
    Ok(root
        .join(IMAGES_DIR)
        .join(&hash[0..2])
        .join(format!("{stem}.{ext}")))
}

/// 校验并规范化扩展名。
///
/// 只允许字母数字：`ext` 最终会进文件名，若含 `..` 或分隔符
/// 就能写出库目录之外（路径穿越）。
pub fn sanitize_ext(ext: &str) -> MiaoResult<String> {
    let e = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    if e.is_empty() {
        return Err(MiaoError::InvalidArgs("扩展名不得为空".into()));
    }
    if !e.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(MiaoError::InvalidArgs(format!(
            "扩展名含非法字符: {ext:?}"
        )));
    }
    Ok(e)
}

/// 把源文件复制到托管库路径，返回目标路径。
///
/// `data` 由调用方传入（导入流程已经为算哈希读过一遍内容，
/// 这里再读一次纯属浪费 —— 3.5 GB 的库会多花几十秒）。
pub fn copy_into_library(root: &Path, hash: &str, ext: &str, data: &[u8]) -> MiaoResult<PathBuf> {
    if data.is_empty() {
        return Err(MiaoError::InvalidArgs("拒绝复制空文件".into()));
    }

    let target = managed_path(root, hash, ext)?;

    // 已存在且大小一致就跳过（重复导入同一批文件的常见路径）
    if let Ok(meta) = std::fs::metadata(&target) {
        if meta.is_file() && meta.len() == data.len() as u64 {
            return Ok(target);
        }
    }

    let dir = target
        .parent()
        .ok_or_else(|| MiaoError::Unknown("目标路径缺少父目录".into()))?;
    std::fs::create_dir_all(dir)?;

    let part = target.with_extension(format!("part{}", std::process::id()));
    std::fs::write(&part, data)?;

    match std::fs::rename(&part, &target) {
        Ok(()) => Ok(target),
        Err(_) if target.is_file() => {
            // 并发竞争：另一任务已写入。清理自己的临时文件后视为成功。
            let _ = std::fs::remove_file(&part);
            Ok(target)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(MiaoError::from(e))
        }
    }
}

#[cfg(test)]
#[path = "copy_tests.rs"]
mod tests;
