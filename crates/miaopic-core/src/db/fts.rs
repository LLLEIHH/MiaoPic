//! `assets_fts` 唯一写入口：jieba 分词 + `rowid` 对齐索引维护。
//!
//! `assets_fts.rowid` 严格绑定到对应 `assets.rowid`，使单行更新与删除走主键 B-Tree (`O(log N)`)。

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::MiaoResult;

use super::util::{in_placeholders, with_savepoint, SQL_IN_CHUNK};

fn tokenize_fields(file_name: &str, note: &str, tags_text: &str) -> (String, String, String) {
    (
        crate::search::fts::tokenize_for_index(file_name).unwrap_or_default(),
        crate::search::fts::tokenize_for_index(note).unwrap_or_default(),
        crate::search::fts::tokenize_for_index(tags_text).unwrap_or_default(),
    )
}

fn lookup_rowid(conn: &Connection, asset_id: &str) -> MiaoResult<Option<i64>> {
    Ok(conn
        .prepare_cached("SELECT rowid FROM assets WHERE id = ?1")?
        .query_row([asset_id], |r| r.get(0))
        .optional()?)
}

fn delete_by_rowid(conn: &Connection, rowid: i64) -> MiaoResult<()> {
    conn.prepare_cached("DELETE FROM assets_fts WHERE rowid = ?1")?
        .execute([rowid])?;
    Ok(())
}

