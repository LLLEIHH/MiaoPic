//! Omni-Bar 插件扩展检索字段注册表、解析器与参数化 SQL 生成器。
//!
//! 支持两种查询形态：
//! 1. 通用元数据指令：`META:<metaKey><op><value>`（如 `META:ai.model=sdxl`、`META:ai.steps+20`）
//! 2. 插件声明字段（`manifest.contributes.searchFields`）：如 `ISO+1600`、`MODEL=sdxl`、`MP+12`

use std::sync::LazyLock;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use crate::db::query_spec::QuerySpec;
use crate::error::{MiaoError, MiaoResult};

use super::token::{Op, Term};

/// 已注册的插件 Omni-Bar 检索字段定义。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredSearchField {
    pub plugin_id: String,
    /// 规范化大写字段键，如 `"ISO"`、`"MODEL"`、`"MP"`
    pub field_key: String,
    pub label: String,
    pub meta_key: String,
    /// `"string"` 或 `"number"`
    pub value_type: String,
    pub supported_ops: Vec<String>,
    #[serde(default)]
    pub hint: Option<String>,
}

/// 词法层解析出的插件扩展指令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtDirective {
    pub field_key: String,
    pub label: String,
    pub meta_key: String,
    pub plugin_id: Option<String>,
    /// `"string"` | `"number"` | `"auto"`
    pub value_type: String,
    pub op: Op,
    pub value: String,
}

/// 持久化到 `SearchAst.ext_filters` 的插件扩展条件节点（向后兼容旧智能文件夹 AST）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtFilterNode {
    pub field_key: String,
    pub meta_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    pub value_type: String,
    pub op: String,
    pub value: String,
}

impl ExtFilterNode {
    pub fn from_directive(d: &ExtDirective) -> Self {
        Self {
            field_key: d.field_key.clone(),
            meta_key: d.meta_key.clone(),
            plugin_id: d.plugin_id.clone(),
            value_type: d.value_type.clone(),
            op: d.op.as_char().to_string(),
            value: d.value.clone(),
        }
    }

    pub fn parsed_op(&self) -> Option<Op> {
        self.op.chars().next().and_then(Op::from_char)
    }
}

static REGISTERED_FIELDS: LazyLock<RwLock<Vec<RegisteredSearchField>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

/// 原子替换当前生效的插件扩展检索字段（由宿主在刷新/启停插件时同步调用）。
pub fn set_registered_search_fields(mut fields: Vec<RegisteredSearchField>) {
    for f in &mut fields {
        f.field_key = f.field_key.trim().to_ascii_uppercase();
    }
    // 长前缀优先匹配，防止短字段截断长字段
    fields.sort_by(|a, b| {
        b.field_key
            .len()
            .cmp(&a.field_key.len())
            .then_with(|| a.field_key.cmp(&b.field_key))
    });
    *REGISTERED_FIELDS.write() = fields;
}

/// 列出当前已注册的全部插件扩展检索字段（供 Omni-Bar 提示浮层使用）。
pub fn list_registered_search_fields() -> Vec<RegisteredSearchField> {
    REGISTERED_FIELDS.read().clone()
}

/// 尝试将单个词元解析为 `META:<key><op><val>` 或已注册的插件扩展检索字段。
pub(crate) fn try_parse_ext_term(text: &str) -> Option<Term> {
    if let Some(term) = try_parse_universal_meta(text) {
        return Some(term);
    }
    let fields = REGISTERED_FIELDS.read();
    for field in fields.iter() {
        let key_len = field.field_key.len();
        if text.len() <= key_len || !text.is_char_boundary(key_len) {
            continue;
        }
        if !text[..key_len].eq_ignore_ascii_case(&field.field_key) {
            continue;
        }
        let rest = &text[key_len..];
        let Some(raw_op) = rest.chars().next().and_then(Op::from_char) else {
            continue;
        };
        let value = rest[raw_op.as_char().len_utf8()..].trim();
        if value.is_empty() {
            return None;
        }
        let op = if field.value_type == "number"
            && matches!(raw_op, Op::Eq | Op::Range)
            && value.contains('~')
        {
            Op::Range
        } else {
            raw_op
        };
        let label = if op == Op::Range {
            format!("{} 在 {} 之间", field.label, value.replacen('~', " ~ ", 1))
        } else {
            format!("{} {} {value}", field.label, op.label())
        };
        return Some(Term::ExtDirective {
            raw: text.to_string(),
            label,
            directive: ExtDirective {
                field_key: field.field_key.clone(),
                label: field.label.clone(),
                meta_key: field.meta_key.clone(),
                plugin_id: Some(field.plugin_id.clone()),
                value_type: field.value_type.clone(),
                op,
                value: value.to_string(),
            },
        });
    }
    None
}

