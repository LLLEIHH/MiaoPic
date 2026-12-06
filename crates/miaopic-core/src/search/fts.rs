//! jieba 分词 → FTS5：索引写入与 `MATCH` 查询构造。
//!
//! ## 问题
//!
//! `schema.sql` 的 `assets_fts` 用 `tokenize = 'unicode61'`，它**不切中文**：
//! 连续的汉字被当成一个 token。实测 `MATCH '赛博朋克'` 查不到
//! 「赛博朋克风格」（整个短语是一个 token），只有完整词才能命中。
//!
//! ## 解法：两侧都切
//!
//! 不改 FTS5 的分词器（那需要注册自定义 tokenizer，rusqlite 的
//! 安全 API 不暴露），而是在**两端**手工切：
//!
//! ```text
//! 写入：  "赛博朋克风格"  --jieba-->  "赛博朋克 风格"   → FTS 索引两个 token
//! 查询：  "赛博朋克"      --同上 -->  "赛博朋克"        → 命中第一个 token
//! ```
//!
//! 这样做的前提是**索引必须重建**：旧的索引用整串作 token，
//! 新查询切出来的词永远匹配不上。因此需要一次迁移（`v2`）。
//!
//! ## 为什么用 `cut` 而不是 `cut_for_search`
//!
//! `cut_for_search` 会在长词内部追加子词，导致索引与查询短语错位
//! （详见 [`tokenize`] 注释）。两侧统一使用 `cut` 可保证 token 序列一致。
//!
//! ## HMM 为什么关掉
//!
//! `jieba-rs` 默认不带 HMM 模型（`hmm_model: None`），`hmm = true`
//! 只是让它尝试用 model —— 没有 model 时会退化到字典路径。
//! 显式传 `false` 让行为不依赖于「有没有装模型」。

use std::sync::OnceLock;

use jieba_rs::Jieba;

use crate::error::{MiaoError, MiaoResult};

/// 全局分词器实例。
///
/// ## 为什么是进程级单例
///
/// `Jieba::new()` 要从内嵌的 deflate 数据里解出 5MB 词典并建 trie ——
/// 实测约 300~500ms、约 40MB 内存。每次查询都建一个会让 Omni-Bar
/// 的实时反馈卡死。词典型应用（写入与查询用的是同一份词典）
/// 天然可共享，且 `Jieba` 是 `Send + Sync`（内部无 `Cell`/`RefCell`）。
///
/// `OnceLock` 而不是 `lazy_static`：标准库自带，不引入新依赖。
static JIEBA: OnceLock<Jieba> = OnceLock::new();

/// 取（并按需初始化）全局分词器。
pub fn segmenter() -> &'static Jieba {
    JIEBA.get_or_init(Jieba::new)
}

/// 把文本切成 FTS5 友好的 token 串（空格分隔）。
///
/// ## 为什么把标点也当分隔符
///
/// FTS5 的 `unicode61` 会把标点当分隔符，但我们的输出要经过
/// `MATCH` 语法解析 —— 若 token 里带 `"` 或 `*` 就会破坏查询语法。
/// 这里统一用 `is_alphanumeric` 过滤：只保留字母/数字/汉字。
///
/// ## 为什么空结果要返回 `None`
///
/// 全标点的输入（如 `"..."`）切完是空串。此时如果写入 FTS 空串，
/// 该行会变成「永远搜不到」；如果拿去 `MATCH ''`，SQLite 会抛
/// `fts5: syntax error`。两种都不对，让调用方显式处理。
pub fn tokenize_for_index(text: &str) -> Option<String> {
    let tokens = tokenize(text);
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}

