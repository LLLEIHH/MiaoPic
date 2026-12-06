//! 素材详情查询与元信息写入（Step 1.1 右侧检查器）。
//!
//! ## 为什么与 `db/query.rs` 分开
//!
//! `query.rs` 负责**列表**查询（一个查询返回 N 条卡片），本文件负责
//! **单条详情**（一次返回一条，但字段多得多：主色调、所属文件夹、时间戳）。
//! 两者索引命中路径完全不同，混在一起会让文件超 400 行且职责不清。
//!
//! ## 详情为什么不复用 `AssetCard`
//!
//! 卡片只需要「够渲染」的字段（尺寸、哈希、名称）。检查器要展示
//! 文件大小、导入时间、mtime、所属文件夹列表、主色调色卡 ——
//! 全部塞进 `AssetCard` 会让列表查询每次都多 JOIN 几张表。
//!
//! 实测：3637 张卡片的列表查询 12ms；若每次带上 colors + folders
//! 的 JOIN，会退化到 40ms+，而列表根本用不到这些字段。

use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};

use super::migrate::now_ms;
use super::tags::TagRef;

/// 一条主色调记录（检查器的色卡）。
#[derive(Debug, Clone, PartialEq)]
pub struct PaletteSwatch {
    pub rank: i64,
    pub hex: String,
    pub lab_l: f64,
    pub lab_a: f64,
    pub lab_b: f64,
    /// 0.0 ~ 1.0 的占比
    pub ratio: f64,
}

/// 素材所属的文件夹（检查器的「所在分组」）。
#[derive(Debug, Clone, PartialEq)]
pub struct FolderRef {
    pub id: String,
    pub name: String,
}

/// 单个素材的完整详情（右侧检查器渲染所需）。
#[derive(Debug, Clone, PartialEq)]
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
    pub rating: i64,
    pub note: String,
    pub source_url: String,
    pub imported_at: i64,
    pub mtime_ms: i64,
    /// 原文件绝对路径（供 `asset-raw://` 与「在资源管理器中定位」）
    pub abs_path: String,
    /// 所在根目录的显示名
    pub root_name: String,
    /// 所属卷离线（素材自身或根目录标记，任一为真）
    pub is_offline: bool,
    /// 主色调，按 rank 升序（rank 0 为最主色）
    pub palettes: Vec<PaletteSwatch>,
    /// 所属文件夹（一图可多分组）
    pub folders: Vec<FolderRef>,
    /// 素材的标签（Step 1.3）
    pub tags: Vec<TagRef>,
}

/// 读取单个素材的详情。素材不存在时返回 `None`（而非报错）——
/// 「查一个已删除的素材」是正常竞态，不该当异常处理。
pub fn asset_detail(conn: &Connection, asset_id: &str) -> MiaoResult<Option<AssetDetail>> {
    let base = conn.query_row(
        "SELECT a.id, a.file_name, a.ext, a.file_hash, a.file_size,
                a.natural_width, a.natural_height, a.aspect_ratio,
                a.color_mode, a.bit_depth, a.rating, a.note, a.source_url,
                a.imported_at, a.mtime_ms, r.root_path, a.rel_path, r.name,
                CASE WHEN a.is_offline = 1 OR r.is_offline = 1 THEN 1 ELSE 0 END,
                a.icc_profile, a.hdr_type
         FROM assets a
         JOIN library_roots r ON r.id = a.root_id
         WHERE a.id = ?1",
        [asset_id],
        |r| {
            let root_path: String = r.get(15)?;
            let rel_path: String = r.get(16)?;
            let abs_path = if rel_path.is_empty() {
                root_path.clone()
            } else {
                format!("{}/{}", root_path.trim_end_matches(['/', '\\']), rel_path)
            };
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
                hdr_type: r.get::<_, String>(20).unwrap_or_else(|_| "none".to_string()),
                rating: r.get(10)?,
                note: r.get(11)?,
                source_url: r.get(12)?,
                imported_at: r.get(13)?,
                mtime_ms: r.get(14)?,
                abs_path,
                root_name: r.get(17)?,
                is_offline: r.get::<_, i64>(18)? == 1,
                palettes: Vec::new(),
                folders: Vec::new(),
                tags: Vec::new(),
            })
        },
    );

    let mut detail = match base {
        Ok(d) => d,
        // QueryReturnedNoRows 是「素材不存在」，不是错误
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
        Err(e) => return Err(MiaoError::DbMigration(e.to_string())),
    };

    detail.palettes = load_palettes(conn, asset_id)?;
    detail.folders = load_folders(conn, asset_id)?;
    detail.tags = super::tags::tags_of_asset(conn, asset_id)?;
    Ok(Some(detail))
}

