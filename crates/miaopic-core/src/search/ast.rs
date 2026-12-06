//! `SearchAst`：检索条件的结构化表示。
//!
//! ## 两份用途
//!
//! 1. **执行**：[`super::sql`] 把 AST 翻译成 SQL 条件片段
//! 2. **持久化**：`smart_folders.ast_json` 存的就是本文类型的 JSON
//!
//! 因此本文件的 `serde` 表示是**对外契约**：字段改名会让所有
//! 已保存的智能文件夹失效。改动时必须同步 `docs/contracts.md`
//! 并加迁移。
//!
//! ## 为什么不用 `#[serde(rename_all)]` 直接对齐前端
//!
//! 前端拿到的是 **NapiSearchResult**（扁平的结果对象），不是 AST。
//! AST 只在 Rust 内部与 `smart_folders` 之间流转，所以可以自由用
//! Rust 风格的 `snake_case`。真正的跨语言契约在 `napi_search.rs`。
//!
//! ## 与设计文档 6.2 的差异
//!
//! 设计文档给的骨架是：
//!
//! ```text
//! struct SearchAst {
//!     scope: Scope,
//!     filters: Vec<FilterNode>,          // W/H/R/S/F/T/*/D
//!     color: Option<LabColor>,           // C=
//!     keywords: Vec<String>,
//!     ext_filters: Vec<ExtFilterNode>,   // 二期插件字段
//! }
//! ```
//!
//! 实现时调整了两处（都是**简化**，且能力不减）：
//!
//! 1. `color` 从 `Option<LabColor>` 变成 `Vec<ColorFilter>` ——
//!    `C=暖黄 C!红` 这种组合是合法的（AND 语义），单值表达不了。
//! 2. `ext_filters` 暂不落地：二期才开放，先留着字段会让序列化格式
//!    产生「永远为空的必填项」。等插件字段真正实现时再以
//!    向后兼容的方式追加（serde 默认容忍缺字段）。

use serde::{Deserialize, Serialize};

use crate::color::{self, Lab};
use crate::error::{MiaoError, MiaoResult};

use super::token::{Field, Op, ParsedQuery, Scope, Term};
use super::value::{self, DateBasis};

/// 一条字段条件（`W/H/R/S/F/T/*/D`）。
///
/// ## `value` 为什么是字符串
///
/// 词法层不校验值是否合法（`F=PNG,AI` 的合法性只有 SQL 层知道，
/// 而 `F` 其实**不校验**）。保留原始字符串让两条路径都畅通：
/// - 序列化后原样可读（`smart_folders.ast_json` 里 `"value": "16:9"`）
/// - SQL 层按字段自行解析，解析失败时错误信息能指回用户输入
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterNode {
    /// 字段的规范字符：`W` `H` `R` `S` `F` `T` `*` `D`
    pub field: String,
    /// 操作符：`=` `+` `-` `~` `!`
    pub op: String,
    /// 原始值（可能含逗号 OR 列表、`~` 区间）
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

    /// 还原成 `Field`（未知字段返回 None，用于兼容旧 AST）。
    pub fn parsed_field(&self) -> Option<Field> {
        Field::from_name(&self.field)
    }

    /// 还原成 `Op`。
    pub fn parsed_op(&self) -> Option<Op> {
        self.op.chars().next().and_then(Op::from_char)
    }
}

/// 色彩条件（`C=` / `C!`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorFilter {
    /// 用户输入的原始值（`#FF5500` / `暖黄`）
    pub value: String,
    /// 解析出的 Lab（D65）。解析失败时为 `None`，SQL 层直接报错。
    pub lab: Option<LabDto>,
    /// `true` = 排除（`C!红`），`false` = 包含（`C=红`）
    pub negated: bool,
    /// 原始操作符字符（供 SQL 层拒绝 `C+红` / `C-红` 等非法操作符；旧 AST 缺省时按 negated 兜底）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
}

/// 可序列化的 Lab。
///
/// 直接用 `Lab` 需要给它加 `serde` 派生 —— 但 `color` 模块不该
/// 因为「便于持久化」就背上序列化依赖（它也被媒体管线用）。
/// 显式的 DTO 让两个模块的耦合保持单向。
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
        Self {
            l: l.l,
            a: l.a,
            b: l.b,
        }
    }
}

