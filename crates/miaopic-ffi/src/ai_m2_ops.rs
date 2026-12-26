//! M2 业务逻辑实现：内置 AI 对话侧边栏、VLM 批量视觉整理、语义索引构建与自然语言转 Omni-Bar。

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use serde_json::json;

use miaopic_ai::{
    build_semantic_index_batch, resolve_slot, run_chat_turn_cancellable, run_nl_search,
    run_vision_batch, AiConfigStore, VisionBatchMode,
};
use miaopic_core::db::{ai_chat, embeddings, pool};

use crate::ai_mcp_ops::{current_ui_context, emit_qt_event, make_confirm_hook};
use crate::clipboard_import::{effective_read_only, guard_writable_for};
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::json_ok as ok_json;

static NEXT_AI_CANCEL_ID: AtomicU64 = AtomicU64::new(1);
static ACTIVE_AI_CANCELS: LazyLock<Mutex<HashMap<u64, Arc<AtomicBool>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// RAII 后台 AI 任务取消令牌守卫：每个并发 AI 任务独立注册，互不静默覆盖；
/// 退出作用域时自动注销防泄漏，调用 `cancel_bg_task()` 或引擎关闭时统一取消所有在途任务。
pub(crate) struct AiCancelGuard {
    id: u64,
    flag: Arc<AtomicBool>,
}

impl AiCancelGuard {
    pub(crate) fn token(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.flag)
    }
}

impl Drop for AiCancelGuard {
    fn drop(&mut self) {
        ACTIVE_AI_CANCELS
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.id);
    }
}

pub(crate) fn begin_bg_task_cancel() -> AiCancelGuard {
    let id = NEXT_AI_CANCEL_ID.fetch_add(1, Ordering::Relaxed);
    let flag = Arc::new(AtomicBool::new(false));
    ACTIVE_AI_CANCELS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(id, Arc::clone(&flag));
    AiCancelGuard { id, flag }
}

pub fn cancel_bg_task() -> bool {
    let guard = ACTIVE_AI_CANCELS.lock().unwrap_or_else(|p| p.into_inner());
    if guard.is_empty() {
        return false;
    }
    for flag in guard.values() {
        flag.store(true, Ordering::SeqCst);
    }
    true
}

pub fn chat_list_sessions_sync(db_path: &Path) -> MiaoFfiResult {
    match pool::with_ro(db_path, |db| ai_chat::list_sessions(db.conn(), 50)) {
        Ok(sessions) => ok_json(&json!({ "sessions": sessions })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn chat_create_session_sync(db_path: &Path, title: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable_for(db_path) {
        return ro;
    }
    match pool::with_rw(db_path, |db| ai_chat::create_session(db.conn(), title)) {
        Ok(session) => ok_json(&json!({ "session": session })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn chat_delete_session_sync(db_path: &Path, session_id: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable_for(db_path) {
        return ro;
    }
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
    let read_only = effective_read_only(db_path, read_only);
    let store = AiConfigStore::in_dir(config_dir);
    let ui_ctx = current_ui_context();
    let confirm_hook = Some(make_confirm_hook("sidebar"));
    let cancel_guard = begin_bg_task_cancel();

    let res = run_chat_turn_cancellable(
        &store,
        db_path,
        read_only,
        session_id,
        user_text,
        attach_images,
        &ui_ctx,
        confirm_hook,
        Some(cancel_guard.token()),
        |status| {
            emit_qt_event("ai.chat_status", &json!({ "status": status }));
        },
        |notice| {
            emit_qt_event("mcp.library_mutated", notice);
        },
    );

    match res {
        Ok(turn) => ok_json(&turn),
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
    let cancel_guard = begin_bg_task_cancel();
    let cancel = cancel_guard.token();
    let label = match mode {
        VisionBatchMode::TagOcr => "VLM 打标与 OCR",
        VisionBatchMode::PinAnnotations => "AI 空间图钉批注",
        VisionBatchMode::ReversePrompt => "AI 反推提示词",
    };

    let read_only = effective_read_only(db_path, read_only);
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
            ok_json(&report)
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
        Ok(report) => ok_json(&report),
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
        Ok(st) => ok_json(&st),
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
        Ok(res) => ok_json(&res),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_keyed_ai_cancel_registry_isolates_concurrent_tasks_and_cancels_all() {
        let g1 = begin_bg_task_cancel();
        let g2 = begin_bg_task_cancel();
        let t1 = g1.token();
        let t2 = g2.token();

        // 启动第二个任务不得静默取消第一个正在执行的任务
        assert!(!t1.load(Ordering::SeqCst));
        assert!(!t2.load(Ordering::SeqCst));

        assert!(cancel_bg_task());
        assert!(t1.load(Ordering::SeqCst));
        assert!(t2.load(Ordering::SeqCst));

        drop(g1);
        drop(g2);
        // 所有守卫析构后注销干净
        assert!(!cancel_bg_task());
    }

    #[test]
    fn build_semantic_index_rejects_malformed_asset_ids_json() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("lib.db");
        for bad in ["[123]", "{\"ids\":[\"a1\"]}", "[\"unterminated"] {
            let res = build_semantic_index_sync(tmp.path(), &db, false, Some(bad));
            assert_eq!(res.code, MiaoFfiErrorCode::InvalidArgs);
            unsafe { crate::miaopic_ffi_result_free(res) };
        }
    }
}
