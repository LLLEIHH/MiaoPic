//! Omni-Bar 指令搜索：Tokenizer → SearchAst → 参数化 `QuerySpec`。

pub mod ast;
pub mod ext_meta;
pub mod fts;
pub mod sql;
pub mod sql_ext;
pub mod sql_meta;
pub mod token;
pub mod token_lex;
pub mod value;

use rusqlite::Connection;

use crate::db::query::{AssetCard, AssetQuery};
use crate::db::query_spec::QuerySpec;
use crate::error::MiaoResult;

pub use ast::{ColorFilter, DateFilter, FilterNode, LabDto, SearchAst};
pub use ext_meta::{
    list_registered_search_fields, set_registered_search_fields, ExtDirective, ExtFilterNode,
    RegisteredSearchField,
};
pub use token::{Field, Op, ParseIssue, ParsedQuery, Scope, Term};

/// 检索请求：查询串 + 当前上下文（文件夹）+ 叠放折叠 + 分页。
#[derive(Debug, Clone, Default)]
pub struct SearchRequest {
    pub query_text: String,
    pub current_folder_id: Option<String>,
    pub collapse_stacks: bool,
    pub expanded_stack_ids: Vec<String>,
    pub collapsed_stack_ids: Vec<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// 检索结果。
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub cards: Vec<AssetCard>,
    /// 满足条件的总数（不受 limit 限制）
    pub total: i64,
    /// 实际生效的作用域
    pub scope: Scope,
    /// 非致命语法降级说明
    pub issues: Vec<String>,
}

/// 执行一次 Omni-Bar 检索。
pub fn search(conn: &Connection, req: &SearchRequest) -> MiaoResult<SearchResult> {
    let ast = SearchAst::parse_query(&req.query_text)?;
    search_ast(conn, &ast, req)
}

/// 用已构建的 AST 检索（先执行分页查询，未满页零额外计数，满页时补跑无 `ORDER BY` 的轻量 `COUNT(*)`）。
pub fn search_ast(
    conn: &Connection,
    ast: &SearchAst,
    req: &SearchRequest,
) -> MiaoResult<SearchResult> {
    let (scope, query, spec) = build_search_spec(
        conn,
        ast,
        req.current_folder_id.as_deref(),
        req.collapse_stacks,
        &req.expanded_stack_ids,
        &req.collapsed_stack_ids,
        req.limit,
        req.offset,
    )?;
    let (cards, total) = crate::db::query_spec::run_query_with_total(conn, &spec, &query)?;
    Ok(SearchResult {
        cards,
        total,
        scope,
        issues: ast.issues.clone(),
    })
}

/// 仅统计命中总数（供 `search:countAssets` 与智能文件夹计数复用）。
pub fn count_ast(
    conn: &Connection,
    ast: &SearchAst,
    current_folder_id: Option<&str>,
) -> MiaoResult<i64> {
    let (_, _, spec) =
        build_search_spec(conn, ast, current_folder_id, false, &[], &[], None, None)?;
    crate::db::query_spec::run_count(conn, &spec)
}

/// 解析并仅统计命中总数。
pub fn count(conn: &Connection, req: &SearchRequest) -> MiaoResult<i64> {
    let ast = SearchAst::parse_query(&req.query_text)?;
    let (_, _, spec) = build_search_spec(
        conn,
        &ast,
        req.current_folder_id.as_deref(),
        req.collapse_stacks,
        &req.expanded_stack_ids,
        &req.collapsed_stack_ids,
        None,
        None,
    )?;
    crate::db::query_spec::run_count(conn, &spec)
}

/// 校验一个 AST 在当前库下是否可执行（供智能文件夹保存 / 更新查询时调用）。
pub fn validate_ast(conn: &Connection, ast: &SearchAst) -> MiaoResult<()> {
    build_search_spec(conn, ast, None, false, &[], &[], None, None).map(|_| ())
}

#[allow(clippy::too_many_arguments)]
fn build_search_spec(
    conn: &Connection,
    ast: &SearchAst,
    current_folder_id: Option<&str>,
    collapse_stacks: bool,
    expanded_stack_ids: &[String],
    collapsed_stack_ids: &[String],
    limit: Option<i64>,
    offset: Option<i64>,
) -> MiaoResult<(Scope, AssetQuery, QuerySpec)> {
    let scope = ast.parsed_scope();
    let (folder_id, folder_exact_id) = match scope {
        Scope::CurrentTree => (current_folder_id.map(str::to_string), None),
        Scope::CurrentOnly => (None, current_folder_id.map(str::to_string)),
        _ => (None, None),
    };
    let query = AssetQuery {
        folder_id,
        folder_exact_id,
        collapse_stacks,
        expanded_stack_ids: expanded_stack_ids.to_vec(),
        collapsed_stack_ids: collapsed_stack_ids.to_vec(),
        limit,
        offset,
        ..Default::default()
    };
    let mut spec = crate::db::query_spec::build_spec_for_search(conn, &query)?;
    sql::apply(&mut spec, conn, ast)?;
    Ok((scope, query, spec))
}

/// 只做解析，不查库（前端键入提示与胶囊回显用）。
pub fn parse_only(query_text: &str) -> MiaoResult<SearchAst> {
    SearchAst::parse_query(query_text)
}

#[cfg(test)]
#[path = "search_mod_tests.rs"]
mod tests;