fn load_palettes(conn: &Connection, asset_id: &str) -> MiaoResult<Vec<PaletteSwatch>> {
    let mut stmt = conn
        .prepare(
            "SELECT rank, hex, lab_l, lab_a, lab_b, ratio
             FROM asset_colors WHERE asset_id = ?1 ORDER BY rank ASC",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map([asset_id], |r| {
            Ok(PaletteSwatch {
                rank: r.get(0)?,
                hex: r.get(1)?,
                lab_l: r.get(2)?,
                lab_a: r.get(3)?,
                lab_b: r.get(4)?,
                ratio: r.get(5)?,
            })
        })
        .map_err(db_err)?;

    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(db_err)?);
    }
    Ok(out)
}

fn load_folders(conn: &Connection, asset_id: &str) -> MiaoResult<Vec<FolderRef>> {
    let mut stmt = conn
        .prepare(
            "SELECT f.id, f.name
             FROM asset_folders af
             JOIN folders f ON f.id = af.folder_id
             WHERE af.asset_id = ?1
             ORDER BY f.path ASC",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map([asset_id], |r| {
            Ok(FolderRef {
                id: r.get(0)?,
                name: r.get(1)?,
            })
        })
        .map_err(db_err)?;

    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(db_err)?);
    }
    Ok(out)
}

/// 元信息更新的增量补丁。
///
/// 全部字段都是 `Option`：`None` = 不改。这让「只打星标」这样的操作
/// 不需要先把整个记录读出来再写回（也就不会覆盖别人刚改的备注）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AssetMetaPatch {
    pub rating: Option<i64>,
    pub note: Option<String>,
    pub source_url: Option<String>,
    pub add_tags: Vec<String>,
    pub remove_tags: Vec<String>,
}

impl AssetMetaPatch {
    /// 是否为空（没有任何要改的）。空补丁直接跳过写库。
    pub fn is_empty(&self) -> bool {
        self.rating.is_none()
            && self.note.is_none()
            && self.source_url.is_none()
            && self.add_tags.is_empty()
            && self.remove_tags.is_empty()
    }
}

