//! 自然语言 → Omni-Bar 结构化指令 + 语义混合检索引擎（`?` 前缀 AI 搜索）。

use std::path::Path;

use serde::Serialize;
use serde_json::Value;

use miaopic_core::db::{pool, query, tags};
use miaopic_core::error::{MiaoError, MiaoResult};
use miaopic_core::search::token::{self, Scope, Term};
use miaopic_core::search::SearchAst;

use crate::config::AiConfigStore;
use crate::embedding::hybrid_semantic_search_detailed;
use crate::vision::{call_vision_text, extract_json_value, resolve_slot};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NlSearchResult {
    pub original_query: String,
    pub omni_query: String,
    pub semantic_query: String,
    pub explanation: String,
    pub used_visual: bool,
    pub used_text_vec: bool,
    pub visual_indexed_count: usize,
    pub low_confidence: bool,
    pub engine: String,
    pub notice: String,
    pub total: usize,
    pub asset_ids: Vec<String>,
    pub cards: Vec<query::AssetCard>,
}

/// 将包含 `?`/`？` 的混合输入拆分为显式 Omni-Bar 过滤指令串与自然语言视觉描述词。
///
/// 支持前缀（`?赛博朋克 雨夜 F=PNG`）与内联（`F=PNG C=蓝 ?赛博朋克 雨夜` / `A/ F=PNG ?红裙女孩`）。
pub(crate) fn split_explicit_omni_and_visual(raw: &str) -> (String, String) {
    let mut cleaned_tokens: Vec<String> = Vec::new();
    let mut rest = raw;
    while let Some((ws_end, ch)) = rest.char_indices().find(|(_, c)| !c.is_whitespace()) {
        rest = &rest[ws_end..];
        if ch == '"' {
            let after_open = &rest[1..];
            match after_open.find('"') {
                Some(close) => {
                    cleaned_tokens.push(format!("\"{}\"", &after_open[..close]));
                    rest = &after_open[close + 1..];
                }
                None => {
                    cleaned_tokens.push(format!("\"{after_open}"));
                    break;
                }
            }
        } else {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let tok = &rest[..end];
            rest = &rest[end..];
            let stripped = tok.trim_start_matches(['?', '？']);
            if !stripped.is_empty() {
                cleaned_tokens.push(stripped.to_string());
            }
        }
    }

    let cleaned = cleaned_tokens.join(" ");
    let parsed = token::parse(&cleaned);
    let mut omni_parts: Vec<String> = Vec::new();
    match parsed.scope {
        Scope::Global => omni_parts.push("A/".to_string()),
        Scope::CurrentOnly => omni_parts.push("./".to_string()),
        Scope::Board => omni_parts.push("B/".to_string()),
        Scope::CurrentTree => {}
    }

    let mut visual_parts: Vec<String> = Vec::new();
    for term in parsed.terms {
        match term {
            Term::Directive { raw, .. } | Term::ExtDirective { raw, .. } => {
                omni_parts.push(raw);
            }
            Term::Keyword { raw, .. } => {
                let clean_kw = raw.trim_start_matches(['?', '？']).trim();
                if !clean_kw.is_empty() {
                    visual_parts.push(clean_kw.to_string());
                }
            }
        }
    }

    (omni_parts.join(" "), visual_parts.join(" "))
}

fn merge_omni_queries(explicit_omni: &str, llm_omni: &str) -> String {
    let a = explicit_omni.trim();
    let b = llm_omni.trim();
    if a.is_empty() {
        return if !b.is_empty() && SearchAst::parse_query(b).is_ok() {
            b.to_string()
        } else {
            String::new()
        };
    }
    if b.is_empty() {
        return if SearchAst::parse_query(a).is_ok() {
            a.to_string()
        } else {
            String::new()
        };
    }
    let merged = format!("{a} {b}");
    if SearchAst::parse_query(&merged).is_ok() {
        merged
    } else if SearchAst::parse_query(a).is_ok() {
        a.to_string()
    } else {
        String::new()
    }
}

fn can_invoke_llm_translator(
    provider: &crate::config::AiProviderConfig,
    api_key: Option<&str>,
) -> bool {
    if api_key.is_some_and(|k| !k.trim().is_empty()) {
        return true;
    }
    crate::http::parse_url(&provider.base_url).is_ok_and(|u| {
        matches!(u.host.to_ascii_lowercase().as_str(), "127.0.0.1" | "localhost" | "::1")
    })
}

