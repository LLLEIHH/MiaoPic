//! Step 1.4 Omni-Bar 词法解析、即时检索与智能文件夹 FFI 核心逻辑。

use std::path::Path;

use miaopic_core::color;
use miaopic_core::db::conn::Db;
use miaopic_core::db::pool;
use miaopic_core::db::query::AssetQuery;
use miaopic_core::db::smart_folders;
use miaopic_core::error::{MiaoError, MiaoResult};
use miaopic_core::search::token::{self, Field, Op, Scope, Term};
use miaopic_core::search::{self, SearchRequest};
use serde::{Deserialize, Serialize};

use crate::clipboard_import::guard_writable;
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::library::json_ok;
use crate::library_dto::{AssetCardDto, SmartFolderDto};

pub(crate) type SnapshotSearchOutput = (
    Vec<AssetCardDto>,
    Option<i64>,
    Option<String>,
    Option<String>,
    Vec<String>,
    Option<String>,
);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ParsedTermDto {
    kind: String,
    raw: String,
    prefix: String,
    label: String,
    quoted: bool,
    issue: Option<String>,
    color_hex: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ParsedQueryDto {
    scope: String,
    scope_raw: String,
    scope_label: String,
    terms: Vec<ParsedTermDto>,
    has_only_errors: bool,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct SearchReqDto {
    #[serde(default)]
    query_text: String,
    #[serde(default)]
    current_folder_id: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    offset: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SearchResultDto {
    cards: Vec<AssetCardDto>,
    total: i64,
    scope: String,
    scope_label: String,
    issues: Vec<String>,
}

/// 预设色名对应的预览色值（与 `miaopic-core::color` 保持同步，仅用于 Omni-Bar 胶囊色点预览）。
const PRESET_PREVIEW_HEX: &[(&str, &str)] = &[
    ("红", "#DC2626"), ("大红", "#DC2626"), ("橙", "#F97316"), ("橘", "#F97316"),
    ("琥珀", "#F59E0B"), ("金", "#D4AF37"), ("黄", "#FACC15"), ("暖黄", "#F8D25A"),
    ("柠檬黄", "#FDE047"), ("米黄", "#F5EBCD"), ("米色", "#F5EBCD"), ("卡其", "#C4B28F"),
    ("棕", "#78482A"), ("咖啡", "#5C4033"), ("绿", "#22A048"), ("草绿", "#7CB342"),
    ("墨绿", "#164E3E"), ("青", "#14B8A6"), ("蓝", "#2350D2"), ("天蓝", "#38BDF8"),
    ("藏蓝", "#1E3A6E"), ("紫", "#8B5CF6"), ("粉", "#F472B6"), ("玫红", "#E11D48"),
    ("酒红", "#801830"), ("白", "#F6F6F6"), ("灰", "#808080"), ("浅灰", "#C8C8C8"),
    ("深灰", "#404040"), ("黑", "#121212"),
];

fn preview_color_hex(val: &str) -> Option<String> {
    let trimmed = val.trim();
    if let Some((r, g, b)) = color::parse_hex(trimmed) {
        return Some(format!("#{r:02X}{g:02X}{b:02X}"));
    }
    let lower = trimmed.to_lowercase();
    for (name, hex) in PRESET_PREVIEW_HEX {
        if *name == trimmed || name.to_lowercase() == lower {
            return Some((*hex).to_string());
        }
    }
    None
}

fn scope_prefix_str(scope: Scope) -> &'static str {
    match scope {
        Scope::CurrentTree => "",
        Scope::Global => "A/",
        Scope::CurrentOnly => "./",
        Scope::Board => "B/",
    }
}

fn op_symbol(op: Op) -> &'static str {
    match op {
        Op::Eq => "=",
        Op::Gt => ">",
        Op::Lt => "<",
        Op::Range => "~",
        Op::Neq => "!",
    }
}

/// 纯内存同步词法解析（供 QML `OmniBar` 实时渲染与 Rust 完全一致的胶囊/警告色/色点）。
pub(crate) fn parse_query_sync(query_text: &str) -> MiaoFfiResult {
    let parsed = token::parse(query_text);
    let terms = parsed
        .terms
        .iter()
        .map(|term| match term {
            Term::Directive { raw, directive, label } => {
                let mut color_hex = None;
                let mut issue = None;
                if directive.field == Field::Color {
                    color_hex = preview_color_hex(&directive.value);
                    if !matches!(directive.op, Op::Eq | Op::Neq) {
                        issue = Some("C 色彩仅支持 = 与 ! 操作符".to_string());
                    } else if color::parse_color(&directive.value).is_none() {
                        issue = Some(format!("无法识别颜色「{}」", directive.value));
                    }
                } else if directive.field == Field::Format && !matches!(directive.op, Op::Eq | Op::Neq) {
                    issue = Some("F 格式仅支持 = 与 ! 操作符".to_string());
                } else if directive.field == Field::Date {
                    if directive.op == Op::Range {
                        let ok = directive
                            .value
                            .split_once('~')
                            .is_some_and(|(a, b)| {
                                search::value::parse_date_value(a).is_ok()
                                    && search::value::parse_date_value(b).is_ok()
                            });
                        if !ok {
                            issue = Some("日期区间格式无效".to_string());
                        }
                    } else if search::value::parse_date_value(&directive.value).is_err() {
                        issue = Some(format!("日期格式无效（如 7d / 20260101）：{}", directive.value));
                    }
                }
                let compact_label = if directive.op == Op::Range {
                    directive.value.replace('~', " ~ ")
                } else {
                    format!("{} {}", op_symbol(directive.op), directive.value)
                };
                ParsedTermDto {
                    kind: if issue.is_some() { "issue" } else { "directive" }.to_string(),
                    raw: raw.clone(),
                    prefix: directive.field.label().to_string(),
                    label: if compact_label.trim().is_empty() { label.clone() } else { compact_label },
                    quoted: false,
                    issue,
                    color_hex,
                }
            }
            Term::ExtDirective { raw, directive, label } => {
                let compact_label = if directive.op == Op::Range {
                    directive.value.replace('~', " ~ ")
                } else {
                    format!("{} {}", op_symbol(directive.op), directive.value)
                };
                ParsedTermDto {
                    kind: "directive".to_string(),
                    raw: raw.clone(),
                    prefix: directive.label.clone(),
                    label: if compact_label.trim().is_empty() {
                        label.clone()
                    } else {
                        compact_label
                    },
                    quoted: false,
                    issue: None,
                    color_hex: None,
                }
            }
            Term::Keyword { raw, quoted, issue } => ParsedTermDto {
                kind: if issue.is_some() { "issue" } else { "keyword" }.to_string(),
                raw: if *quoted { format!("\"{raw}\"") } else { raw.clone() },
                prefix: if *quoted { "文本".to_string() } else { String::new() },
                label: raw.clone(),
                quoted: *quoted,
                issue: issue.as_ref().map(ToString::to_string),
                color_hex: None,
            },
        })
        .collect();

    json_ok(&ParsedQueryDto {
        scope: parsed.scope.as_str().to_string(),
        scope_raw: scope_prefix_str(parsed.scope).to_string(),
        scope_label: parsed.scope.label().to_string(),
        terms,
        has_only_errors: parsed.has_only_errors(),
    })
}

/// 列出全部智能文件夹并实时计算每条动态视图的命中总数（同一读连接内保证计数严格一致）。
pub(crate) fn list_smart_folders_with_counts(db: &Db) -> MiaoResult<Vec<SmartFolderDto>> {
    let conn = db.conn();
    let folders = smart_folders::list(conn)?;
    let mut out = Vec::with_capacity(folders.len());
    for sf in folders {
        let count = match smart_folders::resolvable_ast(&sf) {
            Ok(ast) => search::count_ast(conn, &ast, None).unwrap_or(0),
            Err(_) => 0,
        };
        out.push(SmartFolderDto {
            id: sf.id,
            name: sf.name,
            query_text: sf.query_text,
            asset_count: count,
            created_at: sf.created_at,
            updated_at: sf.updated_at,
        });
    }
    Ok(out)
}

/// 在库快照读事务内执行智能文件夹检索。
pub(crate) fn run_snapshot_smart_folder(
    db: &Db,
    sf_id: &str,
    limit: Option<i64>,
    offset: Option<i64>,
) -> MiaoResult<SnapshotSearchOutput> {
    let conn = db.conn();
    let Some(sf) = smart_folders::get(conn, sf_id)? else {
        return Ok((
            Vec::new(),
            Some(0),
            None,
            None,
            Vec::new(),
            Some("目标智能文件夹不存在或已被删除".to_string()),
        ));
    };
    let ast = match smart_folders::resolvable_ast(&sf) {
        Ok(a) => a,
        Err(e) => {
            return Ok((Vec::new(), Some(0), None, None, Vec::new(), Some(e.to_string())));
        }
    };
    let req = SearchRequest {
        query_text: sf.query_text,
        current_folder_id: None,
        limit,
        offset,
    };
    match search::search_ast(conn, &ast, &req) {
        Ok(sr) => Ok((
            sr.cards.into_iter().map(AssetCardDto::from).collect(),
            Some(sr.total),
            Some(sr.scope.as_str().to_string()),
            Some(sr.scope.label().to_string()),
            sr.issues,
            None,
        )),
        Err(MiaoError::QuerySyntax(msg)) => {
            Ok((Vec::new(), Some(0), None, None, Vec::new(), Some(msg)))
        }
        Err(other) => Err(other),
    }
}

/// 在库快照读事务内执行 Omni-Bar 即时检索（语法错误降级返回 `search_error`，不中断快照渲染）。
pub(crate) fn run_snapshot_search(
    db: &Db,
    query_text: &str,
    current_folder_id: Option<&str>,
    limit: Option<i64>,
    offset: Option<i64>,
) -> MiaoResult<SnapshotSearchOutput> {
    let req = SearchRequest {
        query_text: query_text.to_string(),
        current_folder_id: current_folder_id.map(str::to_string),
        limit,
        offset,
    };
    match search::search(db.conn(), &req) {
        Ok(sr) => Ok((
            sr.cards.into_iter().map(AssetCardDto::from).collect(),
            Some(sr.total),
            Some(sr.scope.as_str().to_string()),
            Some(sr.scope.label().to_string()),
            sr.issues,
            None,
        )),
        Err(MiaoError::QuerySyntax(msg)) => {
            Ok((Vec::new(), Some(0), None, None, Vec::new(), Some(msg)))
        }
        Err(other) => Err(other),
    }
}

pub(crate) fn search_assets_sync(db_path: &Path, req_json: &str) -> MiaoFfiResult {
    let req: SearchReqDto = match serde_json::from_str(req_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("req_json 解析失败: {e}"));
        }
    };
    let sreq = SearchRequest {
        query_text: req.query_text,
        current_folder_id: req.current_folder_id.filter(|s| !s.is_empty()),
        limit: req.limit.or(Some(AssetQuery::DEFAULT_LIMIT)),
        offset: req.offset,
    };
    let res = pool::with_ro(db_path, |db| search::search(db.conn(), &sreq));
    match res {
        Ok(sr) => json_ok(&SearchResultDto {
            cards: sr.cards.into_iter().map(AssetCardDto::from).collect(),
            total: sr.total,
            scope: sr.scope.as_str().to_string(),
            scope_label: sr.scope.label().to_string(),
            issues: sr.issues,
        }),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn smart_folder_list_sync(db_path: &Path) -> MiaoFfiResult {
    if !db_path.exists() {
        return json_ok(&Vec::<SmartFolderDto>::new());
    }
    let res = pool::with_ro(db_path, list_smart_folders_with_counts);
    match res {
        Ok(list) => json_ok(&list),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

fn with_rw_db<F>(db_path: &Path, f: F) -> MiaoFfiResult
where
    F: FnOnce(&Db) -> MiaoFfiResult,
{
    if let Some(r) = guard_writable() {
        return r;
    }
    match pool::with_rw(db_path, |db| Ok(f(db))) {
        Ok(out) => out,
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn smart_folder_create_sync(db_path: &Path, name: &str, query_text: &str) -> MiaoFfiResult {
    with_rw_db(db_path, |db| {
        match smart_folders::create(db.conn(), name, query_text) {
            Ok(sf) => {
                let count = smart_folders::resolvable_ast(&sf)
                    .ok()
                    .and_then(|ast| search::count_ast(db.conn(), &ast, None).ok())
                    .unwrap_or(0);
                json_ok(&SmartFolderDto {
                    id: sf.id,
                    name: sf.name,
                    query_text: sf.query_text,
                    asset_count: count,
                    created_at: sf.created_at,
                    updated_at: sf.updated_at,
                })
            }
            Err(err) => MiaoFfiResult::from_core_error(&err),
        }
    })
}

pub(crate) fn smart_folder_rename_sync(db_path: &Path, id: &str, new_name: &str) -> MiaoFfiResult {
    with_rw_db(db_path, |db| match smart_folders::rename(db.conn(), id, new_name) {
        Ok(()) => json_ok(&serde_json::json!({ "id": id, "name": new_name.trim() })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    })
}

pub(crate) fn smart_folder_update_query_sync(
    db_path: &Path,
    id: &str,
    query_text: &str,
) -> MiaoFfiResult {
    with_rw_db(db_path, |db| match smart_folders::update_query(db.conn(), id, query_text) {
        Ok(()) => json_ok(&serde_json::json!({ "id": id, "queryText": query_text })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    })
}

pub(crate) fn smart_folder_delete_sync(db_path: &Path, id: &str) -> MiaoFfiResult {
    with_rw_db(db_path, |db| match smart_folders::delete(db.conn(), id) {
        Ok(()) => json_ok(&serde_json::json!({ "deleted": id })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    })
}
