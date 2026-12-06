//! `.mboard` 分享包导出（标准 ZIP：`board.json` + 可选原图文件）。
//!
//! ## 为什么手写极简 Store ZIP 写入器而不是引 `zip` crate
//!
//! 1. 图片素材（PNG / JPEG / WebP / PSD）自身已高度压缩，再跑 DEFLATE 几乎零收益却白耗 CPU；
//! 2. 零外部依赖即可在离线环境通过构建，写入 100% 符合 PKWARE APPNOTE 的标准 ZIP（带 IEEE CRC-32 与 UTF-8 文件名标志位 `0x0800`），
//!    Windows 资源管理器、macOS 归档实用工具、7-Zip、Python `zipfile` 均可直接解压校验；
//! 3. 写入 `.part` 临时文件后原子 rename，避免导出中断留下损坏的 `.mboard` 文件。

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::db::migrate::now_ms;
use crate::error::{MiaoError, MiaoResult};

use super::store::load_board;
use super::{BoardMeta, BoardNode};

/// `.mboard` 导出结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MboardExportOutcome {
    pub output_path: String,
    pub node_count: usize,
    pub bundled_assets: usize,
    pub missing_assets: Vec<String>,
    pub total_bytes: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct MboardManifest {
    schema_version: u32,
    exported_at: i64,
    include_originals: bool,
    board: BoardMeta,
    nodes: Vec<MboardNodeEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct MboardNodeEntry {
    #[serde(flatten)]
    node: BoardNode,
    /// 若导出包含原图且源文件存在，则为压缩包内相对路径（如 `assets/<asset_id>.png`）
    bundled_path: Option<String>,
}

/// 将指定白板打包导出为 `.mboard` ZIP 文件。
pub fn export_mboard(
    conn: &Connection,
    board_id: &str,
    output_path: &Path,
    include_originals: bool,
) -> MiaoResult<MboardExportOutcome> {
    let (board, nodes) = load_board(conn, board_id)?;

    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                io_err(&format!("创建导出目录 {} 失败", parent.display()), e)
            })?;
        }
    }

    // 仅收集待流式归档的文件路径（绝不把所有原图一次性读入 RAM）
    let mut bundled_files: Vec<(String, PathBuf)> = Vec::new();
    let mut seen_assets: HashSet<String> = HashSet::new();
    let mut missing_assets: Vec<String> = Vec::new();
    let mut manifest_nodes: Vec<MboardNodeEntry> = Vec::with_capacity(nodes.len());

    for node in nodes {
        let mut bundled_path = None;
        if include_originals {
            if let (Some(aid), Some(asset_ref)) = (&node.asset_id, &node.asset) {
                let ext = sanitize_ext(&asset_ref.ext);
                let rel_entry = if ext.is_empty() {
                    format!("assets/{aid}")
                } else {
                    format!("assets/{aid}.{ext}")
                };

                if seen_assets.contains(aid) {
                    bundled_path = Some(rel_entry);
                } else {
                    let src = Path::new(&asset_ref.abs_path);
                    if src.is_file() && File::open(src).is_ok() {
                        seen_assets.insert(aid.clone());
                        bundled_files.push((rel_entry.clone(), src.to_path_buf()));
                        bundled_path = Some(rel_entry);
                    } else {
                        missing_assets.push(asset_ref.file_name.clone());
                    }
                }
            }
        }
        manifest_nodes.push(MboardNodeEntry { node, bundled_path });
    }

    let node_count = manifest_nodes.len();
    let bundled_assets = bundled_files.len();
    let manifest = MboardManifest {
        schema_version: 1,
        exported_at: now_ms(),
        include_originals,
        board,
        nodes: manifest_nodes,
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| MiaoError::Unknown(format!("序列化 board.json 失败: {e}")))?;

    let nonce = crate::db::ids::new_id();
    let mut part_os = output_path.as_os_str().to_os_string();
    part_os.push(format!(".{}.{}.part", std::process::id(), nonce));
    let part_path = PathBuf::from(part_os);

    let write_res = (|| -> MiaoResult<u64> {
        let file =
            File::create(&part_path).map_err(|e| io_err("创建临时导出文件失败", e))?;
        let mut zip = ZipStoreWriter::new(BufWriter::with_capacity(64 * 1024, file));
        zip.add_entry("board.json", &manifest_bytes)?;
        for (name, src_path) in &bundled_files {
            zip.add_file_stream(name, src_path)?;
        }
        zip.finish()
    })();

    let total_bytes = match write_res {
        Ok(sz) => sz,
        Err(e) => {
            let _ = fs::remove_file(&part_path);
            return Err(e);
        }
    };

    // Windows 上 fs::rename 底层为 MoveFileExW(MOVEFILE_REPLACE_EXISTING)；
    // 禁止先删旧目标再重命名，避免 rename 失败导致用户既有 .mboard 丢失。
    if let Err(e) = fs::rename(&part_path, output_path) {
        let _ = fs::remove_file(&part_path);
        return Err(io_err("写入目标 .mboard 失败", e));
    }

    Ok(MboardExportOutcome {
        output_path: output_path.to_string_lossy().into_owned(),
        node_count,
        bundled_assets,
        missing_assets,
        total_bytes,
    })
}