/// 日期条件（`D-7d` / `D+20260101`）。
///
/// 与其它字段分开存：日期的比较方向语义有歧义（设计文档六.4 专门
/// 用一段话解释「`D-7d` = 最近 7 天内」而**不是**「早于 7 天前」），
/// 因此这里把解析后的基准与方向都固化下来，避免每次执行时重新解释。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DateFilter {
    pub op: String,
    /// 相对天数（区间时表示较小天数端）
    pub days: Option<i64>,
    /// 相对天数区间上界（TODO-SEARCH-2，如 `D=7d~30d` 的 30）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days_end: Option<i64>,
    /// 绝对日期对应的时间戳（毫秒；区间时表示较早日期端）
    pub at_ms: Option<i64>,
    /// 绝对日期区间上界时间戳（毫秒，TODO-SEARCH-2，如 `D=20260101~20260201`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms_end: Option<i64>,
    /// 原始值（回显与错误定位用）
    pub raw: String,
}

/// 一次检索的完整条件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchAst {
    /// 作用域：`current` / `all` / `layer` / `board`
    pub scope: String,
    /// 结构化字段条件（W/H/R/S/F/T/*）
    pub filters: Vec<FilterNode>,
    /// 日期条件（独立，因为语义特殊；支持多条组合，如 `D+20260101 D-20261231`）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dates: Vec<DateFilter>,
    /// 色彩条件（`C=` / `C!`），可能多条
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub colors: Vec<ColorFilter>,
    /// 自由文本关键词（走 FTS5）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    /// 插件扩展元数据检索条件（`META:` / `contributes.searchFields`，向后兼容旧 AST）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ext_filters: Vec<super::ext_meta::ExtFilterNode>,
    /// 语法降级说明（只用于 UI 提示，不参与执行）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<String>,
}

