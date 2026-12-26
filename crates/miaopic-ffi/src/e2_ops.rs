//! E2 FFI 业务逻辑实现：硬件探测与档位推荐、显存礼仪配置、两档模型包管理、独立本地推理 Sidecar 管控、
//! 本地视觉向量构建、本地 OCR 批量提取与灯箱框选局部搜图。

use std::path::Path;

use serde::Deserialize;
use serde_json::json;

use miaopic_ai::{
    build_visual_index_batch, download_model_pack, evaluate_guard_policy, import_local_model_dir,
    list_model_packs, probe_hardware, resolve_slot, run_local_ocr_batch, search_by_crop,
    search_by_image_bytes, search_by_image_path, stop_local_worker_now, uninstall_model_pack,
    worker_status, AiConfigStore, LocalAiConfig,
};
use miaopic_core::db::{embeddings, pool};
use miaopic_core::media::NormalizedCropRect;

use crate::ai_m2_ops::begin_bg_task_cancel;
use crate::ai_mcp_ops::emit_qt_event;
use crate::clipboard_import::effective_read_only;
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::json_ok;

/// 一次拉取本地多模态推理完整状态：配置、硬件探测、显存礼仪决策、Worker 运行状态、两档模型包与双轨向量统计。
pub fn e2_status_sync(config_dir: &Path, db_path: Option<&Path>) -> MiaoFfiResult {
    let store = AiConfigStore::in_dir(config_dir);
    let global_cfg = match store.load() {
        Ok(c) => c,
        Err(e) => return MiaoFfiResult::from_core_error(&e),
    };
    let local_cfg = &global_cfg.local_ai;
    let hw = probe_hardware(local_cfg);
    let guard = evaluate_guard_policy(local_cfg, &hw, false);
    let worker = worker_status(local_cfg);
    let packs = list_model_packs(local_cfg, &hw);

    let vector_stats = if let Some(dbp) = db_path {
        let preferred_visual = miaopic_ai::resolve_active_visual_model_key(local_cfg, &hw);
        let preferred_text = resolve_slot(&store, "embedding")
            .ok()
            .map(|(p, _, m, _)| format!("{}:{}", p.id, m));
        pool::with_ro(dbp, |db| {
            embeddings::multi_track_stats(
                db.conn(),
                Some(preferred_visual.as_str()),
                preferred_text.as_deref(),
            )
        })
        .ok()
    } else {
        None
    };

    json_ok(&json!({
        "localAi": local_cfg,
        "hardware": hw,
        "guardDecision": guard,
        "worker": worker,
        "modelPacks": packs,
        "vectorStats": vector_stats,
    }))
}

/// 保存本地推理与显存礼仪配置（支持局部覆盖更新或完整对象保存）。
pub fn e2_save_local_config_sync(config_dir: &Path, local_ai_json: &str) -> MiaoFfiResult {
    let store = AiConfigStore::in_dir(config_dir);
    let mut global_cfg = match store.load() {
        Ok(c) => c,
        Err(e) => return MiaoFfiResult::from_core_error(&e),
    };
    let updated: LocalAiConfig = match serde_json::from_str(local_ai_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("localAi 配置 JSON 无效: {e}"),
            );
        }
    };
    global_cfg.local_ai = updated;
    if let Err(e) = store.save(&global_cfg) {
        return MiaoFfiResult::from_core_error(&e);
    }
    e2_status_sync(config_dir, None)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelPackActionPayload {
    action: String,
    #[serde(default)]
    tier: String,
    #[serde(default)]
    src_dir: String,
}

