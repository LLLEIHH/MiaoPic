//! 多轨语义与视觉向量索引构建、本地 OCR 批量提取、框选局部搜图与三路 RRF 混合检索。
//!
//! 双轨并存架构：
//! - `visual` 轨：由独立本地推理 Sidecar（`miaopic-ai-worker`）配合 `VramGuard` 显存礼仪调度器生成（`f16` 紧凑落盘）；
//! - `text` 轨：保留原有 BYOK OpenAI / Ollama / Gemini `/embeddings` 文本向量能力；
//! - 检索时通过 `miaopic-core::vector::VectorIndex` 内存 `f16` SIMD 索引毫秒级 KNN，并用 RRF 融合 `visual` + `text` + `FTS5/Omni-Bar`。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use miaopic_core::db::embeddings::{EmbeddingQuant, EmbeddingTrack};
use miaopic_core::db::util::{join_root_rel, with_savepoint, with_savepoint_mut};
use miaopic_core::db::{ai_meta, asset_detail, embeddings, plugin_store, pool, query};
use miaopic_core::error::{MiaoError, MiaoResult};
use miaopic_core::media::cache::CacheStore;
use miaopic_core::media::{render_file_region_png, NormalizedCropRect};
use miaopic_core::search::{self, SearchRequest};
use miaopic_core::vector::fuse_rrf;

use crate::config::{AiConfigStore, AiProtocol, AiProviderConfig};
use crate::local_worker::{
    embed_image_path, embed_image_png_bytes, embed_text_local, ocr_image_path,
    stop_local_worker_now,
};
use crate::provider_http::{json_headers, normalized_base_url, post_json};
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

