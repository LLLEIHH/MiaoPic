//! 统一远端存储传输层抽象（Phase 2.3 + Phase 5 流式大文件传输）。
//!
//! 抽象 [`SyncBackend`] 接口使 OpLog / Snapshot / CAS 与底层介质彻底解耦：
//! - [`FsSyncBackend`]：立即可用的本地目录 / SMB / NAS / 挂载网盘后端（`.part` + 原子 rename）
//! - 提供 [`SyncBackend::put_file_atomic`] 与 [`SyncBackend::get_to_writer`] 流式契约，
//!   避免上传/下载 500MB+ PSD/RAW 原图时将整文件读入内存。

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use crate::error::{MiaoError, MiaoResult};

/// 流式读写缓冲区大小（256 KB，兼顾 SMB/NAS 大块顺序吞吐与极低内存占用）。
const STREAM_BUF_SIZE: usize = 256 * 1024;

/// 远端同步存储统一读写契约（所有 `key` 均为 POSIX 相对路径，如 `blobs/a3/f9/hash.png`）。
pub trait SyncBackend: Send + Sync {
    /// 原子写入内存字节对象（适合 OpLog / 缩略图等小对象，写完前对其他设备不可见）。
    fn put_atomic(&self, key: &str, data: &[u8]) -> MiaoResult<()>;
    /// 读取完整对象至内存；不存在返回 `Ok(None)`。
    fn get(&self, key: &str) -> MiaoResult<Option<Vec<u8>>>;
    /// 判断远端对象是否已存在（CAS 去重上传前检查）。
    fn exists(&self, key: &str) -> MiaoResult<bool>;
    /// 列出指定前缀下的全部相对 key（升序排列）。
    fn list_prefix(&self, prefix: &str) -> MiaoResult<Vec<String>>;

    /// 流式原子上传本地文件（默认回退至 `put_atomic`；文件系统后端重写为零整文件内存驻留流式复制）。
    fn put_file_atomic(&self, key: &str, src_path: &Path) -> MiaoResult<()> {
        let bytes = fs::read(src_path)?;
        self.put_atomic(key, &bytes)
    }

    /// 流式读取远端对象并写入 `dst`；返回 `Ok(true)` 表示对象存在并写完，`Ok(false)` 表示不存在。
    fn get_to_writer(&self, key: &str, dst: &mut dyn Write) -> MiaoResult<bool> {
        let Some(bytes) = self.get(key)? else {
            return Ok(false);
        };
        dst.write_all(&bytes)?;
        Ok(true)
    }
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

fn temp_part_path(target: &Path) -> PathBuf {
    let tmp_name = format!(
        ".{}.{}.part",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("sync"),
        crate::db::ids::new_id()
    );
    target.with_file_name(tmp_name)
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
        let tmp_path = temp_part_path(&target);
        let write_res = (|| -> io::Result<()> {
            let mut file = File::create(&tmp_path)?;
            file.write_all(data)?;
            file.flush()?;
            Ok(())
        })();
        if let Err(e) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(MiaoError::from(e));
        }
        if let Err(e) = fs::rename(&tmp_path, &target) {
            let _ = fs::remove_file(&tmp_path);
            return Err(MiaoError::from(e));
        }
        Ok(())
    }

    fn put_file_atomic(&self, key: &str, src_path: &Path) -> MiaoResult<()> {
        let target = safe_join(&self.root, key)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp_path = temp_part_path(&target);
        let stream_res = (|| -> io::Result<()> {
            let src = File::open(src_path)?;
            let mut reader = BufReader::with_capacity(STREAM_BUF_SIZE, src);
            let dst = File::create(&tmp_path)?;
            let mut writer = BufWriter::with_capacity(STREAM_BUF_SIZE, dst);
            io::copy(&mut reader, &mut writer)?;
            writer.flush()?;
            Ok(())
        })();
        if let Err(e) = stream_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(MiaoError::from(e));
        }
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

    fn get_to_writer(&self, key: &str, dst: &mut dyn Write) -> MiaoResult<bool> {
        let target = safe_join(&self.root, key)?;
        if !target.is_file() {
            return Ok(false);
        }
        let src = File::open(&target)?;
        let mut reader = BufReader::with_capacity(STREAM_BUF_SIZE, src);
        io::copy(&mut reader, dst)?;
        Ok(true)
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
