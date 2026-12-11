//! `SearchAst`：检索条件的结构化表示与 `smart_folders.ast_json` 持久化契约。

use serde::{Deserialize, Serialize};

use crate::color::{self, Lab};
use crate::error::{MiaoError, MiaoResult};

use super::token::{Field, Op, ParsedQuery, Scope, Term};
use super::value::{self, DateBasis};

/// 一条字段条件（`W/H/R/S/F/T/*/HDR`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterNode {
    pub field: String,
    pub op: String,
    pub value: String,
}

impl FilterNode {
    fn from_directive(field: Field, op: Op, value: &str) -> Self {
        Self {
            field: field.as_str().to_string(),
            op: op.as_char().to_string(),
            value: value.to_string(),
        }
    }

    pub fn parsed_field(&self) -> Option<Field> {
        Field::from_name(&self.field)
    }

    pub fn parsed_op(&self) -> Option<Op> {
        self.op.chars().next().and_then(Op::from_char)
    }
}

/// 色彩条件（`C=` / `C!`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorFilter {
    pub value: String,
    pub lab: Option<LabDto>,
    pub negated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
}

/// 可序列化的 CIELAB DTO。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LabDto {
    pub l: f64,
    pub a: f64,
    pub b: f64,
}

impl LabDto {
    pub fn to_lab(self) -> Lab {
        Lab::new(self.l, self.a, self.b)
    }
}

impl From<Lab> for LabDto {
    fn from(l: Lab) -> Self {
        Self { l: l.l, a: l.a, b: l.b }
    }
}

/// 日期条件（`D-7d` / `D+20260101` / `D=7d~30d` / `D=20260101~20260201`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DateFilter {
    pub op: String,
    pub days: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days_end: Option<i64>,
    pub at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms_end: Option<i64>,
    pub raw: String,
}

/// 一次检索的完整条件（`serde` 字段名与 `smart_folders.ast_json` 持久化兼容）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchAst {
    pub scope: String,
    pub filters: Vec<FilterNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dates: Vec<DateFilter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub colors: Vec<ColorFilter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ext_filters: Vec<super::ext_meta::ExtFilterNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<String>,
}

impl SearchAst {
    /// 从解析后的词元构建 AST（单条值解析失败仅写入 `issues`，不中断其余有效条件）。
    pub fn from_parsed(parsed: &ParsedQuery) -> Self {
        let (mut filters, mut dates, mut colors, mut keywords, mut ext_filters, mut issues) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());

        for term in &parsed.terms {
            match term {
                Term::Directive { directive, raw, .. } => match directive.field {
                    Field::Date => {
                        let parsed_date = if directive.op == Op::Range {
                            parse_date_range(&directive.value)
                        } else {
                            value::parse_date_value(&directive.value).map(|basis| {
                                let (days, at_ms) = match basis {
                                    DateBasis::RelativeDays(d) => (Some(d), None),
                                    DateBasis::Absolute { at_ms } => (None, Some(at_ms)),
                                };
                                DateFilter {
                                    op: directive.op.as_char().to_string(),
                                    days,
                                    days_end: None,
                                    at_ms,
                                    at_ms_end: None,
                                    raw: directive.value.clone(),
                                }
                            })
                        };
                        match parsed_date {
                            Ok(df) => dates.push(df),
                            Err(e) => issues.push(format!("{raw}: {e}")),
                        }
                    }
                    Field::Color if directive.value.trim().eq_ignore_ascii_case("HDR") => {
                        filters.push(FilterNode::from_directive(Field::Hdr, directive.op, "1"));
                    }
                    Field::Color => {
                        colors.push(ColorFilter {
                            value: directive.value.clone(),
                            lab: color::parse_color(&directive.value).map(Into::into),
                            negated: directive.op == Op::Neq,
                            op: Some(directive.op.as_char().to_string()),
                        });
                    }
                    field => {
                        filters.push(FilterNode::from_directive(field, directive.op, &directive.value));
                    }
                },
                Term::ExtDirective { directive, .. } => {
                    ext_filters.push(super::ext_meta::ExtFilterNode::from_directive(directive));
                }
                // 带 issue 的降级词元不进 FTS5 AND 链，仅无 issue 的普通词参与全文检索
                Term::Keyword { raw, issue, .. } => match issue {
                    Some(i) => issues.push(format!("{raw}: {i}")),
                    None => keywords.push(raw.clone()),
                },
            }
        }

        Self {
            scope: parsed.scope.as_str().to_string(),
            filters,
            dates,
            colors,
            keywords,
            ext_filters,
            issues,
        }
    }

    pub fn parsed_scope(&self) -> Scope {
        Scope::parse_str(&self.scope).unwrap_or_default()
    }

    pub fn is_empty(&self) -> bool {
        self.filters.is_empty()
            && self.dates.is_empty()
            && self.colors.is_empty()
            && self.keywords.is_empty()
            && self.ext_filters.is_empty()
    }

    pub fn to_json(&self) -> MiaoResult<String> {
        serde_json::to_string(self)
            .map_err(|e| MiaoError::Unknown(format!("SearchAst 序列化失败: {e}")))
    }

    pub fn from_json(json: &str) -> MiaoResult<Self> {
        serde_json::from_str(json)
            .map_err(|e| MiaoError::QuerySyntax(format!("智能文件夹 AST 已过期: {e}")))
    }

    /// 解析查询串为 AST；语法全错或所有指令均在值解析阶段失败时返回 `ERR_QUERY_SYNTAX`。
    pub fn parse_query(input: &str) -> MiaoResult<Self> {
        let parsed = super::token::parse(input);
        if parsed.has_only_errors() {
            let issues: Vec<String> = parsed
                .terms
                .iter()
                .filter_map(|t| t.issue().map(|i| format!("{}: {i}", t.raw())))
                .collect();
            return Err(MiaoError::QuerySyntax(issues.join("；")));
        }
        let ast = Self::from_parsed(&parsed);
        if ast.is_empty() && !ast.issues.is_empty() {
            return Err(MiaoError::QuerySyntax(ast.issues.join("；")));
        }
        Ok(ast)
    }
}

fn parse_date_range(raw: &str) -> MiaoResult<DateFilter> {
    let (a, b) = raw
        .split_once('~')
        .ok_or_else(|| MiaoError::QuerySyntax(format!("日期区间应包含 ~，实际 {raw:?}")))?;
    match (value::parse_date_value(a)?, value::parse_date_value(b)?) {
        (DateBasis::Absolute { at_ms: x }, DateBasis::Absolute { at_ms: y }) => {
            let (lo, hi) = if x <= y { (x, y) } else { (y, x) };
            Ok(DateFilter {
                op: Op::Range.as_char().to_string(),
                days: None,
                days_end: None,
                at_ms: Some(lo),
                at_ms_end: Some(hi),
                raw: raw.to_string(),
            })
        }
        (DateBasis::RelativeDays(x), DateBasis::RelativeDays(y)) => {
            let (lo, hi) = if x <= y { (x, y) } else { (y, x) };
            Ok(DateFilter {
                op: Op::Range.as_char().to_string(),
                days: Some(lo),
                days_end: Some(hi),
                at_ms: None,
                at_ms_end: None,
                raw: raw.to_string(),
            })
        }
        _ => Err(MiaoError::QuerySyntax(
            "日期区间两端必须同为绝对日期（20260101~20260201）或同为相对天数（7d~30d）".into(),
        )),
    }
}

#[cfg(test)]
#[path = "ast_tests.rs"]
mod tests;
