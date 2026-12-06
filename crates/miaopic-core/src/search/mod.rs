//! Omni-Bar 指令搜索：Tokenizer → SearchAst → 参数化 SQL。
//!
//! ## 模块划分（对齐 AGENTS.md 与 docs/TODO.md 的建议结构）
//!
//! | 文件 | 职责 |
//! |---|---|
//! | [`token`] | 词法解析（`useOmniParse.ts` 的 Rust 移植 + 31 个契约用例） |
//! | [`ast`] | `SearchAst` 定义与序列化（`smart_folders.ast_json` 用它） |
//! | [`value`] | 值解析：尺寸 / 文件大小 / 宽高比 / 日期 |
//! | [`fts`] | jieba 分词 ↔ FTS5 `MATCH` 子句构造 |
//! | [`sql`] | AST → 条件追加到既有 `QuerySpec`（**不另写查询器**） |
//!
//! ## 关键设计：不另写一套 SQL 生成器
//!
//! `db/query_spec.rs` 的 `QuerySpec` 已经是「条件累加」结构，
//! `query_assets` 与 `count_assets` 共用它 —— 这消除了
//! Step 1.2 那个「改了一处漏另一处」的整类 bug。
//!
//! 因此本模块**只往 `QuerySpec.conditions` 追加片段**：
//! `W/H/R/S/F` 是纯字段条件，`T/*` 复用既有标签与星级语义，
//! 只有关键词（FTS）与色彩（C）需要新的条件形态。
//!
//! 这样 `search:assets` 与 `query:assets` 的筛选语义天然一致，
//! 也不存在「搜索结果与计数对不上」的可能。

pub mod ast;
pub mod ext_meta;
pub mod fts;
pub mod sql;
pub mod sql_ext;
pub mod token;
pub mod token_lex;
pub mod value;

use rusqlite::Connection;

use crate::db::query::{AssetCard, AssetQuery};
use crate::error::MiaoResult;

pub use ast::{ColorFilter, DateFilter, FilterNode, LabDto, SearchAst};
pub use ext_meta::{
    list_registered_search_fields, set_registered_search_fields, ExtDirective, ExtFilterNode,
    RegisteredSearchField,
};
pub use token::{Field, Op, ParseIssue, ParsedQuery, Scope, Term};

/// 检索请求：查询串 + 当前上下文（文件夹）+ 分页。
///
/// ## 为什么文件夹要由调用方传入而不是 AST 里带
///
/// 作用域（`A/` / `./` / 无前缀）只决定「**怎么用**当前文件夹」，
/// 文件夹本身是 UI 状态（用户点开了哪个文件夹），不是查询的一部分。
/// 把它留在调用方，`smart_folders` 保存的 AST 才能跨文件夹复用 ——
/// 「最近 7 天的 PSD」这个智能文件夹在任何人像文件夹下都成立。
#[derive(Debug, Clone, Default)]
pub struct SearchRequest {
    /// 原始查询串
    pub query_text: String,
    /// 当前所在文件夹（无前缀与 `./` 作用域要用）
    pub current_folder_id: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// 检索结果。
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub cards: Vec<AssetCard>,
    /// 满足条件的**总数**（不受 limit 限制）
    pub total: i64,
    /// 实际生效的作用域（前端据此显示「整个素材库」等提示）
    pub scope: Scope,
    /// 语法降级说明（非致命，前端画成琥珀色胶囊）
    pub issues: Vec<String>,
}

/// 执行一次 Omni-Bar 检索。
pub fn search(conn: &Connection, req: &SearchRequest) -> MiaoResult<SearchResult> {
    let ast = SearchAst::parse_query(&req.query_text)?;
    search_ast(conn, &ast, req)
}

/// 用已构建的 AST 检索（`smart_folders` 走这里，跳过重新解析）。
pub fn search_ast(
    conn: &Connection,
    ast: &SearchAst,
    req: &SearchRequest,
) -> MiaoResult<SearchResult> {
    let scope = ast.parsed_scope();

    let (folder_id, folder_exact_id) = scope_folders(scope, req.current_folder_id.as_deref());

    let query = AssetQuery {
        folder_id,
        folder_exact_id,
        limit: req.limit,
        offset: req.offset,
        ..Default::default()
    };

    // 规格里持有 `Box<dyn ToSql>`（不可 Clone），而计数与取卡片都要
    // **各自消费**一份 —— 所以构建两次。两处调用的是同一个
    // 构建函数与同一个 AST，因此语义必然一致；这里不做「节省一次构建」
    // 的优化，因为那需要引入可克隆的绑定值抽象，复杂度远超收益
    // （3700 条素材上一次构建是微秒级）。
    let build = || -> MiaoResult<crate::db::query_spec::QuerySpec> {
        let mut spec = crate::db::query_spec::build_spec_for_search(conn, &query)?;
        sql::apply(&mut spec, conn, ast)?;
        Ok(spec)
    };

    let total = crate::db::query_spec::run_count(conn, build()?)?;
    let cards = crate::db::query_spec::run_query(conn, build()?, &query)?;

    Ok(SearchResult {
        cards,
        total,
        scope,
        issues: ast.issues.clone(),
    })
}

/// 仅统计命中总数（跳过 `run_query` 排序取卡，供 `search:countAssets` 与智能文件夹计数复用）。
pub fn count_ast(
    conn: &Connection,
    ast: &SearchAst,
    current_folder_id: Option<&str>,
) -> MiaoResult<i64> {
    let scope = ast.parsed_scope();

    let (folder_id, folder_exact_id) = scope_folders(scope, current_folder_id);
    let query = AssetQuery {
        folder_id,
        folder_exact_id,
        ..Default::default()
    };

    let mut spec = crate::db::query_spec::build_spec_for_search(conn, &query)?;
    sql::apply(&mut spec, conn, ast)?;
    crate::db::query_spec::run_count(conn, spec)
}

/// 解析并仅统计命中总数。
pub fn count(conn: &Connection, req: &SearchRequest) -> MiaoResult<i64> {
    let ast = SearchAst::parse_query(&req.query_text)?;
    count_ast(conn, &ast, req.current_folder_id.as_deref())
}

/// 校验一个 AST 在当前库下是否可执行（拦截 `W=abc`、`C=乱写`、`C+红` 等）。
///
/// 供智能文件夹保存 / 更新查询时调用：拒绝任何必然执行失败的规则。
pub fn validate_ast(conn: &Connection, ast: &SearchAst) -> MiaoResult<()> {
    let mut spec = crate::db::query_spec::build_spec_for_search(conn, &AssetQuery::default())?;
    sql::apply(&mut spec, conn, ast)?;
    Ok(())
}

/// 作用域 → 文件夹过滤条件映射（`search_ast` 与 `count_ast` 共用）。
fn scope_folders(scope: Scope, current_folder_id: Option<&str>) -> (Option<String>, Option<String>) {
    match scope {
        Scope::CurrentTree => (current_folder_id.map(str::to_string), None),
        Scope::CurrentOnly => (None, current_folder_id.map(str::to_string)),
        _ => (None, None),
    }
}

/// 只做解析，不查库（前端键入提示与胶囊回显用）。
pub fn parse_only(query_text: &str) -> MiaoResult<SearchAst> {
    SearchAst::parse_query(query_text)
}

#[cfg(test)]
#[path = "search_mod_tests.rs"]
mod tests;
