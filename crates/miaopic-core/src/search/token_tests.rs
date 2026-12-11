//! `token.rs` 的验收测试 —— 逐条移植自 `apps/desktop/test/omniParse.spec.ts`。
//!
//! ## 为什么这是逐条移植而不是「另写一份」
//!
//! TODO.md 明确要求：前端解析器的 31 个单测就是 Rust 版的**参考规范**。
//! 因此下面的用例与 TS 文件**一一对应**（同顺序、同断言意图），
//! 只在两处按 Rust 的表达能力做了等价改写：
//!
//! 1. TS 的 `parseTerm` 返回 `{kind, field, op, value, label, error}`，
//!    Rust 这里是 `Term` 枚举（`Directive` / `Keyword`）——断言改查枚举变体。
//! 2. TS 的 `parseScope` 返回 `{scope, rest}` 字符串切片，
//!    Rust 返回 `(Scope, &str)`。
//!
//! 若将来有人改 `token.rs` 的行为，这里的任一断言会先炸 ——
//! 而不是等用户发现「胶囊和实际查询不一致」。

use super::*;

/// 断言某个词元是期望的指令。
#[track_caller]
fn expect_directive(t: &Term, field: Field, op: Op, value: &str) {
    match t {
        Term::Directive {
            directive, raw, ..
        } => {
            assert_eq!(directive.field, field, "字段不符，原始片段 {raw:?}");
            assert_eq!(directive.op, op, "操作符不符，原始片段 {raw:?}");
            assert_eq!(directive.value, value, "值不符，原始片段 {raw:?}");
        }
        Term::ExtDirective { raw, .. } => panic!(
            "期望内置指令 {field:?}{}，实际是插件扩展指令 {raw:?}",
            op.as_char()
        ),
        Term::Keyword { issue, .. } => panic!(
            "期望指令 {field:?}{}，实际是关键词（issue={issue:?}）",
            op.as_char()
        ),
    }
}

/// 断言某个词元是关键词。
#[track_caller]
fn expect_keyword(t: &Term) {
    assert!(!t.is_directive(), "期望关键词，实际是指令: {t:?}");
}

// ---------- 作用域前缀 ----------

#[test]
fn default_scope_is_current_tree() {
    let (scope, rest) = parse_scope("W+2000");
    assert_eq!(scope, Scope::CurrentTree);
    assert_eq!(rest, "W+2000");
}

#[test]
fn a_prefix_means_global() {
    let (scope, rest) = parse_scope("A/W=2000");
    assert_eq!(scope, Scope::Global);
    assert_eq!(rest, "W=2000");
}

#[test]
fn a_prefix_with_space_is_tolerated() {
    // 设计文档明确要求：`A/W=2000` 与 `A/ W=2000` 等价
    let (scope, rest) = parse_scope("A/ W=2000 H+1000");
    assert_eq!(scope, Scope::Global);
    assert_eq!(rest, "W=2000 H+1000");
}

#[test]
fn dot_prefix_means_current_layer_only() {
    let (scope, rest) = parse_scope("./W+2000");
    assert_eq!(scope, Scope::CurrentOnly);
    assert_eq!(rest, "W+2000");
}

#[test]
fn b_prefix_means_board() {
    let (scope, rest) = parse_scope("B/ 配色参考");
    assert_eq!(scope, Scope::Board);
    assert_eq!(rest, "配色参考");
}

#[test]
fn prefix_not_at_start_is_ignored() {
    let (scope, _) = parse_scope("W+2000 A/x");
    assert_eq!(scope, Scope::CurrentTree);
}

// ---------- 词元切分 ----------

#[test]
fn whitespace_splits_terms() {
    let terms = split_terms("W+2000 F=PNG");
    let texts: Vec<&str> = terms.iter().map(|(t, _)| *t).collect();
    assert_eq!(texts, vec!["W+2000", "F=PNG"]);
    assert!(terms.iter().all(|(_, quoted)| !*quoted));
}

#[test]
fn quoted_content_is_one_term_and_marked() {
    let terms = split_terms("\"W-2000\" F=PNG");
    assert_eq!(terms.len(), 2);
    assert_eq!(terms[0].0, "W-2000");
    assert!(terms[0].1, "引号块应被标记为已引用");
    assert_eq!(terms[1].0, "F=PNG");
    assert!(!terms[1].1);
}

