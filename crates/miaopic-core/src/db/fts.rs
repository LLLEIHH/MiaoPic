//! `assets_fts` 写入口：jieba 分词 + 索引重建（Step 1.4）。
//!
//! ## 为什么必须集中
//!
//! 接入 jieba 之前，`assets_fts` 在**五个地方**被写入（Eagle 导入、
//! 通用导入、目录监听、剪贴板、备注更新），每一处都自己拼
//! `INSERT INTO assets_fts (...)`。这在「分词」成为必要条件后立刻
//! 变成陷阱：漏改任何一处，该来源的素材就**永远搜不到**，而且
//! 症状极隐蔽（导入看起来成功、列表也正常，只是搜不出来）。
//!
//! 因此本模块是 `assets_fts` 的**唯一写入口**。任何新增的素材来源
//! 都必须调 [`insert_row`]，不允许自己拼 SQL。
//!
//! ## 表语义变了：从「文本副本」变成「纯索引」
//!
//! 存入列里的是**jieba 切好的 token 串**（`"赛博朋克 风格"`），
//! 不是原文。这意味着：
//!
//! - 读原文请查 `assets` 表，**不要** `SELECT note FROM assets_fts`
//! - 原文由 `assets.note` / `assets.file_name` / `tags.name` 保证
//!
//! 为什么不做成「原文列 + 分词列」双份：FTS5 会给**每一列**都建索引，
//! 保留原文列等于把整段原文再索引一遍（那些 token 永远匹配不上，
//! 因为查询侧也切了词），纯属浪费索引体积。

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{MiaoError, MiaoResult};

/// 写入（或重建）一条素材的 FTS 行，并与 `assets.rowid` 严格对齐。
///
/// `file_name` / `note` / `tags_text` 传**原文**，本函数负责分别分词并
/// 写入各自对应的列 —— 既支持 FTS5 默认全列 `MATCH`，又避免文件名末尾与
/// 备注开头相邻产生跨列虚假短语命中。
///
/// ## `O(log N)` 删改设计
///
/// `assets_fts.rowid` 严格绑定到对应 `assets.rowid`，因此更新与删除均走
/// FTS5 主键 B-Tree (`WHERE rowid = ?1`)，彻底消除按 `UNINDEXED asset_id`
/// 删除导致的全表扫描（`O(N²)`）。
pub fn insert_row(
    conn: &Connection,
    asset_id: &str,
    file_name: &str,
    note: &str,
    tags_text: &str,
) -> MiaoResult<()> {
    let asset_rowid: Option<i64> = conn
        .prepare_cached("SELECT rowid FROM assets WHERE id = ?1")
        .map_err(db_err)?
        .query_row([asset_id], |r| r.get(0))
        .optional()
        .map_err(db_err)?;

    if let Some(rowid) = asset_rowid {
        conn.prepare_cached("DELETE FROM assets_fts WHERE rowid = ?1")
            .map_err(db_err)?
            .execute([rowid])
            .map_err(db_err)?;
        insert_new_row(conn, rowid, asset_id, file_name, note, tags_text)
    } else {
        // 极端单元测试未先写 assets 表时的兜底分支
        conn.execute("DELETE FROM assets_fts WHERE asset_id = ?1", [asset_id])
            .map_err(db_err)?;
        let fn_tok = crate::search::fts::tokenize_for_index(file_name).unwrap_or_default();
        let note_tok = crate::search::fts::tokenize_for_index(note).unwrap_or_default();
        let tags_tok = crate::search::fts::tokenize_for_index(tags_text).unwrap_or_default();
        conn.prepare_cached(
            "INSERT INTO assets_fts (asset_id, file_name, note, tags_text)
             VALUES (?1, ?2, ?3, ?4)",
        )
        .map_err(db_err)?
        .execute(params![asset_id, fn_tok, note_tok, tags_tok])
        .map_err(db_err)?;
        Ok(())
    }
}

