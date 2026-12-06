//! `ast.rs` 测试：解析 → AST 的映射、序列化往返、错误路径。

use super::*;
use crate::search::token::parse;

fn ast_of(input: &str) -> SearchAst {
    SearchAst::from_parsed(&parse(input))
}

#[test]
fn scope_is_carried_over() {
    assert_eq!(ast_of("A/W+2000").parsed_scope(), Scope::Global);
    assert_eq!(ast_of("./W+2000").parsed_scope(), Scope::CurrentOnly);
    assert_eq!(ast_of("B/配色").parsed_scope(), Scope::Board);
    assert_eq!(ast_of("W+2000").parsed_scope(), Scope::CurrentTree);
}

#[test]
fn numeric_filters_go_into_filters() {
    let ast = ast_of("W+2000 H-1000");
    assert_eq!(ast.filters.len(), 2);
    assert_eq!(ast.filters[0].field, "W");
    assert_eq!(ast.filters[0].op, "+");
    assert_eq!(ast.filters[0].value, "2000");
    assert_eq!(ast.filters[1].field, "H");
    assert_eq!(ast.filters[1].op, "-");
}

#[test]
fn star_and_format_are_regular_filters() {
    let ast = ast_of("*+4 F=PNG,PSD");
    assert_eq!(ast.filters.len(), 2);
    assert_eq!(ast.filters[0].field, "*");
    assert_eq!(ast.filters[1].field, "F");
    assert_eq!(ast.filters[1].value, "PNG,PSD");
}

#[test]
fn date_is_extracted_separately() {
    let ast = ast_of("D-7d");
    assert!(ast.filters.is_empty(), "日期不应留在 filters 里");
    assert_eq!(ast.dates.len(), 1);
    let d = &ast.dates[0];
    assert_eq!(d.op, "-");
    assert_eq!(d.days, Some(7));
    assert_eq!(d.at_ms, None);
    assert_eq!(d.raw, "7d");
}

#[test]
fn absolute_date_is_extracted() {
    let ast = ast_of("D+20260101");
    assert_eq!(ast.dates.len(), 1);
    let d = &ast.dates[0];
    assert_eq!(d.op, "+");
    assert_eq!(d.days, None);
    assert!(d.at_ms.is_some(), "绝对日期应换算成时间戳");
}

#[test]
fn multiple_dates_are_all_preserved() {
    // 组合区间 `D+20260101 D-20261231` 两条都必须保留，不能互相覆盖
    let ast = ast_of("D+20260101 D-20261231");
    assert_eq!(ast.dates.len(), 2);
    assert_eq!(ast.dates[0].op, "+");
    assert_eq!(ast.dates[0].raw, "20260101");
    assert_eq!(ast.dates[1].op, "-");
    assert_eq!(ast.dates[1].raw, "20261231");
}

#[test]
fn color_hex_becomes_lab() {
    let ast = ast_of("C=#FF5500");
    assert_eq!(ast.colors.len(), 1);
    let c = &ast.colors[0];
    assert_eq!(c.value, "#FF5500");
    assert!(!c.negated);
    let lab = c.lab.expect("hex 应解析成 Lab");
    assert!(lab.l > 0.0);
}

#[test]
fn color_name_becomes_lab() {
    let ast = ast_of("C=暖黄");
    assert_eq!(ast.colors.len(), 1);
    assert!(ast.colors[0].lab.is_some(), "预设色名应解析成 Lab");
}

#[test]
fn color_negation_is_recorded() {
    let ast = ast_of("C!红");
    assert_eq!(ast.colors.len(), 1);
    assert!(ast.colors[0].negated, "C! 应标记为排除");
}

#[test]
fn unknown_color_keeps_filter_without_lab() {
    // Lab 为 None 时不该在构建阶段丢弃 —— SQL 层要给出精确的错误信息
    let ast = ast_of("C=不存在的颜色");
    assert_eq!(ast.colors.len(), 1);
    assert!(ast.colors[0].lab.is_none());
}

#[test]
fn keywords_collected_in_order() {
    let ast = ast_of("A/W+2000 F=PNG,PSD 详情页 主视觉");
    assert_eq!(ast.keywords, vec!["详情页", "主视觉"]);
}

#[test]
fn quoted_terms_become_keywords() {
    let ast = ast_of("\"W-2000\"");
    assert_eq!(ast.keywords, vec!["W-2000"]);
    assert!(ast.filters.is_empty(), "引号内不应产生指令");
}

#[test]
fn degraded_terms_are_reported_but_not_searched() {
    // `W=` 是打错的指令，不是用户想搜的文本。若当关键词执行，
    // 它会被切成 token `W` 丢进 AND 链 → 整个搜索返回空。
    let ast = ast_of("W=");
    assert!(ast.keywords.is_empty(), "降级词元不应参与检索");
    assert_eq!(ast.issues.len(), 1);
    assert!(ast.issues[0].contains("缺少值"), "实际: {:?}", ast.issues);
}

