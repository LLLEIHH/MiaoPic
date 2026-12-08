//! Omni-Bar 词法解析：把输入串切成「作用域 + 词元」。
//!
//! ## 这是 TS 版 `useOmniParse.ts` 的逐条移植
//!
//! 设计文档规定「词法解析和 SQL 生成全部放在 Rust 引擎中完成，
//! 严禁前端拼 SQL」。前端那份解析器只用于**实时视觉反馈**（胶囊），
//! 最终查询以本模块为准。
//!
//! 两份实现若行为不一致，用户会看到「胶囊显示 宽 > 2000，
//! 但实际查到的是别的东西」——因此本模块的每个分支都对应
//! `apps/desktop/test/omniParse.spec.ts` 里的一个断言，
//! 迁移验收直接复用了那 31 个用例（见 `token_tests.rs`）。
//!
//! ## 与 TS 版的唯一差别
//!
//! TS 版的 `parseTerm` 把「人话 label」也一起产出（给胶囊的 title 用）。
//! 这里同样返回 `label`，但额外把**结构化结果**（`Directive`）与
//! **错误**（`ParseIssue`）分开：SQL 生成只看结构化部分，
//! 错误只用于 UI 提示与 `ERR_QUERY_SYNTAX` 判定。

use std::fmt;

/// 指令字段（设计文档六.4 的九个原生字段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    /// 宽度（像素）
    Width,
    /// 高度（像素）
    Height,
    /// 宽高比
    Ratio,
    /// 文件大小（K/M/G）
    Size,
    /// 文件格式（后缀，逗号 = OR）
    Format,
    /// 标签名（逗号 = OR）
    Tag,
    /// 星级评分 0~5
    Star,
    /// 主色调（Hex 或预设色名）
    Color,
    /// 导入/修改日期
    Date,
    /// HDR 动态范围类型（`HDR=1` / `HDR=PQ` / `HDR=HLG` / `HDR=LINEAR` / `HDR=GAINMAP`）
    Hdr,
}

impl Field {
    /// 单字符前缀 → 字段。大小写不敏感。
    ///
    /// 返回 `None` 表示这不是已知字段前缀，整个词元应降级为关键词
    /// （设计文档要求：不认识的单字母前缀按普通词处理，不报错）。
    ///
    /// `*` 也在这里返回 `Field::Star` —— 星级是本表唯一用非字母作前缀的
    /// 字段，放在同一个入口里，序列化往返（`as_char` ↔ `from_prefix`）
    /// 才不会漏掉它。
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

    /// 从序列化字符串名还原字段（支持多字符 `HDR` 与单字符字段）。
    pub fn from_name(s: &str) -> Option<Self> {
        if s.eq_ignore_ascii_case("HDR") {
            return Some(Field::Hdr);
        }
        let mut chars = s.chars();
        let first = chars.next()?;
        if chars.next().is_some() {
            return None;
        }
        Self::from_prefix(first)
    }

    /// 单字符前缀字段的规范字符；多字符字段（如 `Field::Hdr`）返回 `None`，彻底避免与 `Field::Height ('H')` 冲突。
    pub fn as_char(self) -> Option<char> {
        match self {
            Field::Width => Some('W'),
            Field::Height => Some('H'),
            Field::Ratio => Some('R'),
            Field::Size => Some('S'),
            Field::Format => Some('F'),
            Field::Tag => Some('T'),
            Field::Star => Some('*'),
            Field::Color => Some('C'),
            Field::Date => Some('D'),
            Field::Hdr => None,
        }
    }