/// 批量导入/全量重建专用直插入口：跳过 `DELETE`，直接以 `assets.rowid` 写入 `assets_fts`。
///
/// 调用方必须确保 `asset_rowid` 是新插入的 `assets.rowid`（通常取 `conn.last_insert_rowid()`），
/// 且该 `rowid` 尚不存在于 `assets_fts`。
pub fn insert_new_row(
    conn: &Connection,
    asset_rowid: i64,
    asset_id: &str,
    file_name: &str,
    note: &str,
    tags_text: &str,
) -> MiaoResult<()> {
    let fn_tok = crate::search::fts::tokenize_for_index(file_name).unwrap_or_default();
    let note_tok = crate::search::fts::tokenize_for_index(note).unwrap_or_default();
    let tags_tok = crate::search::fts::tokenize_for_index(tags_text).unwrap_or_default();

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
    )
    .map_err(db_err)?
    .execute(params![asset_rowid, asset_id, fn_tok, note_tok, tags_tok])
    .map_err(db_err)?;

    Ok(())
}

/// 按 `assets.rowid` 精确删除单条素材的 FTS 索引（`O(log N)`）。
///
/// **调用顺序约束**：必须在 `DELETE FROM assets WHERE id = ?1` **之前**调用，
/// 以便通过 `assets(id)` 主键索引定位 `rowid`。
pub fn delete_row(conn: &Connection, asset_id: &str) -> MiaoResult<()> {
    let asset_rowid: Option<i64> = conn
        .prepare_cached("SELECT rowid FROM assets WHERE id = ?1")
        .map_err(db_err)?
        .query_row([asset_id], |r| r.get(0))
        .optional()
        .map_err(db_err)?;

    if let Some(rowid) = asset_rowid {
        conn.prepare_cached("DELETE FROM assets_fts WHERE rowid = ?1")
            .map_err(db_err)?
            .execute([rowid])
            .map_err(db_err)?;
    }
    Ok(())
}

