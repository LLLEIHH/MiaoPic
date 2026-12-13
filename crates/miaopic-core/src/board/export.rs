//! `.mboard` 分享包导出（标准 Store ZIP：`board.json` + 可选 64 KB 流式原图打包，`.part` 原子落盘）。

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
    export_mboard_from_loaded(board, nodes, output_path, include_originals)
}

/// 连接池版本：短 RO 读取白板与节点元数据 → 释放池锁 → 锁外执行全部 ZIP 流式打包与原图复制。
pub fn export_mboard_pooled(
    db_path: &Path,
    board_id: &str,
    output_path: &Path,
    include_originals: bool,
) -> MiaoResult<MboardExportOutcome> {
    let (board, nodes) = crate::db::pool::with_ro(db_path, |db| load_board(db.conn(), board_id))?;
    export_mboard_from_loaded(board, nodes, output_path, include_originals)
}

fn export_mboard_from_loaded(
    board: BoardMeta,
    nodes: Vec<BoardNode>,
    output_path: &Path,
    include_originals: bool,
) -> MiaoResult<MboardExportOutcome> {
    if let Some(parent) = output_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| io_err(&format!("创建导出目录 {} 失败", parent.display()), e))?;
    }

    let mut bundled_files: Vec<(String, PathBuf)> = Vec::new();
    let mut seen_assets: HashSet<String> = HashSet::new();
    let mut failed_assets: HashSet<String> = HashSet::new();
    let mut seen_missing_names: HashSet<String> = HashSet::new();
    let mut missing_assets: Vec<String> = Vec::new();
    let mut manifest_nodes = Vec::with_capacity(nodes.len());

    for node in nodes {
        let mut bundled_path = None;
        if include_originals {
            if let (Some(aid), Some(asset_ref)) = (&node.asset_id, &node.asset) {
                let ext = sanitize_ext(&asset_ref.ext);
                let rel = if ext.is_empty() { format!("assets/{aid}") } else { format!("assets/{aid}.{ext}") };
                if seen_assets.contains(aid) {
                    bundled_path = Some(rel);
                } else if !failed_assets.contains(aid) {
                    let src = Path::new(&asset_ref.abs_path);
                    if src.is_file() && File::open(src).is_ok() {
                        seen_assets.insert(aid.clone());
                        bundled_files.push((rel.clone(), src.to_path_buf()));
                        bundled_path = Some(rel);
                    } else {
                        failed_assets.insert(aid.clone());
                        if seen_missing_names.insert(asset_ref.file_name.clone()) {
                            missing_assets.push(asset_ref.file_name.clone());
                        }
                    }
                }
            }
        }
        manifest_nodes.push(MboardNodeEntry { node, bundled_path });
    }

    let node_count = manifest_nodes.len();
    let bundled_assets = bundled_files.len();
    let manifest_bytes = serde_json::to_vec_pretty(&MboardManifest {
        schema_version: 1,
        exported_at: now_ms(),
        include_originals,
        board,
        nodes: manifest_nodes,
    })
    .map_err(|e| MiaoError::Unknown(format!("序列化 board.json 失败: {e}")))?;

    let mut part_os = output_path.as_os_str().to_os_string();
    part_os.push(format!(".{}.{}.part", std::process::id(), crate::db::ids::new_id()));
    let part_path = PathBuf::from(part_os);

    let write_res = (|| -> MiaoResult<u64> {
        let file = File::create(&part_path).map_err(|e| io_err("创建临时导出文件失败", e))?;
        let mut zip = ZipStoreWriter::new(BufWriter::with_capacity(64 * 1024, file));
        zip.add_entry("board.json", &manifest_bytes)?;
        for (name, src_path) in &bundled_files {
            zip.add_file_stream(name, src_path)?;
        }
        zip.finish()
    })();

    let total_bytes = write_res.inspect_err(|_| {
        let _ = fs::remove_file(&part_path);
    })?;

    // Windows 上 fs::rename 底层为 MoveFileExW(MOVEFILE_REPLACE_EXISTING)；禁止先删旧目标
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
        Self { inner, offset: 0, entries: Vec::new() }
    }

    /// 写入 30B Local File Header + 文件名，返回待入队的中央目录记录。
    fn write_local_header(&mut self, name: &str, crc: u32, size: u32) -> MiaoResult<CentralEntry> {
        let name_bytes = name.as_bytes();
        let local_offset = u32::try_from(self.offset)
            .map_err(|_| MiaoError::Unknown("归档总大小超过 ZIP 32-bit 上限".into()))?;
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| MiaoError::InvalidArgs(format!("归档文件名过长: {name}")))?;

        let mut hdr = [0u8; 30];
        hdr[0..4].copy_from_slice(&0x0403_4b50u32.to_le_bytes());
        hdr[4..6].copy_from_slice(&20u16.to_le_bytes());
        hdr[6..8].copy_from_slice(&0x0800u16.to_le_bytes()); // UTF-8
        hdr[12..14].copy_from_slice(&0x0021u16.to_le_bytes()); // 1980-01-01
        hdr[14..18].copy_from_slice(&crc.to_le_bytes());
        hdr[18..22].copy_from_slice(&size.to_le_bytes());
        hdr[22..26].copy_from_slice(&size.to_le_bytes());
        hdr[26..28].copy_from_slice(&name_len.to_le_bytes());
        self.write_all_counted(&hdr)?;
        self.write_all_counted(name_bytes)?;

        Ok(CentralEntry { name: name_bytes.to_vec(), crc32: crc, size, local_offset })
    }

    fn add_entry(&mut self, name: &str, data: &[u8]) -> MiaoResult<()> {
        let size = u32::try_from(data.len())
            .map_err(|_| MiaoError::Unknown(format!("归档条目过大（超过 4GB）: {name}")))?;
        let entry = self.write_local_header(name, crc32_ieee(data), size)?;
        self.write_all_counted(data)?;
        self.entries.push(entry);
        Ok(())
    }

    /// 64 KB 两遍只读流式归档（第一遍 SIMD CRC-32 算校验与精确长度，第二遍严格按该长度直拷）。
    fn add_file_stream(&mut self, name: &str, path: &Path) -> MiaoResult<()> {
        let mut buf = vec![0u8; 64 * 1024];
        let mut crc = flate2::Crc::new();
        let mut total_len = 0u64;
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
                crc.update(&buf[..n]);
                total_len = total_len.saturating_add(n as u64);
            }
        }
        let expected_crc = crc.sum();
        let size = u32::try_from(total_len)
            .map_err(|_| MiaoError::Unknown(format!("归档条目过大（超过 4GB）: {name}")))?;
        let entry = self.write_local_header(name, expected_crc, size)?;

        let mut f = File::open(path)
            .map_err(|e| io_err(&format!("重新打开原图 {} 失败", path.display()), e))?;
        let mut pass2_crc = flate2::Crc::new();
        let mut pass2_len = 0u64;
        loop {
            let n = f
                .read(&mut buf)
                .map_err(|e| io_err(&format!("流式读取原图 {} 失败", path.display()), e))?;
            if n == 0 {
                break;
            }
            pass2_len = pass2_len.saturating_add(n as u64);
            if pass2_len > total_len {
                return Err(MiaoError::Unknown(format!(
                    "导出期间源文件大小发生增长（预期 {total_len} 字节）: {}",
                    path.display()
                )));
            }
            pass2_crc.update(&buf[..n]);
            self.write_all_counted(&buf[..n])?;
        }
        if pass2_len != total_len {
            return Err(MiaoError::Unknown(format!(
                "导出期间源文件被截断（预期 {total_len} 字节，实际 {pass2_len} 字节）: {}",
                path.display()
            )));
        }
        if pass2_crc.sum() != expected_crc {
            return Err(MiaoError::Unknown(format!(
                "导出期间源文件发生并发修改（CRC32 校验不匹配）: {}",
                path.display()
            )));
        }
        self.entries.push(entry);
        Ok(())
    }

    fn finish(mut self) -> MiaoResult<u64> {
        let cd_offset = u32::try_from(self.offset)
            .map_err(|_| MiaoError::Unknown("归档总大小超过 ZIP 32-bit 上限".into()))?;
        let cd_start = self.offset;

        let entries = std::mem::take(&mut self.entries);
        for e in &entries {
            let mut hdr = [0u8; 46];
            hdr[0..4].copy_from_slice(&0x0201_4b50u32.to_le_bytes());
            hdr[4..6].copy_from_slice(&20u16.to_le_bytes());
            hdr[6..8].copy_from_slice(&20u16.to_le_bytes());
            hdr[8..10].copy_from_slice(&0x0800u16.to_le_bytes());
            hdr[14..16].copy_from_slice(&0x0021u16.to_le_bytes());
            hdr[16..20].copy_from_slice(&e.crc32.to_le_bytes());
            hdr[20..24].copy_from_slice(&e.size.to_le_bytes());
            hdr[24..28].copy_from_slice(&e.size.to_le_bytes());
            hdr[28..30].copy_from_slice(&(e.name.len() as u16).to_le_bytes());
            hdr[42..46].copy_from_slice(&e.local_offset.to_le_bytes());
            self.write_all_counted(&hdr)?;
            self.write_all_counted(&e.name)?;
        }

        let cd_size = u32::try_from(self.offset - cd_start)
            .map_err(|_| MiaoError::Unknown("ZIP 中央目录过大".into()))?;
        let count = u16::try_from(entries.len())
            .map_err(|_| MiaoError::Unknown("ZIP 条目数超出上限".into()))?;

        let mut eocd = [0u8; 22];
        eocd[0..4].copy_from_slice(&0x0605_4b50u32.to_le_bytes());
        eocd[8..10].copy_from_slice(&count.to_le_bytes());
        eocd[10..12].copy_from_slice(&count.to_le_bytes());
        eocd[12..16].copy_from_slice(&cd_size.to_le_bytes());
        eocd[16..20].copy_from_slice(&cd_offset.to_le_bytes());
        self.write_all_counted(&eocd)?;

        self.inner.flush().map_err(|e| io_err("刷新 ZIP 输出失败", e))?;
        Ok(self.offset)
    }

    fn write_all_counted(&mut self, bytes: &[u8]) -> MiaoResult<()> {
        self.inner.write_all(bytes).map_err(|e| io_err("写入 ZIP 数据失败", e))?;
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

/// 标准 IEEE 802.3 CRC-32（由 `flate2::Crc` SIMD/查表加速）。
pub(crate) fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum()
}
