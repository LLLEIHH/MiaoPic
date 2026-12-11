//! jieba 分词 → FTS5：索引写入与 `MATCH` 查询构造。
//!
//! 写入与查询两侧统一使用 `jieba.cut(text, false)`（非 `cut_for_search`，避免子词导致短语错位），
//! 保证 token 顺序与相邻性一致。

use std::sync::OnceLock;

use jieba_rs::Jieba;

use crate::error::{MiaoError, MiaoResult};

/// 进程级单例分词器（词典解压约 300~500ms，不能按查询重复初始化）。
static JIEBA: OnceLock<Jieba> = OnceLock::new();

/// 取（并按需初始化）全局分词器。
pub fn segmenter() -> &'static Jieba {
    JIEBA.get_or_init(Jieba::new)
}

/// 把文本切成 FTS5 友好的空格分隔 token 串；全标点/空白返回 `None`。
pub fn tokenize_for_index(text: &str) -> Option<String> {
    let tokens = tokenize(text);
    (!tokens.is_empty()).then(|| tokens.join(" "))
}

/// 切词并过滤纯标点/空白 token（不去重不排序，保留短语匹配所需的顺序与相邻性）。
pub fn tokenize(text: &str) -> Vec<String> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    segmenter()
        .cut(text, false)
        .into_iter()
        .filter_map(|token| {
            let word = token.word.trim();
            if !word.chars().any(char::is_alphanumeric) {
                return None;
            }
            let cleaned: String = word
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            (!cleaned.is_empty()).then_some(cleaned)
        })
        .collect()
}

/// 构造 FTS5 `MATCH` 表达式：单关键词整体加双引号作相邻短语（中和元字符），多关键词以 `AND` 连接。
pub fn build_match_expr(keywords: &[String]) -> MiaoResult<String> {
    let groups: Vec<String> = keywords
        .iter()
        .filter_map(|kw| {
            let tokens = tokenize(kw);
            if tokens.is_empty() {
                return None;
            }
            let inner: Vec<String> = tokens.iter().map(|t| t.replace('"', "\"\"")).collect();
            Some(format!("\"{}\"", inner.join(" ")))
        })
        .collect();
    if groups.is_empty() {
        return Err(MiaoError::QuerySyntax(
            "关键词里没有可检索的内容（全是标点或空白）".into(),
        ));
    }
    Ok(groups.join(" AND "))
}

/// 返回用于键入提示展示的切分结果。
pub fn explain(text: &str) -> Vec<String> {
    tokenize(text)
}

#[cfg(test)]
#[path = "fts_tests.rs"]
mod tests;
