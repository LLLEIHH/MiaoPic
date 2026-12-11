//! 增量扫描：把监听到的文件系统变化落到数据库（删除只标 `is_offline = 1`，绝不删元数据）。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};

use crate::db::util::with_savepoint;
use crate::error::{MiaoError, MiaoResult};
use crate::import::bundle::{
    eagle_palettes_to_colors, file_mtime_ms, insert_asset_bundle, normalize_dims, AssetBundle,
    FtsPayload,
};

const MAX_PALETTE_READ_BYTES: u64 = 64 * 1024 * 1024;

/// 变化类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Removed,
}

/// 一条文件系统变化。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsChange {
    pub kind: ChangeKind,
    pub path: PathBuf,
}

/// 应用结果统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApplyOutcome {
    pub created: usize,
    pub restored: usize,
    pub marked_offline: usize,
    pub skipped: usize,
    pub failed: usize,
}

impl ApplyOutcome {
    pub fn changed(&self) -> bool {
        self.created > 0 || self.restored > 0 || self.marked_offline > 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IngestResult {
    Created,
    Restored,
    Skipped,
}

/// 幂等应用一批文件系统变化（同路径保留最后一次语义）。
pub fn apply_changes(
    conn: &mut Connection,
    root_id: &str,
    root_path: &Path,
    changes: &[FsChange],
) -> MiaoResult<ApplyOutcome> {
    let mut out = ApplyOutcome::default();
    if changes.is_empty() {
        return Ok(out);
    }

    let mut seen: HashSet<&Path> = HashSet::new();
    let mut deduped: Vec<&FsChange> = changes
        .iter()
        .rev()
        .filter(|ch| seen.insert(ch.path.as_path()))
        .collect();
    deduped.reverse();

    let images_dir = root_path.join(crate::import::IMAGES_DIR);
    let eagle_layout = images_dir.is_dir();

    for ch in deduped {
        let in_scope = if eagle_layout {
            ch.path.parent() == Some(images_dir.as_path())
        } else {
            ch.path.starts_with(root_path) && ch.path != root_path
        };
        if !in_scope {
            continue;
        }

        match ch.kind {
            ChangeKind::Added => {
                let res = if eagle_layout {
                    if !ch.path.is_dir() { continue; }
                    ingest_info_dir(conn, root_id, root_path, &ch.path)
                } else {
                    if !ch.path.is_file() { continue; }
                    ingest_plain_file(conn, root_id, root_path, &ch.path)
                };
                match res {
                    Ok(IngestResult::Created) => out.created += 1,
                    Ok(IngestResult::Restored) => out.restored += 1,
                    Ok(IngestResult::Skipped) => out.skipped += 1,
                    Err(e) => {
                        out.failed += 1;
                        eprintln!("[watcher] 处理新增 {} 失败: {e}", ch.path.display());
                    }
                }
            }
            ChangeKind::Removed => {
                let rel = crate::import::rel_path_of(root_path, &ch.path);
                if rel.is_empty() {
                    continue;
                }
                let prefix_pat = format!("{}/%", escape_like(&rel));
                out.marked_offline += conn.execute(
                    "UPDATE assets SET is_offline = 1, updated_at = ?4
                     WHERE root_id = ?1 AND (rel_path = ?2 OR rel_path LIKE ?3 ESCAPE '\\')
                       AND is_offline = 0",
                    params![root_id, rel, prefix_pat, crate::db::migrate::now_ms()],
                )?;
            }
        }
    }

    Ok(out)
}

/// 若 `(root_id, rel_path)` 已入库：离线则恢复并返回 `Restored`，在线则返回 `Skipped`。
fn restore_if_existing(
    conn: &Connection,
    root_id: &str,
    rel_path: &str,
) -> MiaoResult<Option<IngestResult>> {
    let existing: Option<(String, i64)> = conn
        .query_row(
            "SELECT id, is_offline FROM assets WHERE root_id = ?1 AND rel_path = ?2",
            params![root_id, rel_path],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let Some((id, was_offline)) = existing else {
        return Ok(None);
    };
    if was_offline == 1 {
        conn.execute(
            "UPDATE assets SET is_offline = 0, updated_at = ?2 WHERE id = ?1",
            params![id, crate::db::migrate::now_ms()],
        )?;
        Ok(Some(IngestResult::Restored))
    } else {
        Ok(Some(IngestResult::Skipped))
    }
}

/// 处理新增的 Eagle `.info` 目录。
fn ingest_info_dir(
    conn: &Connection,
    root_id: &str,
    root_path: &Path,
    info_dir: &Path,
) -> MiaoResult<IngestResult> {
    let Ok(raw) = std::fs::read_to_string(info_dir.join("metadata.json")) else {
        return Ok(IngestResult::Skipped);
    };
    let files: Vec<String> = std::fs::read_dir(info_dir)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|f| f != "metadata.json")
                .collect()
        })
        .unwrap_or_default();

    let item = crate::eagle::parse::parse_item_metadata(&raw, info_dir, &files).map_err(|e| {
        MiaoError::DecodeFailed(format!("{} 的 metadata.json 解析失败: {e}", info_dir.display()))
    })?;

    let rel_path = crate::import::rel_path_of(root_path, &item.file_path);
    if let Some(res) = restore_if_existing(conn, root_id, &rel_path)? {
        return Ok(res);
    }

