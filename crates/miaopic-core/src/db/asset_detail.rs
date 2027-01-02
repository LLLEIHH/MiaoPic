//! 素材详情查询与元信息写入（右侧检查器）。

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{MiaoError, MiaoResult};

use super::migrate::now_ms;
use super::tags::TagRef;
use super::util::{in_placeholders, join_root_rel, SQL_IN_CHUNK};

/// 一条主色调记录（检查器的色卡）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaletteSwatch {
    pub rank: i64,
    pub hex: String,
    pub lab_l: f64,
    pub lab_a: f64,
    pub lab_b: f64,
    pub ratio: f64,
}

/// 素材所属的文件夹。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderRef {
    pub id: String,
    pub name: String,
}

/// 单个素材的完整详情（右侧检查器渲染所需）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetDetail {
    pub id: String,
    pub file_name: String,
    pub ext: String,
    pub file_hash: String,
    pub file_size: i64,
    pub natural_width: i64,
    pub natural_height: i64,
    pub aspect_ratio: f64,
    pub color_mode: String,
    pub bit_depth: i64,
    pub icc_profile: Option<String>,
    pub hdr_type: String,
    pub is_hdr: bool,
    pub media_kind: String,
    pub duration_ms: i64,
    pub rating: i64,
    pub note: String,
    pub source_url: String,
    pub imported_at: i64,
    pub mtime_ms: i64,
    pub abs_path: String,
    pub root_name: String,
    pub is_offline: bool,
    pub palettes: Vec<PaletteSwatch>,
    pub folders: Vec<FolderRef>,
    pub tags: Vec<TagRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_meta: Option<super::ai_meta::AssetAiMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exif_meta: Option<super::exif_meta::AssetExifMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_meta: Option<super::video_meta::AssetVideoMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<super::stacks::StackInfo>,
}

/// 白板投放或导入后轻量回传的素材引用元数据（不查色卡/标签/AI 元数据）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedAssetMeta {
    pub id: String,
    pub file_name: String,
    pub ext: String,
    pub abs_path: String,
    pub file_hash: String,
    pub natural_width: i64,
    pub natural_height: i64,
    pub is_offline: bool,
}

/// 按传入 `ids` 顺序批量读取轻量素材元数据（忽略不存在的 ID）。
pub fn resolve_assets_meta(conn: &Connection, ids: &[String]) -> MiaoResult<Vec<ResolvedAssetMeta>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut by_id = std::collections::HashMap::<String, ResolvedAssetMeta>::with_capacity(ids.len());
    for chunk in ids.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(1, chunk.len());
        let binds: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        let mut stmt = conn.prepare(&format!(
            "SELECT a.id, a.file_name, a.ext, r.root_path, a.rel_path, a.file_hash,
                    a.natural_width, a.natural_height,
                    CASE WHEN a.is_offline = 1 OR r.is_offline = 1 THEN 1 ELSE 0 END
             FROM assets a
             JOIN library_roots r ON r.id = a.root_id
             WHERE a.id IN ({ph})"
        ))?;
        for row in stmt.query_map(binds.as_slice(), |r| {
            let id: String = r.get(0)?;
            let root: String = r.get(3)?;
            let rel: String = r.get(4)?;
            Ok(ResolvedAssetMeta {
                id,
                file_name: r.get(1)?,
                ext: r.get(2)?,
                abs_path: join_root_rel(&root, &rel),
                file_hash: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                natural_width: r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                natural_height: r.get::<_, Option<i64>>(7)?.unwrap_or(0),
                is_offline: r.get::<_, Option<i64>>(8)?.unwrap_or(0) != 0,
            })
        })? {
            let dto = row?;
            by_id.insert(dto.id.clone(), dto);
        }
    }
    Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
}

