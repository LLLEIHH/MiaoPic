//! 语义向量索引构建与混合余弦 KNN 检索（兼容 OpenAI / Ollama `/embeddings` 与 Gemini `:embedContent`）。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use miaopic_core::db::{asset_detail, embeddings, plugin_store, pool, query};
use miaopic_core::error::{MiaoError, MiaoResult};
use miaopic_core::search::{self, SearchRequest};

use crate::config::{AiConfigStore, AiProtocol, AiProviderConfig};
use crate::http::{send_request, HttpRequest};
use crate::vision::resolve_slot;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticBuildReport {
    pub model_key: String,
    pub total_candidates: usize,
    pub indexed: usize,
    pub failed: usize,
    pub cancelled: bool,
    pub errors: Vec<String>,
}

/// 调用配置的 Embedding 端点将文本编码为 `Vec<f32>` 向量。
pub fn embed_text(
    provider: &AiProviderConfig,
    api_key: Option<&str>,
    model: &str,
    input_text: &str,
) -> MiaoResult<Vec<f32>> {
    let base = provider.base_url.trim().trim_end_matches('/');
    let trimmed = input_text.trim();
    if trimmed.is_empty() {
        return Err(MiaoError::InvalidArgs("向量化输入文本不能为空".into()));
    }

    match provider.protocol {
        AiProtocol::OpenaiCompatible => {
            let mut headers = vec![("Content-Type".into(), "application/json".into())];
            if let Some(k) = api_key.filter(|s| !s.is_empty()) {
                headers.push(("Authorization".into(), format!("Bearer {k}")));
            }
            let payload = json!({ "model": model, "input": trimmed });
            let resp = send_request(&HttpRequest {
                method: "POST".into(),
                url: format!("{base}/embeddings"),
                headers,
                body: Some(serde_json::to_vec(&payload).unwrap_or_default()),
                timeout_ms: 45_000,
            })?;
            if !(200..300).contains(&resp.status) {
                return Err(MiaoError::IoPermission(format!(
                    "Embedding 请求失败 HTTP {}: {}",
                    resp.status,
                    resp.body_text()
                )));
            }
            let v: Value = serde_json::from_slice(&resp.body)
                .map_err(|e| MiaoError::InvalidArgs(format!("解析 Embedding 响应失败: {e}")))?;
            parse_f32_array(v.pointer("/data/0/embedding"))
        }
        AiProtocol::Gemini => {
            let mut url = format!("{base}/models/{model}:embedContent");
            if let Some(k) = api_key.filter(|s| !s.is_empty()) {
                url.push_str(&format!("?key={k}"));
            }
            let payload = json!({
                "content": { "parts": [{ "text": trimmed }] }
            });
            let resp = send_request(&HttpRequest {
                method: "POST".into(),
                url,
                headers: vec![("Content-Type".into(), "application/json".into())],
                body: Some(serde_json::to_vec(&payload).unwrap_or_default()),
                timeout_ms: 45_000,
            })?;
            if !(200..300).contains(&resp.status) {
                return Err(MiaoError::IoPermission(format!(
                    "Gemini Embedding 请求失败 HTTP {}: {}",
                    resp.status,
                    resp.body_text()
                )));
            }
            let v: Value = serde_json::from_slice(&resp.body)
                .map_err(|e| MiaoError::InvalidArgs(format!("解析 Gemini Embedding 响应失败: {e}")))?;
            parse_f32_array(v.pointer("/embedding/values"))
        }
        other => Err(MiaoError::InvalidArgs(format!(
            "协议 {:?} 暂不支持文本语义向量化",
            other
        ))),
    }
}

fn parse_f32_array(val: Option<&Value>) -> MiaoResult<Vec<f32>> {
    let arr = val
        .and_then(Value::as_array)
        .ok_or_else(|| MiaoError::InvalidArgs("Embedding 响应中缺少浮点向量数组".into()))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(n) = item.as_f64() else {
            return Err(MiaoError::InvalidArgs("Embedding 向量含非数值元素".into()));
        };
        out.push(n as f32);
    }
    if out.is_empty() {
        return Err(MiaoError::InvalidArgs("Embedding 返回空向量".into()));
    }
    Ok(out)
}

