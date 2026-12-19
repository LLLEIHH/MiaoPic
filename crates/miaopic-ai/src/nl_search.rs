//! 自然语言 → Omni-Bar 结构化指令 + 语义混合检索引擎（`?` 前缀 AI 搜索）。

use std::path::Path;

use serde::Serialize;
use serde_json::Value;

use miaopic_core::db::{pool, query, tags};
use miaopic_core::error::{MiaoError, MiaoResult};
use miaopic_core::search::SearchAst;

use crate::config::AiConfigStore;
use crate::embedding::hybrid_semantic_search;
use crate::vision::{call_vision_text, extract_json_value, resolve_slot};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NlSearchResult {
    pub original_query: String,
    pub omni_query: String,
    pub semantic_query: String,
    pub explanation: String,
    pub total: usize,
    pub asset_ids: Vec<String>,
    pub cards: Vec<query::AssetCard>,
}

/// 将自然语言查询翻译为 Omni-Bar 指令 + 语义关键词，并执行混合检索。
pub fn run_nl_search(
    store: &AiConfigStore,
    db_path: &Path,
    natural_query: &str,
    current_folder_id: Option<&str>,
    limit: usize,
) -> MiaoResult<NlSearchResult> {
    let clean_q = natural_query.trim().trim_start_matches('?').trim_start_matches('？').trim();
    if clean_q.is_empty() {
        return Err(MiaoError::InvalidArgs("自然语言检索内容不能为空".into()));
    }

    let (valid_omni, eff_sem, explanation) = if let Ok((provider, api_key, model, _edge)) =
        resolve_slot(store, "llm")
    {
        let top_tags: Vec<String> = pool::with_ro(db_path, |db| {
            let mut t = tags::list_tags(db.conn())?;
            t.sort_by(|a, b| b.asset_count.cmp(&a.asset_count));
            Ok(t.into_iter().take(30).map(|x| x.name).collect())
        })?;

        let sys = "你是 MiaoPic 素材库的 Omni-Bar 查询翻译器。请严格只返回 JSON 对象，不要包含额外解释。";
        let prompt = format!(
            "请将用户的自然语言找图需求拆解为：\n\
             1) `omniQuery`：仅包含 MiaoPic 支持的结构化过滤指令（若无结构化条件则为空字符串）：\n\
                - 尺寸：W+2000（宽>=2000）、H+1080、W=1920~3840\n\
                - 纵横比：R+1.2（横图）、R-0.8（竖图）、R=1（方图）\n\
                - 格式：F=PNG、F=PSD,JPG、F=RAW\n\
                - 星标：*+4（4星及以上）、*=5\n\
                - 颜色：C=#2563EB 或 C=蓝 / C=红 / C=暖 / C=冷\n\
                - 导入时间：D-7d（近7天）、D-30d\n\
                - HDR：HDR=1\n\
                - AI 字段：MODEL=底模、LORA=风格名、SRC=ai|commercial|ref、OCR=画面文字\n\
                - 标签：T=标签名（库内高频标签：{:?}）\n\
             2) `semanticQuery`：画面主题、风格、情绪或文字内容关键词（供语义向量/FTS 检索，无则为空）\n\
             3) `explanation`：一句话中文解释拆解逻辑\n\n\
             用户输入：{clean_q}\n\
             严格返回 JSON：{{\"omniQuery\": \"\", \"semanticQuery\": \"\", \"explanation\": \"\"}}",
            top_tags
        );

        match call_vision_text(&provider, api_key.as_deref(), &model, sys, &prompt, &[])
            .and_then(|reply| extract_json_value(&reply))
        {
            Ok(parsed) => {
                let raw_omni = parsed
                    .get("omniQuery")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let sem_q = parsed
                    .get("semanticQuery")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let expl = parsed
                    .get("explanation")
                    .and_then(Value::as_str)
                    .unwrap_or("已按自然语言条件检索")
                    .trim()
                    .to_string();
                let valid_omni = if !raw_omni.is_empty() && SearchAst::parse_query(&raw_omni).is_ok() {
                    raw_omni
                } else {
                    String::new()
                };
                let eff_sem = if valid_omni.is_empty() && sem_q.is_empty() {
                    clean_q.to_string()
                } else {
                    sem_q
                };
                (valid_omni, eff_sem, expl)
            }
            Err(_) => (
                String::new(),
                clean_q.to_string(),
                "已切换为本地多模态视觉 + 文本混合检索".into(),
            ),
        }
    } else {
        (
            String::new(),
            clean_q.to_string(),
            "已使用本地离线多模态视觉 + FTS5 混合检索".into(),
        )
    };

    let cards = hybrid_semantic_search(
        store,
        db_path,
        if eff_sem.is_empty() { None } else { Some(&eff_sem) },
        if valid_omni.is_empty() { None } else { Some(&valid_omni) },
        None,
        current_folder_id,
        limit,
    )?;
    let asset_ids: Vec<String> = cards.iter().map(|c| c.id.clone()).collect();
    let total = cards.len();

    Ok(NlSearchResult {
        original_query: clean_q.to_string(),
        omni_query: valid_omni,
        semantic_query: eff_sem,
        explanation,
        total,
        asset_ids,
        cards,
    })
}
