//! Omni-Bar 词法解析函数（作用域、引号切分与单/多字符指令解析）。

use super::token::{
    format_directive_label, Directive, Field, Op, ParseIssue, ParsedQuery, Scope, Term,
};

fn kw(raw: String, issue: Option<ParseIssue>) -> Term {
    Term::Keyword { raw, quoted: false, issue }
}

fn make_directive(raw: String, field: Field, op: Op, value: &str) -> Term {
    Term::Directive {
        raw,
        label: format_directive_label(field.label(), op, value),
        directive: Directive { field, op, value: value.to_string() },
    }
}

/// 解析作用域前缀（容忍前缀后的可选空格，如 `A/W=2000` 与 `A/ W=2000` 等价）。
pub fn parse_scope(input: &str) -> (Scope, &str) {
    let trimmed = input.trim_start();
    for (prefix, scope) in [("A/", Scope::Global), ("./", Scope::CurrentOnly), ("B/", Scope::Board)] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return (scope, rest.trim_start());
        }
    }
    (Scope::CurrentTree, trimmed)
}

/// 切分输入为 `(词元, 是否双引号包裹)`；正确容忍未闭合引号。
pub fn split_terms(input: &str) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    let mut rest = input;
    while let Some((ws_end, ch)) = rest.char_indices().find(|(_, c)| !c.is_whitespace()) {
        rest = &rest[ws_end..];
        if ch == '"' {
            let after_open = &rest[1..];
            match after_open.find('"') {
                Some(close) => {
                    out.push((&after_open[..close], true));
                    rest = &after_open[close + 1..];
                }
                None => {
                    out.push((after_open, true));
                    break;
                }
            }
        } else {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            out.push((&rest[..end], false));
            rest = &rest[end..];
        }
    }
    out
}

/// 解析单个非引号词元为内置指令、插件扩展指令或（降级后的）关键词。
pub fn parse_term(text: &str) -> Term {
    let raw = text.to_string();

    // 1) 星级：`*=5` / `*+4` / `*=2~4` / `*~2~4`
    if let Some(rest) = text.strip_prefix('*') {
        let mut chars = rest.chars();
        let Some(op) = chars.next().and_then(Op::from_char) else {
            return kw(raw, Some(ParseIssue::StarSyntax));
        };
        let value = chars.as_str().trim();
        let is_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if matches!(op, Op::Eq | Op::Range) && value.contains('~') {
            return match value.split_once('~') {
                Some((lo, hi)) if is_digits(lo) && is_digits(hi) => {
                    make_directive(raw, Field::Star, Op::Range, value)
                }
                _ => kw(raw, Some(ParseIssue::StarSyntax)),
            };
        }
        return if op != Op::Range && is_digits(value) {
            make_directive(raw, Field::Star, op, value)
        } else {
            kw(raw, Some(ParseIssue::StarSyntax))
        };
    }

    // 2) 多字符原生字段（按长度降序匹配，必须优先于插件扩展字段与单字符 `H`/`S`/`C`）
    for (prefix, field) in [
        ("APERTURE", Field::Aperture),
        ("SAMPLER", Field::Sampler),
        ("SHUTTER", Field::Shutter),
        ("CAMERA", Field::Camera),
        ("MODEL", Field::Model),
        ("STEPS", Field::Steps),
        ("FOCAL", Field::Focal),
        ("LORA", Field::Lora),
        ("SEED", Field::Seed),
        ("LENS", Field::Lens),
        ("HDR", Field::Hdr),
        ("SRC", Field::Provenance),
        ("OCR", Field::Ocr),
        ("GEN", Field::Generator),
        ("CFG", Field::Cfg),
        ("ISO", Field::Iso),
    ] {
        let n = prefix.len();
        if text.len() > n && text.is_char_boundary(n) && text[..n].eq_ignore_ascii_case(prefix) {
            let rest = &text[n..];
            if let Some(op) = rest.chars().next().and_then(Op::from_char) {
                let value = rest[op.as_char().len_utf8()..].trim();
                if value.is_empty() {
                    return kw(raw, Some(ParseIssue::MissingValue { field }));
                }
                if supports_range(field) && matches!(op, Op::Eq | Op::Range) && value.contains('~') {
                    return make_directive(raw, field, Op::Range, value);
                }
                if op == Op::Range && !value.contains('~') {
                    return kw(raw, Some(ParseIssue::RangeNeedsBounds));
                }
                return make_directive(raw, field, op, value);
            }
        }
    }

    // 3) 插件扩展元数据字段：`META:<key><op><val>` 与已注册 `searchFields`
    if let Some(ext_term) = super::ext_meta::try_parse_ext_term(text) {
        return ext_term;
    }

    // 4) 单字符内置字段
    let Some(first) = text.chars().next() else {
        return kw(raw, None);
    };
    let Some(field) = Field::from_prefix(first) else {
        return kw(raw, None);
    };

    let rest = &text[first.len_utf8()..];
    let head = rest.chars().next();
    let leading_op = head.and_then(Op::from_char);

    // 形态一：区间简写 `W1000~2000`
    if leading_op.is_none() && starts_with_numeric_range(rest) {
        return make_directive(raw, field, Op::Range, rest);
    }

    // 形态二：缺操作符 —— 仅当后缀为空或紧跟数字/`#`（如 `W2000`/`C#ff0000`）才报 MissingOp；
    // 英文单词（如 `cyberpunk`/`dark`/`hero`）无错误直接进入 FTS5 检索。
    let Some(op) = leading_op else {
        let looks_like_missing_op = matches!(head, None | Some('0'..='9' | '#'));
        return kw(raw, looks_like_missing_op.then_some(ParseIssue::MissingOp { field }));
    };

    let value = rest[op.as_char().len_utf8()..].trim();
    if value.is_empty() {
        return kw(raw, Some(ParseIssue::MissingValue { field }));
    }

    // 数值/日期类字段支持将 `=`/`~` + 含 `~` 的值归一化为 `Op::Range`（不动 `!`/`+`/`-`）
    if supports_range(field) && matches!(op, Op::Eq | Op::Range) && value.contains('~') {
        return make_directive(raw, field, Op::Range, value);
    }
    if op == Op::Range && !value.contains('~') {
        return kw(raw, Some(ParseIssue::RangeNeedsBounds));
    }
    make_directive(raw, field, op, value)
}

fn supports_range(field: Field) -> bool {
    matches!(
        field,
        Field::Width
            | Field::Height
            | Field::Ratio
            | Field::Size
            | Field::Star
            | Field::Date
            | Field::Steps
            | Field::Cfg
            | Field::Iso
            | Field::Focal
            | Field::Aperture
            | Field::Shutter
    )
}

fn starts_with_numeric_range(s: &str) -> bool {
    let mut chars = s.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_digit()) {
        return false;
    }
    for c in chars {
        if c == '~' {
            return true;
        }
        if !(c.is_ascii_digit() || c == '.' || c == ',') {
            return false;
        }
    }
    false
}

/// 解析整串输入为作用域 + 词元列表。
pub fn parse(input: &str) -> ParsedQuery {
    let (scope, rest) = parse_scope(input);
    let terms = split_terms(rest)
        .into_iter()
        .map(|(text, quoted)| {
            if quoted {
                Term::Keyword { raw: text.to_string(), quoted: true, issue: None }
            } else {
                parse_term(text)
            }
        })
        .collect();
    ParsedQuery { scope, terms }
}
