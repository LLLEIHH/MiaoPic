//! 统一远端存储传输层抽象（本地/SMB/NAS 原子 `.part` + 256 KB 流式大文件读写）。

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use crate::db::util::{replace_file_atomic, write_part_atomic};
use crate::error::{MiaoError, MiaoResult};

const STREAM_BUF_SIZE: usize = 256 * 1024;

/// 远端同步存储统一读写契约（所有 `key` 均为 POSIX 相对路径）。
pub trait SyncBackend: Send + Sync {
    fn put_atomic(&self, key: &str, data: &[u8]) -> MiaoResult<()>;
    fn get(&self, key: &str) -> MiaoResult<Option<Vec<u8>>>;
    fn exists(&self, key: &str) -> MiaoResult<bool>;
    fn list_prefix(&self, prefix: &str) -> MiaoResult<Vec<String>>;

    fn put_file_atomic(&self, key: &str, src_path: &Path) -> MiaoResult<()> {
        self.put_atomic(key, &fs::read(src_path)?)
    }

    /// 单遍流式读取 `src_path` 并校验 BLAKE3 是否等于 `expected_hash`；
    /// 仅哈希匹配时原子落入远端 `key` 并返回 `Ok(true)`，失配时清理临时文件并返回 `Ok(false)`。
    fn put_file_verified_atomic(
        &self,
        key: &str,
        src_path: &Path,
        expected_hash: &str,
    ) -> MiaoResult<bool> {
        let data = fs::read(src_path)?;
        if !blake3::hash(&data)
            .to_hex()
            .as_str()
            .eq_ignore_ascii_case(expected_hash)
        {
            return Ok(false);
        }
        self.put_atomic(key, &data)?;
        Ok(true)
    }

    fn get_to_writer(&self, key: &str, dst: &mut dyn Write) -> MiaoResult<bool> {
        let Some(bytes) = self.get(key)? else {
            return Ok(false);
        };
        dst.write_all(&bytes)?;
        Ok(true)
    }
}

fn safe_join(root: &Path, key: &str) -> MiaoResult<PathBuf> {
    let cleaned = key.trim().trim_start_matches('/');
    if cleaned.is_empty() {
        return Err(MiaoError::InvalidArgs("同步对象 key 不能为空".into()));
    }
    let mut out = root.to_path_buf();
    for seg in cleaned.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains(['\\', ':']) {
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
        write_part_atomic(&safe_join(&self.root, key)?, data)
    }

    fn put_file_atomic(&self, key: &str, src_path: &Path) -> MiaoResult<()> {
        let target = safe_join(&self.root, key)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let name = target.file_name().and_then(|n| n.to_str()).unwrap_or("sync");
        let tmp = target.with_file_name(format!(".{name}.{}.part", crate::db::ids::new_id()));
        let res = (|| -> io::Result<()> {
            let mut reader = BufReader::with_capacity(STREAM_BUF_SIZE, File::open(src_path)?);
            let mut writer = BufWriter::with_capacity(STREAM_BUF_SIZE, File::create(&tmp)?);
            io::copy(&mut reader, &mut writer)?;
            writer.flush()?;
            writer.get_ref().sync_data()
        })();
        if let Err(e) = res.and_then(|()| replace_file_atomic(&tmp, &target)) {
            let _ = fs::remove_file(&tmp);
            return Err(MiaoError::from(e));
        }
        Ok(())
    }

    fn put_file_verified_atomic(
        &self,
        key: &str,
        src_path: &Path,
        expected_hash: &str,
    ) -> MiaoResult<bool> {
        let target = safe_join(&self.root, key)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let name = target.file_name().and_then(|n| n.to_str()).unwrap_or("sync");
        let tmp = target.with_file_name(format!(".{name}.{}.part", crate::db::ids::new_id()));
        let hash_res = (|| -> io::Result<String> {
            let mut reader = File::open(src_path)?;
            let mut writer = BufWriter::with_capacity(STREAM_BUF_SIZE, File::create(&tmp)?);
            let mut hasher = blake3::Hasher::new();
            let mut buf = vec![0u8; STREAM_BUF_SIZE];
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                writer.write_all(&buf[..n])?;
            }
            writer.flush()?;
            writer.get_ref().sync_data()?;
            Ok(hasher.finalize().to_hex().to_string())
        })();
        let actual_hash = match hash_res {
            Ok(h) => h,
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(MiaoError::from(e));
            }
        };
        if !actual_hash.eq_ignore_ascii_case(expected_hash) {
            let _ = fs::remove_file(&tmp);
            return Ok(false);
        }
        if let Err(e) = replace_file_atomic(&tmp, &target) {
            let _ = fs::remove_file(&tmp);
            return Err(MiaoError::from(e));
        }
        Ok(true)
    }

    fn get(&self, key: &str) -> MiaoResult<Option<Vec<u8>>> {
        let target = safe_join(&self.root, key)?;
        Ok(target.is_file().then(|| fs::read(&target)).transpose()?)
    }

    fn get_to_writer(&self, key: &str, dst: &mut dyn Write) -> MiaoResult<bool> {
        let target = safe_join(&self.root, key)?;
        if !target.is_file() {
            return Ok(false);
        }
        let mut reader = BufReader::with_capacity(STREAM_BUF_SIZE, File::open(&target)?);
        io::copy(&mut reader, dst)?;
        Ok(true)
    }

    fn exists(&self, key: &str) -> MiaoResult<bool> {
        Ok(safe_join(&self.root, key)?.is_file())
    }

    fn list_prefix(&self, prefix: &str) -> MiaoResult<Vec<String>> {
        let cleaned = prefix.trim().trim_matches('/');
        let base = if cleaned.is_empty() { self.root.clone() } else { safe_join(&self.root, cleaned)? };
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
        let path = entry?.path();
        if path.is_dir() {
            walk_files(root, &path, out)?;
        } else if path.is_file()
            && !path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".part"))
        {
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(
                    rel.components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("/"),
                );
            }
        }
    }
    Ok(())
}
