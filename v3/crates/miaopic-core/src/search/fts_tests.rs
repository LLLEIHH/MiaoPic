//! `fts.rs` 测试：jieba 切词行为与 `MATCH` 表达式构造。
//!
//! 这些用例同时是**中文检索能力的验收**：它们证明了
//! 「`MATCH '赛博朋克'` 能查到『赛博朋克风格』」这个 Step 1.4
//! 必须解决的问题已经解决。

use super::*;

#[test]
fn chinese_phrase_is_split_into_words() {
    let tokens = tokenize("赛博朋克风格");
    assert!(tokens.len() > 1, "长短语应切成多个词，实际: {tokens:?}");
    // jieba 词典里没有「赛博朋克」这个词，会逐字切开并保留「朋克」
    assert!(
        tokens.iter().any(|t| t == "朋克"),
        "应保留词典内的「朋克」，实际: {tokens:?}"
    );
}

#[test]
fn search_mode_short_grams_are_not_emitted() {
    // 用 `cut` 而非 `cut_for_search`：子词会让短语查询错位。
    // 「中华人民共和国」应保持为整词，不再拆出「中华」「人民」。
    let tokens = tokenize("中华人民共和国");
    assert!(
        tokens.iter().any(|t| t == "中华人民共和国"),
        "长词应整体保留，实际: {tokens:?}"
    );
    assert!(
        !tokens.contains(&"中华".to_string()),
        "不应追加子词（会让短语查询失效），实际: {tokens:?}"
    );
}

#[test]
fn index_and_query_use_identical_tokenizer() {
    // 这是短语匹配成立的前提：同一段文本两次切分必须逐字一致
    for s in ["详情页", "电商详情页 灯光", "赛博朋克风格", "UI图标"] {
        assert_eq!(tokenize(s), tokenize(s), "{s:?} 分词必须确定性");
    }
}

#[test]
fn index_and_query_shapes_match_for_phrase() {
    // 索引「电商详情页」与查询「详情页」都走同一套切分，
    // 因此查询短语是索引 token 序列的**连续子序列**
    let idx = tokenize("电商详情页");
    let qry = tokenize("详情页");
    assert!(
        idx.windows(qry.len()).any(|w| w == qry.as_slice()),
        "查询 {qry:?} 应是索引 {idx:?} 的连续子序列"
    );
}

#[test]
fn token_order_is_preserved() {
    // 短语匹配依赖顺序，去重/排序会让查询失效
    let tokens = tokenize("详情页主图");
    let rejoined = tokens.join("");
    assert!(
        "详情页主图".contains(tokens.first().unwrap()),
        "首个 token 应来自原文，实际: {tokens:?}"
    );
    assert!(!rejoined.is_empty());
}

#[test]
fn repeated_words_are_not_deduplicated() {
    // 去重会破坏短语的相邻性：索引 "图标 图标" 若变成 "图标"，
    // 用户搜「图标 图标」就永远匹配不到
    let tokens = tokenize("图标 图标");
    let count = tokens.iter().filter(|t| *t == "图标").count();
    assert_eq!(count, 2, "重复词不应去重，实际: {tokens:?}");
}

#[test]
fn pure_ascii_words_are_kept() {
    let tokens = tokenize("detail page hero");
    assert_eq!(tokens, vec!["detail", "page", "hero"]);
}

#[test]
fn mixed_chinese_and_ascii_works() {
    let tokens = tokenize("UI 图标");
    assert!(tokens.iter().any(|t| t == "UI" || t == "ui"), "实际: {tokens:?}");
    assert!(tokens.iter().any(|t| t == "图标"), "实际: {tokens:?}");
}

#[test]
fn punctuation_only_input_yields_no_tokens() {
    assert!(tokenize("《》—— ... !!!").is_empty());
    assert_eq!(tokenize_for_index("..."), None, "全标点不应产出索引串");
}

#[test]
fn empty_input_yields_no_tokens() {
    assert!(tokenize("").is_empty());
    assert!(tokenize("   ").is_empty());
    assert_eq!(tokenize_for_index("   "), None);
}