/// 读取单个素材详情；不存在时返回 `None`。
pub fn asset_detail(conn: &Connection, asset_id: &str) -> MiaoResult<Option<AssetDetail>> {
    let Some(mut detail) = conn
        .query_row(
            "SELECT a.id, a.file_name, a.ext, a.file_hash, a.file_size,
                    a.natural_width, a.natural_height, a.aspect_ratio,
                    a.color_mode, a.bit_depth, a.rating, a.note, a.source_url,
                    a.imported_at, a.mtime_ms, r.root_path, a.rel_path, r.name,
                    CASE WHEN a.is_offline = 1 OR r.is_offline = 1 THEN 1 ELSE 0 END,
                    a.icc_profile, a.hdr_type, a.media_kind, a.duration_ms
             FROM assets a JOIN library_roots r ON r.id = a.root_id
             WHERE a.id = ?1",
            [asset_id],
            |r| {
                let (rp, rel): (String, String) = (r.get(15)?, r.get(16)?);
                let hdr_type = r.get::<_, String>(20).unwrap_or_else(|_| "none".to_string());
                let is_hdr = !hdr_type.is_empty() && hdr_type != "none";
                Ok(AssetDetail {
                    id: r.get(0)?,
                    file_name: r.get(1)?,
                    ext: r.get(2)?,
                    file_hash: r.get(3)?,
                    file_size: r.get(4)?,
                    natural_width: r.get(5)?,
                    natural_height: r.get(6)?,
                    aspect_ratio: r.get(7)?,
                    color_mode: r.get(8)?,
                    bit_depth: r.get(9)?,
                    icc_profile: r.get(19)?,
                    hdr_type,
                    is_hdr,
                    media_kind: r.get::<_, String>(21).unwrap_or_else(|_| "image".to_string()),
                    duration_ms: r.get::<_, i64>(22).unwrap_or(0),
                    rating: r.get(10)?,
                    note: r.get(11)?,
                    source_url: r.get(12)?,
                    imported_at: r.get(13)?,
                    mtime_ms: r.get(14)?,
                    abs_path: join_root_rel(&rp, &rel),
                    root_name: r.get(17)?,
                    is_offline: r.get::<_, i64>(18)? == 1,
                    palettes: Vec::new(),
                    folders: Vec::new(),
                    tags: Vec::new(),
                    ai_meta: None,
                    exif_meta: None,
                    video_meta: None,
                    stack: None,
                })
            },
        )
        .optional()?
    else {
        return Ok(None);
    };

    detail.palettes = conn
        .prepare("SELECT rank, hex, lab_l, lab_a, lab_b, ratio FROM asset_colors WHERE asset_id = ?1 ORDER BY rank ASC")?
        .query_map([asset_id], |r| {
            Ok(PaletteSwatch {
                rank: r.get(0)?,
                hex: r.get(1)?,
                lab_l: r.get(2)?,
                lab_a: r.get(3)?,
                lab_b: r.get(4)?,
                ratio: r.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    detail.folders = conn
        .prepare(
            "SELECT f.id, f.name FROM asset_folders af
             JOIN folders f ON f.id = af.folder_id
             WHERE af.asset_id = ?1 ORDER BY f.path ASC",
        )?
        .query_map([asset_id], |r| Ok(FolderRef { id: r.get(0)?, name: r.get(1)? }))?
        .collect::<Result<Vec<_>, _>>()?;

    detail.tags = super::tags::tags_of_asset(conn, asset_id)?;
    detail.ai_meta = super::ai_meta::get_ai_metadata(conn, asset_id)?;
    detail.exif_meta = super::exif_meta::get_exif_metadata(conn, asset_id)?
        .filter(|m| m.has_meaningful_data());
    detail.video_meta = super::video_meta::get_video_metadata(conn, asset_id)?
        .filter(|m| m.has_meaningful_data());
    detail.stack = super::stacks::get_stack_info_for_asset(conn, asset_id)?;
    Ok(Some(detail))
}

/// 元信息更新增量补丁（`None` = 不改）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AssetMetaPatch {
    pub rating: Option<i64>,
    pub note: Option<String>,
    pub source_url: Option<String>,
    pub add_tags: Vec<String>,
    pub remove_tags: Vec<String>,
}

impl AssetMetaPatch {
    pub fn is_empty(&self) -> bool {
        self.rating.is_none()
            && self.note.is_none()
            && self.source_url.is_none()
            && self.add_tags.is_empty()
            && self.remove_tags.is_empty()
    }
}

/// 批量写入元信息；`asset_ids` 或 `patch` 为空时直接返回 0。
pub fn update_meta(
    conn: &mut Connection,
    asset_ids: &[String],
    patch: &AssetMetaPatch,
) -> MiaoResult<usize> {
    if asset_ids.is_empty() || patch.is_empty() {
        return Ok(0);
    }
    if let Some(r) = patch.rating {
        if !(0..=5).contains(&r) {
            return Err(MiaoError::InvalidArgs(format!("rating 必须在 0~5 之间，实际 {r}")));
        }
    }

    let now = now_ms();
    let tx = conn.savepoint()?;

    // 1) rating / note / source_url / updated_at 动态 SET
    let mut sets: Vec<String> = Vec::new();
    let mut bind: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    if let Some(r) = patch.rating {
        bind.push(Box::new(r));
        sets.push(format!("rating = ?{}", bind.len()));
    }
    if let Some(n) = &patch.note {
        bind.push(Box::new(n.clone()));
        sets.push(format!("note = ?{}", bind.len()));
    }
    if let Some(u) = &patch.source_url {
        bind.push(Box::new(u.trim().to_string()));
        sets.push(format!("source_url = ?{}", bind.len()));
    }
    bind.push(Box::new(now));
    sets.push(format!("updated_at = ?{}", bind.len()));

    let id_start = bind.len() + 1;
    let set_clause = sets.join(", ");
    let mut updated = 0usize;
    for chunk in asset_ids.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(id_start, chunk.len());
        let mut params_ref: Vec<&dyn rusqlite::ToSql> =
            Vec::with_capacity(bind.len() + chunk.len());
        params_ref.extend(bind.iter().map(|b| b.as_ref()));
        params_ref.extend(chunk.iter().map(|id| id as &dyn rusqlite::ToSql));
        updated += tx.execute(
            &format!("UPDATE assets SET {set_clause} WHERE id IN ({ph})"),
            params_ref.as_slice(),
        )?;
    }

    // 2) 标签与 FTS 同步
    let added = apply_tags(&tx, asset_ids, patch, now)?;
    if patch.note.is_some() || added > 0 || !patch.remove_tags.is_empty() {
        super::fts::refresh_for_assets(&tx, asset_ids)?;
    }

    tx.commit()?;
    Ok(updated)
}

fn apply_tags(
    tx: &Connection,
    asset_ids: &[String],
    patch: &AssetMetaPatch,
    now: i64,
) -> MiaoResult<usize> {
    if patch.add_tags.is_empty() && patch.remove_tags.is_empty() {
        return Ok(0);
    }

    let mut added = 0usize;
    let mut ins = tx.prepare_cached(
        "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1, ?2, ?3)",
    )?;
    for name in patch.add_tags.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let tag_id = super::tags::find_or_create(tx, name)?;
        for asset_id in asset_ids {
            added += ins.execute(params![asset_id, tag_id, now])?;
        }
    }

    let mut del = tx.prepare_cached(
        "DELETE FROM asset_tags WHERE asset_id = ?1 AND tag_id = ?2",
    )?;
    for name in patch.remove_tags.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let Some(tag_id): Option<String> = tx
            .query_row("SELECT id FROM tags WHERE name = ?1", [name], |r| r.get(0))
            .ok()
        else {
            continue;
        };
        for asset_id in asset_ids {
            del.execute(params![asset_id, tag_id])?;
        }
    }

    Ok(added)
}