/// 写入（或重建）一条素材的 FTS 行，并与 `assets.rowid` 严格对齐。
pub fn insert_row(
    conn: &Connection,
    asset_id: &str,
    file_name: &str,
    note: &str,
    tags_text: &str,
) -> MiaoResult<()> {
    if let Some(rowid) = lookup_rowid(conn, asset_id)? {
        delete_by_rowid(conn, rowid)?;
        insert_new_row(conn, rowid, asset_id, file_name, note, tags_text)
    } else {
        // 单元测试未先写 assets 表时的兜底分支
        conn.execute("DELETE FROM assets_fts WHERE asset_id = ?1", [asset_id])?;
        let (fn_tok, note_tok, tags_tok) = tokenize_fields(file_name, note, tags_text);
        conn.prepare_cached(
            "INSERT INTO assets_fts (asset_id, file_name, note, tags_text) VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(params![asset_id, fn_tok, note_tok, tags_tok])?;
        Ok(())
    }
}

/// 批量导入/全量重建专用直插入口：跳过 `DELETE`，直接以 `assets.rowid` 写入 `assets_fts`。
pub fn insert_new_row(
    conn: &Connection,
    asset_rowid: i64,
    asset_id: &str,
    file_name: &str,
    note: &str,
    tags_text: &str,
) -> MiaoResult<()> {
    let (fn_tok, note_tok, tags_tok) = tokenize_fields(file_name, note, tags_text);
    insert_new_row_tokenized(conn, asset_rowid, asset_id, &fn_tok, &note_tok, &tags_tok)
}

/// 写入已预分词的 FTS 新行（供并行导入流水线在事务外完成 jieba 分词后高速落库）。
pub fn insert_new_row_tokenized(
    conn: &Connection,
    asset_rowid: i64,
    asset_id: &str,
    fn_tok: &str,
    note_tok: &str,
    tags_tok: &str,
) -> MiaoResult<()> {
    conn.prepare_cached(
        "INSERT INTO assets_fts (rowid, asset_id, file_name, note, tags_text)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?
    .execute(params![asset_rowid, asset_id, fn_tok, note_tok, tags_tok])?;
    Ok(())
}

/// 按 `assets.rowid` 精确删除单条素材的 FTS 索引（须在 `DELETE FROM assets` 之前调用）。
pub fn delete_row(conn: &Connection, asset_id: &str) -> MiaoResult<()> {
    if let Some(rowid) = lookup_rowid(conn, asset_id)? {
        delete_by_rowid(conn, rowid)?;
    }
    Ok(())
}

/// 批量按 `assets.rowid` 删除多条素材的 FTS 索引（须在 `DELETE FROM assets` 之前调用）。
pub fn delete_rows(conn: &Connection, asset_ids: &[String]) -> MiaoResult<()> {
    for chunk in asset_ids.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(1, chunk.len());
        let binds: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        conn.execute(
            &format!(
                "DELETE FROM assets_fts WHERE rowid IN (SELECT rowid FROM assets WHERE id IN ({ph}))"
            ),
            binds.as_slice(),
        )?;
    }
    Ok(())
}

/// 按当前数据库中的 `assets` 与 `asset_tags` 刷新指定素材的 FTS 行。
pub fn refresh_for_assets(conn: &Connection, asset_ids: &[String]) -> MiaoResult<()> {
    for asset_id in asset_ids {
        let Some((rowid, file_name, note)): Option<(i64, String, String)> = conn
            .prepare_cached("SELECT rowid, file_name, note FROM assets WHERE id = ?1")?
            .query_row([asset_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?
        else {
            continue;
        };
        let tags_text: String = conn
            .prepare_cached(
                "SELECT COALESCE(GROUP_CONCAT(t.name, ' '), '')
                 FROM asset_tags at JOIN tags t ON t.id = at.tag_id
                 WHERE at.asset_id = ?1",
            )?
            .query_row([asset_id], |r| r.get(0))?;
        delete_by_rowid(conn, rowid)?;
        insert_new_row(conn, rowid, asset_id, &file_name, &note, &tags_text)?;
    }
    Ok(())
}

/// 用 `assets` + `asset_tags` 重建整张 FTS 索引（严格对齐 `assets_fts.rowid = assets.rowid`）。
pub fn rebuild_index(conn: &Connection) -> MiaoResult<usize> {
    // 先读全量再清空：避免 SELECT 游标未释放时写同一张表
    let rows: Vec<(i64, String, String, String, String)> = conn
        .prepare(
            "SELECT a.rowid, a.id, a.file_name, a.note,
                    COALESCE((SELECT GROUP_CONCAT(t.name, ' ')
                              FROM asset_tags at JOIN tags t ON t.id = at.tag_id
                              WHERE at.asset_id = a.id), '')
             FROM assets a",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
        .collect::<Result<Vec<_>, _>>()?;

    // 用 SAVEPOINT 保证原子性且兼容外层已开启的事务（如迁移 v2/v6）
    with_savepoint(conn, "fts_rebuild", || {
        conn.execute("DELETE FROM assets_fts", [])?;
        for (rowid, id, file_name, note, tags_text) in &rows {
            insert_new_row(conn, *rowid, id, file_name, note, tags_text)?;
        }
        Ok(rows.len())
    })
}

/// 索引当前覆盖的素材数。
pub fn indexed_count(conn: &Connection) -> MiaoResult<i64> {
    Ok(conn.query_row("SELECT COUNT(*) FROM assets_fts", [], |r| r.get(0))?)
}

/// 判断索引是否需要重建：快速对比 `assets` 与 `assets_fts` 行数并抽检首尾边界 `rowid <-> asset_id` 对齐，
/// 以 `O(log N)` 开销捕获缺失、孤儿或外部 `VACUUM` 导致的 rowid 错位，避免每次启动全表扫描。
pub fn needs_rebuild(conn: &Connection) -> MiaoResult<bool> {
    let assets: i64 = conn.query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0))?;
    if assets != indexed_count(conn)? {
        return Ok(true);
    }
    if assets == 0 {
        return Ok(false);
    }
    let asset_min: (i64, String) = conn.query_row(
        "SELECT rowid, id FROM assets ORDER BY rowid ASC LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let fts_min: (i64, String) = conn.query_row(
        "SELECT rowid, asset_id FROM assets_fts ORDER BY rowid ASC LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if asset_min != fts_min {
        return Ok(true);
    }
    if assets > 1 {
        let asset_max: (i64, String) = conn.query_row(
            "SELECT rowid, id FROM assets ORDER BY rowid DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let fts_max: (i64, String) = conn.query_row(
            "SELECT rowid, asset_id FROM assets_fts ORDER BY rowid DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if asset_max != fts_max {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
#[path = "fts_index_tests.rs"]
mod tests;