    let (hash, file_size) = crate::media::cache::content_hash_file(&item.file_path, 0)
        .map(|(h, sz, _)| (h, sz))
        .map_err(|_| MiaoError::AssetNotFound(format!("读不到源文件: {}", item.file_path.display())))?;

    let palette = if !item.palettes.is_empty() {
        eagle_palettes_to_colors(&item.palettes)
    } else if file_size <= MAX_PALETTE_READ_BYTES {
        std::fs::read(&item.file_path)
            .ok()
            .and_then(|raw| crate::media::Router::decode_bytes(&item.file_path, &raw).ok())
            .map(|(_, img)| crate::media::palette::extract(&img))
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let now = crate::db::migrate::now_ms();
    let asset_id = crate::db::ids::new_id();
    let (aspect, w, h) = normalize_dims(item.width, item.height);
    let mtime = if item.mtime_ms > 0 { item.mtime_ms } else { now };
    let file_name = item
        .file_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| item.name.clone());
    let tags_joined = item.tags.join(" ");

    with_savepoint(conn, "sp_watch_info", || {
        insert_asset_bundle(
            conn,
            &AssetBundle {
                id: &asset_id,
                root_id,
                rel_path: &rel_path,
                file_name: &file_name,
                ext: &item.ext,
                file_size: item.file_size,
                file_hash: &hash,
                phash: None,
                width: w,
                height: h,
                aspect_ratio: aspect,
                color_mode: "RGB",
                bit_depth: 8,
                icc_profile: None,
                hdr_type: "none",
                rating: 0,
                note: &item.annotation,
                source_url: &item.source_url,
                mtime_ms: mtime,
                now_ms: now,
                folder_ids: &[],
                palette: &palette,
                fts: FtsPayload::Raw {
                    file_name: &item.name,
                    note: &item.annotation,
                    tags: &tags_joined,
                },
                ignore_conflict: false,
                best_effort_extras: false,
            },
        )?;
        for tag_name in item.tags.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            let tag_id = crate::db::tags::find_or_create(conn, tag_name)?;
            conn.prepare_cached(
                "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1,?2,?3)",
            )?
            .execute(params![asset_id, tag_id, now])?;
        }
        Ok(IngestResult::Created)
    })
}

/// 处理通用索引目录下新增的常规图片文件。
fn ingest_plain_file(
    conn: &Connection,
    root_id: &str,
    root_path: &Path,
    file_path: &Path,
) -> MiaoResult<IngestResult> {
    let ext = file_path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if ext.is_empty() || crate::media::format::format_from_ext(&ext).is_none() {
        return Ok(IngestResult::Skipped);
    }

    let rel_path = crate::import::rel_path_of(root_path, file_path);
    if rel_path.is_empty() {
        return Ok(IngestResult::Skipped);
    }
    if let Some(res) = restore_if_existing(conn, root_id, &rel_path)? {
        return Ok(res);
    }

    let Ok(fs_meta) = std::fs::metadata(file_path) else {
        return Ok(IngestResult::Skipped);
    };
    if !fs_meta.is_file() || fs_meta.len() == 0 {
        return Ok(IngestResult::Skipped);
    }
    let file_size = fs_meta.len();
    let now = crate::db::migrate::now_ms();
    let mtime = match file_mtime_ms(&fs_meta) {
        0 => now,
        t => t,
    };

    let (meta, palette) = if file_size <= MAX_PALETTE_READ_BYTES {
        let bytes = std::fs::read(file_path)
            .map_err(|_| MiaoError::AssetNotFound(format!("读不到源文件: {}", file_path.display())))?;
        crate::media::Router::probe_and_palette_from_bytes(file_path, &bytes)?
    } else {
        (crate::media::Router::probe_metadata(file_path)?, Vec::new())
    };

    let asset_id = crate::db::ids::new_id();
    let file_name = file_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| format!("unnamed.{ext}"));
    let stem = file_path
        .file_stem()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| file_name.clone());
    let (aspect, w, h) = normalize_dims(i64::from(meta.width), i64::from(meta.height));

    with_savepoint(conn, "sp_watch_plain", || {
        insert_asset_bundle(
            conn,
            &AssetBundle {
                id: &asset_id,
                root_id,
                rel_path: &rel_path,
                file_name: &file_name,
                ext: &ext,
                file_size: file_size as i64,
                file_hash: &meta.hash,
                phash: None,
                width: w,
                height: h,
                aspect_ratio: aspect,
                color_mode: &meta.color_mode,
                bit_depth: i64::from(meta.bit_depth),
                icc_profile: meta.icc_profile.as_deref(),
                hdr_type: &meta.hdr_type,
                rating: 0,
                note: "",
                source_url: "",
                mtime_ms: mtime,
                now_ms: now,
                folder_ids: &[],
                palette: &palette,
                fts: FtsPayload::Raw { file_name: &stem, note: "", tags: "" },
                ignore_conflict: false,
                best_effort_extras: false,
            },
        )?;
        Ok(IngestResult::Created)
    })
}

/// 统计某根目录下的素材总数（供前端刷新左栏数字）。
pub fn count_assets_of_root(conn: &Connection, root_id: &str) -> MiaoResult<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM assets WHERE root_id = ?1 AND is_trashed = 0",
        [root_id],
        |r| r.get(0),
    )?)
}

fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