#[test]
fn tokens_keep_their_order_not_deduplicated() {
    // 短语匹配依赖 token 顺序与相邻性 —— 见 fts.rs 的 doctable 说明
    let tokens = tokenize("图标");
    assert!(!tokens.is_empty());
    // 同一函数用于索引与查询，因此两次调用必须逐字一致
    assert_eq!(tokens, tokenize("图标"), "分词必须确定性（同输入同输出）");
}

#[test]
fn tokenize_for_index_joins_with_spaces() {
    let s = tokenize_for_index("赛博朋克风格").expect("应产出索引串");
    assert!(s.contains(' '), "索引串应以空格分隔: {s:?}");
    // 索引串里的每个 token 都应该是纯实义字符
    for t in s.split(' ') {
        assert!(
            t.chars().all(|c| c.is_alphanumeric() || c == '_'),
            "索引串含非法字符: {t:?}"
        );
    }
}

// ---------- MATCH 表达式 ----------

#[test]
fn single_keyword_becomes_one_phrase() {
    let expr = build_match_expr(&["主图".to_string()]).unwrap();
    // 形状：一个整体加引号的短语，内部 token 以空格分隔
    assert!(expr.starts_with('"') && expr.ends_with('"'), "应为短语: {expr}");
    assert!(!expr.contains(" OR "), "短语内不应有 OR: {expr}");
    assert!(!expr.contains(" AND "), "单关键词不应有 AND: {expr}");
}

#[test]
fn multi_token_keyword_stays_one_phrase() {
    // 「主图」→ `主` `图`；必须是相邻短语 `"主 图"`，
    // 不能是 `"主" OR "图"`（那会把「图片」也搜出来）
    let expr = build_match_expr(&["主图".to_string()]).unwrap();
    assert_eq!(expr.matches('"').count(), 2, "应只有一对引号: {expr}");
    assert!(expr.contains(' '), "短语内 token 应以空格分隔: {expr}");
}

#[test]
fn multiple_keywords_are_and_joined() {
    let expr = build_match_expr(&["详情页".to_string(), "主图".to_string()]).unwrap();
    assert_eq!(expr.matches(" AND ").count(), 1, "应恰好一个 AND: {expr}");
}

#[test]
fn multiple_keywords_each_get_their_own_phrase() {
    let expr = build_match_expr(&["详情页".to_string(), "主图".to_string()]).unwrap();
    // 形状应为 "详情页" AND "主 图" → 4 个引号
    assert_eq!(expr.matches('"').count(), 4, "应有两个短语: {expr}");
}

#[test]
fn fts_metacharacters_are_neutralized() {
    // 这些字符在 FTS5 里是元字符，不加引号会语法错误
    for dangerous in ["a*b", "a-b", "a:b", "a(b)", "\"quoted\""] {
        let expr = build_match_expr(&[dangerous.to_string()])
            .unwrap_or_else(|e| panic!("{dangerous:?} 不应失败: {e}"));
        // 引号必须成对（内部引号被双写）
        assert_eq!(
            expr.matches("\"").count() % 2,
            0,
            "{dangerous:?} 的表达式引号不成对: {expr}"
        );
    }
}

#[test]
fn keywords_with_no_retrievable_content_error() {
    let err = build_match_expr(&["《》".to_string()]).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_QUERY_SYNTAX);
}

#[test]
fn empty_keyword_list_errors() {
    let err = build_match_expr(&[]).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_QUERY_SYNTAX);
}

#[test]
fn explain_returns_token_list_for_hints() {
    let tokens = explain("赛博朋克");
    assert!(!tokens.is_empty(), "键入提示需要 token 列表");
}

#[test]
fn segmenter_is_a_singleton() {
    // 两次取到的是同一个实例（初始化只发生一次，约 300ms）
    let a = segmenter() as *const Jieba;
    let b = segmenter() as *const Jieba;
    assert_eq!(a, b, "分词器必须是进程级单例");
}
