//! Omni-Bar 词法解析的**解析函数**（从 `token.rs` 拆出，红线 8）。
//!
//! `token.rs` 只放类型定义（`Field` / `Op` / `Scope` / `Term` 等），
//! 本文件放「把字符串变成词元」的四个函数。拆分的依据是**关注点**：
//! 类型要为 AST 序列化与 UI 契约服务（改动少），解析规则要为设计文档
//! 的每个示例服务（改动多）。

use super::token::{Directive, Field, Op, ParseIssue, ParsedQuery, Scope, Term};


/// 解析作用域前缀。
///
/// 容错规则（设计文档明确要求）：`A/W=2000` 与 `A/ W=2000` 等价 ——
/// 前缀后面允许一个可选空格，解析后要把它吞掉。
pub fn parse_scope(input: &str) -> (Scope, &str) {
    let trimmed = input.trim_start();

    for (prefix, scope) in [
        ("A/", Scope::Global),
        ("./", Scope::CurrentOnly),
        ("B/", Scope::Board),
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return (scope, rest.trim_start());
        }
    }
    (Scope::CurrentTree, trimmed)
}

/// 切分输入为词元，正确处理双引号。
///
/// 双引号表示「强制纯文本」：`"W-2000"` 跳过指令解析，按关键词检索。
/// **未闭合的引号也要能解析** —— 用户敲到一半时必须有反馈，
/// 否则输入框在双引号之后会完全没有反应。
pub fn split_terms(input: &str) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    let bytes: Vec<(usize, char)> = input.char_indices().collect();
    let mut i = 0usize;

    while i < bytes.len() {
        // 跳过空白
        while i < bytes.len() && bytes[i].1.is_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        if bytes[i].1 == '"' {
            i += 1;
            let start = if i < bytes.len() { bytes[i].0 } else { input.len() };
            let mut end = start;
            while i < bytes.len() && bytes[i].1 != '"' {
                end = bytes[i].0 + bytes[i].1.len_utf8();
                i += 1;
            }
            out.push((&input[start..end], true));
            if i < bytes.len() {
                i += 1; // 跳过收尾引号
            }
            continue;
        }

        let start = bytes[i].0;
        let mut end = start;
        while i < bytes.len() && !bytes[i].1.is_whitespace() {
            end = bytes[i].0 + bytes[i].1.len_utf8();
            i += 1;
        }
        out.push((&input[start..end], false));
    }

    out
}