/// 组装单个素材的富语义文本（文件名 + 标签 + 目录 + 备注 + AI/EXIF 扩展元数据）。
fn build_asset_document(db: &miaopic_core::Db, asset_id: &str) -> MiaoResult<Option<(String, String, String)>> {
    let conn = db.conn();
    let Some(det) = asset_detail::asset_detail(conn, asset_id)? else {
        return Ok(None);
    };
    let metas = plugin_store::meta_list_for_asset(conn, asset_id, None)?;
    let mut parts = Vec::new();
    parts.push(format!("文件名: {}", det.file_name));
    if !det.tags.is_empty() {
        let t: Vec<&str> = det.tags.iter().map(|x| x.name.as_str()).collect();
        parts.push(format!("标签: {}", t.join(", ")));
    }
    if !det.folders.is_empty() {
        let f: Vec<&str> = det.folders.iter().map(|x| x.name.as_str()).collect();
        parts.push(format!("分类: {}", f.join(", ")));
    }
    if !det.note.trim().is_empty() {
        parts.push(format!("描述与备注: {}", det.note.trim()));
    }
    for m in metas {
        if matches!(
            m.meta_key.as_str(),
            "ai.prompt" | "ai.style" | "ai.mood" | "ai.ocr" | "ai.model"
        ) && !m.meta_value.trim().is_empty()
        {
            parts.push(format!("{}: {}", m.meta_key, m.meta_value.trim()));
        }
    }
    Ok(Some((det.file_name, det.file_hash, parts.join("\n"))))
}

/// 增量构建或更新素材库语义向量索引（断点续跑 + 支持取消）。
pub fn build_semantic_index_batch<F>(
    store: &AiConfigStore,
    db_path: &Path,
    read_only: bool,
    target_asset_ids: Option<&[String]>,
    cancel_flag: Arc<AtomicBool>,
    mut on_progress: F,
) -> MiaoResult<SemanticBuildReport>
where
    F: FnMut(usize, usize, &str),
{
    if read_only {
        return Err(MiaoError::InvalidArgs("只读素材库禁止写入语义向量索引".into()));
    }
    let (provider, api_key, model, _edge) = resolve_slot(store, "embedding")?;
    let model_key = format!("{}:{}", provider.id, model);

    let targets: Vec<String> = if let Some(ids) = target_asset_ids.filter(|s| !s.is_empty()) {
        ids.to_vec()
    } else {
        pool::with_ro(db_path, |db| {
            embeddings::list_stale_or_unindexed_assets(db.conn(), &model_key, 2000)
        })?
    };

    let mut report = SemanticBuildReport {
        model_key: model_key.clone(),
        total_candidates: targets.len(),
        indexed: 0,
        failed: 0,
        cancelled: false,
        errors: Vec::new(),
    };

    for (idx, aid) in targets.iter().enumerate() {
        if cancel_flag.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        let doc = pool::with_ro(db_path, |db| build_asset_document(db, aid))?;
        let Some((file_name, file_hash, text)) = doc else {
            continue;
        };
        on_progress(idx, targets.len(), &file_name);

        match embed_text(&provider, api_key.as_deref(), &model, &text) {
            Ok(vec) => {
                pool::with_rw(db_path, |db| {
                    embeddings::upsert_embedding(db.conn(), aid, &model_key, &file_hash, &vec)
                })?;
                report.indexed += 1;
            }
            Err(e) => {
                report.failed += 1;
                if report.errors.len() < 10 {
                    report.errors.push(format!("{file_name}: {e}"));
                }
            }
        }
        on_progress(idx + 1, targets.len(), &file_name);
    }

    Ok(report)
}