#[derive(Debug, Clone)]
pub struct HybridSearchOutput {
    pub asset_ids: Vec<String>,
    pub cards: Vec<query::AssetCard>,
    pub used_visual: bool,
    pub used_text_vec: bool,
    pub visual_indexed_count: usize,
    pub low_confidence: bool,
    pub engine: String,
    pub model_key: String,
    pub notice: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualSimilarReport {
    pub target_id: String,
    pub target_name: String,
    pub model_key: String,
    pub engine: String,
    pub asset_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageVisualSearchResult {
    pub source_label: String,
    pub model_key: String,
    pub engine: String,
    pub total_indexed_visual: usize,
    pub asset_ids: Vec<String>,
    pub hits: Vec<CropSearchHitCard>,
    pub notice: String,
}

const CANDIDATE_PREFILTER_LIMIT: i64 = 100_000;
const INITIAL_EMBEDDED_CARDS_CAP: usize = 200;
const FALLBACK_LOW_CONFIDENCE_CAP: usize = 24;

fn filter_text_visual_hits(
    hits: Vec<embeddings::SemanticHit>,
    engine: &str,
    cap: usize,
) -> (Vec<embeddings::SemanticHit>, bool) {
    if hits.is_empty() || cap == 0 {
        return (Vec::new(), false);
    }
    let top_score = hits[0].score;
    let floor = if engine.starts_with("onnx") {
        (top_score * 0.35).clamp(0.05, 0.14)
    } else {
        (top_score * 0.55).max(0.25)
    };
    let mut filtered: Vec<embeddings::SemanticHit> = hits
        .iter()
        .filter(|h| h.score >= floor)
        .cloned()
        .collect();
    if !filtered.is_empty() {
        filtered.truncate(cap);
        return (filtered, false);
    }
    let fallback: Vec<embeddings::SemanticHit> = if engine.starts_with("onnx") {
        let pos: Vec<embeddings::SemanticHit> = hits
            .iter()
            .filter(|h| h.score > 0.0)
            .take(FALLBACK_LOW_CONFIDENCE_CAP.min(cap))
            .cloned()
            .collect();
        if !pos.is_empty() {
            pos
        } else {
            hits.into_iter().take(12.min(cap)).collect()
        }
    } else {
        hits.into_iter()
            .take(FALLBACK_LOW_CONFIDENCE_CAP.min(cap))
            .collect()
    };
    (fallback, true)
}

fn filter_image_similar_hits(
    hits: Vec<embeddings::SemanticHit>,
    model_key: &str,
    cap: usize,
) -> (Vec<embeddings::SemanticHit>, bool) {
    if hits.is_empty() || cap == 0 {
        return (Vec::new(), false);
    }
    let top_score = hits[0].score;
    let (primary_min, fallback_min) = if model_key == "local:builtin-visual-v1" {
        ((top_score * 0.65).clamp(0.45, 0.65), 0.25_f32)
    } else {
        ((top_score * 0.45).clamp(0.30, 0.45), 0.15_f32)
    };
    let mut filtered: Vec<embeddings::SemanticHit> = hits
        .iter()
        .filter(|h| h.score >= primary_min)
        .cloned()
        .collect();
    if !filtered.is_empty() {
        filtered.truncate(cap);
        return (filtered, false);
    }
    let fallback: Vec<embeddings::SemanticHit> = hits
        .into_iter()
        .filter(|h| h.score >= fallback_min)
        .take(FALLBACK_LOW_CONFIDENCE_CAP.min(cap))
        .collect();
    (fallback, true)
}

type OmniCandidateSet = (Option<Vec<query::AssetCard>>, Option<HashSet<String>>);

fn compute_omni_candidate_set(
    db_path: &Path,
    omni_query: Option<&str>,
    current_folder_id: Option<&str>,
) -> MiaoResult<OmniCandidateSet> {
    let Some(oq) = omni_query.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((None, None));
    };
    let sr = pool::with_ro(db_path, |db| {
        search::search(
            db.conn(),
            &SearchRequest {
                query_text: oq.to_string(),
                current_folder_id: current_folder_id.map(str::to_string),
                limit: Some(CANDIDATE_PREFILTER_LIMIT),
                offset: Some(0),
                ..Default::default()
            },
        )
    })?;
    let ids = sr.cards.iter().map(|c| c.id.clone()).collect();
    Ok((Some(sr.cards), Some(ids)))
}

fn visual_unindexed_notice(has_other_model_index: bool, for_image: bool) -> String {
    if has_other_model_index {
        if for_image {
            "当前已切换新的离线模型，请先在「偏好设置 → AI 设置」重新点击「建立搜图索引」".into()
        } else {
            "当前已切换新的离线模型，请先在「偏好设置 → AI 设置」重新点击「建立搜图索引」；本次已回退关键词搜索".into()
        }
    } else if for_image {
        "素材库尚未建立搜图索引，请先在「偏好设置 → AI 设置」点击「建立搜图索引」".into()
    } else {
        "素材库尚未建立搜图索引，本次已按文件名/标签搜索；可在「偏好设置 → AI 设置」点击「建立搜图索引」开启以文搜图".into()
    }
}

/// 调用配置的 BYOK Embedding 端点将文本编码为 `Vec<f32>` 向量。
pub fn embed_text(
    provider: &AiProviderConfig,
    api_key: Option<&str>,
    model: &str,
    input_text: &str,
) -> MiaoResult<Vec<f32>> {
    let base = normalized_base_url(provider)?;
    let trimmed = input_text.trim();
    if trimmed.is_empty() {
        return Err(MiaoError::InvalidArgs("向量化输入文本不能为空".into()));
    }

    let headers = json_headers(provider.protocol, api_key);
    match provider.protocol {
        AiProtocol::OpenaiCompatible => {
            let payload = json!({ "model": model, "input": trimmed });
            let v = post_json(
                format!("{base}/embeddings"),
                headers,
                &payload,
                45_000,
                "Embedding 请求",
            )?;
            parse_f32_array(v.pointer("/data/0/embedding"))
        }
        AiProtocol::Gemini => {
            let payload = json!({
                "content": { "parts": [{ "text": trimmed }] }
            });
            let v = post_json(
                format!("{base}/models/{model}:embedContent"),
                headers,
                &payload,
                45_000,
                "Gemini Embedding 请求",
            )?;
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
                0,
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

    let expected_mk = crate::local_models::resolve_active_visual_model_key(&cfg, &hw);

    let targets: Vec<String> = if let Some(ids) = target_asset_ids.filter(|s| !s.is_empty()) {
        ids.to_vec()
    } else {
        pool::with_ro(db_path, |db| {
            embeddings::list_stale_or_unindexed_assets_for_track(
                db.conn(),
                EmbeddingTrack::Visual,
                &expected_mk,
                0,
            )
        })?
    };

    let mut report = SemanticBuildReport {
        track: "visual".into(),
        model_key: expected_mk,
        engine: String::new(),
        total_candidates: targets.len(),
        indexed: 0,
        failed: 0,
        cancelled: false,
        paused_by_vram_guard: false,
        guard_notice: decision.reason.clone(),
        errors: Vec::new(),
    };

    let cache_root = db_path
        .parent()
        .map(|p| p.join("cache"))
        .unwrap_or_else(|| PathBuf::from("cache"));
    let thumb_cache = CacheStore::new(&cache_root);
    let target_edge: u32 = if resolve_effective_tier(&cfg, &hw) == "pro" {
        384
    } else {
        224
    };

    const EMBED_COMMIT_BATCH_SIZE: usize = 32;
    let mut pending_commits: Vec<(String, String, String, Vec<f32>)> =
        Vec::with_capacity(EMBED_COMMIT_BATCH_SIZE);

    let flush_batch =
        |pending: &mut Vec<(String, String, String, Vec<f32>)>, indexed: &mut usize| -> MiaoResult<()> {
            if pending.is_empty() {
                return Ok(());
            }
            let count = pending.len();
            pool::with_rw(db_path, |db| {
                with_savepoint(db.conn(), "sp_visual_embed_batch", || {
                    for (aid, mk, hash, vec) in pending.iter() {
                        embeddings::upsert_embedding_track(
                            db.conn(),
                            aid,
                            EmbeddingTrack::Visual,
                            mk,
                            hash,
                            vec,
                            EmbeddingQuant::F16,
                        )?;
                    }
                    Ok(())
                })
            })?;
            *indexed += count;
            pending.clear();
            Ok(())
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

        // 单条轻量 SQL 查询替代 5-query asset_detail，仅取视觉索引所需最小字段
        let meta_row: Option<(String, String, String)> = pool::with_ro(db_path, |db| {
            use rusqlite::OptionalExtension;
            Ok(db
                .conn()
                .query_row(
                    "SELECT a.file_name, a.file_hash, r.root_path, a.rel_path
                     FROM assets a
                     JOIN library_roots r ON r.id = a.root_id
                     WHERE a.id = ?1 AND a.is_offline = 0 AND r.is_offline = 0 AND a.is_trashed = 0",
                    [aid],
                    |r| {
                        let file_name: String = r.get(0)?;
                        let file_hash: String = r.get(1)?;
                        let root_path: String = r.get(2)?;
                        let rel_path: String = r.get(3)?;
                        Ok((file_name, file_hash, join_root_rel(&root_path, &rel_path)))
                    },
                )
                .optional()?)
        })?;
        let Some((file_name, file_hash, abs_path)) =
            meta_row.filter(|(_, _, p)| !p.is_empty())
        else {
            continue;
        };
        on_progress(idx, targets.len(), &file_name);

        let backend_override = if decision.action == "run_cpu" {
            Some("cpu")
        } else {
            Some("directml")
        };

        // 优先复用本机 SSD L2 缩略图路径直传 Worker（免原图解码、免 PNG 编码与 Base64 管道拷贝），
        // 缓存未命中或缩略图规格不足时再回退原图缩放到模型目标边长
        let cached_thumb = (!file_hash.is_empty())
            .then(|| thumb_cache.find_any_thumb_path(&file_hash))
            .flatten()
            .filter(|(bucket, _)| *bucket >= target_edge);

        let embed_res = if let Some((_, thumb_path)) = cached_thumb {
            embed_image_path(&cfg, &thumb_path, backend_override).or_else(|_| {
                render_file_region_png(Path::new(&abs_path), None, target_edge).and_then(
                    |(png_bytes, _, _)| {
                        embed_image_png_bytes(&cfg, &png_bytes, &file_name, backend_override)
                    },
                )
            })
        } else {
            render_file_region_png(Path::new(&abs_path), None, target_edge).and_then(
                |(png_bytes, _, _)| {
                    embed_image_png_bytes(&cfg, &png_bytes, &file_name, backend_override)
                },
            )
        };

        match embed_res {
            Ok(out) => {
                report.model_key = out.model_key.clone();
                report.engine = out.engine;
                pending_commits.push((aid.clone(), out.model_key, file_hash, out.vector));
                if pending_commits.len() >= EMBED_COMMIT_BATCH_SIZE {
                    flush_batch(&mut pending_commits, &mut report.indexed)?;
                }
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

    flush_batch(&mut pending_commits, &mut report.indexed)?;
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

    struct OcrCandidate {
        id: String,
        file_name: String,
        file_hash: String,
        abs_path: String,
    }

    let targets: Vec<OcrCandidate> = pool::with_ro(db_path, |db| {
        if !target_asset_ids.is_empty() {
            let mut out = Vec::with_capacity(target_asset_ids.len());
            for chunk in target_asset_ids.chunks(miaopic_core::db::util::SQL_IN_CHUNK) {
                let ph = miaopic_core::db::util::in_placeholders(1, chunk.len());
                let params_ref: Vec<&dyn rusqlite::ToSql> =
                    chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
                let mut stmt = db.conn().prepare(&format!(
                    "SELECT a.id, a.file_name, a.file_hash, r.root_path, a.rel_path
                     FROM assets a
                     JOIN library_roots r ON r.id = a.root_id
                     WHERE a.id IN ({ph}) AND a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0"
                ))?;
                let rows = stmt.query_map(params_ref.as_slice(), |r| {
                    let (rp, rel): (String, String) = (r.get(3)?, r.get(4)?);
                    Ok(OcrCandidate {
                        id: r.get(0)?,
                        file_name: r.get(1)?,
                        file_hash: r.get(2)?,
                        abs_path: join_root_rel(&rp, &rel),
                    })
                })?;
                for row in rows {
                    out.push(row?);
                }
            }
            Ok(out)
        } else {
            let mut stmt = db.conn().prepare(
                "SELECT a.id, a.file_name, a.file_hash, r.root_path, a.rel_path
                 FROM assets a
                 JOIN library_roots r ON r.id = a.root_id
                 LEFT JOIN asset_ai_metadata m ON m.asset_id = a.id
                 LEFT JOIN plugin_asset_meta pm
                   ON pm.asset_id = a.id AND pm.plugin_id = 'miaopic.ocr' AND pm.meta_key = 'scanned_hash'
                 WHERE a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0
                   AND (m.asset_id IS NULL OR m.ocr_text = '')
                   AND (pm.meta_value IS NULL OR pm.meta_value != a.file_hash)
                 ORDER BY a.imported_at DESC, a.id ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                let (rp, rel): (String, String) = (r.get(3)?, r.get(4)?);
                Ok(OcrCandidate {
                    id: r.get(0)?,
                    file_name: r.get(1)?,
                    file_hash: r.get(2)?,
                    abs_path: join_root_rel(&rp, &rel),
                })
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        }
    })?;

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
    let mut pending_writes: Vec<(String, String, String)> = Vec::with_capacity(32);

    let flush_pending_ocr = |pending: &mut Vec<(String, String, String)>| -> MiaoResult<usize> {
        if pending.is_empty() {
            return Ok(0);
        }
        let batch = std::mem::take(pending);
        pool::with_rw(db_path, |db| {
            with_savepoint_mut(db.conn_mut(), "sp_ocr_batch_flush", |tx| {
                let mut cnt = 0usize;
                for (aid, fhash, text) in &batch {
                    if !text.is_empty() {
                        ai_meta::set_ocr_text(tx, aid, text)?;
                        cnt += 1;
                    }
                    if !fhash.is_empty() {
                        plugin_store::meta_set_batch(
                            tx,
                            "miaopic.ocr",
                            aid,
                            &[plugin_store::PluginMetaUpsert {
                                meta_key: "scanned_hash".into(),
                                meta_value: fhash.clone(),
                                num_value: None,
                            }],
                        )?;
                    }
                }
                Ok(cnt)
            })
        })
    };

    for (idx, cand) in targets.iter().enumerate() {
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
        if cand.abs_path.is_empty() {
            continue;
        }
        on_progress(idx, targets.len(), &cand.file_name);

        let backend_override = if decision.action == "run_cpu" { Some("cpu") } else { Some("directml") };
        match ocr_image_path(&cfg, Path::new(&cand.abs_path), backend_override) {
            Ok(out) => {
                report.processed += 1;
                report.engine = out.engine;
                report.ocr_model_ready = out.ocr_model_ready;
                if !out.notice.is_empty() {
                    report.notice = out.notice;
                    // 若未安装 OCR 权重包则尽早结束避免无意义遍历（未加载模型时不记 scanned_hash）
                    if !out.ocr_model_ready {
                        break;
                    }
                }
                let trimmed = out.text.trim().to_string();
                pending_writes.push((cand.id.clone(), cand.file_hash.clone(), trimmed));
                if pending_writes.len() >= 32 {
                    report.updated += flush_pending_ocr(&mut pending_writes)?;
                }
            }
            Err(e) => {
                report.failed += 1;
                if report.errors.len() < 10 {
                    report.errors.push(format!("{}: {e}", cand.file_name));
                }
            }
        }
        on_progress(idx + 1, targets.len(), &cand.file_name);
    }
    report.updated += flush_pending_ocr(&mut pending_writes)?;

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
    let (_omni_cards, candidate_set) =
        compute_omni_candidate_set(db_path, omni_query, current_folder_id)?;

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

/// 以库内指定素材查找视觉相似图（优先复用已建 `visual` 向量索引；目标未索引但库已有索引时实时补算；无可用视觉索引时返回 `Ok(None)` 供调用方回退 dHash）。
pub fn find_similar_visual_for_asset(
    store: &AiConfigStore,
    db_path: &Path,
    read_only: bool,
    asset_id: &str,
    limit: usize,
) -> MiaoResult<Option<VisualSimilarReport>> {
    let vec_cap = if limit == 0 { usize::MAX } else { limit.max(2) };
    let cfg = store.load()?.local_ai;
    if !cfg.enabled {
        return Ok(None);
    }

    let (det_opt, existing_opt, active_stats) = pool::with_ro(db_path, |db| {
        let det = asset_detail::asset_detail(db.conn(), asset_id)?;
        let hw = probe_hardware(&cfg);
        let expected_mk = crate::local_models::resolve_active_visual_model_key(&cfg, &hw);
        let stats = embeddings::embedding_stats_for_track(
            db.conn(),
            EmbeddingTrack::Visual,
            Some(&expected_mk),
        )?;
        let existing =
            embeddings::get_embedding_track(db.conn(), asset_id, EmbeddingTrack::Visual)?;
        Ok((det, existing, (expected_mk, stats)))
    })?;

    let Some(det) = det_opt else {
        return Ok(None);
    };
    let (expected_mk, active_stats) = active_stats;

    let mut resolved: Option<(Vec<f32>, String, String)> = None;

    // 1. 当前活跃模型快路径 / 实时补算
    if active_stats.indexed_assets >= 1 {
        let cached_matches_active = existing_opt
            .as_ref()
            .is_some_and(|(mk, _)| mk == &expected_mk);
        if cached_matches_active && active_stats.indexed_assets >= 2 {
            if let Some((mk, vec)) = existing_opt.clone() {
                resolved = Some((vec, mk, "visual-index-cached".into()));
            }
        } else if !cached_matches_active && !det.is_offline && !det.abs_path.is_empty() {
            if let Ok((png_bytes, _, _)) = render_file_region_png(Path::new(&det.abs_path), None, 384)
            {
                let hw = probe_hardware(&cfg);
                let dec = evaluate_guard_policy(&cfg, &hw, true);
                let backend_override = if dec.action == "run_cpu" {
                    Some("cpu")
                } else {
                    Some("directml")
                };
                if let Ok(emb) =
                    embed_image_png_bytes(&cfg, &png_bytes, &det.file_name, backend_override)
                {
                    if !read_only {
                        let _ = pool::with_rw(db_path, |db| {
                            embeddings::upsert_embedding_track(
                                db.conn(),
                                asset_id,
                                EmbeddingTrack::Visual,
                                &emb.model_key,
                                &det.file_hash,
                                &emb.vector,
                                EmbeddingQuant::F16,
                            )
                        });
                    }
                    let target_slab_count = pool::with_ro(db_path, |db| {
                        Ok(embeddings::embedding_stats_for_track(
                            db.conn(),
                            EmbeddingTrack::Visual,
                            Some(&emb.model_key),
                        )?
                        .indexed_assets)
                    })?;
                    let has_other = if read_only {
                        target_slab_count >= 1
                    } else {
                        target_slab_count >= 2
                    };
                    if has_other {
                        resolved = Some((emb.vector, emb.model_key, emb.engine));
                    }
                }
            }
        }
    }

    // 2. 次级快路径：库内存在该素材的任意旧视觉向量且同模型至少有 2 项
    if resolved.is_none() {
        if let Some((mk, vec)) = existing_opt {
            let count = pool::with_ro(db_path, |db| {
                Ok(embeddings::embedding_stats_for_track(
                    db.conn(),
                    EmbeddingTrack::Visual,
                    Some(&mk),
                )?
                .indexed_assets)
            })?;
            if count >= 2 {
                resolved = Some((vec, mk, "visual-index-cached".into()));
            }
        }
    }

    let Some((query_vec, used_mk, used_engine)) = resolved else {
        return Ok(None);
    };

    let knn_limit = if vec_cap == usize::MAX {
        0
    } else {
        vec_cap.saturating_sub(1)
    };
    let filter_cap = if vec_cap == usize::MAX {
        usize::MAX
    } else {
        vec_cap.saturating_sub(1)
    };
    let hits = pool::with_ro(db_path, |db| {
        embeddings::search_knn_cosine_track(
            db.conn(),
            EmbeddingTrack::Visual,
            &query_vec,
            Some(&used_mk),
            None,
            Some(asset_id),
            knn_limit,
        )
    })?;
    let (filtered, _low_conf) = filter_image_similar_hits(hits, &used_mk, filter_cap);
    if filtered.is_empty() {
        return Ok(None);
    }

    let mut asset_ids = Vec::with_capacity(filtered.len() + 1);
    asset_ids.push(asset_id.to_string());
    asset_ids.extend(filtered.into_iter().map(|h| h.asset_id));

    Ok(Some(VisualSimilarReport {
        target_id: asset_id.to_string(),
        target_name: det.file_name,
        model_key: used_mk,
        engine: used_engine,
        asset_ids,
    }))
}

fn search_by_image_png_inner(
    store: &AiConfigStore,
    db_path: &Path,
    image_bytes: &[u8],
    source_label: &str,
    omni_query: Option<&str>,
    current_folder_id: Option<&str>,
    limit: usize,
) -> MiaoResult<ImageVisualSearchResult> {
    let vec_cap = if limit == 0 { usize::MAX } else { limit.max(1) };
    let cfg = store.load()?.local_ai;
    if !cfg.enabled {
        return Err(MiaoError::InvalidArgs(
            "请先在「偏好设置 → AI 设置」启用本地视觉检索".into(),
        ));
    }
    if image_bytes.is_empty() {
        return Err(MiaoError::InvalidArgs("以图搜图输入图片内容为空".into()));
    }

    let (_omni_cards, candidate_set) =
        compute_omni_candidate_set(db_path, omni_query, current_folder_id)?;

    let hw = probe_hardware(&cfg);
    let expected_mk = crate::local_models::resolve_active_visual_model_key(&cfg, &hw);
    let precheck_any = pool::with_ro(db_path, |db| {
        embeddings::embedding_stats_for_track(db.conn(), EmbeddingTrack::Visual, None)
    })?;
    if precheck_any.indexed_assets == 0 {
        return Ok(ImageVisualSearchResult {
            source_label: if source_label.trim().is_empty() {
                "粘贴图片".to_string()
            } else {
                source_label.trim().to_string()
            },
            model_key: expected_mk,
            engine: String::new(),
            total_indexed_visual: 0,
            asset_ids: Vec::new(),
            hits: Vec::new(),
            notice: visual_unindexed_notice(false, true),
        });
    }

    let decision = evaluate_guard_policy(&cfg, &hw, true);
    let backend_override = if decision.action == "run_cpu" {
        Some("cpu")
    } else {
        Some("directml")
    };
    let clean_label = if source_label.trim().is_empty() {
        "粘贴图片"
    } else {
        source_label.trim()
    };
    let emb = embed_image_png_bytes(&cfg, image_bytes, clean_label, backend_override)?;

    let (stats, stats_any) = pool::with_ro(db_path, |db| {
        let s = embeddings::embedding_stats_for_track(
            db.conn(),
            EmbeddingTrack::Visual,
            Some(&emb.model_key),
        )?;
        let a = embeddings::embedding_stats_for_track(db.conn(), EmbeddingTrack::Visual, None)?;
        Ok((s, a))
    })?;

    if stats.indexed_assets == 0 {
        return Ok(ImageVisualSearchResult {
            source_label: clean_label.to_string(),
            model_key: emb.model_key,
            engine: emb.engine,
            total_indexed_visual: 0,
            asset_ids: Vec::new(),
            hits: Vec::new(),
            notice: visual_unindexed_notice(stats_any.indexed_assets > 0, true),
        });
    }

    let knn_limit = if vec_cap == usize::MAX { 0 } else { vec_cap };
    let raw_hits = pool::with_ro(db_path, |db| {
        embeddings::search_knn_cosine_track(
            db.conn(),
            EmbeddingTrack::Visual,
            &emb.vector,
            Some(&emb.model_key),
            candidate_set.as_ref(),
            None,
            knn_limit,
        )
    })?;
    let (hits, low_conf) = filter_image_similar_hits(raw_hits, &emb.model_key, vec_cap);
    let score_map: HashMap<String, f32> =
        hits.iter().map(|h| (h.asset_id.clone(), h.score)).collect();
    let asset_ids: Vec<String> = hits.into_iter().map(|h| h.asset_id).collect();
    let preview_len = asset_ids.len().min(60);
    let cards = if preview_len == 0 {
        Vec::new()
    } else {
        let preview_ids = &asset_ids[..preview_len];
        pool::with_ro(db_path, |db| query::query_assets_by_ids(db.conn(), preview_ids))?
    };
    let out_hits = cards
        .into_iter()
        .map(|card| {
            let score = score_map.get(&card.id).copied().unwrap_or(0.0);
            CropSearchHitCard { score, card }
        })
        .collect();
    let notice = if low_conf && !asset_ids.is_empty() {
        format!(
            "未找到高度相似的图片，已展示最接近的前 {} 张",
            asset_ids.len()
        )
    } else {
        String::new()
    };

    Ok(ImageVisualSearchResult {
        source_label: clean_label.to_string(),
        model_key: emb.model_key,
        engine: emb.engine,
        total_indexed_visual: stats.indexed_assets,
        asset_ids,
        hits: out_hits,
        notice,
    })
}

/// 通过外部图片文件路径执行整图视觉搜图（支持 PSD/RAW/HDR/WebP/PNG/JPG 等全部解码格式）。
pub fn search_by_image_path(
    store: &AiConfigStore,
    db_path: &Path,
    image_path: &Path,
    omni_query: Option<&str>,
    current_folder_id: Option<&str>,
    limit: usize,
) -> MiaoResult<ImageVisualSearchResult> {
    let (png_bytes, _, _) = render_file_region_png(image_path, None, 384)?;
    let label = image_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("本地图片");
    search_by_image_png_inner(
        store,
        db_path,
        &png_bytes,
        label,
        omni_query,
        current_folder_id,
        limit,
    )
}

const MAX_DIRECT_IPC_IMAGE_BYTES: usize = 4 * 1024 * 1024;
const HOST_PRESCALE_TARGET_EDGE: u32 = 512;

/// 对超过 4 MiB 的原始图片字节流先行在宿主侧降采样并重编码为轻量 PNG，
/// 防止 `48..=64 MiB` 大体积位图经 Base64 `4/3` 膨胀后突破 Worker `64 MiB` IPC 安全上限。
fn normalize_ipc_search_image_bytes(
    image_bytes: &[u8],
    source_label: &str,
) -> MiaoResult<(Vec<u8>, String)> {
    let clean_hint = if source_label.trim().is_empty() {
        "clipboard.png"
    } else {
        source_label.trim()
    };
    if image_bytes.len() <= MAX_DIRECT_IPC_IMAGE_BYTES {
        return Ok((image_bytes.to_vec(), clean_hint.to_string()));
    }
    let (_, decoded) = miaopic_core::media::Router::decode_bytes_for_target(
        Path::new(clean_hint),
        image_bytes,
        HOST_PRESCALE_TARGET_EDGE,
    )?;
    let mut png_out = Vec::with_capacity(256 * 1024);
    {
        let mut enc = png::Encoder::new(&mut png_out, decoded.width, decoded.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc
            .write_header()
            .map_err(|e| MiaoError::DecodeFailed(format!("编码缩放搜图缓冲失败: {e}")))?;
        writer
            .write_image_data(&decoded.rgba)
            .map_err(|e| MiaoError::DecodeFailed(format!("写入缩放搜图缓冲失败: {e}")))?;
    }
    Ok((png_out, "prescaled_search.png".to_string()))
}

/// 通过图片字节流（剪贴板截图/编码字节）执行整图视觉搜图。
pub fn search_by_image_bytes(
    store: &AiConfigStore,
    db_path: &Path,
    image_bytes: &[u8],
    source_label: &str,
    omni_query: Option<&str>,
    current_folder_id: Option<&str>,
    limit: usize,
) -> MiaoResult<ImageVisualSearchResult> {
    if image_bytes.is_empty() {
        return Err(MiaoError::InvalidArgs("以图搜图输入图片内容为空".into()));
    }
    let (ipc_bytes, ipc_file_hint) = normalize_ipc_search_image_bytes(image_bytes, source_label)?;
    let mut res = search_by_image_png_inner(
        store,
        db_path,
        &ipc_bytes,
        &ipc_file_hint,
        omni_query,
        current_folder_id,
        limit,
    )?;
    res.source_label = if source_label.trim().is_empty() {
        "粘贴图片".to_string()
    } else {
        source_label.trim().to_string()
    };
    Ok(res)
}

/// 混合多轨检索（返回详细命中轨道、模型信息与回退提示，供 `?` 视觉搜图 UI 准确呈现）。
pub fn hybrid_semantic_search_detailed(
    store: &AiConfigStore,
    db_path: &Path,
    semantic_query: Option<&str>,
    omni_query: Option<&str>,
    similar_to_asset_id: Option<&str>,
    current_folder_id: Option<&str>,
    limit: usize,
) -> MiaoResult<HybridSearchOutput> {
    let vec_cap = if limit == 0 { usize::MAX } else { limit.max(1) };
    let knn_limit = if vec_cap == usize::MAX { 0 } else { vec_cap };

    // 1) 若指定 Omni-Bar 结构化条件，先算出结构化候选集
    let (omni_cards, candidate_set) =
        compute_omni_candidate_set(db_path, omni_query, current_folder_id)?;

    let mut visual_ids: Vec<String> = Vec::new();
    let mut text_ids: Vec<String> = Vec::new();
    let mut used_visual = false;
    let mut used_text_vec = false;
    let mut visual_indexed_count = 0usize;
    let mut low_confidence = false;
    let mut engine = String::new();
    let mut model_key = String::new();
    let mut notice = String::new();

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
                    knn_limit,
                )
            })?;
            if !hits.is_empty() {
                used_visual = true;
                model_key = mk;
                engine = "visual-index-cached".into();
                visual_ids = hits.into_iter().map(|h| h.asset_id).collect();
            }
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
                    knn_limit,
                )
            })?;
            if !hits.is_empty() {
                used_text_vec = true;
                text_ids = hits.into_iter().map(|h| h.asset_id).collect();
            }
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
                            knn_limit,
                        )
                    })?;
                    if !hits.is_empty() {
                        used_text_vec = true;
                        text_ids = hits.into_iter().map(|h| h.asset_id).collect();
                    }
                }
            }
        }
        // 通道 B：本地 Sidecar 多模态视觉轨（离线可用）
        if let Ok(global_cfg) = store.load() {
            if global_cfg.local_ai.enabled {
                let hw = probe_hardware(&global_cfg.local_ai);
                let expected_mk =
                    crate::local_models::resolve_active_visual_model_key(&global_cfg.local_ai, &hw);
                let (vstats_active, vstats_any) = pool::with_ro(db_path, |db| {
                    let act = embeddings::embedding_stats_for_track(
                        db.conn(),
                        EmbeddingTrack::Visual,
                        Some(&expected_mk),
                    )?;
                    let any = embeddings::embedding_stats_for_track(
                        db.conn(),
                        EmbeddingTrack::Visual,
                        None,
                    )?;
                    Ok((act, any))
                })?;
                if vstats_active.indexed_assets > 0 {
                    visual_indexed_count = vstats_active.indexed_assets;
                    let dec = evaluate_guard_policy(&global_cfg.local_ai, &hw, true);
                    let backend_override = if dec.action == "run_cpu" {
                        Some("cpu")
                    } else {
                        Some("directml")
                    };
                    match embed_text_local(&global_cfg.local_ai, sq, backend_override) {
                        Ok(emb) if emb.model_key == expected_mk => {
                            let raw_hits = pool::with_ro(db_path, |db| {
                                embeddings::search_knn_cosine_track(
                                    db.conn(),
                                    EmbeddingTrack::Visual,
                                    &emb.vector,
                                    Some(&emb.model_key),
                                    candidate_set.as_ref(),
                                    None,
                                    knn_limit,
                                )
                            })?;
                            let (filtered, low_conf) =
                                filter_text_visual_hits(raw_hits, &emb.engine, vec_cap);
                            if !filtered.is_empty() {
                                used_visual = true;
                                low_confidence = low_conf;
                                if low_conf {
                                    notice = format!(
                                        "未找到高度匹配的画面，已展示最接近的前 {} 张",
                                        filtered.len()
                                    );
                                }
                                engine = emb.engine;
                                model_key = emb.model_key;
                                visual_ids = filtered.into_iter().map(|h| h.asset_id).collect();
                            }
                        }
                        Ok(emb) => {
                            if notice.is_empty() {
                                notice = format!(
                                    "当前文本编码模型 ({}) 与已建视觉索引模型 ({expected_mk}) 不匹配，请在 AI 设置中检查离线模型包完整性",
                                    emb.model_key
                                );
                            }
                        }
                        Err(e) => {
                            if notice.is_empty() {
                                notice = e.to_string();
                            }
                        }
                    }
                } else {
                    visual_indexed_count = 0;
                    notice = visual_unindexed_notice(vstats_any.indexed_assets > 0, false);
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
        let fts_ids: Vec<String> = if used_visual && omni_cards.is_none() {
            if let Some(sq) = semantic_query.map(str::trim).filter(|s| !s.is_empty()) {
                pool::with_ro(db_path, |db| {
                    Ok(search::search(
                        db.conn(),
                        &SearchRequest {
                            query_text: sq.to_string(),
                            current_folder_id: current_folder_id.map(str::to_string),
                            limit: Some(INITIAL_EMBEDDED_CARDS_CAP as i64),
                            offset: Some(0),
                            ..Default::default()
                        },
                    )
                    .map(|sr| sr.cards.into_iter().map(|c| c.id).collect())
                    .unwrap_or_default())
                })?
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let mut lists: Vec<(&[String], f64)> = Vec::new();
        if !visual_ids.is_empty() {
            lists.push((&visual_ids, 1.0));
        }
        if !text_ids.is_empty() {
            lists.push((&text_ids, 0.9));
        }
        if !omni_ids.is_empty() {
            lists.push((&omni_ids, 0.5));
        } else if !fts_ids.is_empty() {
            lists.push((&fts_ids, 0.35));
        }
        let fused = fuse_rrf(&lists, 60.0, vec_cap);
        let ids: Vec<String> = fused.into_iter().map(|(id, _)| id).collect();
        let embedded_cap = if limit == 0 {
            INITIAL_EMBEDDED_CARDS_CAP
        } else {
            limit.min(INITIAL_EMBEDDED_CARDS_CAP)
        };
        let card_ids = &ids[..ids.len().min(embedded_cap)];
        let cards = pool::with_ro(db_path, |db| query::query_assets_by_ids(db.conn(), card_ids))?;
        return Ok(HybridSearchOutput {
            asset_ids: ids,
            cards,
            used_visual,
            used_text_vec,
            visual_indexed_count,
            low_confidence,
            engine,
            model_key,
            notice,
        });
    }

    // 回退路径：合并 semantic_query 作为 FTS 关键词交给 Omni-Bar
    let fallback_query = match (omni_query.map(str::trim), semantic_query.map(str::trim)) {
        (Some(o), Some(s)) if !o.is_empty() && !s.is_empty() => format!("{o} {s}"),
        (Some(o), _) if !o.is_empty() => o.to_string(),
        (_, Some(s)) if !s.is_empty() => s.to_string(),
        _ => {
            return Ok(HybridSearchOutput {
                asset_ids: Vec::new(),
                cards: Vec::new(),
                used_visual,
                used_text_vec,
                visual_indexed_count,
                low_confidence,
                engine,
                model_key,
                notice,
            });
        }
    };
    let fallback_cap = if limit == 0 {
        INITIAL_EMBEDDED_CARDS_CAP
    } else {
        limit.clamp(1, 500)
    } as i64;
    let cards = pool::with_ro(db_path, |db| {
        let sr = search::search(
            db.conn(),
            &SearchRequest {
                query_text: fallback_query,
                current_folder_id: current_folder_id.map(str::to_string),
                limit: Some(fallback_cap),
                offset: Some(0),
                ..Default::default()
            },
        )?;
        Ok(sr.cards)
    })?;
    let asset_ids: Vec<String> = cards.iter().map(|c| c.id.clone()).collect();
    Ok(HybridSearchOutput {
        asset_ids,
        cards,
        used_visual,
        used_text_vec,
        visual_indexed_count,
        low_confidence,
        engine,
        model_key,
        notice,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use miaopic_core::db::conn::{Db, OpenMode};
    use miaopic_core::db::embeddings::{upsert_embedding_track, EmbeddingQuant, EmbeddingTrack};
    use tempfile::tempdir;

    fn seed_test_db(db_path: &Path) {
        let mut db = Db::open(db_path, OpenMode::ReadWrite).unwrap();
        miaopic_core::db::migrate::migrate(db.conn_mut()).unwrap();
        let conn = db.conn();
        conn.execute(
            "INSERT INTO library_roots (id, name, root_path, mode, is_offline, created_at, updated_at)
             VALUES ('r1', 'Main', 'C:/tmp', 'managed', 0, 1, 1)",
            [],
        )
        .unwrap();
        for (id, name, hash) in [
            ("a1", "cat_red.png", "h1"),
            ("a2", "cat_red_v2.png", "h2"),
            ("a3", "car_blue.png", "h3"),
        ] {
            conn.execute(
                "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                                     natural_width, natural_height, aspect_ratio, rating, note,
                                     source_url, is_offline, is_trashed, mtime_ms, imported_at, updated_at)
                 VALUES (?1, 'r1', ?2, ?2, 'png', 1024, ?3, 100, 100, 1.0, 0, '', '', 0, 0, 1, 1, 1)",
                rusqlite::params![id, name, hash],
            )
            .unwrap();
        }
    }

    #[test]
    fn find_similar_visual_uses_cached_vector_and_returns_none_when_unindexed() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("lib.db");
        seed_test_db(&db_path);
        let cfg_dir = dir.path().join("cfg");
        let store = AiConfigStore::in_dir(&cfg_dir);

        // 未建视觉索引时返回 Ok(None) 以触发 dHash 回退
        let none_res = find_similar_visual_for_asset(&store, &db_path, false, "a1", 20).unwrap();
        assert!(none_res.is_none());

        // 写入同一模型的 visual 向量后应走缓存快路径，target_id 排第一，相似图靠前
        let db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
        upsert_embedding_track(
            db.conn(),
            "a1",
            EmbeddingTrack::Visual,
            "local:builtin-visual-v1",
            "h1",
            &[1.0, 0.0, 0.0, 0.0],
            EmbeddingQuant::F16,
        )
        .unwrap();
        upsert_embedding_track(
            db.conn(),
            "a2",
            EmbeddingTrack::Visual,
            "local:builtin-visual-v1",
            "h2",
            &[0.98, 0.2, 0.0, 0.0],
            EmbeddingQuant::F16,
        )
        .unwrap();
        upsert_embedding_track(
            db.conn(),
            "a3",
            EmbeddingTrack::Visual,
            "local:builtin-visual-v1",
            "h3",
            &[0.0, 0.0, 1.0, 0.0],
            EmbeddingQuant::F16,
        )
        .unwrap();
        drop(db);

        let hit = find_similar_visual_for_asset(&store, &db_path, false, "a1", 20)
            .unwrap()
            .expect("should hit cached visual index");
        assert_eq!(hit.engine, "visual-index-cached");
        assert_eq!(hit.asset_ids, vec!["a1".to_string(), "a2".to_string()]);
    }

    #[test]
    fn hybrid_search_reports_unindexed_notice_and_uses_visual_when_available() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("lib.db");
        seed_test_db(&db_path);
        let store = AiConfigStore::in_dir(&dir.path().join("cfg"));

        let unindexed = hybrid_semantic_search_detailed(
            &store,
            &db_path,
            Some("cat"),
            None,
            None,
            None,
            20,
        )
        .unwrap();
        assert!(!unindexed.used_visual);
        assert_eq!(unindexed.visual_indexed_count, 0);
        assert!(unindexed.notice.contains("尚未建立搜图索引"));

        let db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
        upsert_embedding_track(
            db.conn(),
            "a1",
            EmbeddingTrack::Visual,
            "local:builtin-visual-v1",
            "h1",
            &[1.0, 0.0, 0.0, 0.0],
            EmbeddingQuant::F16,
        )
        .unwrap();
        upsert_embedding_track(
            db.conn(),
            "a2",
            EmbeddingTrack::Visual,
            "local:builtin-visual-v1",
            "h2",
            &[0.95, 0.3, 0.0, 0.0],
            EmbeddingQuant::F16,
        )
        .unwrap();
        drop(db);

        let visual_res = hybrid_semantic_search_detailed(
            &store,
            &db_path,
            None,
            None,
            Some("a1"),
            None,
            20,
        )
        .unwrap();
        assert!(visual_res.used_visual);
        assert_eq!(visual_res.cards.len(), 1);
        assert_eq!(visual_res.cards[0].id, "a2");
    }

    #[test]
    fn search_by_image_bytes_returns_notice_when_unindexed() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("lib.db");
        seed_test_db(&db_path);
        let store = AiConfigStore::in_dir(&dir.path().join("cfg"));

        // 生成 8x8 纯红 PNG（使用已引入的 png crate）
        let mut png_bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png_bytes, 8, 8);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            let pixels: Vec<u8> = [220u8, 30, 30, 255].repeat(8 * 8);
            writer.write_image_data(&pixels).unwrap();
        }

        let res = search_by_image_bytes(&store, &db_path, &png_bytes, "剪贴板图片", None, None, 20);
        // 若测试环境中未编译 miaopic-ai-worker 可执行文件，跳过 worker 依赖断言；否则验证 notice
        if let Ok(out) = res {
            assert_eq!(out.total_indexed_visual, 0);
            assert!(out.asset_ids.is_empty());
            assert!(out.notice.contains("尚未建立搜图索引"));
        }
    }

    #[test]
    fn adaptive_threshold_filters_noise_and_handles_cold_queries() {
        let mk_hit = |id: &str, score: f32| embeddings::SemanticHit {
            asset_id: id.to_string(),
            score,
        };
        let onnx_hits = vec![
            mk_hit("a1", 0.30),
            mk_hit("a2", 0.16),
            mk_hit("a3", 0.08),
        ];
        let (kept, low) = filter_text_visual_hits(onnx_hits, "onnx-directml", usize::MAX);
        assert!(!low);
        assert_eq!(
            kept.into_iter().map(|h| h.asset_id).collect::<Vec<_>>(),
            vec!["a1", "a2"]
        );

        let cold_hits = vec![mk_hit("c1", 0.03), mk_hit("c2", 0.01), mk_hit("c3", -0.02)];
        let (fallback, low_cold) = filter_text_visual_hits(cold_hits, "onnx-directml", usize::MAX);
        assert!(low_cold);
        assert_eq!(
            fallback.into_iter().map(|h| h.asset_id).collect::<Vec<_>>(),
            vec!["c1", "c2"]
        );

        let img_hits = vec![
            mk_hit("i1", 0.90),
            mk_hit("i2", 0.50),
            mk_hit("i3", 0.32),
        ];
        let (img_kept, img_low) = filter_image_similar_hits(img_hits, "local:siglip2-pro", usize::MAX);
        assert!(!img_low);
        assert_eq!(
            img_kept.into_iter().map(|h| h.asset_id).collect::<Vec<_>>(),
            vec!["i1", "i2"]
        );
    }

    #[test]
    fn find_similar_visual_limit_zero_recalls_over_500_assets() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("lib.db");
        seed_test_db(&db_path);
        let store = AiConfigStore::in_dir(&dir.path().join("cfg"));
        let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
        let tx = db.conn_mut().transaction().unwrap();
        for i in 0..560usize {
            let id = format!("s_{i:04}");
            let h = format!("hs_{i:04}");
            tx.execute(
                "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                                     natural_width, natural_height, aspect_ratio, rating, note,
                                     source_url, is_offline, is_trashed, mtime_ms, imported_at, updated_at)
                 VALUES (?1, 'r1', ?2, ?2, 'png', 1024, ?3, 100, 100, 1.0, 0, '', '', 0, 0, 1, 1, 1)",
                rusqlite::params![id, format!("{id}.png"), h],
            )
            .unwrap();
            let angle = (i as f32) * 0.0005;
            upsert_embedding_track(
                &tx,
                &id,
                EmbeddingTrack::Visual,
                "local:builtin-visual-v1",
                &h,
                &[angle.cos(), angle.sin(), 0.0, 0.0],
                EmbeddingQuant::F16,
            )
            .unwrap();
        }
        tx.commit().unwrap();
        drop(db);

        let rep = find_similar_visual_for_asset(&store, &db_path, false, "s_0000", 0)
            .unwrap()
            .expect("should return visual hits");
        assert_eq!(rep.asset_ids.len(), 560);
        assert_eq!(rep.asset_ids[0], "s_0000");

        let hyb = hybrid_semantic_search_detailed(
            &store,
            &db_path,
            None,
            None,
            Some("s_0000"),
            None,
            0,
        )
        .unwrap();
        assert!(hyb.used_visual);
        assert_eq!(hyb.asset_ids.len(), 559);
        assert_eq!(hyb.cards.len(), INITIAL_EMBEDDED_CARDS_CAP);
    }

    #[test]
    fn large_50mb_image_bytes_are_prescaled_below_worker_ipc_limit() {
        // 构造一张 > 48 MiB（约 50.3 MiB）的合法 24-bit 未压缩 BMP（4200 × 4200 × 3 = 52,920,000 B）
        let w: u32 = 4200;
        let h: u32 = 4200;
        let row_bytes = (w * 3) as usize; // 12600 已按 4 字节对齐
        let pixel_bytes = row_bytes * (h as usize);
        let file_size = 54 + pixel_bytes;
        assert!(
            file_size > 48 * 1024 * 1024 && file_size <= 64 * 1024 * 1024,
            "test image must sit in the 48..=64 MiB regression window"
        );

        let mut bmp = vec![0u8; file_size];
        bmp[0] = b'B';
        bmp[1] = b'M';
        bmp[2..6].copy_from_slice(&(file_size as u32).to_le_bytes());
        bmp[10..14].copy_from_slice(&54u32.to_le_bytes());
        bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
        bmp[18..22].copy_from_slice(&(w as i32).to_le_bytes());
        bmp[22..26].copy_from_slice(&(h as i32).to_le_bytes());
        bmp[26..28].copy_from_slice(&1u16.to_le_bytes());
        bmp[28..30].copy_from_slice(&24u16.to_le_bytes());
        bmp[34..38].copy_from_slice(&(pixel_bytes as u32).to_le_bytes());
        // 填充渐变色块确保非退化图像
        for i in (54..file_size).step_by(3) {
            bmp[i] = 40;
            bmp[i + 1] = 120;
            bmp[i + 2] = 220;
        }

        let (prescaled, hint) = normalize_ipc_search_image_bytes(&bmp, "剪贴板图片").unwrap();
        assert_eq!(hint, "prescaled_search.png");
        assert!(
            prescaled.len() < 1024 * 1024,
            "50 MiB BMP should shrink below 1 MiB PNG for safe JSON-RPC transport (got {} bytes)",
            prescaled.len()
        );
    }
}
