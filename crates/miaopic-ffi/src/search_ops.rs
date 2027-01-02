//! Step 1.4 Omni-Bar 词法解析、即时检索与智能文件夹 FFI 核心逻辑。

use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};

use miaopic_core::color;
use miaopic_core::db::conn::Db;
use miaopic_core::db::indexed_fs::normalize_path_key;
use miaopic_core::db::migrate::now_ms;
use miaopic_core::db::pool;
use miaopic_core::db::query::AssetCard;
use miaopic_core::db::smart_folders;
use miaopic_core::error::{MiaoError, MiaoResult};
use miaopic_core::search::token::{self, Field, Op, Scope, Term};
use miaopic_core::search::{self, SearchRequest};
use serde::Serialize;
use serde_json::json;

use crate::error::MiaoFfiResult;
use crate::ffi_util::{json_ok, rw_json_op};
use crate::library_dto::SmartFolderDto;

const MAX_CACHED_SMART_DBS: usize = 16;
const MAX_CACHED_SMART_FOLDERS_PER_DB: usize = 256;

type SmartFolderKey = (String, String, i64);

#[derive(Default)]
struct DbSmartFolderCountCache {
    data_version: i64,
    write_gen: u64,
    counts: HashMap<SmartFolderKey, i64>,
}

static SMART_FOLDER_COUNT_CACHE: LazyLock<Mutex<HashMap<String, DbSmartFolderCountCache>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn evict_smart_folder_cache(db_path: Option<&Path>) {
    let mut map = SMART_FOLDER_COUNT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    match db_path {
        Some(p) => {
            map.remove(&normalize_path_key(p));
        }
        None => map.clear(),
    }
}

