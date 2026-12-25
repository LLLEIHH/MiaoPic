//! `board_text_fts` 唯一写入口与白板文字全文检索（jieba 分词，rowid 严格对齐 `board_nodes.rowid`）。

use rusqlite::{params, Connection, OptionalExtension};

use crate::db::util::with_savepoint;
use crate::error::MiaoResult;

use super::{BoardNodeType, BoardTextHit};

/// 从节点 `props_json` 提取应进入 `board_text_fts` 的原始文本。
pub fn extract_node_text(node_type: BoardNodeType, props_json: &str) -> String {
    let Ok(serde_json::Value::Object(obj)) = serde_json::from_str::<serde_json::Value>(props_json) else {
        return String::new();
    };
    let get = |k: &str| obj.get(k).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());

    let mut parts = Vec::new();
    match node_type {
        BoardNodeType::Text => {
            if let Some(t) = get("title") { parts.push(t); }
            if let Some(b) = get("text").or_else(|| get("content")) { parts.push(b); }
        }
        BoardNodeType::Frame => {
            if let Some(t) = get("title").or_else(|| get("name")) { parts.push(t); }
        }
        BoardNodeType::Image => {
            if let Some(c) = get("caption") { parts.push(c); }
        }
    }
    parts.join(" ")
}

fn delete_fts_rowid(conn: &Connection, rowid: i64) -> MiaoResult<()> {
    conn.prepare_cached("DELETE FROM board_text_fts WHERE rowid = ?1")?
        .execute([rowid])?;
    Ok(())
}

/// 新建节点专用直插入口：跳过 `DELETE`，无文本时不触发任何 SQL。
pub fn insert_new_node_fts(
    conn: &Connection,
    node_rowid: i64,
    board_id: &str,
    node_id: &str,
    node_type: BoardNodeType,
    props_json: &str,
) -> MiaoResult<()> {
    let raw = extract_node_text(node_type, props_json);
    if raw.is_empty() {
        return Ok(());
    }
    if let Some(tokenized) = crate::search::fts::tokenize_for_index(&raw) {
        conn.prepare_cached(
            "INSERT INTO board_text_fts (rowid, node_id, board_id, content) VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(params![node_rowid, node_id, board_id, tokenized])?;
    }
    Ok(())
}

/// 已知 `board_nodes.rowid` 时按 `O(log N)` 主键同步单个节点 FTS 行。
pub fn sync_node_fts_with_rowid(
    conn: &Connection,
    node_rowid: i64,
    board_id: &str,
    node_id: &str,
    node_type: BoardNodeType,
    props_json: &str,
) -> MiaoResult<()> {
    delete_fts_rowid(conn, node_rowid)?;
    insert_new_node_fts(conn, node_rowid, board_id, node_id, node_type, props_json)
}

/// 同步单个节点在 `board_text_fts` 中的索引行。
pub fn sync_node_fts(
    conn: &Connection,
    board_id: &str,
    node_id: &str,
    node_type: BoardNodeType,
    props_json: &str,
) -> MiaoResult<()> {
    let node_rowid: Option<i64> = conn
        .prepare_cached("SELECT rowid FROM board_nodes WHERE id = ?1")?
        .query_row([node_id], |r| r.get(0))
        .optional()?;
    if let Some(rowid) = node_rowid {
        return sync_node_fts_with_rowid(conn, rowid, board_id, node_id, node_type, props_json);
    }
    conn.execute("DELETE FROM board_text_fts WHERE node_id = ?1", [node_id])?;
    let raw = extract_node_text(node_type, props_json);
    if !raw.is_empty() {
        if let Some(tokenized) = crate::search::fts::tokenize_for_index(&raw) {
            conn.execute(
                "INSERT INTO board_text_fts (node_id, board_id, content) VALUES (?1, ?2, ?3)",
                params![node_id, board_id, tokenized],
            )?;
        }
    }
    Ok(())
}

/// 按 `(board_id, node_id)` 精确删除单个节点的 FTS 行，防止跨白板误删。
pub fn delete_node_fts_in_board(conn: &Connection, board_id: &str, node_id: &str) -> MiaoResult<()> {
    let rowid: Option<i64> = conn
        .prepare_cached("SELECT rowid FROM board_nodes WHERE id = ?1 AND board_id = ?2")?
        .query_row(params![node_id, board_id], |r| r.get(0))
        .optional()?;
    if let Some(id) = rowid {
        delete_fts_rowid(conn, id)?;
    }
    Ok(())
}

/// 检查 `board_text_fts` 是否因 `VACUUM` 等导致首尾边界 `rowid <-> (node_id, board_id)` 失配或孤儿行（`O(log N)`）。
pub fn needs_rebuild(conn: &Connection) -> MiaoResult<bool> {
    let fts_min: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT rowid, node_id, board_id FROM board_text_fts ORDER BY rowid ASC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((min_rowid, min_nid, min_bid)) = fts_min else {
        // FTS 表为空时检查是否存在带可检索文本的白板节点（text / frame / 带 caption 的 image）
        let mut stmt = conn.prepare_cached(
            "SELECT type, props_json FROM board_nodes
             WHERE type IN ('text', 'frame') OR props_json LIKE '%caption%'",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let raw_type: String = r.get(0)?;
            let props: String = r.get(1)?;
            if let Ok(nt) = BoardNodeType::parse(&raw_type) {
                if !extract_node_text(nt, &props).is_empty() {
                    return Ok(true);
                }
            }
        }
        return Ok(false);
    };
    let check_matches = |rowid: i64, nid: &str, bid: &str| -> MiaoResult<bool> {
        Ok(conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM board_nodes WHERE rowid = ?1 AND id = ?2 AND board_id = ?3)",
            )?
            .query_row(params![rowid, nid, bid], |r| r.get(0))?)
    };
    if !check_matches(min_rowid, &min_nid, &min_bid)? {
        return Ok(true);
    }
    let fts_max: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT rowid, node_id, board_id FROM board_text_fts ORDER BY rowid DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((max_rowid, max_nid, max_bid)) = fts_max.filter(|(r, _, _)| *r != min_rowid) else {
        return Ok(false);
    };
    Ok(!check_matches(max_rowid, &max_nid, &max_bid)?)
}