/// 将自然语言查询翻译为 Omni-Bar 指令 + 语义关键词，并执行混合检索。
pub fn run_nl_search(
    store: &AiConfigStore,
    db_path: &Path,
    natural_query: &str,
    current_folder_id: Option<&str>,
    limit: usize,
) -> MiaoResult<NlSearchResult> {
    let (explicit_omni, visual_text) = split_explicit_omni_and_visual(natural_query);
    let clean_q = if !visual_text.is_empty() {
        visual_text.clone()
    } else {
        natural_query
            .trim()
            .trim_start_matches(['?', '？'])
            .trim()
            .to_string()
    };
    if explicit_omni.is_empty() && visual_text.is_empty() {
        return Err(MiaoError::InvalidArgs("自然语言检索内容不能为空".into()));
    }

    let (valid_omni, eff_sem, base_explanation) = if !visual_text.is_empty() {
        if let Some((provider, api_key, model, _edge)) = resolve_slot(store, "llm")
            .ok()
            .filter(|(p, k, _, _)| can_invoke_llm_translator(p, k.as_deref()))
        {
            let top_tags: Vec<String> = pool::with_ro(db_path, |db| {
                let mut t = tags::list_tags(db.conn())?;
                t.sort_by_key(|b| std::cmp::Reverse(b.asset_count));
                Ok(t.into_iter().take(30).map(|x| x.name).collect())
            })?;

            let sys =
                "你是 MiaoPic 素材库的 Omni-Bar 查询翻译器。请严格只返回 JSON 对象，不要包含额外解释。";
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
                 用户输入：{visual_text}\n\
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
                    let merged_omni = merge_omni_queries(&explicit_omni, &raw_omni);
                    let eff_sem = if merged_omni.is_empty() && sem_q.is_empty() {
                        visual_text.clone()
                    } else {
                        sem_q
                    };
                    (merged_omni, eff_sem, expl)
                }
                Err(_) => (
                    merge_omni_queries(&explicit_omni, ""),
                    visual_text.clone(),
                    "已切换为本地多模态视觉 + 文本混合检索".into(),
                ),
            }
        } else {
            (
                merge_omni_queries(&explicit_omni, ""),
                visual_text.clone(),
                "已使用本地离线多模态视觉 + FTS5 混合检索".into(),
            )
        }
    } else {
        (
            merge_omni_queries(&explicit_omni, ""),
            String::new(),
            "已按筛选条件检索".into(),
        )
    };

    let out = hybrid_semantic_search_detailed(
        store,
        db_path,
        if eff_sem.is_empty() { None } else { Some(&eff_sem) },
        if valid_omni.is_empty() { None } else { Some(&valid_omni) },
        None,
        current_folder_id,
        limit,
    )?;
    let explanation = if out.used_visual && !valid_omni.is_empty() {
        "视觉搜图 + 筛选条件".to_string()
    } else if out.used_visual {
        "本地视觉搜图".to_string()
    } else {
        base_explanation
    };
    let total = out.asset_ids.len();

    Ok(NlSearchResult {
        original_query: clean_q,
        omni_query: valid_omni,
        semantic_query: eff_sem,
        explanation,
        used_visual: out.used_visual,
        used_text_vec: out.used_text_vec,
        visual_indexed_count: out.visual_indexed_count,
        low_confidence: out.low_confidence,
        engine: out.engine,
        notice: out.notice,
        total,
        asset_ids: out.asset_ids,
        cards: out.cards,
    })
}

#[cfg(test)]
mod tests {
    use super::{can_invoke_llm_translator, split_explicit_omni_and_visual};
    use crate::config::{AiProtocol, AiProviderConfig};

    #[test]
    fn splits_prefix_inline_scope_and_fullwidth_queries() {
        assert_eq!(
            split_explicit_omni_and_visual("?赛博朋克 雨夜"),
            ("".to_string(), "赛博朋克 雨夜".to_string())
        );
        assert_eq!(
            split_explicit_omni_and_visual("?赛博朋克 雨夜 F=PNG"),
            ("F=PNG".to_string(), "赛博朋克 雨夜".to_string())
        );
        assert_eq!(
            split_explicit_omni_and_visual("F=PNG C=蓝 ?赛博朋克 雨夜"),
            ("F=PNG C=蓝".to_string(), "赛博朋克 雨夜".to_string())
        );
        assert_eq!(
            split_explicit_omni_and_visual("A/ F=PNG ?穿红裙子的女孩"),
            ("A/ F=PNG".to_string(), "穿红裙子的女孩".to_string())
        );
        assert_eq!(
            split_explicit_omni_and_visual("？极简 白色花瓶 *+4"),
            ("*+4".to_string(), "极简 白色花瓶".to_string())
        );
        assert_eq!(
            split_explicit_omni_and_visual("./ ? \"red dress\" F=JPG"),
            ("./ F=JPG".to_string(), "red dress".to_string())
        );
    }

    #[test]
    fn skips_remote_llm_translator_when_api_key_is_missing() {
        let remote = AiProviderConfig {
            id: "openai-compatible".into(),
            name: "OpenAI".into(),
            protocol: AiProtocol::OpenaiCompatible,
            base_url: "https://api.openai.com/v1".into(),
            default_model: "gpt-5.6-luna".into(),
            models: vec![],
            enabled: true,
            has_api_key: false,
        };
        assert!(!can_invoke_llm_translator(&remote, None));
        assert!(!can_invoke_llm_translator(&remote, Some("   ")));
        assert!(can_invoke_llm_translator(&remote, Some("sk-live-123")));

        let local_ollama = AiProviderConfig {
            base_url: "http://127.0.0.1:11434/v1".into(),
            ..remote
        };
        assert!(can_invoke_llm_translator(&local_ollama, None));
    }
}
