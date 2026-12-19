//! M2 业务逻辑实现：内置 AI 对话侧边栏、VLM 批量视觉整理、语义索引构建与自然语言转 Omni-Bar。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use serde_json::{json, Value};

use miaopic_ai::{
    build_semantic_index_batch, resolve_slot, run_chat_turn, run_nl_search, run_vision_batch,
    AiConfigStore, VisionBatchMode,
};
use miaopic_core::db::{ai_chat, embeddings, pool};

use crate::ai_mcp_ops::{current_ui_context, emit_qt_event, make_confirm_hook};
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};

static ACTIVE_AI_CANCEL: LazyLock<Mutex<Option<Arc<AtomicBool>>>> =
    LazyLock::new(|| Mutex::new(None));

pub(crate) fn begin_bg_task_cancel() -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    let mut guard = ACTIVE_AI_CANCEL.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(prev) = guard.as_ref() {
        prev.store(true, Ordering::SeqCst);
    }
    *guard = Some(Arc::clone(&flag));
    flag
}

pub fn cancel_bg_task() -> bool {
    let guard = ACTIVE_AI_CANCEL.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(flag) = guard.as_ref() {
        flag.store(true, Ordering::SeqCst);
        true
    } else {
        false
    }
}

pub fn chat_list_sessions_sync(db_path: &Path) -> MiaoFfiResult {
    match pool::with_ro(db_path, |db| ai_chat::list_sessions(db.conn(), 50)) {
        Ok(sessions) => ok_json(&json!({ "sessions": sessions })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn chat_create_session_sync(db_path: &Path, title: &str) -> MiaoFfiResult {
    match pool::with_rw(db_path, |db| ai_chat::create_session(db.conn(), title)) {
        Ok(session) => ok_json(&json!({ "session": session })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn chat_delete_session_sync(db_path: &Path, session_id: &str) -> MiaoFfiResult {
    match pool::with_rw(db_path, |db| ai_chat::delete_session(db.conn(), session_id)) {
        Ok(()) => ok_json(&json!({ "ok": true })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn chat_list_messages_sync(db_path: &Path, session_id: &str) -> MiaoFfiResult {
    match pool::with_ro(db_path, |db| ai_chat::list_messages(db.conn(), session_id, 200)) {
        Ok(messages) => ok_json(&json!({ "messages": messages })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn chat_send_sync(
    config_dir: &Path,
    db_path: &Path,
    read_only: bool,
    session_id: &str,
    user_text: &str,
    attach_images: bool,
) -> MiaoFfiResult {
    let store = AiConfigStore::in_dir(config_dir);
    let ui_ctx = current_ui_context();
    let confirm_hook = Some(make_confirm_hook("sidebar"));

    let res = run_chat_turn(
        &store,
        db_path,
        read_only,
        session_id,
        user_text,
        attach_images,
        &ui_ctx,
        confirm_hook,
        |status| {
            emit_qt_event("ai.chat_status", &json!({ "status": status }));
        },
        |notice| {
            emit_qt_event(
                "mcp.library_mutated",
                &serde_json::to_value(notice).unwrap_or_else(|_| json!({})),
            );
        },
    );

    match res {
        Ok(turn) => ok_json(&serde_json::to_value(turn).unwrap_or_else(|_| json!({}))),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn vision_batch_sync(
    config_dir: &Path,
    db_path: &Path,
    read_only: bool,
    mode_str: &str,
    asset_ids_json: &str,
) -> MiaoFfiResult {
    let mode = match VisionBatchMode::parse(mode_str) {
        Ok(m) => m,
        Err(e) => return MiaoFfiResult::from_core_error(&e),
    };
    let asset_ids: Vec<String> = match serde_json::from_str(asset_ids_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("assetIds JSON 无效: {e}"));
        }
    };
    let store = AiConfigStore::in_dir(config_dir);
    let cancel = begin_bg_task_cancel();
    let label = match mode {
        VisionBatchMode::TagOcr => "VLM 打标与 OCR",
        VisionBatchMode::PinAnnotations => "AI 空间图钉批注",
        VisionBatchMode::ReversePrompt => "AI 反推提示词",
    };

    let res = run_vision_batch(&store, db_path, read_only, &asset_ids, mode, cancel, |done, total, item| {
        emit_qt_event(
            "ai.task_progress",
            &json!({ "label": label, "done": done, "total": total, "item": item }),
        );
    });

    match res {
        Ok(report) => {
            if report.processed > 0 {
                emit_qt_event(
                    "mcp.library_mutated",
                    &json!({
                        "batchId": report.batch_ids.last().cloned().unwrap_or_default(),
                        "scopes": ["assets", "tags", "annotations"],
                        "assetIds": asset_ids,
                    }),
                );
            }
            ok_json(&serde_json::to_value(report).unwrap_or_else(|_| json!({})))
        }
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn build_semantic_index_sync(
    config_dir: &Path,
    db_path: &Path,
    read_only: bool,
    asset_ids_json: Option<&str>,
) -> MiaoFfiResult {
    let target_ids: Option<Vec<String>> = match asset_ids_json {
        Some(raw) if !raw.trim().is_empty() && raw.trim() != "[]" => {
            serde_json::from_str(raw).ok()
        }
        _ => None,
    };
    let store = AiConfigStore::in_dir(config_dir);
    let cancel = begin_bg_task_cancel();

    match build_semantic_index_batch(
        &store,
        db_path,
        read_only,
        target_ids.as_deref(),
        cancel,
        |done, total, item| {
            emit_qt_event(
                "ai.task_progress",
                &json!({ "label": "构建语义向量索引", "done": done, "total": total, "item": item }),
            );
        },
    ) {
        Ok(report) => ok_json(&serde_json::to_value(report).unwrap_or_else(|_| json!({}))),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn semantic_stats_sync(config_dir: &Path, db_path: &Path) -> MiaoFfiResult {
    let store = AiConfigStore::in_dir(config_dir);
    let preferred_mk = resolve_slot(&store, "embedding")
        .ok()
        .map(|(p, _, m, _)| format!("{}:{}", p.id, m));
    match pool::with_ro(db_path, |db| {
        embeddings::embedding_stats(db.conn(), preferred_mk.as_deref())
    }) {
        Ok(st) => ok_json(&serde_json::to_value(st).unwrap_or_else(|_| json!({}))),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn nl_search_sync(
    config_dir: &Path,
    db_path: &Path,
    natural_query: &str,
    folder_id: Option<&str>,
    limit: usize,
) -> MiaoFfiResult {
    let store = AiConfigStore::in_dir(config_dir);
    match run_nl_search(&store, db_path, natural_query, folder_id, limit) {
        Ok(res) => ok_json(&serde_json::to_value(res).unwrap_or_else(|_| json!({}))),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

fn ok_json(v: &Value) -> MiaoFfiResult {
    match serde_json::to_string(v) {
        Ok(s) => MiaoFfiResult::ok_json(s),
        Err(e) => MiaoFfiResult::err(MiaoFfiErrorCode::Unknown, format!("JSON 序列化失败: {e}")),
    }
}
