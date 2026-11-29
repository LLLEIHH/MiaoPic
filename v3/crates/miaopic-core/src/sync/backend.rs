//! 统一远端存储传输层抽象（Phase 2.3）。
//!
//! 抽象 [`SyncBackend`] 接口使 OpLog / Snapshot / CAS 与底层介质彻底解耦：
//! - [`FsSyncBackend`]：立即可用的本地目录 / SMB / NAS / 挂载网盘后端（`.part` + 原子 rename）
//! - 后续接入 `Apache OpenDAL` 时只需为 `opendal::BlockingOperator` 实现本 trait，
//!   即可无缝扩展 WebDAV / S3 (R2 / OSS / MinIO) 而无需改动合并与 CAS 逻辑。

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{MiaoError, MiaoResult};

/// 远端同步存储统一读写契约（所有 `key` 均为 POSIX 相对路径，如 `blobs/a3/f9/hash.png`）。
pub trait SyncBackend: Send + Sync {
    /// 原子写入对象（写完前对其他设备不可见）。
    fn put_atomic(&self, key: &str, data: &[u8]) -> MiaoResult<()>;
    /// 读取完整对象；不存在返回 `Ok(None)`。
    fn get(&self, key: &str) -> MiaoResult<Option<Vec<u8>>>;
    /// 判断远端对象是否已存在（CAS 去重上传前检查）。
    fn exists(&self, key: &str) -> MiaoResult<bool>;
    /// 列出指定前缀下的全部相对 key（升序排列）。
    fn list_prefix(&self, prefix: &str) -> MiaoResult<Vec<String>>;
}

/// 校验并安全拼接相对 key，防止路径穿越逃逸出同步根目录。
fn safe_join(root: &Path, key: &str) -> MiaoResult<PathBuf> {
    let cleaned = key.trim().trim_start_matches('/');
    if cleaned.is_empty() {
        return Err(MiaoError::InvalidArgs("同步对象 key 不能为空".into()));
    }
    let mut out = root.to_path_buf();
    for seg in cleaned.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains('\\') || seg.contains(':') {
            return Err(MiaoError::InvalidArgs(format!("非法同步对象路径: {key}")));
        }
        out.push(seg);
    }
    Ok(out)
}

/// 基于本地挂载目录 / SMB / NAS 共享路径的同步后端。
#[derive(Debug, Clone)]
pub struct FsSyncBackend {
    root: PathBuf,
}

impl FsSyncBackend {
    pub fn new(root: impl Into<PathBuf>) -> MiaoResult<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl SyncBackend for FsSyncBackend {
    fn put_atomic(&self, key: &str, data: &[u8]) -> MiaoResult<()> {
        let target = safe_join(&self.root, key)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp_name = format!(
            ".{}.{}.part",
            target
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("sync"),
            crate::db::ids::new_id()
        );
        let tmp_path = target.with_file_name(tmp_name);
        fs::write(&tmp_path, data)?;
        if let Err(e) = fs::rename(&tmp_path, &target) {
            let _ = fs::remove_file(&tmp_path);
            return Err(MiaoError::from(e));
        }
        Ok(())
    }

    fn get(&self, key: &str) -> MiaoResult<Option<Vec<u8>>> {
        let target = safe_join(&self.root, key)?;
        if !target.is_file() {
            return Ok(None);
        }
        Ok(Some(fs::read(&target)?))
    }

    fn exists(&self, key: &str) -> MiaoResult<bool> {
        let target = safe_join(&self.root, key)?;
        Ok(target.is_file())
    }

    fn list_prefix(&self, prefix: &str) -> MiaoResult<Vec<String>> {
        let cleaned = prefix.trim().trim_matches('/');
        let base = if cleaned.is_empty() {
            self.root.clone()
        } else {
            safe_join(&self.root, cleaned)?
        };
        if !base.exists() {
            return Ok(Vec::new());
        }
        let mut results = Vec::new();
        walk_files(&self.root, &base, &mut results)?;
        results.sort();
        Ok(results)
    }
}

fn walk_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> MiaoResult<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            walk_files(root, &path, out)?;
        } else if path.is_file() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.ends_with(".part") {
                    continue;
                }
            }
            if let Ok(rel) = path.strip_prefix(root) {
                let key = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push(key);
            }
        }
    }
    Ok(())
}