#[test]
fn unclosed_quote_still_parses() {
    // 用户敲到一半必须有反馈
    let terms = split_terms("\"未完成");
    assert_eq!(terms.len(), 1);
    assert_eq!(terms[0].0, "未完成");
    assert!(terms[0].1);
}

#[test]
fn extra_whitespace_is_ignored() {
    let terms = split_terms("   W+2000    F=PNG   ");
    assert_eq!(terms.len(), 2);
}

// ---------- 操作符 ----------

#[test]
fn four_prefix_operators_parse() {
    let cases = [
        ("W=2000", Op::Eq),
        ("W+2000", Op::Gt),
        ("W-2000", Op::Lt),
        ("W!2000", Op::Neq),
    ];
    for (input, op) in cases {
        expect_directive(&parse_term(input), Field::Width, op, "2000");
    }
}

#[test]
fn range_operator_requires_tilde_in_value() {
    let ok = parse_term("W~1000~2000");
    expect_directive(&ok, Field::Width, Op::Range, "1000~2000");

    let bad = parse_term("W~2000");
    expect_keyword(&bad);
    assert_eq!(bad.issue(), Some(&ParseIssue::RangeNeedsBounds));
}

#[test]
fn range_shorthand_without_equals_parses() {
    let t = parse_term("W1000~2000");
    expect_directive(&t, Field::Width, Op::Range, "1000~2000");
}

#[test]
fn field_prefix_is_case_insensitive() {
    let lower = parse_term("w+2000");
    let upper = parse_term("W+2000");
    // `raw` 保留用户原始写法（回显用），其余字段必须完全一致
    match (&lower, &upper) {
        (
            Term::Directive {
                directive: a, ..
            },
            Term::Directive {
                directive: b, ..
            },
        ) => assert_eq!(a, b, "大小写应产出相同的指令语义"),
        other => panic!("两者都应为指令，实际: {other:?}"),
    }
    expect_directive(&lower, Field::Width, Op::Gt, "2000");
}

// ---------- 字段 ----------

#[test]
fn all_nine_fields_are_recognized() {
    let cases = [
        ("W=100", Field::Width),
        ("H=100", Field::Height),
        ("R+1", Field::Ratio),
        ("S+5M", Field::Size),
        ("F=PNG", Field::Format),
        ("T=卧室", Field::Tag),
        ("*=5", Field::Star),
        ("C=#FF5500", Field::Color),
        ("D-7d", Field::Date),
    ];
    for (input, field) in cases {
        let t = parse_term(input);
        match t {
            Term::Directive { directive, .. } => {
                assert_eq!(directive.field, field, "{input} 的字段不符")
            }
            Term::ExtDirective { raw, .. } => {
                panic!("{input} 应为内置指令，实际是插件扩展指令 {raw:?}")
            }
            Term::Keyword { issue, .. } => {
                panic!("{input} 应为指令，实际是关键词（issue={issue:?}）")
            }
        }
    }
}

#[test]
fn star_equals_and_star_greater_parse() {
    expect_directive(&parse_term("*=5"), Field::Star, Op::Eq, "5");
    expect_directive(&parse_term("*+4"), Field::Star, Op::Gt, "4");
}

#[test]
fn star_syntax_error_degrades_with_issue() {
    let t = parse_term("*abc");
    expect_keyword(&t);
    assert_eq!(t.issue(), Some(&ParseIssue::StarSyntax));
}

#[test]
fn comma_separated_values_are_kept_whole() {
    // 拆逗号是 SQL 层的事，词法层必须原样保留
    expect_directive(&parse_term("F=PSD,AI"), Field::Format, Op::Eq, "PSD,AI");
}

#[test]
fn relative_date_syntax_parses() {
    expect_directive(&parse_term("D-7d"), Field::Date, Op::Lt, "7d");
}

#[test]
fn hex_color_hash_does_not_break_parsing() {
    expect_directive(&parse_term("C=#FF5500"), Field::Color, Op::Eq, "#FF5500");
}

#[test]
fn ratio_colon_does_not_break_parsing() {
    expect_directive(&parse_term("R=16:9"), Field::Ratio, Op::Eq, "16:9");
}

// ---------- 关键词与错误降级 ----------

#[test]
fn term_without_field_prefix_is_keyword() {
    let t = parse_term("详情页");
    expect_keyword(&t);
    assert_eq!(t.raw(), "详情页");
    assert_eq!(t.issue(), None, "普通关键词不应报错");
}

