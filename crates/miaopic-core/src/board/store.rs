//! 白板 SQLite 存储层：`boards` CRUD、`load_board` 与反向引用查询。
//!
//! 单事务增量落库实现在 [`super::patch`]（红线 8：按职责拆分）。

use rusqlite::{params, Connection, OptionalExtension};

use crate::db::ids::new_id;
use crate::db::migrate::now_ms;
use crate::error::{MiaoError, MiaoResult};

use super::fts::delete_board_fts;
use super::{BoardAssetRef, BoardBgStyle, BoardMeta, BoardNode, BoardNodeType, BoardSummary, Viewport};

pub use super::fts::search_board_text;
pub use super::patch::commit_patch;

type SummaryRow = (
    String,
    String,
    Option<String>,
    String,
    Option<String>,
    i64,
    i64,
    i64,
);

/// 创建一张新白板。
pub fn create_board(
    conn: &Connection,
    name: &str,
    folder_id: Option<&str>,
    bg_style: Option<BoardBgStyle>,
) -> MiaoResult<BoardMeta> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(MiaoError::InvalidArgs("白板名称不得为空".into()));
    }
    let bg = bg_style.unwrap_or_default();
    let id = new_id();
    let now = now_ms();

    conn.execute(
        "INSERT INTO boards
         (id, name, folder_id, viewport_x, viewport_y, viewport_zoom, bg_style, thumb_path, created_at, updated_at, hlc_ts)
         VALUES (?1, ?2, ?3, 0.0, 0.0, 1.0, ?4, NULL, ?5, ?5, '')",
        params![id, trimmed, folder_id, bg.as_str(), now],
    )
    .map_err(db_err)?;

    Ok(BoardMeta {
        id,
        name: trimmed.to_string(),
        folder_id: folder_id.map(str::to_string),
        viewport: Viewport::default(),
        bg_style: bg,
        thumb_path: None,
        created_at: now,
        updated_at: now,
    })
}

/// 列出白板摘要（按更新时间倒序；可按 `folder_id` 过滤）。
pub fn list_boards(conn: &Connection, folder_id: Option<&str>) -> MiaoResult<Vec<BoardSummary>> {
    let (sql, bind_folder) = match folder_id {
        Some(fid) => (
            "SELECT b.id, b.name, b.folder_id, b.bg_style, b.thumb_path, b.created_at, b.updated_at,
                    (SELECT COUNT(*) FROM board_nodes n WHERE n.board_id = b.id)
             FROM boards b
             WHERE b.folder_id = ?1
             ORDER BY b.updated_at DESC, b.id DESC",
            Some(fid),
        ),
        None => (
            "SELECT b.id, b.name, b.folder_id, b.bg_style, b.thumb_path, b.created_at, b.updated_at,
                    (SELECT COUNT(*) FROM board_nodes n WHERE n.board_id = b.id)
             FROM boards b
             ORDER BY b.updated_at DESC, b.id DESC",
            None,
        ),
    };

    let mut stmt = conn.prepare(sql).map_err(db_err)?;
    let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<SummaryRow> {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
            r.get(7)?,
        ))
    };

    let rows: Vec<SummaryRow> = match bind_folder {
        Some(fid) => stmt
            .query_map([fid], map_row)
            .map_err(db_err)?
            .collect::<Result<_, _>>()
            .map_err(db_err)?,
        None => stmt
            .query_map([], map_row)
            .map_err(db_err)?
            .collect::<Result<_, _>>()
            .map_err(db_err)?,
    };

    let mut out = Vec::with_capacity(rows.len());
    for (id, name, fid, bg_raw, thumb_path, created_at, updated_at, node_count) in rows {
        out.push(BoardSummary {
            id,
            name,
            folder_id: fid,
            bg_style: BoardBgStyle::parse(&bg_raw).unwrap_or_default(),
            node_count,
            thumb_path,
            created_at,
            updated_at,
        });
    }
    Ok(out)
}

/// 重命名白板。
pub fn rename_board(conn: &Connection, board_id: &str, new_name: &str) -> MiaoResult<()> {
    let trimmed = new_name.trim();
    if trimmed.is_empty() {
        return Err(MiaoError::InvalidArgs("白板名称不得为空".into()));
    }
    let now = now_ms();
    let affected = conn
        .execute(
            "UPDATE boards SET name = ?1, updated_at = ?2 WHERE id = ?3",
            params![trimmed, now, board_id],
        )
        .map_err(db_err)?;
    if affected == 0 {
        return Err(MiaoError::AssetNotFound(format!("白板 {board_id} 不存在")));
    }
    Ok(())
}

/// 删除白板（级联删除 `board_nodes` 并清理 `board_text_fts`）。
pub fn delete_board(conn: &mut Connection, board_id: &str) -> MiaoResult<()> {
    let tx = conn.transaction().map_err(db_err)?;
    delete_board_fts(&tx, board_id)?;
    let affected = tx
        .execute("DELETE FROM boards WHERE id = ?1", [board_id])
        .map_err(db_err)?;
    if affected == 0 {
        return Err(MiaoError::AssetNotFound(format!("白板 {board_id} 不存在")));
    }
    tx.commit().map_err(db_err)?;
    Ok(())
}