#[test]
fn unknown_prefix_word_still_searches() {
    // `Z+5` 没有 issue（不认识的单字母前缀按普通词处理），必须参与检索
    let ast = ast_of("Z+5");
    assert_eq!(ast.keywords, vec!["Z+5"]);
    assert!(ast.issues.is_empty());
}

#[test]
fn partial_parse_keeps_valid_conditions() {
    // 一个笔误不该挡住整个查询（部分成功路径）
    let ast = ast_of("W+2000 H=abc F=PNG");
    // H=abc 是合法指令形态（值由 SQL 层解析），所以仍在 filters 里
    assert_eq!(ast.filters.len(), 3, "词法层的合法指令都应保留");
    assert!(ast.keywords.is_empty());
}

#[test]
fn empty_query_has_empty_ast() {
    let ast = ast_of("");
    assert!(ast.is_empty(), "空输入应得到空 AST");
    assert_eq!(ast.parsed_scope(), Scope::CurrentTree);
}

#[test]
fn invalid_date_value_goes_to_issues_not_date() {
    let ast = ast_of("D-abc");
    assert!(ast.dates.is_empty(), "非法日期不应产出条件");
    assert_eq!(ast.issues.len(), 1);

    // 单独输入非法日期时，parse_query 必须报错而非返回空 AST（泄漏全库）
    let err = SearchAst::parse_query("D=abc").unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_QUERY_SYNTAX);
}

#[test]
fn json_round_trip_preserves_everything() {
    let original = ast_of("A/W+2000 H-1000 F=PSD,AI T=卧室 *+4 C=暖黄 D-7d 详情页");
    let json = original.to_json().unwrap();
    let back = SearchAst::from_json(&json).unwrap();
    assert_eq!(back, original, "序列化往返必须完全相等");
}

#[test]
fn json_is_readable_and_stable() {
    let ast = ast_of("A/W+2000 F=PNG");
    let json = ast.to_json().unwrap();
    // 人类可读 + 字段名稳定（改字段名 = 旧智能文件夹失效）
    assert!(json.contains("\"scope\":\"all\""), "实际: {json}");
    assert!(json.contains("\"field\":\"W\""), "实际: {json}");
    assert!(json.contains("\"op\":\"+\""), "实际: {json}");
    assert!(json.contains("\"value\":\"2000\""), "实际: {json}");
}

#[test]
fn empty_optional_fields_are_omitted() {
    // 让 ast_json 尽量短：空的 keywords / colors / issues 不该出现
    let json = ast_of("W+2000").to_json().unwrap();
    assert!(!json.contains("keywords"), "空关键词应省略: {json}");
    assert!(!json.contains("colors"), "空色彩应省略: {json}");
    assert!(!json.contains("issues"), "空 issues 应省略: {json}");
    assert!(!json.contains("date"), "无日期应省略: {json}");
}

#[test]
fn from_json_reports_outdated_ast_as_query_syntax() {
    let err = SearchAst::from_json("{不是合法 json").unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_QUERY_SYNTAX);
}

#[test]
fn parse_query_rejects_pure_error_input() {
    let err = SearchAst::parse_query("W=").unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_QUERY_SYNTAX);
    assert!(err.to_string().contains("缺少值"), "实际: {err}");
}

#[test]
fn parse_query_accepts_partially_valid_input() {
    let ast = SearchAst::parse_query("W= 详情页").unwrap();
    // 有效部分（关键词）执行，笔误部分只报告不执行
    assert_eq!(ast.keywords, vec!["详情页"]);
    assert_eq!(ast.issues.len(), 1);
}

#[test]
fn filter_node_round_trips_field_and_op() {
    let ast = ast_of("W!2000");
    let f = &ast.filters[0];
    assert_eq!(f.parsed_field(), Some(Field::Width));
    assert_eq!(f.parsed_op(), Some(Op::Neq));
}

#[test]
fn star_filter_node_parses_back_to_star_field() {
    let ast = ast_of("*=5");
    let f = &ast.filters[0];
    assert_eq!(f.parsed_field(), Some(Field::Star));
    assert_eq!(f.parsed_op(), Some(Op::Eq));
}

#[test]
fn unknown_field_in_old_ast_is_tolerated() {
    // 旧版本可能写入本版本不认识的字段 —— 必须能反序列化，
    // 只是执行时被忽略（而不是整个智能文件夹打不开）
    let json = r#"{"scope":"all","filters":[{"field":"Z","op":"=","value":"1"}],
                   "keywords":["详情页"]}"#;
    let ast = SearchAst::from_json(json).unwrap();
    assert_eq!(ast.filters[0].parsed_field(), None);
    assert_eq!(ast.keywords, vec!["详情页"]);
}

#[test]
fn lab_dto_round_trips() {
    let lab = crate::color::rgb_to_lab(255, 85, 0);
    let dto: LabDto = lab.into();
    let back = dto.to_lab();
    assert!((back.l - lab.l).abs() < 1e-12);
    assert!((back.a - lab.a).abs() < 1e-12);
    assert!((back.b - lab.b).abs() < 1e-12);
}