#[test]
fn missing_operator_degrades_with_issue() {
    let t = parse_term("W2000");
    expect_keyword(&t);
    assert_eq!(t.issue(), Some(&ParseIssue::MissingOp { field: Field::Width }));
}

#[test]
fn missing_value_degrades_with_issue() {
    let t = parse_term("W=");
    expect_keyword(&t);
    assert_eq!(
        t.issue(),
        Some(&ParseIssue::MissingValue { field: Field::Width })
    );
}

#[test]
fn unknown_single_letter_prefix_is_plain_keyword() {
    // `Z+5` 不是已知字段 —— 按普通词处理，**不应报错**
    let t = parse_term("Z+5");
    expect_keyword(&t);
    assert_eq!(t.issue(), None);
}

// ---------- 完整解析 ----------

#[test]
fn mixed_query_scope_directives_keywords() {
    let r = parse("A/W+2000 F=PNG,PSD 详情页");
    assert_eq!(r.scope, Scope::Global);
    assert_eq!(r.terms.len(), 3);

    expect_directive(&r.terms[0], Field::Width, Op::Gt, "2000");
    expect_directive(&r.terms[1], Field::Format, Op::Eq, "PNG,PSD");
    expect_keyword(&r.terms[2]);
    assert_eq!(r.terms[2].raw(), "详情页");
}

#[test]
fn empty_input_yields_no_terms() {
    let r = parse("");
    assert_eq!(r.scope, Scope::CurrentTree);
    assert_eq!(r.terms.len(), 0);
}

#[test]
fn scope_only_yields_no_terms() {
    let r = parse("A/");
    assert_eq!(r.scope, Scope::Global);
    assert_eq!(r.terms.len(), 0);
}

#[test]
fn quoted_directive_syntax_is_not_a_directive() {
    let r = parse("\"W-2000\"");
    assert_eq!(r.terms.len(), 1);
    expect_keyword(&r.terms[0]);
    assert_eq!(r.terms[0].raw(), "W-2000");
}

#[test]
fn label_is_human_readable_not_raw_syntax() {
    let r = parse("W+2000");
    let Term::Directive { label, .. } = &r.terms[0] else {
        panic!("W+2000 应为指令");
    };
    assert!(label.contains("宽度"), "实际 label: {label}");
    assert!(label.contains("大于"), "实际 label: {label}");
    assert!(label.contains("2000"), "实际 label: {label}");
}

#[test]
fn all_design_doc_examples_parse() {
    // 设计文档六.1 / 六.3 / 六.4 的每个示例。期望「至少一个无错指令」。
    let directive_examples = [
        "W=2000",
        "H=1000",
        "W+2000",
        "W-2000",
        "A/W=2000",
        "A/W=2000 H+1000",
        "./W+2000",
        "W=1000~2000",
        "W1000~2000",
        "F!GIF",
        "T!废稿",
        "R=16:9",
        "R+1",
        "R-1",
        "S+5M",
        "S-500K",
        "F=PNG",
        "F=PSD,AI",
        "F!WEBP",
        "T=赛博朋克",
        "T=UI,图标",
        "T!已归档",
        "*+4",
        "*=5",
        "C=#FF5500",
        "C=暖黄",
        "D-7d",
        "D+20260101",
    ];

    for ex in directive_examples {
        let r = parse(ex);
        assert!(!r.terms.is_empty(), "{ex} 应至少解析出一个词元");
        let d = r
            .terms
            .iter()
            .find(|t| t.is_directive())
            .unwrap_or_else(|| panic!("{ex} 应解析为指令，实际: {:?}", r.terms));
        assert_eq!(d.issue(), None, "{ex} 不应带错误");
    }

    // 白板搜索：作用域是 board，内容是关键词
    let board = parse("B/配色参考");
    assert_eq!(board.scope, Scope::Board);
    assert_eq!(board.terms.len(), 1);
    expect_keyword(&board.terms[0]);
    assert_eq!(board.terms[0].raw(), "配色参考");
}

// ---------- 本模块新增（Rust 侧独有语义） ----------

#[test]
fn keywords_iterator_collects_plain_and_degraded() {
    // 降级的词也要当关键词搜 —— 至少给用户一个结果，而不是空列表
    let r = parse("详情页 W= 主图");
    let kw: Vec<&str> = r.keywords().collect();
    assert_eq!(kw, vec!["详情页", "W=", "主图"]);
}