fn try_parse_universal_meta(text: &str) -> Option<Term> {
    if text.len() <= 5 || !text.is_char_boundary(5) || !text[..5].eq_ignore_ascii_case("META:") {
        return None;
    }
    let body = &text[5..];
    let op_pos = body.find(|c: char| Op::from_char(c).is_some())?;
    let meta_key = body[..op_pos].trim();
    if meta_key.is_empty()
        || !meta_key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return None;
    }
    let op_char = body[op_pos..].chars().next()?;
    let raw_op = Op::from_char(op_char)?;
    let value = body[op_pos + op_char.len_utf8()..].trim();
    if value.is_empty() {
        return None;
    }
    let op = if matches!(raw_op, Op::Eq | Op::Range) && is_numeric_range(value) {
        Op::Range
    } else {
        raw_op
    };
    let label = if op == Op::Range {
        format!("{meta_key} 在 {} 之间", value.replacen('~', " ~ ", 1))
    } else {
        format!("{meta_key} {} {value}", op.label())
    };
    Some(Term::ExtDirective {
        raw: text.to_string(),
        label,
        directive: ExtDirective {
            field_key: format!("META:{meta_key}"),
            label: meta_key.to_string(),
            meta_key: meta_key.to_string(),
            plugin_id: None,
            value_type: "auto".to_string(),
            op,
            value: value.to_string(),
        },
    })
}

/// 校验已注册扩展字段是否允许指定操作符（供 SQL 执行与 FFI 胶囊提示共用）。
pub fn validate_ext_directive_op(
    field_key: &str,
    plugin_id: Option<&str>,
    value_type: &str,
    op: Op,
) -> MiaoResult<()> {
    let op_str = op.as_char().to_string();
    if let Some(pid) = plugin_id {
        let fields = REGISTERED_FIELDS.read();
        if let Some(reg) = fields
            .iter()
            .find(|f| f.plugin_id == pid && f.field_key.eq_ignore_ascii_case(field_key))
        {
            if !reg.supported_ops.is_empty() && !reg.supported_ops.iter().any(|s| s == &op_str) {
                return Err(MiaoError::QuerySyntax(format!(
                    "{} 不支持操作符 {}（允许: {}）",
                    field_key,
                    op_str,
                    reg.supported_ops.join(" ")
                )));
            }
        }
    }
    if value_type == "string" && !matches!(op, Op::Eq | Op::Neq) {
        return Err(MiaoError::QuerySyntax(format!(
            "{} 为文本字段，仅支持 = 与 ! 操作符",
            field_key
        )));
    }
    Ok(())
}

fn parse_finite_f64(raw: &str) -> Option<f64> {
    let v: f64 = raw.trim().parse().ok()?;
    if v.is_finite() {
        Some(v)
    } else {
        None
    }
}

fn is_numeric_range(val: &str) -> bool {
    let Some((a, b)) = val.split_once('~') else {
        return false;
    };
    parse_finite_f64(a).is_some() && parse_finite_f64(b).is_some()
}

