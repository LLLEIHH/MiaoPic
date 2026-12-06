//! `smart_folders`：把任意 Omni-Bar 指令保存为动态视图（Step 1.4）。
//!
//! ## 为什么同时存 `query_text` 与 `ast_json`
//!
//! 设计文档六.7 明确要求「不单独发明第二套规则引擎」，因此
//! `smart_folders` 同时存：
//!
//! - `query_text`：用户看到的原始指令串（`A/W+2000 F=PSD *+4`）
//! - `ast_json`：解析后的 AST
//!
//! 两者不是冗余，而是**互为兜底**：
//!
//! | 场景 | 用哪个 |
//! |---|---|
//! | 正常执行 | `ast_json`（省一次解析） |
//! | AST 格式变更后反序列化失败 | 回退到 `query_text` 重新解析 |
//! | 用户想看自己当初写了什么 | `query_text` |
//!
//! 只有 `ast_json` 时，一次 serde 字段改名就会让所有智能文件夹
//! 永久打不开；只有 `query_text` 时，每次点击都要重跑分词。
//!
//! ## 为什么不在数据库里做唯一约束
//!
//! 同一串指令允许保存成多个名字（用户可能按场景命名：「最近的 PSD」
//! 和「本周待处理」用的都是 `D-7d F=PSD`）。强行去重会阻止这种用法。

use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};

use super::fractional;
use super::migrate::now_ms;

/// 一个智能文件夹。
#[derive(Debug, Clone, PartialEq)]
pub struct SmartFolder {
    pub id: String,
    pub name: String,
    /// 原始指令串（展示用）
    pub query_text: String,
    /// 序列化后的 `SearchAst`（执行用）
    pub ast_json: String,
    pub sort_order: String,
    pub created_at: i64,
    pub updated_at: i64,
}

const SELECT_COLS: &str =
    "id, name, query_text, ast_json, sort_order, created_at, updated_at";

fn row_to_folder(r: &rusqlite::Row<'_>) -> rusqlite::Result<SmartFolder> {
    Ok(SmartFolder {
        id: r.get(0)?,
        name: r.get(1)?,
        query_text: r.get(2)?,
        ast_json: r.get(3)?,
        sort_order: r.get(4)?,
        created_at: r.get(5)?,
        updated_at: r.get(6)?,
    })
}

/// 列出全部智能文件夹（按 `sort_order` 升序，与左栏展示顺序一致）。
pub fn list(conn: &Connection) -> MiaoResult<Vec<SmartFolder>> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {SELECT_COLS} FROM smart_folders ORDER BY sort_order ASC"
        ))
        .map_err(db_err)?;
    let rows = stmt.query_map([], row_to_folder).map_err(db_err)?;

    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(db_err)?);
    }
    Ok(out)
}

/// 按 ID 读取。
pub fn get(conn: &Connection, id: &str) -> MiaoResult<Option<SmartFolder>> {
    conn.query_row(
        &format!("SELECT {SELECT_COLS} FROM smart_folders WHERE id = ?1"),
        [id],
        row_to_folder,
    )
    .map(Some)
    .or_else(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => Ok(None),
        other => Err(db_err(other)),
    })
}

/// 新建智能文件夹。
///
/// `query_text` 会**当场解析一次**并存下 AST —— 这样保存时就能
/// 拒绝语法全错的指令（用户不会存下一个永远返回空的视图）。
pub fn create(conn: &Connection, name: &str, query_text: &str) -> MiaoResult<SmartFolder> {
    let name = name.trim();
    if name.is_empty() {
        return Err(MiaoError::InvalidArgs("智能文件夹名称不得为空".into()));
    }

    // 解析并校验可执行性：同时拒绝语法全错（`W=`）、值/操作符非法（`W=abc` / `C=乱写` / `C+红`）
    // 以及尚未开放的作用域（`B/`），避免存下点开必报错的智能文件夹。
    let ast = crate::search::SearchAst::parse_query(query_text)?;
    crate::search::validate_ast(conn, &ast)?;

    let id = crate::db::ids::new_id();
    let sort_order = next_sort_order(conn)?;
    let now = now_ms();

    conn.execute(
        "INSERT INTO smart_folders
         (id, name, query_text, ast_json, sort_order, created_at, updated_at)
         VALUES (?1,?2,?3,?4,?5,?6,?6)",
        params![id, name, query_text, ast.to_json()?, sort_order, now],
    )
    .map_err(db_err)?;

    get(conn, &id)?.ok_or_else(|| MiaoError::Unknown("新建智能文件夹后读取失败".into()))
}

/// 重命名（不改查询条件）。
pub fn rename(conn: &Connection, id: &str, new_name: &str) -> MiaoResult<()> {
    let new_name = new_name.trim();
    if new_name.is_empty() {
        return Err(MiaoError::InvalidArgs("智能文件夹名称不得为空".into()));
    }
    let n = conn
        .execute(
            "UPDATE smart_folders SET name = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, new_name, now_ms()],
        )
        .map_err(db_err)?;
    if n == 0 {
        return Err(MiaoError::AssetNotFound(format!(
            "智能文件夹 {id} 不存在"
        )));
    }
    Ok(())
}

/// 更新查询条件（会重新解析并覆盖 AST）。
pub fn update_query(conn: &Connection, id: &str, query_text: &str) -> MiaoResult<()> {
    let ast = crate::search::SearchAst::parse_query(query_text)?;
    crate::search::validate_ast(conn, &ast)?;
    let n = conn
        .execute(
            "UPDATE smart_folders
             SET query_text = ?2, ast_json = ?3, updated_at = ?4
             WHERE id = ?1",
            params![id, query_text, ast.to_json()?, now_ms()],
        )
        .map_err(db_err)?;
    if n == 0 {
        return Err(MiaoError::AssetNotFound(format!(
            "智能文件夹 {id} 不存在"
        )));
    }
    Ok(())
}

/// 删除。
pub fn delete(conn: &Connection, id: &str) -> MiaoResult<()> {
    let n = conn
        .execute("DELETE FROM smart_folders WHERE id = ?1", [id])
        .map_err(db_err)?;
    if n == 0 {
        return Err(MiaoError::AssetNotFound(format!(
            "智能文件夹 {id} 不存在"
        )));
    }
    Ok(())
}

/// 取下一个排序键（追加到末尾）。
fn next_sort_order(conn: &Connection) -> MiaoResult<String> {
    let last: Option<String> = conn
        .query_row(
            "SELECT sort_order FROM smart_folders ORDER BY sort_order DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .ok();
    fractional::between(last.as_deref(), None)
}

/// 把已存的 AST 解析成可执行条件。
///
/// ## 失败时回退到 `query_text`
///
/// AST 格式变更（字段改名）后旧记录的反序列化会失败。此时用
/// `query_text` 重新解析 —— 只要词法层没变，用户的智能文件夹就还能用。
/// 这比「显示一个打不开的条目」好得多。
pub fn resolvable_ast(folder: &SmartFolder) -> MiaoResult<crate::search::SearchAst> {
    match crate::search::SearchAst::from_json(&folder.ast_json) {
        Ok(ast) => Ok(ast),
        Err(_) => crate::search::SearchAst::parse_query(&folder.query_text),
    }
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}

#[cfg(test)]
#[path = "smart_folders_tests.rs"]
mod tests;
