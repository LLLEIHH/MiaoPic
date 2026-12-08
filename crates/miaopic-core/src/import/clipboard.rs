//! 剪贴板位图字节入库（托管模式复制 + 去重 + probe + 8 色主色调 + FTS5）。

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};
use crate::media::cache::content_hash;
use crate::media::Router;

use super::copy::copy_into_library;
use super::run::{ensure_images_dir, rel_path_of};

/// 剪贴板位图入库结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardImportOutcome {
    pub asset_id: String,
    pub root_id: String,
    pub file_name: String,
    pub width: u32,
    pub height: u32,
    pub duplicate: bool,
}

/// 将内存中的位图字节（PNG/JPEG/BMP/WebP 等）写入指定根目录。
/// 当 `write_to_folder_dir` 为 true（索引素材库）时，直接写入目标文件夹对应的实际磁盘目录；
/// 否则写入托管库 `images/` 哈希目录。
pub fn import_clipboard_bytes(
    conn: &Connection,
    root_id: &str,
    root_path: &Path,
    bytes: &[u8],
    file_name: Option<&str>,
    target_folder_id: Option<&str>,
) -> MiaoResult<ClipboardImportOutcome> {
    import_clipboard_bytes_with_mode(
        conn,
        root_id,
        root_path,
        bytes,
        file_name,
        target_folder_id,
        false,
    )
}

/// 支持托管/索引双模式的剪贴板位图入库。
pub fn import_clipboard_bytes_with_mode(
    conn: &Connection,
    root_id: &str,
    root_path: &Path,
    bytes: &[u8],
    file_name: Option<&str>,
    target_folder_id: Option<&str>,
    write_to_folder_dir: bool,
) -> MiaoResult<ClipboardImportOutcome> {
    if bytes.is_empty() {
        return Err(MiaoError::InvalidArgs("剪贴板图像字节不能为空".into()));
    }

    let now = crate::db::migrate::now_ms();
    let final_name = file_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("clipboard-{now}.png"));
    let fake_path = PathBuf::from(&final_name);

    let (meta, palette) = Router::probe_and_palette_from_bytes(&fake_path, bytes)?;
    let hash = content_hash(bytes);
    if !write_to_folder_dir {
        ensure_images_dir(root_path)?;
    }

    let existing: Option<String> = conn
        .query_row(
            "SELECT id FROM assets WHERE root_id = ?1 AND file_hash = ?2 AND is_trashed = 0 LIMIT 1",
            params![root_id, hash],
            |r| r.get(0),
        )
        .ok();
    if let Some(existing_id) = existing {
        if let Some(fid) = target_folder_id.filter(|s| !s.is_empty()) {
            let _ = conn.execute(
                "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1,?2,?3)",
                params![existing_id, fid, now],
            );
        }
        return Ok(ClipboardImportOutcome {
            asset_id: existing_id,
            root_id: root_id.to_string(),
            file_name: final_name,
            width: meta.width,
            height: meta.height,
            duplicate: true,
        });
    }

    let ext = meta.format.ext();
    let (rel_path, stored_name) = if write_to_folder_dir {
        let target_dir = crate::db::indexed_fs::folder_disk_dir(conn, root_path, target_folder_id)?;
        std::fs::create_dir_all(&target_dir)
            .map_err(|e| MiaoError::IoPermission(format!("创建目标目录失败: {e}")))?;
        let dest = crate::db::indexed_fs::unique_dest_path(&target_dir, &final_name);
        std::fs::write(&dest, bytes)
            .map_err(|e| MiaoError::IoPermission(format!("写入剪贴板图片失败: {e}")))?;
        let rel = crate::db::indexed_fs::rel_path_from_root(root_path, &dest);
        let actual_name = dest
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| final_name.clone());
        (rel, actual_name)
    } else {
        let target = copy_into_library(root_path, &hash, ext, bytes)?;
        (rel_path_of(root_path, &target), final_name.clone())
    };
    let asset_id = crate::db::ids::new_id();

    conn.execute(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash,
          natural_width, natural_height, aspect_ratio,
          color_mode, bit_depth, rating, note, source_url,
          is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,0,'','',0,0,?13,?13,?13,'')",
        params![
            asset_id,
            root_id,
            rel_path,
            stored_name,
            ext,
            bytes.len() as i64,
            hash,
            i64::from(meta.width),
            i64::from(meta.height),
            meta.aspect_ratio(),
            meta.color_mode,
            i64::from(meta.bit_depth),
            now,
        ],
    )
    .map_err(|e| MiaoError::DbMigration(e.to_string()))?;

    let asset_rowid = conn.last_insert_rowid();

    if let Some(fid) = target_folder_id.filter(|s| !s.is_empty()) {
        let _ = conn.execute(
            "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1,?2,?3)",
            params![asset_id, fid, now],
        );
    }

    crate::db::fts::insert_new_row(conn, asset_rowid, &asset_id, &stored_name, "", "")?;
    if !palette.is_empty() {
        crate::media::palette::store(conn, &asset_id, &palette)?;
    }

    Ok(ClipboardImportOutcome {
        asset_id,
        root_id: root_id.to_string(),
        file_name: stored_name,
        width: meta.width,
        height: meta.height,
        duplicate: false,
    })
}
