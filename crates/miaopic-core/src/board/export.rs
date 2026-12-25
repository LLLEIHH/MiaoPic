//! `.mboard` 分享包导出（复用 `pack::zip_io::ZipWriter` ZIP64 流式写入：`board.json` + 可选单遍流式原图，`.part` + `sync_data` 原子落盘）。

use std::collections::HashSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::db::migrate::now_ms;
use crate::db::util::replace_file_atomic;
use crate::error::{MiaoError, MiaoResult};
use crate::pack::zip_io::ZipWriter;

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
        let mut zip = ZipWriter::create(file);
        zip.add_deflated_bytes("board.json", &manifest_bytes)?;
        for (name, src_path) in &bundled_files {
            zip.add_stored_file(name, src_path)?;
        }
        zip.finish()
    })();

    let total_bytes = write_res.inspect_err(|_| {
        let _ = fs::remove_file(&part_path);
    })?;

    if let Err(e) = replace_file_atomic(&part_path, output_path) {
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

fn io_err(ctx: &str, e: std::io::Error) -> MiaoError {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        MiaoError::IoPermission(format!("{ctx}: {e}"))
    } else {
        MiaoError::Unknown(format!("{ctx}: {e}"))
    }
}

/// 标准 IEEE 802.3 CRC-32（由 `flate2::Crc` SIMD/查表加速）。
#[cfg(test)]
pub(crate) fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum()
}