/// 切词并过滤掉纯标点/空白 token。
///
/// ## 为什么用 `cut` 而不是 `cut_for_search`
///
/// `cut_for_search` 会在长词内部**追加** 2~3 字的子词：
///
/// ```text
/// "详情页"  cut → [详情页]
///           search → [详情, 详情页]        ← 多了"详情"
/// "电商详情页" cut → [电商, 详情页]
///              search → [电商, 详情, 详情页]  ← 多了"详情"
/// ```
///
/// 这在「索引 + 查询用同一函数」时会造成**短语错位**：
/// 索引里「电商详情页」是 `电商 详情页`，而用户搜「详情页」是
/// `详情 详情页` —— 短语 `"详情 详情页"` 要求两个 token 相邻，
/// 在索引里它们不相邻（第一个 token 是「电商」），于是**搜不到**。
///
/// 实测就是这个症状：`search_mode_adds_short_grams` 那条用例
/// 原本想验证「短词能扩大召回」，实际效果是「短词让短语查询失效」。
///
/// 改用 `cut` 后，索引与查询产出**同一套 token 序列**，短语的
/// 相邻性在所有情况下都成立。代价是「共和」搜不到「共和国」——
/// 但这类需求可以用双引号以外的自由文本 + 更长的词解决，
/// 而「搜详情页搜不到详情页素材」是不可接受的。
///
/// ## 为什么**不**去重也不排序
///
/// 短语匹配依赖 token 的**顺序与相邻性**。一旦去重或排序，
/// 索引里的 token 序列就与原文不再对应，短语查询会大面积失效。
pub fn tokenize(text: &str) -> Vec<String> {
    if text.trim().is_empty() {
        return Vec::new();
    }

    let jieba = segmenter();
    let mut out: Vec<String> = Vec::new();

    for token in jieba.cut(text, false) {
        let word = token.word.trim();
        if word.is_empty() {
            continue;
        }
        // 只保留有实义的字符；`is_alphanumeric` 对汉字返回 true
        if !word.chars().any(|c| c.is_alphanumeric()) {
            continue;
        }
        // 单个标点混在词里（如 `图.`）时把标点剪掉
        let cleaned: String = word
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if cleaned.is_empty() {
            continue;
        }
        out.push(cleaned);
    }

    out
}

/// 构造 FTS5 的 `MATCH` 表达式。
///
/// ## 形状：一个关键词 = 一个短语，多个关键词 = AND
///
/// ```text
/// 输入："赛博朋克 主图"
/// 输出： "赛 博 朋克" AND "主 图"
/// ```
///
/// 设计文档六.5 规定**空格 = AND（交集）**，因此关键词之间必然是 AND。
///
/// ## 为什么单个关键词内部是**短语**而不是 OR
///
/// jieba 对词典外的复合词会**逐字切开**：实测「赛博朋克」→
/// `赛` `博` `朋克`，「主图」→ `主` `图`。若用 OR 连接，
/// 搜「主图」会变成 `"主" OR "图"` —— 于是「图片」「主视觉」
/// 全部命中，搜索质量直接崩掉。
///
/// 用短语则要求这些 token **相邻且有序**：
///
/// | 索引内容 | 索引 token 序列 | 搜「主图」`"主 图"` | 搜「图片」`"图 片"` |
/// |---|---|---|---|
/// | 主图.png | `主 图 png` | ✅ 命中 | ❌ 不命中 |
/// | 图片.png | `图片 png` | ❌ 不命中 | ✅ 命中 |
///
/// 索引与查询**用同一个分词函数**，因此同一段文本产出的 token 序列
/// 完全一致，短语的相邻性天然成立 —— 这也是不能对 token 去重的原因。
///
/// ## 为什么每个 token 都加双引号
///
/// token 里可能含 `*` `-` `:` 等 FTS5 元字符（如文件名里的
/// `v1.2-beta`）。双引号把整串变成短语，元字符失去特殊含义。
/// 这不是可选的加固 —— 不加会让用户的正常输入触发 `syntax error`。
pub fn build_match_expr(keywords: &[String]) -> MiaoResult<String> {
    let mut groups: Vec<String> = Vec::new();

    for kw in keywords {
        let tokens = tokenize(kw);
        if tokens.is_empty() {
            continue;
        }
        // 短语：token 之间用空格，整体再加引号
        let inner: Vec<String> = tokens.iter().map(|t| escape_token(t)).collect();
        groups.push(format!("\"{}\"", inner.join(" ")));
    }

    if groups.is_empty() {
        // 关键词存在但全是标点 —— 报语法错比静默返回全库更好
        return Err(MiaoError::QuerySyntax(
            "关键词里没有可检索的内容（全是标点或空白）".into(),
        ));
    }

    Ok(groups.join(" AND "))
}

/// 转义 token 内部的双引号（FTS5 的短语内双引号用双写表示）。
fn escape_token(token: &str) -> String {
    token.replace('"', "\"\"")
}

/// 分析一段文本，返回 (全文 token, 用于展示的切分结果)。
///
/// 供 `search:parse` 的键入提示用：用户敲 `T=赛博朋克` 时可以展示
/// 「将按『赛博朋克』检索」。
pub fn explain(text: &str) -> Vec<String> {
    tokenize(text)
}

#[cfg(test)]
#[path = "fts_tests.rs"]
mod tests;
