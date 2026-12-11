//! 剪贴板位图字节入库（托管/索引双模式 + 去重 + probe + 8 色主色调 + FTS5）。

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};
use crate::media::cache::content_hash;
use crate::media::Router;

use super::bundle::{insert_asset_bundle, AssetBundle, FtsPayload};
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

/// 将内存位图写入托管库根目录。
pub fn import_clipboard_bytes(
    conn: &Connection,
    root_id: &str,
    root_path: &Path,
    bytes: &[u8],
    file_name: Option<&str>,
    target_folder_id: Option<&str>,
) -> MiaoResult<ClipboardImportOutcome> {
    import_clipboard_bytes_with_mode(conn, root_id, root_path, bytes, file_name, target_folder_id, false)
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

    let (meta, palette) = Router::probe_and_palette_from_bytes(&PathBuf::from(&final_name), bytes)?;
    let hash = content_hash(bytes);
    if !write_to_folder_dir {
        ensure_images_dir(root_path)?;
    }

    let folder_ids: Vec<String> = target_folder_id
        .filter(|s| !s.is_empty())
        .map(|s| vec![s.to_string()])
        .unwrap_or_default();

    if let Ok(existing_id) = conn.query_row(
        "SELECT id FROM assets WHERE root_id = ?1 AND file_hash = ?2 AND is_trashed = 0 LIMIT 1",
        params![root_id, hash],
        |r| r.get::<_, String>(0),
    ) {
        if let Some(fid) = folder_ids.first() {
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
        let actual_name = dest
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| final_name.clone());
        (crate::db::indexed_fs::rel_path_from_root(root_path, &dest), actual_name)
    } else {
        let target = copy_into_library(root_path, &hash, ext, bytes)?;
        (rel_path_of(root_path, &target), final_name)
    };

    let asset_id = crate::db::ids::new_id();
    insert_asset_bundle(
        conn,
        &AssetBundle {
            id: &asset_id,
            root_id,
            rel_path: &rel_path,
            file_name: &stored_name,
            ext,
            file_size: bytes.len() as i64,
            file_hash: &hash,
            phash: None,
            width: i64::from(meta.width),
            height: i64::from(meta.height),
            aspect_ratio: meta.aspect_ratio(),
            color_mode: &meta.color_mode,
            bit_depth: i64::from(meta.bit_depth),
            icc_profile: meta.icc_profile.as_deref(),
            hdr_type: &meta.hdr_type,
            rating: 0,
            note: "",
            source_url: "",
            mtime_ms: now,
            now_ms: now,
            folder_ids: &folder_ids,
            palette: &palette,
            fts: FtsPayload::Raw { file_name: &stored_name, note: "", tags: "" },
            ignore_conflict: false,
            best_effort_extras: false,
        },
    )?;

    Ok(ClipboardImportOutcome {
        asset_id,
        root_id: root_id.to_string(),
        file_name: stored_name,
        width: meta.width,
        height: meta.height,
        duplicate: false,
    })
}