pub(crate) type SnapshotSearchOutput = (
    Vec<AssetCard>,
    Option<i64>,
    Option<String>,
    Option<String>,
    Vec<String>,
    Option<String>,
);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ParsedTermDto {
    kind: &'static str,
    raw: String,
    prefix: String,
    label: String,
    quoted: bool,
    issue: Option<String>,
    color_hex: Option<String>,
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

fn format_compact_label(op: Op, value: &str, fallback: &str) -> String {
    let s = if op == Op::Range {
        value.replace('~', " ~ ")
    } else {
        format!("{} {}", op_symbol(op), value)
    };
    if s.trim().is_empty() { fallback.to_string() } else { s }
}

pub(crate) fn parse_query_sync(query_text: &str) -> MiaoFfiResult {
    let parsed = token::parse(query_text);
    let terms: Vec<ParsedTermDto> = parsed
        .terms
        .iter()
        .map(|term| match term {
            Term::Directive { raw, directive, label } => {
                let mut color_hex = None;
                let mut issue = None;
                match directive.field {
                    Field::Color => {
                        color_hex = color::parse_color_rgb(&directive.value)
                            .map(|(r, g, b)| format!("#{r:02X}{g:02X}{b:02X}"));
                        if !matches!(directive.op, Op::Eq | Op::Neq) {
                            issue = Some("C 色彩仅支持 = 与 ! 操作符".to_string());
                        } else if color::parse_color(&directive.value).is_none() {
                            issue = Some(format!("无法识别颜色「{}」", directive.value));
                        }
                    }
                    Field::Format if !matches!(directive.op, Op::Eq | Op::Neq) => {
                        issue = Some("F 格式仅支持 = 与 ! 操作符".to_string());
                    }
                    Field::Date => {
                        if directive.op == Op::Range {
                            let ok = directive.value.split_once('~').is_some_and(|(a, b)| {
                                search::value::parse_date_value(a).is_ok()
                                    && search::value::parse_date_value(b).is_ok()
                            });
                            if !ok { issue = Some("日期区间格式无效".to_string()); }
                        } else if search::value::parse_date_value(&directive.value).is_err() {
                            issue = Some(format!("日期格式无效（如 7d / 20260101）：{}", directive.value));
                        }
                    }
                    Field::Generator
                    | Field::Steps
                    | Field::Cfg
                    | Field::Sampler
                    | Field::Seed
                    | Field::Iso
                    | Field::Camera
                    | Field::Lens
                    | Field::Focal
                    | Field::Aperture
                    | Field::Shutter => {
                        if let Err(e) = search::sql_meta::validate_meta_directive(
                            directive.field,
                            directive.op,
                            &directive.value,
                        ) {
                            issue = Some(e.to_string());
                        }
                    }
                    _ => {}
                }
                ParsedTermDto {
                    kind: if issue.is_some() { "issue" } else { "directive" },
                    raw: raw.clone(),
                    prefix: directive.field.label().to_string(),
                    label: format_compact_label(directive.op, &directive.value, label),
                    quoted: false,
                    issue,
                    color_hex,
                }
            }
            Term::ExtDirective { raw, directive, label } => {
                let issue = search::ext_meta::validate_ext_directive_op(
                    &directive.field_key,
                    directive.plugin_id.as_deref(),
                    &directive.value_type,
                    directive.op,
                )
                .err()
                .map(|e| e.to_string());
                ParsedTermDto {
                    kind: if issue.is_some() { "issue" } else { "directive" },
                    raw: raw.clone(),
                    prefix: directive.label.clone(),
                    label: format_compact_label(directive.op, &directive.value, label),
                    quoted: false,
                    issue,
                    color_hex: None,
                }
            }
            Term::Keyword { raw, quoted, issue } => ParsedTermDto {
                kind: if issue.is_some() { "issue" } else { "keyword" },
                raw: if *quoted { format!("\"{raw}\"") } else { raw.clone() },
                prefix: if *quoted { "文本".to_string() } else { String::new() },
                label: raw.clone(),
                quoted: *quoted,
                issue: issue.as_ref().map(ToString::to_string),
                color_hex: None,
            },
        })
        .collect();

    json_ok(&json!({
        "scope": parsed.scope.as_str(),
        "scopeRaw": scope_prefix_str(parsed.scope),
        "scopeLabel": parsed.scope.label(),
        "terms": terms,
        "hasOnlyErrors": parsed.has_only_errors(),
    }))
}

fn smart_folder_fingerprint(sf: &smart_folders::SmartFolder, minute_bucket: i64) -> SmartFolderKey {
    // 含日期条件的智能文件夹引入分钟桶，保证相对时间窗口（如 D-7d）不会长期滞后
    let has_dates = !sf.ast_json.starts_with('{')
        || (sf.ast_json.contains("\"dates\":[") && !sf.ast_json.contains("\"dates\":[]"));
    let time_bucket = if has_dates { minute_bucket } else { 0 };
    (sf.query_text.clone(), sf.ast_json.clone(), time_bucket)
}

#[cfg(test)]
pub(crate) fn list_smart_folders_with_counts(db: &Db) -> MiaoResult<Vec<SmartFolderDto>> {
    list_smart_folders_with_counts_at(db, None)
}

pub(crate) fn list_smart_folders_with_counts_at(
    db: &Db,
    snapshot_write_gen: Option<u64>,
) -> MiaoResult<Vec<SmartFolderDto>> {
    let conn = db.conn();
    let folders = smart_folders::list(conn)?;
    if folders.is_empty() {
        return Ok(Vec::new());
    }

    let write_gen = snapshot_write_gen.unwrap_or_else(|| pool::db_write_gen(db.path()));
    if write_gen == 0 {
        return Ok(folders
            .into_iter()
            .map(|sf| {
                let count = smart_folders::resolvable_ast(&sf)
                    .ok()
                    .and_then(|ast| search::count_ast(conn, &ast, None).ok())
                    .unwrap_or(0);
                SmartFolderDto {
                    id: sf.id,
                    name: sf.name,
                    query_text: sf.query_text,
                    asset_count: count,
                    created_at: sf.created_at,
                    updated_at: sf.updated_at,
                }
            })
            .collect());
    }

    let db_key = normalize_path_key(db.path());
    let data_version = db.pragma_i64("data_version").unwrap_or(0);
    let minute_bucket = now_ms() / 60_000;
    let keys: Vec<SmartFolderKey> = folders
        .iter()
        .map(|sf| smart_folder_fingerprint(sf, minute_bucket))
        .collect();

    let mut counts: Vec<Option<i64>> = vec![None; folders.len()];
    {
        let map = SMART_FOLDER_COUNT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map
            .get(&db_key)
            .filter(|e| e.data_version == data_version && e.write_gen == write_gen)
        {
            for (idx, k) in keys.iter().enumerate() {
                counts[idx] = entry.counts.get(k).copied();
            }
        }
    }

    let mut newly_computed: Vec<(SmartFolderKey, i64)> = Vec::new();
    for (idx, sf) in folders.iter().enumerate() {
        if counts[idx].is_none() {
            let count = smart_folders::resolvable_ast(sf)
                .ok()
                .and_then(|ast| search::count_ast(conn, &ast, None).ok())
                .unwrap_or(0);
            counts[idx] = Some(count);
            newly_computed.push((keys[idx].clone(), count));
        }
    }

    // 仅当整个计算期间未发生并发写（write_gen 未推进）时才回填缓存，防止 MVCC 旧快照污染新代数
    if !newly_computed.is_empty() && pool::db_write_gen(db.path()) == write_gen {
        let mut map = SMART_FOLDER_COUNT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if !map.contains_key(&db_key) && map.len() >= MAX_CACHED_SMART_DBS {
            map.clear();
        }
        let entry = map.entry(db_key).or_default();
        if (entry.data_version != data_version || entry.write_gen != write_gen)
            && write_gen >= entry.write_gen
        {
            entry.data_version = data_version;
            entry.write_gen = write_gen;
            entry.counts.clear();
        }
        if entry.data_version == data_version && entry.write_gen == write_gen {
            if entry.counts.len() + newly_computed.len() > MAX_CACHED_SMART_FOLDERS_PER_DB {
                entry.counts.clear();
            }
            for (k, v) in newly_computed {
                entry.counts.insert(k, v);
            }
        }
    }

    Ok(folders
        .into_iter()
        .zip(counts)
        .map(|(sf, count)| SmartFolderDto {
            id: sf.id,
            name: sf.name,
            query_text: sf.query_text,
            asset_count: count.unwrap_or(0),
            created_at: sf.created_at,
            updated_at: sf.updated_at,
        })
        .collect())
}

fn map_search_result(res: MiaoResult<search::SearchResult>) -> MiaoResult<SnapshotSearchOutput> {
    match res {
        Ok(sr) => Ok((
            sr.cards,
            Some(sr.total),
            Some(sr.scope.as_str().to_string()),
            Some(sr.scope.label().to_string()),
            sr.issues,
            None,
        )),
        Err(MiaoError::QuerySyntax(msg)) => Ok((Vec::new(), Some(0), None, None, Vec::new(), Some(msg))),
        Err(other) => Err(other),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_snapshot_smart_folder(
    db: &Db,
    sf_id: &str,
    collapse_stacks: bool,
    expanded_stack_ids: &[String],
    collapsed_stack_ids: &[String],
    limit: Option<i64>,
    offset: Option<i64>,
) -> MiaoResult<SnapshotSearchOutput> {
    let conn = db.conn();
    let Some(sf) = smart_folders::get(conn, sf_id)? else {
        return Ok((Vec::new(), Some(0), None, None, Vec::new(), Some("目标智能文件夹不存在或已被删除".to_string())));
    };
    let ast = match smart_folders::resolvable_ast(&sf) {
        Ok(a) => a,
        Err(e) => return Ok((Vec::new(), Some(0), None, None, Vec::new(), Some(e.to_string()))),
    };
    let req = SearchRequest {
        query_text: sf.query_text,
        current_folder_id: None,
        collapse_stacks,
        expanded_stack_ids: expanded_stack_ids.to_vec(),
        collapsed_stack_ids: collapsed_stack_ids.to_vec(),
        limit,
        offset,
    };
    map_search_result(search::search_ast(conn, &ast, &req))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_snapshot_search(
    db: &Db,
    query_text: &str,
    current_folder_id: Option<&str>,
    collapse_stacks: bool,
    expanded_stack_ids: &[String],
    collapsed_stack_ids: &[String],
    limit: Option<i64>,
    offset: Option<i64>,
) -> MiaoResult<SnapshotSearchOutput> {
    let req = SearchRequest {
        query_text: query_text.to_string(),
        current_folder_id: current_folder_id.map(str::to_string),
        collapse_stacks,
        expanded_stack_ids: expanded_stack_ids.to_vec(),
        collapsed_stack_ids: collapsed_stack_ids.to_vec(),
        limit,
        offset,
    };
    map_search_result(search::search(db.conn(), &req))
}

#[cfg(test)]
pub(crate) fn search_assets_sync(db_path: &Path, req_json: &str) -> MiaoFfiResult {
    #[derive(serde::Deserialize, Default)]
    #[serde(rename_all = "camelCase")]
    struct SearchReqDto {
        #[serde(default)]
        query_text: String,
        #[serde(default)]
        current_folder_id: Option<String>,
        #[serde(default)]
        collapse_stacks: bool,
        #[serde(default)]
        expanded_stack_ids: Vec<String>,
        #[serde(default)]
        collapsed_stack_ids: Vec<String>,
        #[serde(default)]
        limit: Option<i64>,
        #[serde(default)]
        offset: Option<i64>,
    }
    let req: SearchReqDto = match crate::ffi_util::parse_req(req_json, "req_json") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let sreq = SearchRequest {
        query_text: req.query_text,
        current_folder_id: req.current_folder_id.filter(|s| !s.is_empty()),
        collapse_stacks: req.collapse_stacks,
        expanded_stack_ids: req.expanded_stack_ids,
        collapsed_stack_ids: req.collapsed_stack_ids,
        limit: req.limit.or(Some(miaopic_core::db::query::AssetQuery::DEFAULT_LIMIT)),
        offset: req.offset,
    };
    crate::ffi_util::ro_json_op(db_path, |db| {
        let sr = search::search(db.conn(), &sreq)?;
        Ok(json!({
            "cards": sr.cards,
            "total": sr.total,
            "scope": sr.scope.as_str(),
            "scopeLabel": sr.scope.label(),
            "issues": sr.issues,
        }))
    })
}

#[cfg(test)]
pub(crate) fn smart_folder_list_sync(db_path: &Path) -> MiaoFfiResult {
    if !db_path.exists() {
        return json_ok(&Vec::<SmartFolderDto>::new());
    }
    crate::ffi_util::ro_json_op(db_path, list_smart_folders_with_counts)
}

pub(crate) fn smart_folder_create_sync(db_path: &Path, name: &str, query_text: &str) -> MiaoFfiResult {
    rw_json_op(db_path, |db| {
        let sf = smart_folders::create(db.conn(), name, query_text)?;
        let asset_count = smart_folders::resolvable_ast(&sf)
            .ok()
            .and_then(|ast| search::count_ast(db.conn(), &ast, None).ok())
            .unwrap_or(0);
        Ok(SmartFolderDto {
            id: sf.id,
            name: sf.name,
            query_text: sf.query_text,
            asset_count,
            created_at: sf.created_at,
            updated_at: sf.updated_at,
        })
    })
}

pub(crate) fn smart_folder_rename_sync(db_path: &Path, id: &str, new_name: &str) -> MiaoFfiResult {
    rw_json_op(db_path, |db| {
        smart_folders::rename(db.conn(), id, new_name)?;
        Ok(json!({ "id": id, "name": new_name.trim() }))
    })
}

#[cfg(test)]
pub(crate) fn smart_folder_update_query_sync(db_path: &Path, id: &str, query_text: &str) -> MiaoFfiResult {
    rw_json_op(db_path, |db| {
        smart_folders::update_query(db.conn(), id, query_text)?;
        Ok(json!({ "id": id, "queryText": query_text }))
    })
}

pub(crate) fn smart_folder_delete_sync(db_path: &Path, id: &str) -> MiaoFfiResult {
    rw_json_op(db_path, |db| {
        smart_folders::delete(db.conn(), id)?;
        Ok(json!({ "deleted": id }))
    })
}