/// 混合语义检索（Omni-Bar 结构化候选集 + 余弦 KNN + RRF 融合排序）。
pub fn hybrid_semantic_search(
    store: &AiConfigStore,
    db_path: &Path,
    semantic_query: Option<&str>,
    omni_query: Option<&str>,
    similar_to_asset_id: Option<&str>,
    current_folder_id: Option<&str>,
    limit: usize,
) -> MiaoResult<Vec<query::AssetCard>> {
    let cap = limit.clamp(1, 200);

    // 1) 若指定 Omni-Bar 结构化条件，先算出结构化候选集
    let omni_cards: Option<Vec<query::AssetCard>> = if let Some(oq) =
        omni_query.map(str::trim).filter(|s| !s.is_empty())
    {
        let sr = pool::with_ro(db_path, |db| {
            search::search(
                db.conn(),
                &SearchRequest {
                    query_text: oq.to_string(),
                    current_folder_id: current_folder_id.map(str::to_string),
                    limit: Some(500),
                    offset: Some(0),
                },
            )
        })?;
        Some(sr.cards)
    } else {
        None
    };

    let candidate_set: Option<HashSet<String>> = omni_cards
        .as_ref()
        .map(|cards| cards.iter().map(|c| c.id.clone()).collect());

    // 2) 计算查询向量（以图搜图直接复用已有向量；以文搜图调用 Embedding 槽位）
    let mut knn_hits: Vec<embeddings::SemanticHit> = Vec::new();
    if let Some(sim_id) = similar_to_asset_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((mk, vec)) = pool::with_ro(db_path, |db| embeddings::get_embedding(db.conn(), sim_id))? {
            knn_hits = pool::with_ro(db_path, |db| {
                embeddings::search_knn_cosine(
                    db.conn(),
                    &vec,
                    Some(&mk),
                    candidate_set.as_ref(),
                    Some(sim_id),
                    cap,
                )
            })?;
        }
    } else if let Some(sq) = semantic_query.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok((provider, api_key, model, _)) = resolve_slot(store, "embedding") {
            let mk = format!("{}:{}", provider.id, model);
            let stats = pool::with_ro(db_path, |db| embeddings::embedding_stats(db.conn(), Some(&mk)))?;
            if stats.indexed_assets > 0 {
                if let Ok(qvec) = embed_text(&provider, api_key.as_deref(), &model, sq) {
                    knn_hits = pool::with_ro(db_path, |db| {
                        embeddings::search_knn_cosine(
                            db.conn(),
                            &qvec,
                            Some(&mk),
                            candidate_set.as_ref(),
                            None,
                            cap,
                        )
                    })?;
                }
            }
        }
    }

    // 3) 若向量通道命中，则按 RRF 融合 Omni-Bar 排名与向量 KNN 排名；否则优雅回退 FTS5/Omni-Bar
    if !knn_hits.is_empty() {
        let mut rrf: HashMap<String, f64> = HashMap::new();
        for (rank, hit) in knn_hits.iter().enumerate() {
            *rrf.entry(hit.asset_id.clone()).or_default() += 1.0 / (60.0 + (rank as f64) + 1.0);
        }
        if let Some(ref cards) = omni_cards {
            for (rank, c) in cards.iter().enumerate() {
                if rrf.contains_key(&c.id) {
                    *rrf.entry(c.id.clone()).or_default() += 0.5 / (60.0 + (rank as f64) + 1.0);
                }
            }
        }
        let mut ranked_ids: Vec<(String, f64)> = rrf.into_iter().collect();
        ranked_ids.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked_ids.truncate(cap);
        let ids: Vec<String> = ranked_ids.into_iter().map(|(id, _)| id).collect();
        return pool::with_ro(db_path, |db| query::query_assets_by_ids(db.conn(), &ids));
    }

    // 回退路径：合并 semantic_query 作为 FTS 关键词交给 Omni-Bar
    let fallback_query = match (omni_query.map(str::trim), semantic_query.map(str::trim)) {
        (Some(o), Some(s)) if !o.is_empty() && !s.is_empty() => format!("{o} {s}"),
        (Some(o), _) if !o.is_empty() => o.to_string(),
        (_, Some(s)) if !s.is_empty() => s.to_string(),
        _ => return Ok(Vec::new()),
    };
    pool::with_ro(db_path, |db| {
        let sr = search::search(
            db.conn(),
            &SearchRequest {
                query_text: fallback_query,
                current_folder_id: current_folder_id.map(str::to_string),
                limit: Some(cap as i64),
                offset: Some(0),
            },
        )?;
        Ok(sr.cards)
    })
}