fn sanitize_ext(ext: &str) -> String {
    ext.trim_start_matches('.')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

// ===========================================================================
// 极简标准 Store ZIP 写入器（Method 0 + IEEE CRC-32 + UTF-8 Flag 0x0800）
// ===========================================================================

struct CentralEntry {
    name: Vec<u8>,
    crc32: u32,
    size: u32,
    local_offset: u32,
}

struct ZipStoreWriter<W: Write> {
    inner: W,
    offset: u64,
    entries: Vec<CentralEntry>,
}

impl<W: Write> ZipStoreWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            offset: 0,
            entries: Vec::new(),
        }
    }

    fn add_entry(&mut self, name: &str, data: &[u8]) -> MiaoResult<()> {
        let name_bytes = name.as_bytes();
        let size = u32::try_from(data.len())
            .map_err(|_| MiaoError::Unknown(format!("归档条目过大（超过 4GB）: {name}")))?;
        let local_offset = u32::try_from(self.offset)
            .map_err(|_| MiaoError::Unknown("归档总大小超过 ZIP 32-bit 上限".into()))?;
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| MiaoError::InvalidArgs(format!("归档文件名过长: {name}")))?;
        let crc = crc32_ieee(data);

        // Local file header (30 bytes) + filename + data
        self.write_u32(0x0403_4b50)?; // signature
        self.write_u16(20)?; // version needed: 2.0
        self.write_u16(0x0800)?; // flags: UTF-8
        self.write_u16(0)?; // method: store
        self.write_u16(0)?; // mod time
        self.write_u16(0x0021)?; // mod date (1980-01-01)
        self.write_u32(crc)?;
        self.write_u32(size)?;
        self.write_u32(size)?;
        self.write_u16(name_len)?;
        self.write_u16(0)?; // extra len
        self.write_all_counted(name_bytes)?;
        self.write_all_counted(data)?;

        self.entries.push(CentralEntry {
            name: name_bytes.to_vec(),
            crc32: crc,
            size,
            local_offset,
        });
        Ok(())
    }

    /// 64 KB 流式归档本地文件（两遍只读流：第一遍流式算 IEEE CRC-32 与精确字节数，第二遍直拷写入 ZIP），峰值内存恒定 64 KB。
    fn add_file_stream(&mut self, name: &str, path: &Path) -> MiaoResult<()> {
        let name_bytes = name.as_bytes();
        let local_offset = u32::try_from(self.offset)
            .map_err(|_| MiaoError::Unknown("归档总大小超过 ZIP 32-bit 上限".into()))?;
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| MiaoError::InvalidArgs(format!("归档文件名过长: {name}")))?;

        let mut buf = vec![0u8; 64 * 1024];
        let mut crc_state = 0xFFFF_FFFFu32;
        let mut total_len: u64 = 0;
        {
            let mut f = File::open(path)
                .map_err(|e| io_err(&format!("打开待导出原图 {} 失败", path.display()), e))?;
            loop {
                let n = f
                    .read(&mut buf)
                    .map_err(|e| io_err(&format!("读取原图 {} 失败", path.display()), e))?;
                if n == 0 {
                    break;
                }
                crc_state = crc32_update(crc_state, &buf[..n]);
                total_len = total_len.saturating_add(n as u64);
            }
        }
        let crc = !crc_state;
        let size = u32::try_from(total_len)
            .map_err(|_| MiaoError::Unknown(format!("归档条目过大（超过 4GB）: {name}")))?;

        // Local file header (30 bytes) + filename
        self.write_u32(0x0403_4b50)?;
        self.write_u16(20)?;
        self.write_u16(0x0800)?;
        self.write_u16(0)?;
        self.write_u16(0)?;
        self.write_u16(0x0021)?;
        self.write_u32(crc)?;
        self.write_u32(size)?;
        self.write_u32(size)?;
        self.write_u16(name_len)?;
        self.write_u16(0)?;
        self.write_all_counted(name_bytes)?;

        // 流式拷贝正文，严格截断到第一遍测得的精确长度防并发修改导致 ZIP 错位
        let mut f = File::open(path)
            .map_err(|e| io_err(&format!("重新打开原图 {} 失败", path.display()), e))?;
        let mut remaining = total_len;
        while remaining > 0 {
            let chunk = (remaining as usize).min(buf.len());
            let n = f
                .read(&mut buf[..chunk])
                .map_err(|e| io_err(&format!("流式读取原图 {} 失败", path.display()), e))?;
            if n == 0 {
                return Err(MiaoError::Unknown(format!(
                    "导出期间源文件被截断: {}",
                    path.display()
                )));
            }
            self.write_all_counted(&buf[..n])?;
            remaining -= n as u64;
        }

        self.entries.push(CentralEntry {
            name: name_bytes.to_vec(),
            crc32: crc,
            size,
            local_offset,
        });
        Ok(())
    }

    fn finish(mut self) -> MiaoResult<u64> {
        let cd_offset = u32::try_from(self.offset)
            .map_err(|_| MiaoError::Unknown("归档总大小超过 ZIP 32-bit 上限".into()))?;
        let cd_start = self.offset;

        let entries = std::mem::take(&mut self.entries);
        for e in &entries {
            let name_len = e.name.len() as u16;
            self.write_u32(0x0201_4b50)?; // central dir signature
            self.write_u16(20)?; // version made by
            self.write_u16(20)?; // version needed
            self.write_u16(0x0800)?; // flags: UTF-8
            self.write_u16(0)?; // method: store
            self.write_u16(0)?; // mod time
            self.write_u16(0x0021)?; // mod date
            self.write_u32(e.crc32)?;
            self.write_u32(e.size)?;
            self.write_u32(e.size)?;
            self.write_u16(name_len)?;
            self.write_u16(0)?; // extra len
            self.write_u16(0)?; // comment len
            self.write_u16(0)?; // disk start
            self.write_u16(0)?; // internal attrs
            self.write_u32(0)?; // external attrs
            self.write_u32(e.local_offset)?;
            self.write_all_counted(&e.name)?;
        }

        let cd_size = u32::try_from(self.offset - cd_start)
            .map_err(|_| MiaoError::Unknown("ZIP 中央目录过大".into()))?;
        let count = u16::try_from(entries.len())
            .map_err(|_| MiaoError::Unknown("ZIP 条目数超出上限".into()))?;

        // End of central directory record (22 bytes)
        self.write_u32(0x0605_4b50)?;
        self.write_u16(0)?; // disk number
        self.write_u16(0)?; // cd start disk
        self.write_u16(count)?;
        self.write_u16(count)?;
        self.write_u32(cd_size)?;
        self.write_u32(cd_offset)?;
        self.write_u16(0)?; // comment len

        self.inner
            .flush()
            .map_err(|e| io_err("刷新 ZIP 输出失败", e))?;
        Ok(self.offset)
    }

    fn write_u16(&mut self, v: u16) -> MiaoResult<()> {
        self.write_all_counted(&v.to_le_bytes())
    }

    fn write_u32(&mut self, v: u32) -> MiaoResult<()> {
        self.write_all_counted(&v.to_le_bytes())
    }

    fn write_all_counted(&mut self, bytes: &[u8]) -> MiaoResult<()> {
        self.inner
            .write_all(bytes)
            .map_err(|e| io_err("写入 ZIP 数据失败", e))?;
        self.offset += bytes.len() as u64;
        Ok(())
    }
}

fn io_err(ctx: &str, e: std::io::Error) -> MiaoError {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        MiaoError::IoPermission(format!("{ctx}: {e}"))
    } else {
        MiaoError::Unknown(format!("{ctx}: {e}"))
    }
}

/// 标准 IEEE 802.3 CRC-32（多项式 `0xEDB88320`）。
pub(crate) fn crc32_ieee(data: &[u8]) -> u32 {
    !crc32_update(0xFFFF_FFFFu32, data)
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    crc
}