/// 加载白板元信息与全部节点（按 `z_index` 升序，附带关联素材元数据）。
pub fn load_board(conn: &Connection, board_id: &str) -> MiaoResult<(BoardMeta, Vec<BoardNode>)> {
    let meta = conn
        .query_row(
            "SELECT id, name, folder_id, viewport_x, viewport_y, viewport_zoom, bg_style, thumb_path, created_at, updated_at
             FROM boards WHERE id = ?1",
            [board_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, f64>(3)?,
                    r.get::<_, f64>(4)?,
                    r.get::<_, f64>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, i64>(8)?,
                    r.get::<_, i64>(9)?,
                ))
            },
        )
        .optional()
        .map_err(db_err)?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("白板 {board_id} 不存在")))?;

    let board = BoardMeta {
        id: meta.0,
        name: meta.1,
        folder_id: meta.2,
        viewport: Viewport {
            x: meta.3,
            y: meta.4,
            zoom: meta.5,
        },
        bg_style: BoardBgStyle::parse(&meta.6).unwrap_or_default(),
        thumb_path: meta.7,
        created_at: meta.8,
        updated_at: meta.9,
    };

    let mut stmt = conn
        .prepare(
            "SELECT n.id, n.board_id, n.parent_id, n.type, n.asset_id,
                    n.x, n.y, n.width, n.height, n.rotation, n.z_index, n.props_json, n.updated_at,
                    a.file_name, a.ext, a.file_hash, a.natural_width, a.natural_height,
                    r.root_path, a.rel_path,
                    CASE WHEN a.is_offline = 1 OR r.is_offline = 1 THEN 1 ELSE 0 END,
                    a.is_trashed
             FROM board_nodes n
             LEFT JOIN assets a ON a.id = n.asset_id
             LEFT JOIN library_roots r ON r.id = a.root_id
             WHERE n.board_id = ?1
             ORDER BY n.z_index ASC, n.id ASC",
        )
        .map_err(db_err)?;

    let mapped = stmt
        .query_map([board_id], |r| {
            let asset_file_name: Option<String> = r.get(13)?;
            let asset = if let Some(file_name) = asset_file_name {
                let root: String = r.get::<_, Option<String>>(18)?.unwrap_or_default();
                let rel: String = r.get::<_, Option<String>>(19)?.unwrap_or_default();
                let abs_path = if rel.is_empty() {
                    root
                } else {
                    format!("{}/{}", root.trim_end_matches(['/', '\\']), rel)
                };
                Some(BoardAssetRef {
                    file_name,
                    ext: r.get::<_, Option<String>>(14)?.unwrap_or_default(),
                    file_hash: r.get::<_, Option<String>>(15)?.unwrap_or_default(),
                    natural_width: r.get::<_, Option<i64>>(16)?.unwrap_or(0),
                    natural_height: r.get::<_, Option<i64>>(17)?.unwrap_or(0),
                    abs_path,
                    is_offline: r.get::<_, Option<i64>>(20)?.unwrap_or(0) != 0,
                    is_trashed: r.get::<_, Option<i64>>(21)?.unwrap_or(0) != 0,
                })
            } else {
                None
            };

            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, f64>(5)?,
                r.get::<_, f64>(6)?,
                r.get::<_, f64>(7)?,
                r.get::<_, f64>(8)?,
                r.get::<_, f64>(9)?,
                r.get::<_, String>(10)?,
                r.get::<_, String>(11)?,
                r.get::<_, i64>(12)?,
                asset,
            ))
        })
        .map_err(db_err)?;

    let mut nodes = Vec::new();
    for row in mapped {
        let r = row.map_err(db_err)?;
        nodes.push(BoardNode {
            id: r.0,
            board_id: r.1,
            parent_id: r.2,
            node_type: BoardNodeType::parse(&r.3)?,
            asset_id: r.4,
            x: r.5,
            y: r.6,
            width: r.7,
            height: r.8,
            rotation: r.9,
            z_index: r.10,
            props_json: r.11,
            updated_at: r.12,
            asset: r.13,
        });
    }
    Ok((board, nodes))
}

/// 查询引用了任意指定素材的白板 ID 列表（供 `asset:remove` 反向引用提示，按 400 分片防止超出 SQLite 参数上限）。
pub fn referenced_boards_for_assets(
    conn: &Connection,
    asset_ids: &[String],
) -> MiaoResult<Vec<String>> {
    if asset_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut unique = std::collections::BTreeSet::new();
    for chunk in asset_ids.chunks(400) {
        let placeholders = (1..=chunk.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let binds: Vec<&dyn rusqlite::ToSql> = chunk
            .iter()
            .map(|id| id as &dyn rusqlite::ToSql)
            .collect();

        let mut stmt = conn
            .prepare(&format!(
                "SELECT DISTINCT board_id FROM board_nodes
                 WHERE asset_id IN ({placeholders})"
            ))
            .map_err(db_err)?;

        let rows = stmt
            .query_map(binds.as_slice(), |r| r.get::<_, String>(0))
            .map_err(db_err)?;

        for r in rows {
            unique.insert(r.map_err(db_err)?);
        }
    }
    Ok(unique.into_iter().collect())
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}