    /// 字段的规范标识串（AST 持久化与错误提示用）。
    pub fn as_str(self) -> &'static str {
        match self {
            Field::Width => "W",
            Field::Height => "H",
            Field::Ratio => "R",
            Field::Size => "S",
            Field::Format => "F",
            Field::Tag => "T",
            Field::Star => "*",
            Field::Color => "C",
            Field::Date => "D",
            Field::Hdr => "HDR",
        }
    }

    /// 人话解释（胶囊 title 用）。
    pub fn label(self) -> &'static str {
        match self {
            Field::Width => "宽度",
            Field::Height => "高度",
            Field::Ratio => "宽高比",
            Field::Size => "文件大小",
            Field::Format => "格式",
            Field::Tag => "标签",
            Field::Star => "星级",
            Field::Color => "主色调",
            Field::Date => "日期",
            Field::Hdr => "HDR",
        }
    }
}

/// 操作符（设计文档六.3 的五个单字符）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// `=` 等于 / 精确匹配
    Eq,
    /// `+` 大于
    Gt,
    /// `-` 小于
    Lt,
    /// `~` 区间（含边界）
    Range,
    /// `!` 排除 / 不等于
    Neq,
}

impl Op {
    /// 单字符 → 操作符。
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

    /// 规范字符。
    pub fn as_char(self) -> char {
        match self {
            Op::Eq => '=',
            Op::Gt => '+',
            Op::Lt => '-',
            Op::Range => '~',
            Op::Neq => '!',
        }
    }

    /// 人话解释。
    pub fn label(self) -> &'static str {
        match self {
            Op::Eq => "等于",
            Op::Gt => "大于",
            Op::Lt => "小于",
            Op::Range => "区间",
            Op::Neq => "排除",
        }
    }
}

/// 作用域前缀（设计文档六.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    /// 无前缀：当前文件夹及所有子文件夹
    #[default]
    CurrentTree,
    /// `A/`：整个素材库
    Global,
    /// `./`：仅当前层，不含子文件夹
    CurrentOnly,
    /// `B/`：白板
    Board,
}

impl Scope {
    /// 人话解释（输入框下方提示用）。
    pub fn label(self) -> &'static str {
        match self {
            Scope::CurrentTree => "当前文件夹及子文件夹",
            Scope::Global => "整个素材库",
            Scope::CurrentOnly => "仅当前层",
            Scope::Board => "白板",
        }
    }

    /// 序列化用的稳定标识（写进 `smart_folders.ast_json`，改动会让旧记录失效）。
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::CurrentTree => "current",
            Scope::Global => "all",
            Scope::CurrentOnly => "layer",
            Scope::Board => "board",
        }
    }

    /// 从序列化标识还原。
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

/// 一个成功解析出的指令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Directive {
    pub field: Field,
    pub op: Op,
    /// 原始值（未拆解）。`F=PSD,AI` 保留整串，拆逗号由 SQL 层做。
    pub value: String,
}

/// 解析失败的原因。此时词元降级为关键词（与 TS 版行为一致）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseIssue {
    /// 字段后应跟操作符（如 `W2000`）
    MissingOp { field: Field },
    /// 操作符后缺值（如 `W=`）
    MissingValue { field: Field },
    /// `~` 要求值形如 `a~b`（如 `W~2000`）
    RangeNeedsBounds,
    /// 星级语法应为 `*=5` 或 `*+4`（如 `*abc`）
    StarSyntax,
}

impl fmt::Display for ParseIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseIssue::MissingOp { field } => write!(
                f,
                "{} 后应跟操作符（= + - ! ~）",
                field.as_str()
            ),
            ParseIssue::MissingValue { field } => {
                write!(f, "{} 后缺少值", field.as_str())
            }
            ParseIssue::RangeNeedsBounds => write!(f, "区间语法应为 W=1000~2000"),
            ParseIssue::StarSyntax => write!(f, "星级语法应为 *=5 或 *+4"),
        }
    }
}

