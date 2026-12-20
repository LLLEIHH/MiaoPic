//! Omni-Bar 词法类型定义（`Field` / `Op` / `Scope` / `Directive` / `Term` / `ParsedQuery`）。
//!
//! 解析函数位于 `token_lex.rs` 并在此 re-export。

use std::fmt;

/// 指令字段（内置 25 个原生字段，含 EXIF 与 AI 参数检索）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    Width,
    Height,
    Ratio,
    Size,
    Format,
    Tag,
    Star,
    Color,
    Date,
    Hdr,
    Model,
    Lora,
    Provenance,
    Ocr,
    Generator,
    Steps,
    Cfg,
    Sampler,
    Seed,
    Iso,
    Camera,
    Lens,
    Focal,
    Aperture,
    Shutter,
}

impl Field {
    const fn meta(self) -> (Option<char>, &'static str, &'static str) {
        match self {
            Field::Width => (Some('W'), "W", "宽度"),
            Field::Height => (Some('H'), "H", "高度"),
            Field::Ratio => (Some('R'), "R", "宽高比"),
            Field::Size => (Some('S'), "S", "文件大小"),
            Field::Format => (Some('F'), "F", "格式"),
            Field::Tag => (Some('T'), "T", "标签"),
            Field::Star => (Some('*'), "*", "星级"),
            Field::Color => (Some('C'), "C", "主色调"),
            Field::Date => (Some('D'), "D", "日期"),
            Field::Hdr => (None, "HDR", "HDR"),
            Field::Model => (None, "MODEL", "AI 模型"),
            Field::Lora => (None, "LORA", "LoRA"),
            Field::Provenance => (None, "SRC", "来源"),
            Field::Ocr => (None, "OCR", "图内文字"),
            Field::Generator => (None, "GEN", "AI 工具"),
            Field::Steps => (None, "STEPS", "步数"),
            Field::Cfg => (None, "CFG", "CFG"),
            Field::Sampler => (None, "SAMPLER", "采样器"),
            Field::Seed => (None, "SEED", "种子"),
            Field::Iso => (None, "ISO", "ISO"),
            Field::Camera => (None, "CAMERA", "相机"),
            Field::Lens => (None, "LENS", "镜头"),
            Field::Focal => (None, "FOCAL", "焦距"),
            Field::Aperture => (None, "APERTURE", "光圈"),
            Field::Shutter => (None, "SHUTTER", "快门"),
        }
    }

    /// 单字符前缀 → 字段（大小写不敏感；未知前缀返回 `None`，降级为普通词）。
    pub fn from_prefix(c: char) -> Option<Self> {
        match c.to_ascii_uppercase() {
            'W' => Some(Field::Width),
            'H' => Some(Field::Height),
            'R' => Some(Field::Ratio),
            'S' => Some(Field::Size),
            'F' => Some(Field::Format),
            'T' => Some(Field::Tag),
            'C' => Some(Field::Color),
            'D' => Some(Field::Date),
            '*' => Some(Field::Star),
            _ => None,
        }
    }

    /// 从序列化字符串名还原字段（支持多字符内置字段与单字符字段）。
    pub fn from_name(s: &str) -> Option<Self> {
        for (name, field) in [
            ("HDR", Field::Hdr),
            ("MODEL", Field::Model),
            ("LORA", Field::Lora),
            ("SRC", Field::Provenance),
            ("OCR", Field::Ocr),
            ("GEN", Field::Generator),
            ("STEPS", Field::Steps),
            ("CFG", Field::Cfg),
            ("SAMPLER", Field::Sampler),
            ("SEED", Field::Seed),
            ("ISO", Field::Iso),
            ("CAMERA", Field::Camera),
            ("LENS", Field::Lens),
            ("FOCAL", Field::Focal),
            ("APERTURE", Field::Aperture),
            ("SHUTTER", Field::Shutter),
        ] {
            if s.eq_ignore_ascii_case(name) {
                return Some(field);
            }
        }
        let mut chars = s.chars();
        let first = chars.next()?;
        chars.next().is_none().then(|| Self::from_prefix(first)).flatten()
    }

    /// 单字符前缀字段的规范字符；多字符字段（`Field::Hdr`）返回 `None`。
    pub fn as_char(self) -> Option<char> {
        self.meta().0
    }

    /// 字段的规范标识串（AST 持久化与错误提示用）。
    pub fn as_str(self) -> &'static str {
        self.meta().1
    }

    /// 人话标签（胶囊 title 用）。
    pub fn label(self) -> &'static str {
        self.meta().2
    }
}

/// 操作符（`=`, `+`, `-`, `~`, `!`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Gt,
    Lt,
    Range,
    Neq,
}

impl Op {
    const fn meta(self) -> (char, &'static str) {
        match self {
            Op::Eq => ('=', "等于"),
            Op::Gt => ('+', "大于"),
            Op::Lt => ('-', "小于"),
            Op::Range => ('~', "区间"),
            Op::Neq => ('!', "排除"),
        }
    }