/// 解析单个非引号词元为指令或（降级后的）关键词。
///
/// 支持的形态（大小写不敏感）：
/// - `W=2000` / `W+2000` / `W-2000` / `W!2000`
/// - `W=1000~2000`（区间）与 `W1000~2000`（省略 `=` 的区间简写）
/// - `*=5` / `*+4`
/// - `F=PNG` / `F=PSD,AI`（逗号 = OR）
pub fn parse_term(text: &str) -> Term {
    let raw = text.to_string();

    // ---- 星级：`*` 后面跟操作符（支持 *=5 / *+4 / *=2~4 / *~2~4）----
    if let Some(rest) = text.strip_prefix('*') {
        let mut chars = rest.chars();
        let op = chars.next().and_then(Op::from_char);
        match op {
            Some(op) => {
                let value = chars.as_str().trim();
                if matches!(op, Op::Eq | Op::Range) && value.contains('~') {
                    if let Some((lo, hi)) = value.split_once('~') {
                        let valid_lo = !lo.is_empty() && lo.chars().all(|c| c.is_ascii_digit());
                        let valid_hi = !hi.is_empty() && hi.chars().all(|c| c.is_ascii_digit());
                        if valid_lo && valid_hi {
                            return Term::Directive {
                                raw,
                                label: format!("星级 在 {} 之间", value.replacen('~', " ~ ", 1)),
                                directive: Directive {
                                    field: Field::Star,
                                    op: Op::Range,
                                    value: value.to_string(),
                                },
                            };
                        }
                    }
                    return Term::Keyword {
                        raw,
                        quoted: false,
                        issue: Some(ParseIssue::StarSyntax),
                    };
                }
                if op != Op::Range
                    && !value.is_empty()
                    && value.chars().all(|c| c.is_ascii_digit())
                {
                    return Term::Directive {
                        raw,
                        label: format!("星级 {} {value}", op.label()),
                        directive: Directive {
                            field: Field::Star,
                            op,
                            value: value.to_string(),
                        },
                    };
                }
                return Term::Keyword {
                    raw,
                    quoted: false,
                    issue: Some(ParseIssue::StarSyntax),
                };
            }
            None => {
                return Term::Keyword {
                    raw,
                    quoted: false,
                    issue: Some(ParseIssue::StarSyntax),
                }
            }
        }
    }

    // ---- 多字符字段：`HDR=` / `HDR!`（必须优先于单字符 `H` 高度字段）----
    if text.len() > 3 && text.is_char_boundary(3) && text[..3].eq_ignore_ascii_case("HDR") {
        let rest = &text[3..];
        if let Some(op) = rest.chars().next().and_then(Op::from_char) {
            let value = rest[op.as_char().len_utf8()..].trim();
            if value.is_empty() {
                return Term::Keyword {
                    raw,
                    quoted: false,
                    issue: Some(ParseIssue::MissingValue { field: Field::Hdr }),
                };
            }
            return Term::Directive {
                raw,
                label: format!("HDR {} {value}", op.label()),
                directive: Directive {
                    field: Field::Hdr,
                    op,
                    value: value.to_string(),
                },
            };
        }
    }

    // ---- 插件扩展元数据字段：`META:<key><op><val>` 与注册的 `searchFields` ----
    if let Some(ext_term) = super::ext_meta::try_parse_ext_term(text) {
        return ext_term;
    }

    // ---- 普通字段 ----
    let Some(first) = text.chars().next() else {
        return Term::Keyword {
            raw,
            quoted: false,
            issue: None,
        };
    };
    let Some(field) = Field::from_prefix(first) else {
        // 不认识的单字母前缀（如 `Z+5`）按普通词处理，**不报错**
        return Term::Keyword {
            raw,
            quoted: false,
            issue: None,
        };
    };

    let rest = &text[first.len_utf8()..];

    // ---- 形态一：区间简写 `W1000~2000`（省略操作符）----
    let head = rest.chars().next();
    let leading_op = head.and_then(Op::from_char);
    if leading_op.is_none() && starts_with_numeric_range(rest) {
        return Term::Directive {
            raw,
            label: format!(
                "{} 在 {} 之间",
                field.label(),
                rest.replacen('~', " ~ ", 1)
            ),
            directive: Directive {
                field,
                op: Op::Range,
                value: rest.to_string(),
            },
        };
    }

    // ---- 形态二：字段后必须有操作符 ----
    //
    // `W2000` 降级为关键词并带提示。这里**不能**默认成 `=`：
    // 那会让 `W2000` 被当成「宽 = 000」，是静默的错误结果 ——
    // 用户看到一个空列表，却不知道是自己的语法写错了。
    let Some(op) = leading_op else {
        return Term::Keyword {
            raw,
            quoted: false,
            issue: Some(ParseIssue::MissingOp { field }),
        };
    };

    let value = rest[op.as_char().len_utf8()..].trim();
    if value.is_empty() {
        return Term::Keyword {
            raw,
            quoted: false,
            issue: Some(ParseIssue::MissingValue { field }),
        };
    }

    // ---- 区间归一化 ----
    //
    // 设计文档把 `W=1000~2000` 与 `W~1000~2000` 都定义成区间，但词法上
    // 前者吃到的操作符是 `=`。若原样交给 SQL 层，`parse_pixels("1000~2000")`
    // 会失败 —— 表现为「文档里写的语法实际不能用」。
    //
    // 因此在这里统一：**仅当操作符是 `=` 或 `~`、值里含 `~` 且字段支持区间时，归一化为区间**。
    // 不动 `!` / `+` / `-`：否则 `W!1000~2000` 会被静默反转成「包含 1000~2000」。
    // 只对数值类字段归一化（`W/H/R/S/*`）—— 标签、格式、颜色没有区间概念，
    // 让它们保持原操作符，SQL 层会给出「T 只支持 = 与 !」这类准确报错。
    if supports_range(field) && matches!(op, Op::Eq | Op::Range) && value.contains('~') {
        return Term::Directive {
            raw,
            label: format!(
                "{} 在 {} 之间",
                field.label(),
                value.replacen('~', " ~ ", 1)
            ),
            directive: Directive {
                field,
                op: Op::Range,
                value: value.to_string(),
            },
        };
    }

    // 区间操作符要求值形如 `a~b`
    if op == Op::Range && !value.contains('~') {
        return Term::Keyword {
            raw,
            quoted: false,
            issue: Some(ParseIssue::RangeNeedsBounds),
        };
    }

    Term::Directive {
        raw,
        label: format!("{} {} {}", field.label(), op.label(), value),
        directive: Directive {
            field,
            op,
            value: value.to_string(),
        },
    }
}

/// 该字段是否支持区间语法（`a~b`）。
fn supports_range(field: Field) -> bool {
    matches!(
        field,
        Field::Width | Field::Height | Field::Ratio | Field::Size | Field::Star | Field::Date
    )
}

/// `1000~2000` / `1.85~1.9` 这种「数字开头、含 `~`」的形态。
///
/// 只做形态判断，不做数值校验 —— 具体是不是合法数字由 SQL 层
/// 解析失败时返回 `ERR_QUERY_SYNTAX`（错误信息更贴近用户输入）。
fn starts_with_numeric_range(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_digit() => {}
        _ => return false,
    }
    // 找到 `~` 之前只允许数字 / 小数点 / 逗号（千分位）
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

/// 解析整串输入。
///
/// 作用域前缀在**最开头**解析（设计文档要求），之后的词元逐个解析。
pub fn parse(input: &str) -> ParsedQuery {
    let (scope, rest) = parse_scope(input);
    let terms = split_terms(rest)
        .into_iter()
        .map(|(text, quoted)| {
            if quoted {
                // 引号内容强制当关键词（跳过指令解析）
                Term::Keyword {
                    raw: text.to_string(),
                    quoted: true,
                    issue: None,
                }
            } else {
                parse_term(text)
            }
        })
        .collect();

    ParsedQuery { scope, terms }
}