/// 一个词元：要么是内置指令，要么是插件扩展元数据指令，要么是关键词（含降级）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    /// 结构化内置指令
    Directive {
        /// 原始片段，用于回显与删除
        raw: String,
        directive: Directive,
        /// 人话解释
        label: String,
    },
    /// 插件扩展元数据指令（`META:<key><op><val>` 或注册的 `searchFields`）
    ExtDirective {
        raw: String,
        directive: super::ext_meta::ExtDirective,
        label: String,
    },
    /// 关键词，走 FTS5 全文检索
    Keyword {
        raw: String,
        /// 双引号包起来的（强制纯文本），标注出来便于 UI 区分
        quoted: bool,
        /// 语法降级时的错误说明（存在时 UI 画成琥珀色胶囊）
        issue: Option<ParseIssue>,
    },
}

impl Term {
    /// 原始片段（回显用）。
    pub fn raw(&self) -> &str {
        match self {
            Term::Directive { raw, .. }
            | Term::ExtDirective { raw, .. }
            | Term::Keyword { raw, .. } => raw,
        }
    }

    /// 是否是指令（含插件扩展指令）。
    pub fn is_directive(&self) -> bool {
        matches!(self, Term::Directive { .. } | Term::ExtDirective { .. })
    }

    /// 错误说明（无错返回 None）。
    pub fn issue(&self) -> Option<&ParseIssue> {
        match self {
            Term::Directive { .. } | Term::ExtDirective { .. } => None,
            Term::Keyword { issue, .. } => issue.as_ref(),
        }
    }
}

/// 一次完整解析的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedQuery {
    pub scope: Scope,
    pub terms: Vec<Term>,
}

impl ParsedQuery {
    /// 全部内置指令（按输入顺序）。
    pub fn directives(&self) -> impl Iterator<Item = &Directive> {
        self.terms.iter().filter_map(|t| match t {
            Term::Directive { directive, .. } => Some(directive),
            Term::ExtDirective { .. } | Term::Keyword { .. } => None,
        })
    }

    /// 全部插件扩展指令（按输入顺序）。
    pub fn ext_directives(&self) -> impl Iterator<Item = &super::ext_meta::ExtDirective> {
        self.terms.iter().filter_map(|t| match t {
            Term::ExtDirective { directive, .. } => Some(directive),
            Term::Directive { .. } | Term::Keyword { .. } => None,
        })
    }

    /// 全部关键词文本（按输入顺序），**含语法降级的词元**。
    ///
    /// 这是词法层的「完整视图」，用于 UI 回显（所有非指令片段都要显示）。
    ///
    /// ⚠️ **执行**用的关键词不在这里：`SearchAst::from_parsed` 会排除
    /// 带 `issue` 的降级词元 —— 否则一个 `W=` 笔误会被当成 token `W`
    /// 丢进 AND 链，让整个搜索返回空。原因见该函数的注释。
    pub fn keywords(&self) -> impl Iterator<Item = &str> {
        self.terms.iter().filter_map(|t| match t {
            Term::Keyword { raw, .. } => Some(raw.as_str()),
            Term::Directive { .. } | Term::ExtDirective { .. } => None,
        })
    }

    /// 是否存在语法错误（用于决定是否返回 `ERR_QUERY_SYNTAX`）。
    ///
    /// 注意：**单条指令语法错不该让整次搜索失败**。用户敲到一半
    /// （`W=`）时按回车是常态，直接报错会让人以为搜索坏了。
    /// 因此这里只对「一条有效条件都没有、只有错误词元」的情况
    /// 判定为语法错误，其余情况按「关键词 + 忽略错误词」执行。
    pub fn has_only_errors(&self) -> bool {
        !self.terms.is_empty()
            && self.terms.iter().all(|t| match t {
                Term::Directive { .. } | Term::ExtDirective { .. } => false,
                Term::Keyword { issue, .. } => issue.is_some(),
            })
    }
}

// 解析函数在 `token_lex.rs`（红线 8：本文件已到 320+ 行）。
//
// 在这里 re-export 而不是让调用方改 `use` 路径：对外仍然是
// `search::token::parse(...)` 一个入口，拆分对上层完全透明。
pub use super::token_lex::{parse, parse_scope, parse_term, split_terms};

#[cfg(test)]
#[path = "token_tests.rs"]
mod tests;