/// 批量更新素材元信息，返回实际更新的素材数。
///
/// ## 为什么用一条 SQL 批量更新而不是逐条
///
/// 多选 500 张打星标时，逐条 UPDATE 是 500 次往返（约 50ms）。
/// 用 `IN (...)` 一次搞定。素材 ID 是 ULID（26 字符定长、无引号风险），
/// 但**仍用参数绑定**而非字符串拼接 —— 拼接是 SQL 注入的入口，
/// 哪怕当前数据可信也不该开这个口子。
///
/// 做法：按数量动态生成占位符 `?2,?3,?4...`。
fn build_in_placeholders(count: usize, start: usize) -> String {
    (start..start + count)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// 写入元信息。`asset_ids` 为空时直接返回 0（不报错）。
pub fn update_meta(
    conn: &mut Connection,
    asset_ids: &[String],
    patch: &AssetMetaPatch,
) -> MiaoResult<usize> {
    if asset_ids.is_empty() || patch.is_empty() {
        return Ok(0);
    }

    // 星级越界直接拒绝，而不是静默夹紧 —— 越界说明前端传错了，
    // 静默修正会掩盖 bug（schema 也有 CHECK 兜底，但报错信息更早更清晰）
    if let Some(r) = patch.rating {
        if !(0..=5).contains(&r) {
            return Err(MiaoError::InvalidArgs(format!(
                "rating 必须在 0~5 之间，实际 {r}"
            )));
        }
    }

    let now = now_ms();
    let tx = conn.transaction().map_err(db_err)?;

    // ---- 1) rating / note / updated_at ----
    // 动态 SET 子句：只更新传入的字段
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
    // updated_at 总是更新
    bind.push(Box::new(now));
    sets.push(format!("updated_at = ?{}", bind.len()));

    let id_start = bind.len() + 1;
    let set_clause = sets.join(", ");
    let mut updated = 0usize;
    for chunk in asset_ids.chunks(400) {
        let placeholders = build_in_placeholders(chunk.len(), id_start);
        let sql = format!("UPDATE assets SET {set_clause} WHERE id IN ({placeholders})");
        let mut params_ref: Vec<&dyn rusqlite::ToSql> =
            Vec::with_capacity(bind.len() + chunk.len());
        for b in &bind {
            params_ref.push(b.as_ref());
        }
        for id in chunk {
            params_ref.push(id);
        }
        let mut stmt = tx.prepare(&sql).map_err(db_err)?;
        updated += stmt.execute(params_ref.as_slice()).map_err(db_err)?;
    }

    // ---- 2) 标签 ----
    let added = apply_tags(&tx, asset_ids, patch, now)?;

    // ---- 3) FTS 同步 ----
    // 备注或标签（新增/移除）变更后均须重建 FTS 行，否则全文检索残留旧词。
    if patch.note.is_some() || added > 0 || !patch.remove_tags.is_empty() {
        refresh_fts(&tx, asset_ids)?;
    }

    tx.commit().map_err(db_err)?;
    Ok(updated)
}

/// 写入/移除标签关联，返回新增的关联数。
///
/// 标签表 `tags.name` 有 `UNIQUE COLLATE NOCASE`，所以「先查后插」
/// 在同事务内是安全的；用 `INSERT OR IGNORE` 更省一次查询。
fn apply_tags(
    tx: &rusqlite::Transaction<'_>,
    asset_ids: &[String],
    patch: &AssetMetaPatch,
    now: i64,
) -> MiaoResult<usize> {
    if patch.add_tags.is_empty() && patch.remove_tags.is_empty() {
        return Ok(0);
    }

    let mut added = 0usize;

    for tag_name in &patch.add_tags {
        let name = tag_name.trim();
        if name.is_empty() {
            continue;
        }

        // 复用已有标签（大小写不敏感）；不存在则新建
        let existing: Option<String> = tx
            .query_row("SELECT id FROM tags WHERE name = ?1", [name], |r| r.get(0))
            .ok();
        let tag_id = match existing {
            Some(id) => id,
            None => {
                let id = crate::db::ids::new_id();
                tx.execute(
                    "INSERT INTO tags (id, group_name, name, color, created_at, updated_at)
                     VALUES (?1, '', ?2, NULL, ?3, ?3)",
                    params![id, name, now],
                )
                .map_err(db_err)?;
                id
            }
        };

        for asset_id in asset_ids {
            let n = tx
                .execute(
                    "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at)
                     VALUES (?1, ?2, ?3)",
                    params![asset_id, tag_id, now],
                )
                .map_err(db_err)?;
            added += n;
        }
    }

    for tag_name in &patch.remove_tags {
        let name = tag_name.trim();
        if name.is_empty() {
            continue;
        }
        // 先按名字查 tag_id，不存在就跳过（移除不存在的标签不是错误）
        let tag_id: Option<String> = tx
            .query_row("SELECT id FROM tags WHERE name = ?1", [name], |r| r.get(0))
            .ok();
        let Some(tag_id) = tag_id else { continue };

        for asset_id in asset_ids {
            tx.execute(
                "DELETE FROM asset_tags WHERE asset_id = ?1 AND tag_id = ?2",
                params![asset_id, tag_id],
            )
            .map_err(db_err)?;
        }
    }

    Ok(added)
}

/// 重建给定素材的 FTS 行。
///
/// Step 1.4 起统一委托给 [`super::fts::insert_row`] —— 它会先删后插，
/// 并用 jieba 切词。这里只负责把「原文」取出来（`assets.note` /
/// `assets.file_name` / 标签名），不再自己拼 SQL。
///
/// 为什么必须先删：`assets_fts` 没有唯一约束，重复插入会产生多行，
/// 表现为「同一个素材在搜索结果里出现两次」。
fn refresh_fts(tx: &rusqlite::Transaction<'_>, asset_ids: &[String]) -> MiaoResult<()> {
    for asset_id in asset_ids {
        // tags_text 用空格拼接，让分词器能正确切分多个标签
        let tags_text: String = tx
            .query_row(
                "SELECT COALESCE(GROUP_CONCAT(t.name, ' '), '')
                 FROM asset_tags at JOIN tags t ON t.id = at.tag_id
                 WHERE at.asset_id = ?1",
                [asset_id],
                |r| r.get(0),
            )
            .unwrap_or_default();

        let (file_name, note): (String, String) = tx
            .query_row(
                "SELECT file_name, note FROM assets WHERE id = ?1",
                [asset_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(db_err)?;

        super::fts::insert_row(tx, asset_id, &file_name, &note, &tags_text)?;
    }
    Ok(())
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}

#[cfg(test)]
#[path = "asset_detail_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "asset_detail_tests2.rs"]
mod tests2;