impl SearchAst {
    /// 从解析后的词元构建 AST。
    ///
    /// 值解析失败（如 `W=abc`）**不中断构建**：错误信息进 `issues`，
    /// 该条件被丢弃。这样用户仍能拿到其余条件的搜索结果，
    /// 而不是被一个笔误挡住整个查询（对应 `ParsedQuery::has_only_errors`
    /// 之外的「部分成功」路径）。
    pub fn from_parsed(parsed: &ParsedQuery) -> Self {
        let mut filters = Vec::new();
        let mut dates: Vec<DateFilter> = Vec::new();
        let mut colors = Vec::new();
        let mut keywords = Vec::new();
        let mut ext_filters = Vec::new();
        let mut issues = Vec::new();

        for term in &parsed.terms {
            match term {
                Term::Directive {
                    directive, raw, ..
                } => {
                    if directive.field == Field::Date {
                        if directive.op == Op::Range {
                            match parse_date_range(&directive.value) {
                                Ok(df) => dates.push(df),
                                Err(e) => issues.push(format!("{raw}: {e}")),
                            }
                            continue;
                        }
                        match value::parse_date_value(&directive.value) {
                            Ok(basis) => {
                                let (days, at_ms) = match basis {
                                    DateBasis::RelativeDays(d) => (Some(d), None),
                                    DateBasis::Absolute { at_ms } => (None, Some(at_ms)),
                                };
                                dates.push(DateFilter {
                                    op: directive.op.as_char().to_string(),
                                    days,
                                    days_end: None,
                                    at_ms,
                                    at_ms_end: None,
                                    raw: directive.value.clone(),
                                });
                            }
                            Err(e) => issues.push(format!("{raw}: {e}")),
                        }
                        continue;
                    }

                    if directive.field == Field::Color {
                        if directive.value.trim().eq_ignore_ascii_case("HDR") {
                            filters.push(FilterNode::from_directive(
                                Field::Hdr,
                                directive.op,
                                "1",
                            ));
                            continue;
                        }
                        colors.push(ColorFilter {
                            value: directive.value.clone(),
                            lab: color::parse_color(&directive.value).map(Into::into),
                            negated: directive.op == Op::Neq,
                            op: Some(directive.op.as_char().to_string()),
                        });
                        continue;
                    }

                    filters.push(FilterNode::from_directive(
                        directive.field,
                        directive.op,
                        &directive.value,
                    ));
                }
                Term::ExtDirective { directive, .. } => {
                    ext_filters.push(super::ext_meta::ExtFilterNode::from_directive(directive));
                }
                Term::Keyword { raw, issue, .. } => {
                    // ## 降级词元**不**当关键词执行
                    //
                    // `W=` / `*abc` 这类词元是「指令打错字」，不是用户想搜的
                    // 文本。若把它们当关键词丢进 FTS 的 AND 链，`W=` 会被切成
                    // token `W`，几乎永远匹配不到，结果是「一个笔误让整个
                    // 搜索返回空」——用户会以为搜索坏了。
                    //
                    // 而 `Z+5`（未知字段前缀）没有 issue，是真正的普通词，
                    // **必须**参与检索。这条分界线就是 `issue` 的有无。
                    //
                    // 注意词法层（`token.rs`）仍把它标成 keyword + issue，
                    // 那是给 UI 画琥珀色胶囊用的，与「要不要执行」是两回事。
                    match issue {
                        Some(i) => issues.push(format!("{raw}: {i}")),
                        None => keywords.push(raw.clone()),
                    }
                }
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

    /// 作用域还原。
    pub fn parsed_scope(&self) -> Scope {
        Scope::parse_str(&self.scope).unwrap_or_default()
    }

    /// 是否为空查询（没有任何条件）。
    pub fn is_empty(&self) -> bool {
        self.filters.is_empty()
            && self.dates.is_empty()
            && self.colors.is_empty()
            && self.keywords.is_empty()
            && self.ext_filters.is_empty()
    }

    /// 序列化为 `smart_folders.ast_json`。
    pub fn to_json(&self) -> MiaoResult<String> {
        serde_json::to_string(self)
            .map_err(|e| MiaoError::Unknown(format!("SearchAst 序列化失败: {e}")))
    }

    /// 从 `ast_json` 反序列化。
    ///
    /// 失败返回 `ERR_QUERY_SYNTAX` —— 这通常意味着**旧版本的 AST
    /// 格式不再兼容**（字段改名）。此时上层应回退到「用 query_text
    /// 重新解析」而不是显示空结果（`smart_folders` 同时存了原文）。
    pub fn from_json(json: &str) -> MiaoResult<Self> {
        serde_json::from_str(json)
            .map_err(|e| MiaoError::QuerySyntax(format!("智能文件夹 AST 已过期: {e}")))
    }

    /// 解析查询串为 AST。语法全错（含所有指令都在值解析阶段失败）时返回 `ERR_QUERY_SYNTAX`。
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
        // 例如单独输入 `D=abc`：词法层是合法指令，但值解析失败后没有任何有效条件。
        // 若直接放行会变成空 AST 返回全库素材，必须显式报错。
        if ast.is_empty() && !ast.issues.is_empty() {
            return Err(MiaoError::QuerySyntax(ast.issues.join("；")));
        }
        Ok(ast)
    }
}

/// 解析日期区间（`D=20260101~20260201` 或 `D=7d~30d`，TODO-SEARCH-2）。
fn parse_date_range(raw: &str) -> MiaoResult<DateFilter> {
    let (a, b) = raw
        .split_once('~')
        .ok_or_else(|| MiaoError::QuerySyntax(format!("日期区间应包含 ~，实际 {raw:?}")))?;
    let start = value::parse_date_value(a)?;
    let end = value::parse_date_value(b)?;
    match (start, end) {
        (DateBasis::Absolute { at_ms: lo }, DateBasis::Absolute { at_ms: hi }) => {
            let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
            Ok(DateFilter {
                op: Op::Range.as_char().to_string(),
                days: None,
                days_end: None,
                at_ms: Some(lo),
                at_ms_end: Some(hi),
                raw: raw.to_string(),
            })
        }
        (DateBasis::RelativeDays(lo), DateBasis::RelativeDays(hi)) => {
            let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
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