/// 批量按 `assets.rowid` 删除多条素材的 FTS 索引（按 400 分片防超 SQLite 参数上限）。
///
/// **调用顺序约束**：必须在 `DELETE FROM assets` **之前**调用。
pub fn delete_rows(conn: &Connection, asset_ids: &[String]) -> MiaoResult<()> {
    if asset_ids.is_empty() {
        return Ok(());
    }
    for chunk in asset_ids.chunks(400) {
        let ph = (1..=chunk.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let binds: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        conn.execute(
            &format!(
                "DELETE FROM assets_fts WHERE rowid IN (SELECT rowid FROM assets WHERE id IN ({ph}))"
            ),
            binds.as_slice(),
        )
        .map_err(db_err)?;
    }
    Ok(())
}

/// 按当前数据库中的 `assets` 与 `asset_tags` 刷新指定素材的 FTS 行。
///
/// 供标签重命名 / 删除等批量间接变更复用，保证 `assets_fts` 与源表一致。
pub fn refresh_for_assets(conn: &Connection, asset_ids: &[String]) -> MiaoResult<()> {
    for asset_id in asset_ids {
        let row: Option<(i64, String, String)> = conn
            .prepare_cached("SELECT rowid, file_name, note FROM assets WHERE id = ?1")
            .map_err(db_err)?
            .query_row([asset_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()
            .map_err(db_err)?;

        let Some((rowid, file_name, note)) = row else {
            continue;
        };

        let tags_text: String = conn
            .prepare_cached(
                "SELECT COALESCE(GROUP_CONCAT(t.name, ' '), '')
                 FROM asset_tags at JOIN tags t ON t.id = at.tag_id
                 WHERE at.asset_id = ?1",
            )
            .map_err(db_err)?
            .query_row([asset_id], |r| r.get(0))
            .map_err(db_err)?;

        conn.prepare_cached("DELETE FROM assets_fts WHERE rowid = ?1")
            .map_err(db_err)?
            .execute([rowid])
            .map_err(db_err)?;
        insert_new_row(conn, rowid, asset_id, &file_name, &note, &tags_text)?;
    }
    Ok(())
}

/// 用 `assets` + `assets_tags` 的当前内容重建整张 FTS 索引（严格对齐 `assets_fts.rowid = assets.rowid`）。
///
/// ## 什么时候要跑
///
/// 1. **迁移 v2**：旧索引是整串 token，新查询切了词，永远匹配不上
/// 2. **迁移 v6**：将历史库 `assets_fts.rowid` 严格对齐到 `assets.rowid`
/// 3. 将来若调整分词策略（换词典、改 Search/Default 模式），同样要重跑
///
/// ## 为什么不是「就地 UPDATE」
///
/// 重建比增量简单且可验证：清空 + 全量重写后，行数必然等于素材数，
/// 可以直接断言。增量更新需要追踪「哪些素材的备注/标签变过」，
/// 一个漏记就意味着永久搜不到。
///
/// 实测 3,637 条素材的整库重建约 1.2 秒（含 jieba 首次初始化 400ms）。
pub fn rebuild_index(conn: &Connection) -> MiaoResult<usize> {
    // 先读全量再清空：SQLite 不允许在 SELECT 的游标未释放时写同一张表
    let rows: Vec<(i64, String, String, String, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT a.rowid, a.id, a.file_name, a.note,
                        COALESCE((SELECT GROUP_CONCAT(t.name, ' ')
                                  FROM asset_tags at JOIN tags t ON t.id = at.tag_id
                                  WHERE at.asset_id = a.id), '')
                 FROM assets a",
            )
            .map_err(db_err)?;

        let mapped = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .map_err(db_err)?;

        let mut out = Vec::new();
        for row in mapped {
            out.push(row.map_err(db_err)?);
        }
        out
    };

    // 用 SAVEPOINT 保证原子性且兼容外层已开启的事务（如迁移 v2/v6）：
    // 失败时整批回滚，不会留下被 DELETE 清空的半残索引。
    conn.execute_batch("SAVEPOINT fts_rebuild")
        .map_err(db_err)?;

    let res: MiaoResult<usize> = (|| {
        conn.execute("DELETE FROM assets_fts", []).map_err(db_err)?;

        let mut n = 0usize;
        for (rowid, id, file_name, note, tags_text) in &rows {
            insert_new_row(conn, *rowid, id, file_name, note, tags_text)?;
            n += 1;
        }
        Ok(n)
    })();

    match res {
        Ok(n) => {
            conn.execute_batch("RELEASE SAVEPOINT fts_rebuild")
                .map_err(db_err)?;
            Ok(n)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK TO SAVEPOINT fts_rebuild; RELEASE SAVEPOINT fts_rebuild");
            Err(e)
        }
    }
}

/// 索引当前覆盖的素材数（自检用：应等于 `assets` 表行数）。
pub fn indexed_count(conn: &Connection) -> MiaoResult<i64> {
    conn.query_row("SELECT COUNT(*) FROM assets_fts", [], |r| r.get(0))
        .map_err(db_err)
}

/// 判断索引是否需要重建：`assets` 与 `assets_fts` 行数不一致。
///
/// 用于启动自检 —— 用户可能在旧版本里导入过素材（那时写入未分词），
/// 迁移 v2 会修好；但若有人在迁移之后用别的方式写坏了索引，
/// 这个检查能让问题在**启动时**暴露，而不是等用户搜不到才报 bug。
pub fn needs_rebuild(conn: &Connection) -> MiaoResult<bool> {
    let assets: i64 = conn
        .query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0))
        .map_err(db_err)?;
    let fts = indexed_count(conn)?;
    Ok(assets != fts)
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}

#[cfg(test)]
#[path = "fts_index_tests.rs"]
mod tests;