/// 管理两档本地模型包：`download` / `uninstall` / `import_dir` / `set_tier`。
pub fn e2_manage_model_pack_sync(config_dir: &Path, payload_json: &str) -> MiaoFfiResult {
    let p: ModelPackActionPayload = match serde_json::from_str(payload_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("模型包操作 JSON 无效: {e}"),
            );
        }
    };
    let store = AiConfigStore::in_dir(config_dir);
    let mut global_cfg = match store.load() {
        Ok(c) => c,
        Err(e) => return MiaoFfiResult::from_core_error(&e),
    };

    match p.action.trim().to_ascii_lowercase().as_str() {
        "set_tier" | "settier" => {
            let t = p.tier.trim().to_ascii_lowercase();
            if !matches!(t.as_str(), "auto" | "lite" | "pro" | "custom") {
                return MiaoFfiResult::err(
                    MiaoFfiErrorCode::InvalidArgs,
                    "档位必须为 auto / lite / pro / custom",
                );
            }
            global_cfg.local_ai.active_tier = t;
            if let Err(e) = store.save(&global_cfg) {
                return MiaoFfiResult::from_core_error(&e);
            }
            // 切换档位后主动退出旧 worker，下次按新档位拉起
            let _ = stop_local_worker_now();
            e2_status_sync(config_dir, None)
        }
        "download" => {
            let tier = miaopic_ai::local_models::normalize_tier(&p.tier);
            let cancel_guard = begin_bg_task_cancel();
            let cancel = cancel_guard.token();
            let label = match tier {
                "pro" => "正在下载高精度版模型",
                "custom" => "正在准备自定义模型",
                _ => "正在下载轻量版模型",
            };
            match download_model_pack(&global_cfg.local_ai, tier, &cancel, |done, total, file| {
                emit_qt_event(
                    "ai.task_progress",
                    &json!({ "label": label, "done": done, "total": total, "item": file }),
                );
            }) {
                Ok(dir) => {
                    let _ = stop_local_worker_now();
                    json_ok(&json!({ "ok": true, "tier": tier, "installDir": dir.to_string_lossy() }))
                }
                Err(e) => MiaoFfiResult::from_core_error(&e),
            }
        }
        "import_dir" | "importdir" => {
            let tier = miaopic_ai::local_models::normalize_tier(&p.tier);
            match import_local_model_dir(&global_cfg.local_ai, tier, Path::new(p.src_dir.trim())) {
                Ok(copied) => {
                    let _ = stop_local_worker_now();
                    json_ok(&json!({ "ok": true, "tier": tier, "copiedFiles": copied }))
                }
                Err(e) => MiaoFfiResult::from_core_error(&e),
            }
        }
        "uninstall" => {
            let tier = miaopic_ai::local_models::normalize_tier(&p.tier);
            let _ = stop_local_worker_now();
            match uninstall_model_pack(&global_cfg.local_ai, tier) {
                Ok(()) => e2_status_sync(config_dir, None),
                Err(e) => MiaoFfiResult::from_core_error(&e),
            }
        }
        other => MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("未知模型包操作: {other}")),
    }
}

/// 立即手动停止本地推理 Sidecar（100% 释放显存）。
pub fn e2_stop_worker_sync() -> MiaoFfiResult {
    let stopped = stop_local_worker_now();
    json_ok(&json!({ "stopped": stopped }))
}

