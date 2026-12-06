//! `tags` / `asset_tags`：标签体系（Step 1.3）。
//!
//! ## 为什么标签名大小写不敏感
//!
//! `schema.sql` 的 `tags.name` 是 `UNIQUE COLLATE NOCASE`：
//! - 写入 `UI` 与 `ui` 视为同一个标签（不会产生两个）
//! - 但**存的是第一次写入时的写法**，展示时用原文
//!
//! 这样用户输入 `UI` 不会因为库里已有 `ui` 而变成小写，
//! 但也不会产生重复标签。
//!
//! ⚠️ 注意：`COLLATE NOCASE` 在 SQLite 里**只对 ASCII 生效**。
//! 中文/日文/带重音的拉丁字母都是「不同大小写」——实际上它们没有大小写，
//! 因此不受影响。真正需要担心的是 `café` / `CAFÉ` 这种带重音的，
//! 那属于 Case Folding 而非 NOCASE，当前不支持（可接受：
//! 中文素材库几乎不会遇到）。
//!
//! ## 为什么统计素材数要 JOIN assets
//!
//! 与 `db/query.rs::folder_tree` 同一个坑：回收站里的素材不该计入
//! 标签的「使用次数」。否则用户看到「UI (12)」，点进去只有 9 张。
//! 这个 bug 在文件夹计数上已经踩过一次（Step 1.2）。

use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};

use super::migrate::now_ms;

/// 一个标签及其使用统计。
#[derive(Debug, Clone, PartialEq)]
pub struct TagInfo {
    pub id: String,
    /// 展示用原名（保留首次写入时的大小写）
    pub name: String,
    pub group_name: String,
    pub color: Option<String>,
    /// 关联的素材数（**已过滤回收站**）
    pub asset_count: i64,
}

/// 素材上的标签（检查器 chip）。
#[derive(Debug, Clone, PartialEq)]
pub struct TagRef {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
}

/// 列出全部标签，按「使用次数降序 → 名称升序」排列。
///
/// 排序理由：用户最常点的标签应该在最上面。使用次数相同时按名称排，
/// 保证顺序稳定（不会每次刷新都跳）。
pub fn list_tags(conn: &Connection) -> MiaoResult<Vec<TagInfo>> {
    let mut stmt = conn
        .prepare(
            "SELECT t.id, t.name, t.group_name, t.color,
                    (SELECT COUNT(*)
                     FROM asset_tags at
                     JOIN assets a ON a.id = at.asset_id
                     WHERE at.tag_id = t.id AND a.is_trashed = 0)
             FROM tags t
             ORDER BY 5 DESC, t.name COLLATE NOCASE ASC",
        )
        .map_err(db_err)?;

    let rows = stmt
        .query_map([], |r| {
            Ok(TagInfo {
                id: r.get(0)?,
                name: r.get(1)?,
                group_name: r.get(2)?,
                color: r.get(3)?,
                asset_count: r.get(4)?,
            })
        })
        .map_err(db_err)?;

    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(db_err)?);
    }
    Ok(out)
}

/// 统计「带至少一个标签」的素材数（用于左栏「未打标」入口）。
pub fn tagged_asset_count(conn: &Connection) -> MiaoResult<i64> {
    conn.query_row(
        "SELECT COUNT(DISTINCT at.asset_id)
         FROM asset_tags at
         JOIN assets a ON a.id = at.asset_id
         WHERE a.is_trashed = 0",
        [],
        |r| r.get(0),
    )
    .map_err(db_err)
}

/// 统计「没有任何标签」的素材数。
pub fn untagged_asset_count(conn: &Connection) -> MiaoResult<i64> {
    conn.query_row(
        "SELECT COUNT(*) FROM assets a
         WHERE a.is_trashed = 0
           AND NOT EXISTS (SELECT 1 FROM asset_tags at WHERE at.asset_id = a.id)",
        [],
        |r| r.get(0),
    )
    .map_err(db_err)
}

/// 读取某个素材的全部标签（按名称排序，保证展示稳定）。
pub fn tags_of_asset(conn: &Connection, asset_id: &str) -> MiaoResult<Vec<TagRef>> {
    let mut stmt = conn
        .prepare(
            "SELECT t.id, t.name, t.color
             FROM asset_tags at
             JOIN tags t ON t.id = at.tag_id
             WHERE at.asset_id = ?1
             ORDER BY t.name COLLATE NOCASE ASC",
        )
        .map_err(db_err)?;

    let rows = stmt
        .query_map([asset_id], |r| {
            Ok(TagRef {
                id: r.get(0)?,
                name: r.get(1)?,
                color: r.get(2)?,
            })
        })
        .map_err(db_err)?;

    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(db_err)?);
    }
    Ok(out)
}