    pub fn from_char(c: char) -> Option<Self> {
        match c {
            '=' => Some(Op::Eq),
            '+' => Some(Op::Gt),
            '-' => Some(Op::Lt),
            '~' => Some(Op::Range),
            '!' => Some(Op::Neq),
            _ => None,
        }
    }

    pub fn as_char(self) -> char {
        self.meta().0
    }

    pub fn label(self) -> &'static str {
        self.meta().1
    }
}

/// 作用域前缀（无前缀 / `A/` / `./` / `B/`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    #[default]
    CurrentTree,
    Global,
    CurrentOnly,
    Board,
}

impl Scope {
    const fn meta(self) -> (&'static str, &'static str) {
        match self {
            Scope::CurrentTree => ("current", "当前文件夹及子文件夹"),
            Scope::Global => ("all", "整个素材库"),
            Scope::CurrentOnly => ("layer", "仅当前层"),
            Scope::Board => ("board", "白板"),
        }
    }

    pub fn label(self) -> &'static str {
        self.meta().1
    }

    /// 序列化用的稳定标识（写入 `smart_folders.ast_json`，不可改动）。
    pub fn as_str(self) -> &'static str {
        self.meta().0
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s {
            "current" => Some(Scope::CurrentTree),
            "all" => Some(Scope::Global),
            "layer" => Some(Scope::CurrentOnly),
            "board" => Some(Scope::Board),
            _ => None,
        }
    }
}

/// 格式化指令的人类可读胶囊标签（内置指令与插件扩展指令共用）。
pub(crate) fn format_directive_label(field_label: &str, op: Op, value: &str) -> String {
    if op == Op::Range {
        format!("{field_label} 在 {} 之间", value.replacen('~', " ~ ", 1))
    } else {
        format!("{field_label} {} {value}", op.label())
    }
}

/// 一个成功解析出的内置指令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Directive {
    pub field: Field,
    pub op: Op,
    pub value: String,
}

/// 解析失败原因（词元降级为关键词，用于 UI 琥珀色胶囊提示与 `ERR_QUERY_SYNTAX` 判定）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseIssue {
    MissingOp { field: Field },
    MissingValue { field: Field },
    RangeNeedsBounds,
    StarSyntax,
}

impl fmt::Display for ParseIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseIssue::MissingOp { field } => write!(f, "{} 后应跟操作符（= + - ! ~）", field.as_str()),
            ParseIssue::MissingValue { field } => write!(f, "{} 后缺少值", field.as_str()),
            ParseIssue::RangeNeedsBounds => write!(f, "区间语法应为 W=1000~2000"),
            ParseIssue::StarSyntax => write!(f, "星级语法应为 *=5 或 *+4"),
        }
    }
}

/// 一个词元：内置指令、插件扩展指令或关键词。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    Directive {
        raw: String,
        directive: Directive,
        label: String,
    },
    ExtDirective {
        raw: String,
        directive: super::ext_meta::ExtDirective,
        label: String,
    },
    Keyword {
        raw: String,
        quoted: bool,
        issue: Option<ParseIssue>,
    },
}

impl Term {
    pub fn raw(&self) -> &str {
        match self {
            Term::Directive { raw, .. }
            | Term::ExtDirective { raw, .. }
            | Term::Keyword { raw, .. } => raw,
        }
    }

    pub fn is_directive(&self) -> bool {
        matches!(self, Term::Directive { .. } | Term::ExtDirective { .. })
    }

    pub fn issue(&self) -> Option<&ParseIssue> {
        match self {
            Term::Keyword { issue, .. } => issue.as_ref(),
            _ => None,
        }
    }
}

/// 一次完整词法解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedQuery {
    pub scope: Scope,
    pub terms: Vec<Term>,
}

impl ParsedQuery {
    pub fn directives(&self) -> impl Iterator<Item = &Directive> {
        self.terms.iter().filter_map(|t| match t {
            Term::Directive { directive, .. } => Some(directive),
            _ => None,
        })
    }

    pub fn ext_directives(&self) -> impl Iterator<Item = &super::ext_meta::ExtDirective> {
        self.terms.iter().filter_map(|t| match t {
            Term::ExtDirective { directive, .. } => Some(directive),
            _ => None,
        })
    }

    /// 全部关键词文本（含语法降级词元，供 UI 回显；执行层由 `SearchAst::from_parsed` 过滤 `issue`）。
    pub fn keywords(&self) -> impl Iterator<Item = &str> {
        self.terms.iter().filter_map(|t| match t {
            Term::Keyword { raw, .. } => Some(raw.as_str()),
            _ => None,
        })
    }

    /// 仅当存在词元且**全部**为带错误的降级词元时返回 `true`（触发 `ERR_QUERY_SYNTAX`）。
    pub fn has_only_errors(&self) -> bool {
        !self.terms.is_empty()
            && self
                .terms
                .iter()
                .all(|t| matches!(t, Term::Keyword { issue: Some(_), .. }))
    }
}

pub use super::token_lex::{parse, parse_scope, parse_term, split_terms};

#[cfg(test)]
#[path = "token_tests.rs"]
mod tests;
