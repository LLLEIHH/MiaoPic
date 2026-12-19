//! 多轨语义与视觉向量索引构建、本地 OCR 批量提取、框选局部搜图与三路 RRF 混合检索。
//!
//! 双轨并存架构：
//! - `visual` 轨：由独立本地推理 Sidecar（`miaopic-ai-worker`）配合 `VramGuard` 显存礼仪调度器生成（`f16` 紧凑落盘）；
//! - `text` 轨：保留原有 BYOK OpenAI / Ollama / Gemini `/embeddings` 文本向量能力；
//! - 检索时通过 `miaopic-core::vector::VectorIndex` 内存 `f16` SIMD 索引毫秒级 KNN，并用 RRF 融合 `visual` + `text` + `FTS5/Omni-Bar`。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use miaopic_core::db::embeddings::{EmbeddingQuant, EmbeddingTrack};
use miaopic_core::db::{ai_meta, asset_detail, embeddings, plugin_store, pool, query};
use miaopic_core::error::{MiaoError, MiaoResult};
use miaopic_core::media::{render_file_region_png, NormalizedCropRect};
use miaopic_core::search::{self, SearchRequest};
use miaopic_core::vector::fuse_rrf;

use crate::config::{AiConfigStore, AiProtocol, AiProviderConfig};
use crate::http::{send_request, HttpRequest};
use crate::local_worker::{
    embed_image_png_bytes, embed_text_local, ocr_image_path, stop_local_worker_now,
};
use crate::vision::resolve_slot;
use crate::vram_guard::{evaluate_guard_policy, probe_hardware, resolve_effective_tier};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticBuildReport {
    pub track: String,
    pub model_key: String,
    pub engine: String,
    pub total_candidates: usize,
    pub indexed: usize,
    pub failed: usize,
    pub cancelled: bool,
    pub paused_by_vram_guard: bool,
    pub guard_notice: String,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalOcrBatchReport {
    pub engine: String,
    pub ocr_model_ready: bool,
    pub total_candidates: usize,
    pub processed: usize,
    pub updated: usize,
    pub failed: usize,
    pub cancelled: bool,
    pub paused_by_vram_guard: bool,
    pub notice: String,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CropSearchHitCard {
    pub score: f32,
    pub card: query::AssetCard,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CropVisualSearchResult {
    pub source_asset_id: String,
    pub model_key: String,
    pub engine: String,
    pub total_indexed_visual: usize,
    pub hits: Vec<CropSearchHitCard>,
}

/// 调用配置的 BYOK Embedding 端点将文本编码为 `Vec<f32>` 向量。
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

/// 组装单个素材的富语义文本（文件名 + 标签 + 目录 + 备注 + AI 提示词 + OCR 文字）。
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
    if let Some(ref ai) = det.ai_meta {
        if !ai.positive_prompt.trim().is_empty() {
            parts.push(format!("提示词: {}", ai.positive_prompt.trim()));
        }
        if !ai.base_model.trim().is_empty() {
            parts.push(format!("底模: {}", ai.base_model.trim()));
        }
        if !ai.ocr_text.trim().is_empty() {
            parts.push(format!("画面文字: {}", ai.ocr_text.trim()));
        }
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

/// 增量构建或更新素材库 `text` 轨语义向量索引（BYOK 文本向量，断点续跑 + 支持取消）。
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
    // 若未配置 BYOK Embedding 槽位，则无缝委托给本地视觉向量索引，确保开箱即用
    let Ok((provider, api_key, model, _edge)) = resolve_slot(store, "embedding") else {
        return build_visual_index_batch(
            store,
            db_path,
            read_only,
            target_asset_ids,
            cancel_flag,
            on_progress,
        );
    };
    let model_key = format!("{}:{}", provider.id, model);

    let targets: Vec<String> = if let Some(ids) = target_asset_ids.filter(|s| !s.is_empty()) {
        ids.to_vec()
    } else {
        pool::with_ro(db_path, |db| {
            embeddings::list_stale_or_unindexed_assets_for_track(
                db.conn(),
                EmbeddingTrack::Text,
                &model_key,
                2000,
            )
        })?
    };

    let mut report = SemanticBuildReport {
        track: "text".into(),
        model_key: model_key.clone(),
        engine: format!("byok:{}", provider.id),
        total_candidates: targets.len(),
        indexed: 0,
        failed: 0,
        cancelled: false,
        paused_by_vram_guard: false,
        guard_notice: String::new(),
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
                    embeddings::upsert_embedding_track(
                        db.conn(),
                        aid,
                        EmbeddingTrack::Text,
                        &model_key,
                        &file_hash,
                        &vec,
                        EmbeddingQuant::F16,
                    )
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

/// 增量构建素材库 `visual` 轨本地视觉向量索引（独立 Sidecar + DXGI 显存礼仪保护 + `f16` 落盘）。
pub fn build_visual_index_batch<F>(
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
        return Err(MiaoError::InvalidArgs("只读素材库禁止写入视觉向量索引".into()));
    }
    let cfg = store.load()?.local_ai;
    if !cfg.enabled {
        return Err(MiaoError::InvalidArgs("本地多模态视觉推理已在设置中禁用".into()));
    }

    let mut hw = probe_hardware(&cfg);
    let mut decision = evaluate_guard_policy(&cfg, &hw, false);
    if decision.action == "pause" {
        let _ = stop_local_worker_now();
        return Ok(SemanticBuildReport {
            track: "visual".into(),
            model_key: String::new(),
            engine: "paused".into(),
            total_candidates: 0,
            indexed: 0,
            failed: 0,
            cancelled: false,
            paused_by_vram_guard: true,
            guard_notice: decision.reason,
            errors: Vec::new(),
        });
    }

    let tier = resolve_effective_tier(&cfg, &hw);
    let expected_mk = if tier == "pro" {
        "local:builtin-visual-pro"
    } else {
        "local:builtin-visual-lite"
    };

    let targets: Vec<String> = if let Some(ids) = target_asset_ids.filter(|s| !s.is_empty()) {
        ids.to_vec()
    } else {
        pool::with_ro(db_path, |db| {
            embeddings::list_stale_or_unindexed_assets_for_track(
                db.conn(),
                EmbeddingTrack::Visual,
                expected_mk,
                2000,
            )
        })?
    };

    let mut report = SemanticBuildReport {
        track: "visual".into(),
        model_key: expected_mk.into(),
        engine: String::new(),
        total_candidates: targets.len(),
        indexed: 0,
        failed: 0,
        cancelled: false,
        paused_by_vram_guard: false,
        guard_notice: decision.reason.clone(),
        errors: Vec::new(),
    };

    let mut last_probe = Instant::now();
    for (idx, aid) in targets.iter().enumerate() {
        if cancel_flag.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        // 每 3 秒重新采样 DXGI 显存水位与前台软件白名单
        if idx > 0 && last_probe.elapsed().as_secs() >= 3 {
            hw = probe_hardware(&cfg);
            decision = evaluate_guard_policy(&cfg, &hw, false);
            last_probe = Instant::now();
            if decision.action == "pause" {
                let _ = stop_local_worker_now();
                report.paused_by_vram_guard = true;
                report.guard_notice = decision.reason;
                break;
            }
        }

        let detail = pool::with_ro(db_path, |db| asset_detail::asset_detail(db.conn(), aid))?;
        let Some(det) = detail.filter(|d| !d.is_offline && !d.abs_path.is_empty()) else {
            continue;
        };
        on_progress(idx, targets.len(), &det.file_name);

        let backend_override = if decision.action == "run_cpu" {
            Some("cpu")
        } else {
            Some("directml")
        };

        let png_res = render_file_region_png(Path::new(&det.abs_path), None, 384);
        match png_res.and_then(|(png_bytes, _, _)| {
            embed_image_png_bytes(&cfg, &png_bytes, &det.file_name, backend_override)
        }) {
            Ok(out) => {
                report.model_key = out.model_key.clone();
                report.engine = out.engine;
                pool::with_rw(db_path, |db| {
                    embeddings::upsert_embedding_track(
                        db.conn(),
                        aid,
                        EmbeddingTrack::Visual,
                        &out.model_key,
                        &det.file_hash,
                        &out.vector,
                        EmbeddingQuant::F16,
                    )
                })?;
                report.indexed += 1;
            }
            Err(e) => {
                report.failed += 1;
                if report.errors.len() < 10 {
                    report.errors.push(format!("{}: {e}", det.file_name));
                }
            }
        }
        on_progress(idx + 1, targets.len(), &det.file_name);
    }

    Ok(report)
}

/// 批量执行本地离线 OCR（写入 `asset_ai_metadata.ocr_text` 并同步 FTS5，使 Omni-Bar `OCR=` 秒查生效）。
pub fn run_local_ocr_batch<F>(
    store: &AiConfigStore,
    db_path: &Path,
    read_only: bool,
    target_asset_ids: &[String],
    cancel_flag: Arc<AtomicBool>,
    mut on_progress: F,
) -> MiaoResult<LocalOcrBatchReport>
where
    F: FnMut(usize, usize, &str),
{
    if read_only {
        return Err(MiaoError::InvalidArgs("只读素材库禁止写入 OCR 结果".into()));
    }
    let cfg = store.load()?.local_ai;
    if !cfg.enabled {
        return Err(MiaoError::InvalidArgs("本地推理已在偏好设置中关闭".into()));
    }

    let targets: Vec<String> = if !target_asset_ids.is_empty() {
        target_asset_ids.to_vec()
    } else {
        pool::with_ro(db_path, |db| {
            let mut stmt = db.conn().prepare(
                "SELECT a.id FROM assets a
                 LEFT JOIN asset_ai_metadata m ON m.asset_id = a.id
                 WHERE a.is_trashed = 0 AND a.is_offline = 0
                   AND (m.asset_id IS NULL OR m.ocr_text = '')
                 ORDER BY a.imported_at DESC
                 LIMIT 500",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })?
    };

    let mut report = LocalOcrBatchReport {
        engine: String::new(),
        ocr_model_ready: false,
        total_candidates: targets.len(),
        processed: 0,
        updated: 0,
        failed: 0,
        cancelled: false,
        paused_by_vram_guard: false,
        notice: String::new(),
        errors: Vec::new(),
    };

    let mut last_probe = Instant::now();
    let mut hw = probe_hardware(&cfg);
    let mut decision = evaluate_guard_policy(&cfg, &hw, false);

    for (idx, aid) in targets.iter().enumerate() {
        if cancel_flag.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        if idx > 0 && last_probe.elapsed().as_secs() >= 3 {
            hw = probe_hardware(&cfg);
            decision = evaluate_guard_policy(&cfg, &hw, false);
            last_probe = Instant::now();
        }
        if decision.action == "pause" {
            let _ = stop_local_worker_now();
            report.paused_by_vram_guard = true;
            report.notice = decision.reason;
            break;
        }

        let detail = pool::with_ro(db_path, |db| asset_detail::asset_detail(db.conn(), aid))?;
        let Some(det) = detail.filter(|d| !d.is_offline && !d.abs_path.is_empty()) else {
            continue;
        };
        on_progress(idx, targets.len(), &det.file_name);

        let backend_override = if decision.action == "run_cpu" { Some("cpu") } else { Some("directml") };
        match ocr_image_path(&cfg, Path::new(&det.abs_path), backend_override) {
            Ok(out) => {
                report.processed += 1;
                report.engine = out.engine;
                report.ocr_model_ready = out.ocr_model_ready;
                if !out.notice.is_empty() {
                    report.notice = out.notice;
                    // 若未安装 OCR 权重包则尽早结束避免无意义遍历
                    if !out.ocr_model_ready {
                        break;
                    }
                }
                let trimmed = out.text.trim();
                if !trimmed.is_empty() {
                    pool::with_rw(db_path, |db| ai_meta::set_ocr_text(db.conn(), aid, trimmed))?;
                    report.updated += 1;
                }
            }
            Err(e) => {
                report.failed += 1;
                if report.errors.len() < 10 {
                    report.errors.push(format!("{}: {e}", det.file_name));
                }
            }
        }
        on_progress(idx + 1, targets.len(), &det.file_name);
    }

    Ok(report)
}

/// 框选局部搜图（Region-Based Visual Search）：
/// 1) 使用 `miaopic-core` 对 `[x, y, w, h]` 精准裁剪并完成 PSD/RAW/HDR→SDR 色调映射；
/// 2) 交由本地推理 Sidecar 高优先级计算局部视觉向量；
/// 3) 在内存 `f16` SIMD `VectorIndex`（`visual` 轨）执行毫秒级 KNN 并返回匹配卡片。
#[allow(clippy::too_many_arguments)]
pub fn search_by_crop(
    store: &AiConfigStore,
    db_path: &Path,
    asset_id: &str,
    crop: NormalizedCropRect,
    omni_query: Option<&str>,
    current_folder_id: Option<&str>,
    limit: usize,
) -> MiaoResult<CropVisualSearchResult> {
    let cap = limit.clamp(1, 100);
    let cfg = store.load()?.local_ai;
    if !cfg.enabled {
        return Err(MiaoError::InvalidArgs("请先在「偏好设置 → AI 模型中心」启用本地视觉检索".into()));
    }

    let det = pool::with_ro(db_path, |db| asset_detail::asset_detail(db.conn(), asset_id))?
        .ok_or_else(|| MiaoError::InvalidArgs(format!("未找到源素材 {asset_id}")))?;
    if det.is_offline || det.abs_path.is_empty() {
        return Err(MiaoError::InvalidArgs("离线素材无法执行局部裁剪搜图".into()));
    }

    // 1. 若叠加 Omni-Bar 过滤条件，先求出候选集
    let candidate_set: Option<HashSet<String>> = if let Some(oq) =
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
        Some(sr.cards.into_iter().map(|c| c.id).collect())
    } else {
        None
    };

    // 2. 精准裁剪（支持 PSD/RAW/HDR）+ 交互高优先级局部视觉向量化
    let (crop_png, _, _) = render_file_region_png(Path::new(&det.abs_path), Some(crop), 384)?;
    let hw = probe_hardware(&cfg);
    let decision = evaluate_guard_policy(&cfg, &hw, true);
    let backend_override = if decision.action == "run_cpu" { Some("cpu") } else { Some("directml") };
    let emb = embed_image_png_bytes(&cfg, &crop_png, &det.file_name, backend_override)?;

    // 3. 在内存 VectorIndex（visual 轨）执行 KNN
    let (hits, total_indexed) = pool::with_ro(db_path, |db| {
        let stats = embeddings::embedding_stats_for_track(
            db.conn(),
            EmbeddingTrack::Visual,
            Some(&emb.model_key),
        )?;
        let h = embeddings::search_knn_cosine_track(
            db.conn(),
            EmbeddingTrack::Visual,
            &emb.vector,
            Some(&emb.model_key),
            candidate_set.as_ref(),
            None,
            cap,
        )?;
        Ok((h, stats.indexed_assets))
    })?;

    let score_map: HashMap<String, f32> = hits.iter().map(|h| (h.asset_id.clone(), h.score)).collect();
    let ids: Vec<String> = hits.into_iter().map(|h| h.asset_id).collect();
    let cards = if ids.is_empty() {
        Vec::new()
    } else {
        pool::with_ro(db_path, |db| query::query_assets_by_ids(db.conn(), &ids))?
    };

    let out_hits = cards
        .into_iter()
        .map(|card| {
            let score = score_map.get(&card.id).copied().unwrap_or(0.0);
            CropSearchHitCard { score, card }
        })
        .collect();

    Ok(CropVisualSearchResult {
        source_asset_id: asset_id.to_string(),
        model_key: emb.model_key,
        engine: emb.engine,
        total_indexed_visual: total_indexed,
        hits: out_hits,
    })
}

/// 混合多轨检索（`visual` 本地视觉轨 + `text` 语义轨 + `Omni-Bar / FTS5` 三路 RRF 融合排序）。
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

    let mut visual_ids: Vec<String> = Vec::new();
    let mut text_ids: Vec<String> = Vec::new();

    if let Some(sim_id) = similar_to_asset_id.map(str::trim).filter(|s| !s.is_empty()) {
        // 优先走 visual 轨，同时支持 text 轨融合
        if let Some((mk, vec)) =
            pool::with_ro(db_path, |db| embeddings::get_embedding_track(db.conn(), sim_id, EmbeddingTrack::Visual))?
        {
            let hits = pool::with_ro(db_path, |db| {
                embeddings::search_knn_cosine_track(
                    db.conn(),
                    EmbeddingTrack::Visual,
                    &vec,
                    Some(&mk),
                    candidate_set.as_ref(),
                    Some(sim_id),
                    cap,
                )
            })?;
            visual_ids = hits.into_iter().map(|h| h.asset_id).collect();
        }
        if let Some((mk, vec)) =
            pool::with_ro(db_path, |db| embeddings::get_embedding_track(db.conn(), sim_id, EmbeddingTrack::Text))?
        {
            let hits = pool::with_ro(db_path, |db| {
                embeddings::search_knn_cosine_track(
                    db.conn(),
                    EmbeddingTrack::Text,
                    &vec,
                    Some(&mk),
                    candidate_set.as_ref(),
                    Some(sim_id),
                    cap,
                )
            })?;
            text_ids = hits.into_iter().map(|h| h.asset_id).collect();
        }
    } else if let Some(sq) = semantic_query.map(str::trim).filter(|s| !s.is_empty()) {
        // 通道 A：BYOK 文本向量轨
        if let Ok((provider, api_key, model, _)) = resolve_slot(store, "embedding") {
            let mk = format!("{}:{}", provider.id, model);
            let stats = pool::with_ro(db_path, |db| {
                embeddings::embedding_stats_for_track(db.conn(), EmbeddingTrack::Text, Some(&mk))
            })?;
            if stats.indexed_assets > 0 {
                if let Ok(qvec) = embed_text(&provider, api_key.as_deref(), &model, sq) {
                    let hits = pool::with_ro(db_path, |db| {
                        embeddings::search_knn_cosine_track(
                            db.conn(),
                            EmbeddingTrack::Text,
                            &qvec,
                            Some(&mk),
                            candidate_set.as_ref(),
                            None,
                            cap,
                        )
                    })?;
                    text_ids = hits.into_iter().map(|h| h.asset_id).collect();
                }
            }
        }
        // 通道 B：本地 Sidecar 多模态视觉轨（离线可用）
        if let Ok(global_cfg) = store.load() {
            if global_cfg.local_ai.enabled {
                let vstats = pool::with_ro(db_path, |db| {
                    embeddings::embedding_stats_for_track(db.conn(), EmbeddingTrack::Visual, None)
                })?;
                if vstats.indexed_assets > 0 {
                    let hw = probe_hardware(&global_cfg.local_ai);
                    let dec = evaluate_guard_policy(&global_cfg.local_ai, &hw, true);
                    let backend_override = if dec.action == "run_cpu" { Some("cpu") } else { Some("directml") };
                    if let Ok(emb) = embed_text_local(&global_cfg.local_ai, sq, backend_override) {
                        let hits = pool::with_ro(db_path, |db| {
                            embeddings::search_knn_cosine_track(
                                db.conn(),
                                EmbeddingTrack::Visual,
                                &emb.vector,
                                Some(&emb.model_key),
                                candidate_set.as_ref(),
                                None,
                                cap,
                            )
                        })?;
                        visual_ids = hits.into_iter().map(|h| h.asset_id).collect();
                    }
                }
            }
        }
    }

    // 3) 任意向量轨命中时执行三路 RRF 融合；否则优雅回退 FTS5 / Omni-Bar
    if !visual_ids.is_empty() || !text_ids.is_empty() {
        let omni_ids: Vec<String> = omni_cards
            .as_ref()
            .map(|cs| cs.iter().map(|c| c.id.clone()).collect())
            .unwrap_or_default();
        let mut lists: Vec<(&[String], f64)> = Vec::new();
        if !visual_ids.is_empty() {
            lists.push((&visual_ids, 1.0));
        }
        if !text_ids.is_empty() {
            lists.push((&text_ids, 0.9));
        }
        if !omni_ids.is_empty() {
            lists.push((&omni_ids, 0.5));
        }
        let fused = fuse_rrf(&lists, 60.0, cap);
        let ids: Vec<String> = fused.into_iter().map(|(id, _)| id).collect();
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