#[test]
fn directives_iterator_skips_keywords() {
    let r = parse("详情页 W+2000 F=PNG");
    let ds: Vec<Field> = r.directives().map(|d| d.field).collect();
    assert_eq!(ds, vec![Field::Width, Field::Format]);
}

#[test]
fn only_errors_detected_for_pure_error_input() {
    assert!(parse("W=").has_only_errors(), "全是错误词元时应判定为语法错");
    assert!(
        !parse("W= 详情页").has_only_errors(),
        "有一个关键词就不算全错"
    );
    assert!(
        !parse("W+2000").has_only_errors(),
        "有指令更不算全错"
    );
    assert!(!parse("").has_only_errors(), "空输入不是语法错");
}

#[test]
fn scope_round_trips_through_serialization() {
    for s in [
        Scope::CurrentTree,
        Scope::Global,
        Scope::CurrentOnly,
        Scope::Board,
    ] {
        assert_eq!(Scope::parse_str(s.as_str()), Some(s), "{s:?} 往返失败");
    }
    assert_eq!(Scope::parse_str("nonsense"), None);
}

#[test]
fn field_and_op_round_trip_through_char() {
    for f in [
        Field::Width,
        Field::Height,
        Field::Ratio,
        Field::Size,
        Field::Format,
        Field::Tag,
        Field::Star,
        Field::Color,
        Field::Date,
    ] {
        let ch = f.as_char().expect("单字符字段必须有前缀字符");
        assert_eq!(Field::from_prefix(ch), Some(f), "{f:?} 往返失败");
        assert_eq!(Field::from_name(f.as_str()), Some(f), "{f:?} 名称往返失败");
    }
    // 多字符字段 Field::Hdr 不得与 Field::Height ('H') 冲突
    assert_eq!(Field::Hdr.as_char(), None);
    assert_eq!(Field::from_name(Field::Hdr.as_str()), Some(Field::Hdr));
    let hdr_missing = parse_term("HDR=");
    let issue_msg = hdr_missing.issue().expect("HDR= 应报告缺值").to_string();
    assert!(
        issue_msg.starts_with("HDR"),
        "HDR= 报错前缀应为 HDR 而非 H，实际: {issue_msg}"
    );

    for o in [Op::Eq, Op::Gt, Op::Lt, Op::Range, Op::Neq] {
        assert_eq!(Op::from_char(o.as_char()), Some(o), "{o:?} 往返失败");
    }
}

#[test]
fn unicode_values_are_byte_safe() {
    // 多字节值不能被按字节切片切坏（曾经的经典 panic 源）
    let t = parse_term("T=赛博朋克风格");
    expect_directive(&t, Field::Tag, Op::Eq, "赛博朋克风格");

    let q = parse("\"纯文本 带空格\" F=PNG");
    assert_eq!(q.terms[0].raw(), "纯文本 带空格");
}

#[test]
fn english_words_starting_with_field_letter_parse_without_missing_op() {
    for word in ["cyberpunk", "dark", "design", "hero", "framework", "color", "star", "watercolor", "type"] {
        let t = parse_term(word);
        expect_keyword(&t);
        assert_eq!(
            t.issue(),
            None,
            "普通英文单词 {word:?} 不得误判为 MissingOp 指令缺操作符"
        );
    }
    // 仍应拦截真正疑似漏写操作符的数字/色号形态
    assert_eq!(
        parse_term("C#FF0000").issue(),
        Some(&ParseIssue::MissingOp { field: Field::Color })
    );
    assert_eq!(
        parse_term("D7d").issue(),
        Some(&ParseIssue::MissingOp { field: Field::Date })
    );
}

#[test]
fn meta_directive_prefers_comparison_op_over_hyphen_in_key() {
    let q = parse("META:ai-model=sdxl");
    assert_eq!(q.terms.len(), 1);
    let Term::ExtDirective { directive, .. } = &q.terms[0] else {
        panic!("META:ai-model=sdxl 应解析为扩展元数据指令，实际: {:?}", q.terms[0]);
    };
    assert_eq!(directive.meta_key, "ai-model");
    assert_eq!(directive.op, Op::Eq);
    assert_eq!(directive.value, "sdxl");
}