/// 增量构建本地视觉向量索引（`visual` 轨 `f16`）。
pub fn e2_build_visual_index_sync(
    config_dir: &Path,
    db_path: &Path,
    read_only: bool,
    asset_ids_json: Option<&str>,
) -> MiaoFfiResult {
    let target_ids: Option<Vec<String>> = match asset_ids_json {
        Some(raw) if !raw.trim().is_empty() && raw.trim() != "[]" => {
            match serde_json::from_str::<Vec<String>>(raw) {
                Ok(ids) if ids.is_empty() => None,
                Ok(ids) => Some(ids),
                Err(e) => {
                    return MiaoFfiResult::err(
                        MiaoFfiErrorCode::InvalidArgs,
                        format!("assetIds JSON 无效: {e}"),
                    );
                }
            }
        }
        _ => None,
    };
    let store = AiConfigStore::in_dir(config_dir);
    let cancel_guard = begin_bg_task_cancel();
    let cancel = cancel_guard.token();

    let read_only = effective_read_only(db_path, read_only);
    match build_visual_index_batch(
        &store,
        db_path,
        read_only,
        target_ids.as_deref(),
        cancel,
        |done, total, item| {
            emit_qt_event(
                "ai.task_progress",
                &json!({ "label": "构建本地视觉向量索引", "done": done, "total": total, "item": item }),
            );
        },
    ) {
        Ok(report) => json_ok(&report),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

/// 批量运行本地离线 OCR（写入 `asset_ai_metadata.ocr_text` 并同步 FTS5）。
pub fn e2_run_local_ocr_sync(
    config_dir: &Path,
    db_path: &Path,
    read_only: bool,
    asset_ids_json: Option<&str>,
) -> MiaoFfiResult {
    let target_ids: Vec<String> = match asset_ids_json {
        Some(raw) if !raw.trim().is_empty() && raw.trim() != "[]" => {
            match serde_json::from_str::<Vec<String>>(raw) {
                Ok(ids) => ids,
                Err(e) => {
                    return MiaoFfiResult::err(
                        MiaoFfiErrorCode::InvalidArgs,
                        format!("assetIds JSON 无效: {e}"),
                    );
                }
            }
        }
        _ => Vec::new(),
    };
    let store = AiConfigStore::in_dir(config_dir);
    let cancel_guard = begin_bg_task_cancel();
    let cancel = cancel_guard.token();

    let read_only = effective_read_only(db_path, read_only);
    match run_local_ocr_batch(
        &store,
        db_path,
        read_only,
        &target_ids,
        cancel,
        |done, total, item| {
            emit_qt_event(
                "ai.task_progress",
                &json!({ "label": "本地离线 OCR 识别", "done": done, "total": total, "item": item }),
            );
        },
    ) {
        Ok(report) => {
            if report.updated > 0 {
                emit_qt_event(
                    "mcp.library_mutated",
                    &json!({ "scopes": ["assets"], "reason": "local_ocr" }),
                );
            }
            json_ok(&report)
        }
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

/// 灯箱框选局部搜图：裁剪并计算局部视觉向量，毫秒级 KNN 返回最相似素材列表。
#[allow(clippy::too_many_arguments)]
pub fn e2_crop_visual_search_sync(
    config_dir: &Path,
    db_path: &Path,
    asset_id: &str,
    x_norm: f32,
    y_norm: f32,
    w_norm: f32,
    h_norm: f32,
    omni_query: Option<&str>,
    folder_id: Option<&str>,
    limit: usize,
) -> MiaoFfiResult {
    let store = AiConfigStore::in_dir(config_dir);
    let crop = NormalizedCropRect {
        x: x_norm,
        y: y_norm,
        w: w_norm,
        h: h_norm,
    };
    match search_by_crop(&store, db_path, asset_id, crop, omni_query, folder_id, limit) {
        Ok(res) => json_ok(&res),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

/// 外部图片路径整图视觉搜图（支持 PSD/RAW/HDR/WebP/PNG/JPG 等全部解码格式）。
pub fn e2_image_path_search_sync(
    config_dir: &Path,
    db_path: &Path,
    image_path: &Path,
    omni_query: Option<&str>,
    folder_id: Option<&str>,
    limit: usize,
) -> MiaoFfiResult {
    let store = AiConfigStore::in_dir(config_dir);
    match search_by_image_path(&store, db_path, image_path, omni_query, folder_id, limit) {
        Ok(res) => json_ok(&res),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

/// 图片字节流（剪贴板截图/粘贴位图）整图视觉搜图。
pub fn e2_image_bytes_search_sync(
    config_dir: &Path,
    db_path: &Path,
    image_bytes: &[u8],
    source_label: &str,
    omni_query: Option<&str>,
    folder_id: Option<&str>,
    limit: usize,
) -> MiaoFfiResult {
    let store = AiConfigStore::in_dir(config_dir);
    match search_by_image_bytes(
        &store,
        db_path,
        image_bytes,
        source_label,
        omni_query,
        folder_id,
        limit,
    ) {
        Ok(res) => json_ok(&res),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e2_batch_ops_reject_malformed_asset_ids_json() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("lib.db");
        for bad in ["[123]", "{\"ids\":[\"a1\"]}", "[bad"] {
            let r1 = e2_build_visual_index_sync(tmp.path(), &db, false, Some(bad));
            assert_eq!(r1.code, MiaoFfiErrorCode::InvalidArgs);
            unsafe { crate::miaopic_ffi_result_free(r1) };

            let r2 = e2_run_local_ocr_sync(tmp.path(), &db, false, Some(bad));
            assert_eq!(r2.code, MiaoFfiErrorCode::InvalidArgs);
            unsafe { crate::miaopic_ffi_result_free(r2) };
        }
    }
}