/// 分片批量加载轻量审计快照 `{ rating, note, sourceUrl, tags }`（避免批量打标时触发 2*N 次重型 `asset_detail`）。
pub(crate) fn load_meta_audit_snapshots(
    conn: &Connection,
    asset_ids: &[String],
) -> MiaoResult<std::collections::HashMap<String, serde_json::Value>> {
    use std::collections::HashMap;
    if asset_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut base: HashMap<String, (i64, String, String, Vec<String>)> =
        HashMap::with_capacity(asset_ids.len());
    for chunk in asset_ids.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(1, chunk.len());
        let params_ref: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        let mut stmt = conn.prepare(&format!(
            "SELECT a.id, a.rating, a.note, a.source_url
             FROM assets a
             JOIN library_roots r ON r.id = a.root_id
             WHERE a.id IN ({ph})"
        ))?;
        let rows = stmt.query_map(params_ref.as_slice(), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (id, rating, note, source_url) = row?;
            base.insert(id, (rating, note, source_url, Vec::new()));
        }

        let mut tag_stmt = conn.prepare(&format!(
            "SELECT at.asset_id, t.name
             FROM asset_tags at
             JOIN tags t ON t.id = at.tag_id
             WHERE at.asset_id IN ({ph})
             ORDER BY t.name ASC"
        ))?;
        let tag_rows = tag_stmt.query_map(params_ref.as_slice(), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for tr in tag_rows {
            let (aid, tname) = tr?;
            if let Some(entry) = base.get_mut(&aid) {
                entry.3.push(tname);
            }
        }
    }

    Ok(base
        .into_iter()
        .map(|(id, (rating, note, source_url, tags))| {
            (
                id,
                serde_json::json!({
                    "rating": rating,
                    "note": note,
                    "sourceUrl": source_url,
                    "tags": tags,
                }),
            )
        })
        .collect())
}

#[cfg(test)]
#[path = "asset_detail_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "asset_detail_tests2.rs"]
mod tests2;