/// 将单条插件扩展字段条件追加为 `plugin_asset_meta` 参数化 SQL。
pub(crate) fn apply_ext_filter(spec: &mut QuerySpec, ef: &ExtFilterNode) -> MiaoResult<()> {
    let Some(op) = ef.parsed_op() else {
        return Err(MiaoError::QuerySyntax(format!(
            "扩展字段 {} 使用了不支持的操作符 {:?}",
            ef.field_key, ef.op
        )));
    };

    // 校验已注册字段声明的 supported_ops 以及文本字段操作符边界
    validate_ext_directive_op(&ef.field_key, ef.plugin_id.as_deref(), &ef.value_type, op)?;

    let auto_numeric_eq = ef.value_type == "auto"
        && matches!(op, Op::Eq | Op::Neq)
        && parse_finite_f64(&ef.value).is_some();

    let use_numeric = ef.value_type == "number"
        || (ef.value_type == "auto" && matches!(op, Op::Gt | Op::Lt | Op::Range))
        || auto_numeric_eq;

    let mk_idx = spec.bind(Box::new(ef.meta_key.clone()));
    let plugin_clause = if let Some(pid) = &ef.plugin_id {
        let p_idx = spec.bind(Box::new(pid.clone()));
        format!(" AND pm.plugin_id = ?{p_idx}")
    } else {
        String::new()
    };

    if use_numeric {
        let pred = match op {
            Op::Range => {
                let (a_s, b_s) = ef.value.split_once('~').ok_or_else(|| {
                    MiaoError::QuerySyntax(format!(
                        "{} 区间语法应为 a~b，实际 {:?}",
                        ef.field_key, ef.value
                    ))
                })?;
                let lo = parse_finite_f64(a_s).ok_or_else(|| {
                    MiaoError::QuerySyntax(format!("{} 区间下界不是合法有限数字: {a_s}", ef.field_key))
                })?;
                let hi = parse_finite_f64(b_s).ok_or_else(|| {
                    MiaoError::QuerySyntax(format!("{} 区间上界不是合法有限数字: {b_s}", ef.field_key))
                })?;
                let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
                let n1 = spec.bind(Box::new(lo));
                let n2 = spec.bind(Box::new(hi));
                format!("pm.num_value IS NOT NULL AND pm.num_value BETWEEN ?{n1} AND ?{n2}")
            }
            Op::Eq | Op::Neq if auto_numeric_eq => {
                let num = parse_finite_f64(&ef.value).ok_or_else(|| {
                    MiaoError::QuerySyntax(format!(
                        "{} 需要有限数值参数，实际 {:?}",
                        ef.field_key, ef.value
                    ))
                })?;
                let n = spec.bind(Box::new(num));
                let exact_text = spec.bind(Box::new(ef.value.trim().to_string()));
                // 精确数值匹配优先走 num_value；若该元数据仅写了文本数字则按完整等值比较（避免 '%30%' 误中 '300'）
                format!("(pm.num_value = ?{n} OR (pm.num_value IS NULL AND TRIM(pm.meta_value) = ?{exact_text}))")
            }
            Op::Eq | Op::Neq if ef.value.contains(',') => {
                let mut nums = Vec::new();
                for part in ef.value.split(',') {
                    let trimmed = part.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let num = parse_finite_f64(trimmed).ok_or_else(|| {
                        MiaoError::QuerySyntax(format!(
                            "{} 需要有限数值参数，实际 {:?}",
                            ef.field_key, trimmed
                        ))
                    })?;
                    nums.push(num);
                }
                if nums.is_empty() {
                    return Err(MiaoError::QuerySyntax(format!(
                        "{} 后缺少数值参数",
                        ef.field_key
                    )));
                }
                let placeholders: Vec<String> = nums
                    .into_iter()
                    .map(|v| format!("?{}", spec.bind(Box::new(v))))
                    .collect();
                format!("pm.num_value IS NOT NULL AND pm.num_value IN ({})", placeholders.join(","))
            }
            Op::Eq | Op::Gt | Op::Lt | Op::Neq => {
                let num = parse_finite_f64(&ef.value).ok_or_else(|| {
                    MiaoError::QuerySyntax(format!(
                        "{} 需要有限数值参数，实际 {:?}",
                        ef.field_key, ef.value
                    ))
                })?;
                let n = spec.bind(Box::new(num));
                let cmp = match op {
                    Op::Gt => ">",
                    Op::Lt => "<",
                    _ => "=",
                };
                format!("pm.num_value IS NOT NULL AND pm.num_value {cmp} ?{n}")
            }
        };

        let exists = if op == Op::Neq { "NOT EXISTS" } else { "EXISTS" };
        spec.push_condition(format!(
            "{exists} (SELECT 1 FROM plugin_asset_meta pm WHERE pm.asset_id = a.id AND pm.meta_key = ?{mk_idx}{plugin_clause} AND {pred})"
        ));
        return Ok(());
    }

    // 字符串匹配（支持逗号 OR 列表，大小写不敏感包含匹配）
    if !matches!(op, Op::Eq | Op::Neq) {
        return Err(MiaoError::QuerySyntax(format!(
            "{} 为文本字段，仅支持 = 与 ! 操作符",
            ef.field_key
        )));
    }
    let parts: Vec<String> = ef
        .value
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let escaped = s
                .to_lowercase()
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            format!("%{escaped}%")
        })
        .collect();
    if parts.is_empty() {
        return Err(MiaoError::QuerySyntax(format!(
            "{} 后缺少检索值",
            ef.field_key
        )));
    }

    let likes: Vec<String> = parts
        .into_iter()
        .map(|pat| {
            let idx = spec.bind(Box::new(pat));
            format!("LOWER(pm.meta_value) LIKE ?{idx} ESCAPE '\\'")
        })
        .collect();
    let combined = likes.join(" OR ");
    let exists = if op == Op::Neq { "NOT EXISTS" } else { "EXISTS" };
    spec.push_condition(format!(
        "{exists} (SELECT 1 FROM plugin_asset_meta pm WHERE pm.asset_id = a.id AND pm.meta_key = ?{mk_idx}{plugin_clause} AND ({combined}))"
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::plugin_store::{self, PluginMetaUpsert};
    use crate::db::{LibrarySession, OpenOptions};
    use crate::search::{self, SearchRequest};
    use tempfile::TempDir;

    #[test]
    fn universal_meta_and_registered_search_fields_query_correctly() {
        let tmp = TempDir::new().unwrap();
        let mut session = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();
        session
            .db()
            .conn()
            .execute(
                "INSERT INTO library_roots (id,name,root_path,mode,is_offline,created_at,updated_at)
                 VALUES ('r1','root','C:/tmp','managed',0,1,1)",
                [],
            )
            .unwrap();
        session
            .db()
            .conn()
            .execute(
                "INSERT INTO assets (id,root_id,rel_path,file_name,ext,file_size,file_hash,imported_at,updated_at)
                 VALUES ('a1','r1','1.png','1.png','png',100,'h1',1,1),
                        ('a2','r1','2.png','2.png','png',100,'h2',1,1)",
                [],
            )
            .unwrap();
        plugin_store::meta_set_batch(
            session.db_mut().conn_mut(),
            "miaopic.exif-ai-inspector",
            "a1",
            &[
                PluginMetaUpsert {
                    meta_key: "ai.model".into(),
                    meta_value: "sdxl_turbo_1.0".into(),
                    num_value: None,
                },
                PluginMetaUpsert {
                    meta_key: "ai.steps".into(),
                    meta_value: "30".into(),
                    num_value: Some(30.0),
                },
            ],
        )
        .unwrap();
        plugin_store::meta_set_batch(
            session.db_mut().conn_mut(),
            "miaopic.exif-ai-inspector",
            "a2",
            &[
                PluginMetaUpsert {
                    meta_key: "ai.model".into(),
                    meta_value: "flux_dev".into(),
                    num_value: None,
                },
                PluginMetaUpsert {
                    meta_key: "ai.steps".into(),
                    meta_value: "12".into(),
                    num_value: Some(12.0),
                },
            ],
        )
        .unwrap();

        // 1. 通用 META: 语法（无需注册）
        let r1 = search::search(
            session.db().conn(),
            &SearchRequest {
                query_text: "A/META:ai.model=sdxl META:ai.steps+20".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r1.total, 1);
        assert_eq!(r1.cards[0].id, "a1");

        // 2. 注册插件 searchFields（MODEL / STEPS）
        set_registered_search_fields(vec![
            RegisteredSearchField {
                plugin_id: "miaopic.exif-ai-inspector".into(),
                field_key: "MODEL".into(),
                label: "AI 模型".into(),
                meta_key: "ai.model".into(),
                value_type: "string".into(),
                supported_ops: vec!["=".into(), "!".into()],
                hint: None,
            },
            RegisteredSearchField {
                plugin_id: "miaopic.exif-ai-inspector".into(),
                field_key: "STEPS".into(),
                label: "迭代步数".into(),
                meta_key: "ai.steps".into(),
                value_type: "number".into(),
                supported_ops: vec!["=".into(), "+".into(), "-".into(), "~".into(), "!".into()],
                hint: None,
            },
        ]);

        let r2 = search::search(
            session.db().conn(),
            &SearchRequest {
                query_text: "A/MODEL=flux STEPS=10~15".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r2.total, 1);
        assert_eq!(r2.cards[0].id, "a2");

        // 排除语义（MODEL!sdxl）
        let r3 = search::search(
            session.db().conn(),
            &SearchRequest {
                query_text: "A/MODEL!sdxl".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r3.total, 1);
        assert_eq!(r3.cards[0].id, "a2");

        // 3. 数值等值精确性：插入 steps=300，META:ai.steps=30 绝不得误命中 300
        session
            .db()
            .conn()
            .execute(
                "INSERT INTO assets (id,root_id,rel_path,file_name,ext,file_size,file_hash,imported_at,updated_at)
                 VALUES ('a3','r1','3.png','3.png','png',100,'h3',1,1)",
                [],
            )
            .unwrap();
        plugin_store::meta_set_batch(
            session.db_mut().conn_mut(),
            "miaopic.exif-ai-inspector",
            "a3",
            &[PluginMetaUpsert {
                meta_key: "ai.steps".into(),
                meta_value: "300".into(),
                num_value: Some(300.0),
            }],
        )
        .unwrap();
        let r_exact = search::search(
            session.db().conn(),
            &SearchRequest {
                query_text: "A/META:ai.steps=30".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r_exact.total, 1, "META:ai.steps=30 只能命中 30，绝不得误命中 300");
        assert_eq!(r_exact.cards[0].id, "a1");

        // 4. 操作符白名单与非法非有限数字校验
        let err_op = search::search(
            session.db().conn(),
            &SearchRequest {
                query_text: "A/MODEL+sdxl".into(),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_op.code(), crate::error::ERR_QUERY_SYNTAX);

        let err_nan = search::search(
            session.db().conn(),
            &SearchRequest {
                query_text: "A/STEPS+NaN".into(),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_nan.code(), crate::error::ERR_QUERY_SYNTAX);

        // 清理全局注册，避免影响其它并行单测
        set_registered_search_fields(Vec::new());
        session.close().unwrap();
    }
}