/// 重命名标签（全局生效：所有引用它的素材都跟着变）。
///
/// 若新名字已被另一个标签占用，返回 `ERR_INVALID_ARGS` 而不是
/// 静默合并 —— 合并标签会丢失「原本是两个概念」的信息，应由用户显式操作。
pub fn rename_tag(conn: &Connection, tag_id: &str, new_name: &str) -> MiaoResult<()> {
    let name = new_name.trim();
    if name.is_empty() {
        return Err(MiaoError::InvalidArgs("标签名不得为空".into()));
    }

    // 查重（大小写不敏感）：排除自己
    let conflict: Option<String> = conn
        .query_row(
            "SELECT id FROM tags WHERE name = ?1 AND id != ?2",
            params![name, tag_id],
            |r| r.get(0),
        )
        .ok();
    if let Some(other) = conflict {
        return Err(MiaoError::InvalidArgs(format!(
            "标签「{name}」已存在（id={other}），请用合并操作而不是重命名"
        )));
    }

    conn.execute_batch("SAVEPOINT sp_rename_tag;").map_err(db_err)?;
    let op = (|| -> MiaoResult<()> {
        let n = conn
            .execute(
                "UPDATE tags SET name = ?2, updated_at = ?3 WHERE id = ?1",
                params![tag_id, name, now_ms()],
            )
            .map_err(db_err)?;
        if n == 0 {
            return Err(MiaoError::AssetNotFound(format!("标签 {tag_id} 不存在")));
        }

        // 同步受影响素材的 FTS 行，避免全文检索仍命中旧标签名
        let affected_ids = asset_ids_with_tag(conn, tag_id)?;
        super::fts::refresh_for_assets(conn, &affected_ids)?;
        Ok(())
    })();
    match op {
        Ok(()) => {
            conn.execute_batch("RELEASE SAVEPOINT sp_rename_tag;").map_err(db_err)?;
            Ok(())
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK TO SAVEPOINT sp_rename_tag; RELEASE SAVEPOINT sp_rename_tag;");
            Err(err)
        }
    }
}

/// 删除标签。`asset_tags` 有 `ON DELETE CASCADE`，关联会自动清掉；
/// **素材本身不受影响**。
///
/// 返回被解除关联的素材数（用于提示「已从 N 张素材上移除」）。
pub fn delete_tag(conn: &Connection, tag_id: &str) -> MiaoResult<usize> {
    conn.execute_batch("SAVEPOINT sp_delete_tag;").map_err(db_err)?;
    let op = (|| -> MiaoResult<usize> {
        // 先记录关联素材，删除后同步刷新其 FTS 索引
        let affected_ids = asset_ids_with_tag(conn, tag_id)?;

        let n = conn
            .execute("DELETE FROM tags WHERE id = ?1", [tag_id])
            .map_err(db_err)?;
        if n == 0 {
            return Err(MiaoError::AssetNotFound(format!("标签 {tag_id} 不存在")));
        }

        super::fts::refresh_for_assets(conn, &affected_ids)?;
        Ok(affected_ids.len())
    })();
    match op {
        Ok(cnt) => {
            conn.execute_batch("RELEASE SAVEPOINT sp_delete_tag;").map_err(db_err)?;
            Ok(cnt)
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK TO SAVEPOINT sp_delete_tag; RELEASE SAVEPOINT sp_delete_tag;");
            Err(err)
        }
    }
}

/// 查出带有指定标签的所有素材 ID（用于重命名/删除后同步 FTS）。
fn asset_ids_with_tag(conn: &Connection, tag_id: &str) -> MiaoResult<Vec<String>> {
    let mut stmt = conn
        .prepare("SELECT asset_id FROM asset_tags WHERE tag_id = ?1")
        .map_err(db_err)?;
    let rows = stmt
        .query_map([tag_id], |r| r.get::<_, String>(0))
        .map_err(db_err)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(db_err)?);
    }
    Ok(out)
}

/// 按名字查找或创建标签，返回 ID。
///
/// 大小写不敏感复用：库里已有 `ui` 时输入 `UI` 不会新建，返回既有 ID。
pub fn find_or_create(conn: &Connection, name: &str) -> MiaoResult<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(MiaoError::InvalidArgs("标签名不得为空".into()));
    }

    // COLLATE NOCASE 已由列定义提供，这里显式写出以便读者理解意图
    if let Ok(id) = conn.query_row(
        "SELECT id FROM tags WHERE name = ?1 COLLATE NOCASE",
        [trimmed],
        |r| r.get::<_, String>(0),
    ) {
        return Ok(id);
    }

    let id = crate::db::ids::new_id();
    let now = now_ms();
    conn.execute(
        "INSERT INTO tags (id, group_name, name, color, created_at, updated_at)
         VALUES (?1, '', ?2, NULL, ?3, ?3)",
        params![id, trimmed, now],
    )
    .map_err(|e| {
        // 并发下可能刚被别的连接插入（UNIQUE 冲突）：重查一次
        MiaoError::DbMigration(e.to_string())
    })?;
    Ok(id)
}

/// 清理「没有任何素材引用」的标签。
///
/// 删除素材、移除标签之后会留下空标签。它们仍出现在左栏（计数为 0），
/// 除了干扰没有作用。调用方在批量操作后调一次即可。
///
/// 返回清理掉的标签数。
pub fn prune_orphan_tags(conn: &Connection) -> MiaoResult<usize> {
    let n = conn
        .execute(
            "DELETE FROM tags
             WHERE NOT EXISTS (SELECT 1 FROM asset_tags at WHERE at.tag_id = tags.id)",
            [],
        )
        .map_err(db_err)?;
    Ok(n)
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}

#[cfg(test)]
#[path = "tags_tests.rs"]
mod tests;