/// 删除整张白板的全部 FTS 行（须在 `DELETE FROM boards` **之前**调用）。
pub fn delete_board_fts(conn: &Connection, board_id: &str) -> MiaoResult<()> {
    conn.execute(
        "DELETE FROM board_text_fts WHERE rowid IN (SELECT rowid FROM board_nodes WHERE board_id = ?1)",
        [board_id],
    )?;
    Ok(())
}

/// 重建整张 `board_text_fts` 索引，使每条记录的 `rowid` 严格对齐 `board_nodes.rowid`。
pub fn rebuild_board_fts(conn: &Connection) -> MiaoResult<usize> {
    let rows: Vec<(i64, String, String, String, String)> = {
        let mut stmt = conn.prepare("SELECT rowid, id, board_id, type, props_json FROM board_nodes")?;
        let list = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<Result<_, _>>()?;
        list
    };
    with_savepoint(conn, "board_fts_rebuild", || {
        conn.execute("DELETE FROM board_text_fts", [])?;
        let mut indexed = 0usize;
        for (rowid, node_id, board_id, raw_type, props_json) in &rows {
            if let Ok(node_type) = BoardNodeType::parse(raw_type) {
                if !extract_node_text(node_type, props_json).is_empty() {
                    insert_new_node_fts(conn, *rowid, board_id, node_id, node_type, props_json)?;
                    indexed += 1;
                }
            }
        }
        Ok(indexed)
    })
}

/// 检索白板文字注释与 Frame 标题（`B/` 白板定位用）。
pub fn search_board_text(
    conn: &Connection,
    query_text: &str,
    limit: Option<i64>,
) -> MiaoResult<Vec<BoardTextHit>> {
    let words: Vec<String> = query_text.split_whitespace().map(str::to_string).collect();
    if words.is_empty() {
        return Ok(Vec::new());
    }
    let Ok(match_expr) = crate::search::fts::build_match_expr(&words) else {
        return Ok(Vec::new());
    };
    let lim = limit.unwrap_or(50).clamp(1, 500);
    let mut stmt = conn.prepare(
        "SELECT b.id, b.name, n.id, n.type, n.props_json
         FROM board_text_fts f
         JOIN board_nodes n ON n.rowid = f.rowid
         JOIN boards b ON b.id = f.board_id
         WHERE board_text_fts MATCH ?1
         ORDER BY b.updated_at DESC, n.updated_at DESC
         LIMIT ?2",
    )?;
    let mut out = Vec::new();
    for row in stmt.query_map(params![match_expr, lim], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?))
    })? {
        let (board_id, board_name, node_id, raw_type, props_json) = row?;
        let node_type = BoardNodeType::parse(&raw_type)?;
        let content = extract_node_text(node_type, &props_json);
        out.push(BoardTextHit { board_id, board_name, node_id, node_type, content });
    }
    Ok(out)
}
