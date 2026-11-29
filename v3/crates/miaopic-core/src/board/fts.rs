//! `board_text_fts` 唯一写入口与白板文字全文检索（Step 1.6）。
//!
//! 严格沿用 `db/fts.rs` 的分词纪律：
//! - 写入与查询两侧都走 `crate::search::fts`（jieba 分词）
//! - `board_text_fts.content` 仅作分词索引，展示原文始终从 `board_nodes.props_json` 读取
//! - 每次更新先 `DELETE` 再 `INSERT`，避免 FTS5 虚拟表重复行

use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};

use super::{BoardNodeType, BoardTextHit};

/// 从节点 `props_json` 提取应进入 `board_text_fts` 的原始文本。
///
/// - `text` 节点：优先 `text` / `content`，可选附带 `title`
/// - `frame` 节点：`title` / `name`
/// - `image` 节点：可选 `caption`
pub fn extract_node_text(node_type: BoardNodeType, props_json: &str) -> String {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(props_json) else {
        return String::new();
    };
    let Some(obj) = val.as_object() else {
        return String::new();
    };

    let get_str = |k: &str| -> Option<&str> {
        obj.get(k)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };

    let mut parts: Vec<&str> = Vec::new();
    match node_type {
        BoardNodeType::Text => {
            if let Some(t) = get_str("title") {
                parts.push(t);
            }
            if let Some(body) = get_str("text").or_else(|| get_str("content")) {
                parts.push(body);
            }
        }
        BoardNodeType::Frame => {
            if let Some(t) = get_str("title").or_else(|| get_str("name")) {
                parts.push(t);
            }
        }
        BoardNodeType::Image => {
            if let Some(c) = get_str("caption") {
                parts.push(c);
            }
        }
    }
    parts.join(" ")
}

/// 同步单个节点在 `board_text_fts` 中的索引行（先删后插）。
pub fn sync_node_fts(
    conn: &Connection,
    board_id: &str,
    node_id: &str,
    node_type: BoardNodeType,
    props_json: &str,
) -> MiaoResult<()> {
    delete_node_fts(conn, node_id)?;

    let raw = extract_node_text(node_type, props_json);
    if raw.is_empty() {
        return Ok(());
    }

    if let Some(tokenized) = crate::search::fts::tokenize_for_index(&raw) {
        conn.execute(
            "INSERT INTO board_text_fts (node_id, board_id, content) VALUES (?1, ?2, ?3)",
            params![node_id, board_id, tokenized],
        )
        .map_err(db_err)?;
    }
    Ok(())
}

/// 删除单个节点的 FTS 行。
pub fn delete_node_fts(conn: &Connection, node_id: &str) -> MiaoResult<()> {
    conn.execute("DELETE FROM board_text_fts WHERE node_id = ?1", [node_id])
        .map_err(db_err)?;
    Ok(())
}

/// 删除整张白板的全部 FTS 行。
pub fn delete_board_fts(conn: &Connection, board_id: &str) -> MiaoResult<()> {
    conn.execute("DELETE FROM board_text_fts WHERE board_id = ?1", [board_id])
        .map_err(db_err)?;
    Ok(())
}

/// 检索白板文字注释与 Frame 标题（`B/` 白板定位用）。
pub fn search_board_text(
    conn: &Connection,
    query_text: &str,
    limit: Option<i64>,
) -> MiaoResult<Vec<BoardTextHit>> {
    let trimmed = query_text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let words: Vec<String> = trimmed.split_whitespace().map(str::to_string).collect();
    let Ok(match_expr) = crate::search::fts::build_match_expr(&words) else {
        return Ok(Vec::new());
    };

    let lim = limit.unwrap_or(50).clamp(1, 500);
    let mut stmt = conn
        .prepare(
            "SELECT b.id, b.name, n.id, n.type, n.props_json
             FROM board_text_fts f
             JOIN board_nodes n ON n.id = f.node_id
             JOIN boards b ON b.id = f.board_id
             WHERE board_text_fts MATCH ?1
             ORDER BY b.updated_at DESC, n.updated_at DESC
             LIMIT ?2",
        )
        .map_err(db_err)?;

    let rows = stmt
        .query_map(params![match_expr, lim], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })
        .map_err(db_err)?;

    let mut out = Vec::new();
    for row in rows {
        let (board_id, board_name, node_id, raw_type, props_json) = row.map_err(db_err)?;
        let node_type = BoardNodeType::parse(&raw_type)?;
        let content = extract_node_text(node_type, &props_json);
        out.push(BoardTextHit {
            board_id,
            board_name,
            node_id,
            node_type,
            content,
        });
    }
    Ok(out)
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}
