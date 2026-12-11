//! `smart_folders`：把任意 Omni-Bar 指令保存为动态视图（同时持久化 `query_text` 与 `ast_json` 互为兜底）。

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{MiaoError, MiaoResult};

use super::fractional;
use super::migrate::now_ms;

/// 一个智能文件夹。
#[derive(Debug, Clone, PartialEq)]
pub struct SmartFolder {
    pub id: String,
    pub name: String,
    pub query_text: String,
    pub ast_json: String,
    pub sort_order: String,
    pub created_at: i64,
    pub updated_at: i64,
}

const SELECT_COLS: &str = "id, name, query_text, ast_json, sort_order, created_at, updated_at";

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

fn ensure_found(n: usize, id: &str) -> MiaoResult<()> {
    if n == 0 {
        return Err(MiaoError::AssetNotFound(format!("智能文件夹 {id} 不存在")));
    }
    Ok(())
}

/// 列出全部智能文件夹（按 `sort_order` 升序）。
pub fn list(conn: &Connection) -> MiaoResult<Vec<SmartFolder>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {SELECT_COLS} FROM smart_folders ORDER BY sort_order ASC"
    ))?;
    let rows = stmt.query_map([], row_to_folder)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// 按 ID 读取。
pub fn get(conn: &Connection, id: &str) -> MiaoResult<Option<SmartFolder>> {
    Ok(conn
        .query_row(
            &format!("SELECT {SELECT_COLS} FROM smart_folders WHERE id = ?1"),
            [id],
            row_to_folder,
        )
        .optional()?)
}

/// 新建智能文件夹（解析并校验可执行性后落库）。
pub fn create(conn: &Connection, name: &str, query_text: &str) -> MiaoResult<SmartFolder> {
    let name = name.trim();
    if name.is_empty() {
        return Err(MiaoError::InvalidArgs("智能文件夹名称不得为空".into()));
    }
    let ast = crate::search::SearchAst::parse_query(query_text)?;
    crate::search::validate_ast(conn, &ast)?;

    let id = super::ids::new_id();
    let sort_order = next_sort_order(conn)?;
    let now = now_ms();
    conn.execute(
        "INSERT INTO smart_folders (id, name, query_text, ast_json, sort_order, created_at, updated_at)
         VALUES (?1,?2,?3,?4,?5,?6,?6)",
        params![id, name, query_text, ast.to_json()?, sort_order, now],
    )?;
    get(conn, &id)?.ok_or_else(|| MiaoError::Unknown("新建智能文件夹后读取失败".into()))
}

/// 重命名（不改查询条件）。
pub fn rename(conn: &Connection, id: &str, new_name: &str) -> MiaoResult<()> {
    let new_name = new_name.trim();
    if new_name.is_empty() {
        return Err(MiaoError::InvalidArgs("智能文件夹名称不得为空".into()));
    }
    let n = conn.execute(
        "UPDATE smart_folders SET name = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, new_name, now_ms()],
    )?;
    ensure_found(n, id)
}

/// 更新查询条件（重新解析校验并覆盖 AST）。
pub fn update_query(conn: &Connection, id: &str, query_text: &str) -> MiaoResult<()> {
    let ast = crate::search::SearchAst::parse_query(query_text)?;
    crate::search::validate_ast(conn, &ast)?;
    let n = conn.execute(
        "UPDATE smart_folders SET query_text = ?2, ast_json = ?3, updated_at = ?4 WHERE id = ?1",
        params![id, query_text, ast.to_json()?, now_ms()],
    )?;
    ensure_found(n, id)
}

/// 删除。
pub fn delete(conn: &Connection, id: &str) -> MiaoResult<()> {
    ensure_found(conn.execute("DELETE FROM smart_folders WHERE id = ?1", [id])?, id)
}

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

/// 把已存的 AST 解析成可执行条件；旧格式反序列化失败时回退至 `query_text` 重新解析。
pub fn resolvable_ast(folder: &SmartFolder) -> MiaoResult<crate::search::SearchAst> {
    crate::search::SearchAst::from_json(&folder.ast_json)
        .or_else(|_| crate::search::SearchAst::parse_query(&folder.query_text))
}

#[cfg(test)]
#[path = "smart_folders_tests.rs"]
mod tests;
