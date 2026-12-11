//! `tags` / `asset_tags`：标签体系（`tags.name` 大小写不敏感 `UNIQUE COLLATE NOCASE`）。

use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};

use super::migrate::now_ms;
use super::util::with_savepoint;

/// 一个标签及其使用统计。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagInfo {
    pub id: String,
    pub name: String,
    pub group_name: String,
    pub color: Option<String>,
    /// 关联的未进回收站素材数
    pub asset_count: i64,
}

/// 素材上的标签（检查器 chip）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagRef {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
}

/// 列出全部标签，按「使用次数降序 → 名称升序」排列（已过滤回收站）。
pub fn list_tags(conn: &Connection) -> MiaoResult<Vec<TagInfo>> {
    let mut stmt = conn.prepare(
        "SELECT t.id, t.name, t.group_name, t.color,
                (SELECT COUNT(*) FROM asset_tags at
                 JOIN assets a ON a.id = at.asset_id
                 WHERE at.tag_id = t.id AND a.is_trashed = 0)
         FROM tags t
         ORDER BY 5 DESC, t.name COLLATE NOCASE ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(TagInfo {
            id: r.get(0)?,
            name: r.get(1)?,
            group_name: r.get(2)?,
            color: r.get(3)?,
            asset_count: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// 统计「带至少一个标签」的素材数。
pub fn tagged_asset_count(conn: &Connection) -> MiaoResult<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(DISTINCT at.asset_id) FROM asset_tags at
         JOIN assets a ON a.id = at.asset_id WHERE a.is_trashed = 0",
        [],
        |r| r.get(0),
    )?)
}

/// 统计「没有任何标签」的素材数。
pub fn untagged_asset_count(conn: &Connection) -> MiaoResult<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM assets a
         WHERE a.is_trashed = 0
           AND NOT EXISTS (SELECT 1 FROM asset_tags at WHERE at.asset_id = a.id)",
        [],
        |r| r.get(0),
    )?)
}

/// 读取某个素材的全部标签（按名称升序）。
pub fn tags_of_asset(conn: &Connection, asset_id: &str) -> MiaoResult<Vec<TagRef>> {
    let mut stmt = conn.prepare(
        "SELECT t.id, t.name, t.color FROM asset_tags at
         JOIN tags t ON t.id = at.tag_id
         WHERE at.asset_id = ?1 ORDER BY t.name COLLATE NOCASE ASC",
    )?;
    let rows = stmt.query_map([asset_id], |r| {
        Ok(TagRef { id: r.get(0)?, name: r.get(1)?, color: r.get(2)? })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn asset_ids_with_tag(conn: &Connection, tag_id: &str) -> MiaoResult<Vec<String>> {
    let mut stmt = conn.prepare("SELECT asset_id FROM asset_tags WHERE tag_id = ?1")?;
    let rows = stmt.query_map([tag_id], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// 重命名标签（全局生效并同步刷新受影响素材 FTS 索引；重名拒绝静默合并）。
pub fn rename_tag(conn: &Connection, tag_id: &str, new_name: &str) -> MiaoResult<()> {
    let name = new_name.trim();
    if name.is_empty() {
        return Err(MiaoError::InvalidArgs("标签名不得为空".into()));
    }
    if let Ok(other) = conn.query_row(
        "SELECT id FROM tags WHERE name = ?1 AND id != ?2",
        params![name, tag_id],
        |r| r.get::<_, String>(0),
    ) {
        return Err(MiaoError::InvalidArgs(format!(
            "标签「{name}」已存在（id={other}），请用合并操作而不是重命名"
        )));
    }

    with_savepoint(conn, "sp_rename_tag", || {
        let n = conn.execute(
            "UPDATE tags SET name = ?2, updated_at = ?3 WHERE id = ?1",
            params![tag_id, name, now_ms()],
        )?;
        if n == 0 {
            return Err(MiaoError::AssetNotFound(format!("标签 {tag_id} 不存在")));
        }
        let affected_ids = asset_ids_with_tag(conn, tag_id)?;
        super::fts::refresh_for_assets(conn, &affected_ids)
    })
}

/// 删除标签（级联解除 `asset_tags` 并刷新受影响素材 FTS），返回解除关联的素材数。
pub fn delete_tag(conn: &Connection, tag_id: &str) -> MiaoResult<usize> {
    with_savepoint(conn, "sp_delete_tag", || {
        let affected_ids = asset_ids_with_tag(conn, tag_id)?;
        let n = conn.execute("DELETE FROM tags WHERE id = ?1", [tag_id])?;
        if n == 0 {
            return Err(MiaoError::AssetNotFound(format!("标签 {tag_id} 不存在")));
        }
        super::fts::refresh_for_assets(conn, &affected_ids)?;
        Ok(affected_ids.len())
    })
}

/// 按名字查找或创建标签（大小写不敏感复用，并发 UNIQUE 冲突时重查幂等）。
pub fn find_or_create(conn: &Connection, name: &str) -> MiaoResult<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(MiaoError::InvalidArgs("标签名不得为空".into()));
    }
    let lookup = || {
        conn.query_row(
            "SELECT id FROM tags WHERE name = ?1 COLLATE NOCASE",
            [trimmed],
            |r| r.get::<_, String>(0),
        )
        .ok()
    };
    if let Some(id) = lookup() {
        return Ok(id);
    }

    let id = super::ids::new_id();
    let now = now_ms();
    match conn.execute(
        "INSERT INTO tags (id, group_name, name, color, created_at, updated_at)
         VALUES (?1, '', ?2, NULL, ?3, ?3)",
        params![id, trimmed, now],
    ) {
        Ok(_) => Ok(id),
        Err(e) => lookup().ok_or_else(|| MiaoError::from(e)),
    }
}

/// 清理没有任何素材引用的孤儿标签，返回清理数量。
pub fn prune_orphan_tags(conn: &Connection) -> MiaoResult<usize> {
    Ok(conn.execute(
        "DELETE FROM tags WHERE NOT EXISTS (SELECT 1 FROM asset_tags at WHERE at.tag_id = tags.id)",
        [],
    )?)
}

#[cfg(test)]
#[path = "tags_tests.rs"]
mod tests;
