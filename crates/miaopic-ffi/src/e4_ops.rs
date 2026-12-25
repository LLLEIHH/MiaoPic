//! E4 FFI 业务实现：ReferencePack 多模态参考包、Watch Inbox 外部目录监听与浏览器采集令牌。

use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

use miaopic_ai::{run_reference_pack_comfyui, AiConfigStore};
use miaopic_core::db::pool;
use miaopic_core::db::reference_packs::{
    self, ReferencePackExportRequest, ReferencePackUpsert,
};
use miaopic_core::db::watch_inboxes::{self, WatchInboxUpsert};
use miaopic_core::watcher::inbox::{
    scan_rule_now, InboxIngestReport, WatchInboxManager, DEFAULT_STABILITY_DELAY,
};

use crate::ai_mcp_ops::emit_qt_event;
use crate::clipboard_import::effective_read_only;
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::json_ok as ok_json;

static WATCH_INBOX_MANAGER: LazyLock<WatchInboxManager> = LazyLock::new(WatchInboxManager::new);

pub fn shutdown_watch_inboxes() {
    WATCH_INBOX_MANAGER.stop_all();
}

fn make_inbox_callback() -> Arc<dyn Fn(&InboxIngestReport) + Send + Sync> {
    Arc::new(|rep: &InboxIngestReport| {
        if !rep.imported_asset_ids.is_empty() {
            emit_qt_event(
                "mcp.library_mutated",
                &json!({
                    "batchId": "",
                    "scopes": ["assets", "tags", "stacks", "watch_inbox"],
                    "boardId": null,
                    "assetIds": rep.imported_asset_ids,
                    "ruleName": rep.rule_name,
                    "aiParsedCount": rep.ai_parsed_count,
                }),
            );
        }
    })
}

pub fn e4_list_reference_packs_sync(db_path: &Path, limit: usize) -> MiaoFfiResult {
    match pool::with_ro(db_path, |db| reference_packs::list_packs(db.conn(), limit)) {
        Ok(packs) => ok_json(&json!({ "packs": packs, "count": packs.len() })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn e4_get_reference_pack_sync(db_path: &Path, pack_id: &str) -> MiaoFfiResult {
    match pool::with_ro(db_path, |db| reference_packs::get_pack_detail(db.conn(), pack_id)) {
        Ok(Some(detail)) => ok_json(&serde_json::to_value(detail).unwrap_or_else(|_| json!({}))),
        Ok(None) => MiaoFfiResult::err(MiaoFfiErrorCode::AssetNotFound, format!("参考包 {pack_id} 不存在")),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveRefPackPayload {
    #[serde(default)]
    pack_id: Option<String>,
    #[serde(flatten)]
    upsert: ReferencePackUpsert,
}

pub fn e4_save_reference_pack_sync(
    db_path: &Path,
    read_only: bool,
    payload_json: &str,
) -> MiaoFfiResult {
    if effective_read_only(db_path, read_only) {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "只读素材库禁止编辑参考包");
    }
    let p: SaveRefPackPayload = match serde_json::from_str(payload_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("参考包参数无效: {e}"));
        }
    };
    let res = pool::with_rw(db_path, |db| {
        if let Some(pid) = p.pack_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            reference_packs::update_pack(db.conn(), pid, &p.upsert)
        } else {
            reference_packs::create_pack(db.conn(), &p.upsert)
        }
    });
    match res {
        Ok(detail) => ok_json(&detail),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn e4_delete_reference_pack_sync(
    db_path: &Path,
    read_only: bool,
    pack_id: &str,
) -> MiaoFfiResult {
    if effective_read_only(db_path, read_only) {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "只读素材库禁止删除参考包");
    }
    match pool::with_rw(db_path, |db| reference_packs::delete_pack(db.conn(), pack_id)) {
        Ok(deleted) => ok_json(&json!({ "ok": true, "deleted": deleted, "packId": pack_id })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyncFromBoardPayload {
    board_id: String,
    #[serde(default)]
    frame_node_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

pub fn e4_sync_pack_from_board_sync(
    db_path: &Path,
    read_only: bool,
    payload_json: &str,
) -> MiaoFfiResult {
    if effective_read_only(db_path, read_only) {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "只读素材库禁止创建参考包");
    }
    let p: SyncFromBoardPayload = match serde_json::from_str(payload_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("白板同步参数无效: {e}"));
        }
    };
    let res = pool::with_rw(db_path, |db| {
        reference_packs::create_or_sync_from_board_frame(
            db.conn(),
            &p.board_id,
            p.frame_node_id.as_deref(),
            p.name.as_deref(),
        )
    });
    match res {
        Ok(detail) => ok_json(&detail),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportPackPayload {
    pack_id: String,
    #[serde(flatten)]
    req: ReferencePackExportRequest,
}

pub fn e4_export_reference_pack_sync(db_path: &Path, payload_json: &str) -> MiaoFfiResult {
    let p: ExportPackPayload = match serde_json::from_str(payload_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("导出参数无效: {e}"));
        }
    };
    match pool::with_ro(db_path, |db| {
        reference_packs::export_reference_pack(db.conn(), &p.pack_id, &p.req)
    }) {
        Ok(out) => ok_json(&out),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FeedComfyPayload {
    pack_id: String,
    #[serde(default)]
    workflow_id: Option<String>,
    #[serde(default)]
    prompt_override: Option<String>,
    #[serde(default)]
    folder_id: Option<String>,
}

pub fn e4_feed_pack_to_comfyui_sync(
    config_dir: &Path,
    db_path: &Path,
    read_only: bool,
    payload_json: &str,
) -> MiaoFfiResult {
    let read_only = effective_read_only(db_path, read_only);
    if read_only {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "只读素材库禁止写入 ComfyUI 生图产物");
    }
    let p: FeedComfyPayload = match serde_json::from_str(payload_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("投喂参数无效: {e}"));
        }
    };
    let store = AiConfigStore::in_dir(config_dir);
    let cancel_guard = crate::ai_m2_ops::begin_bg_task_cancel();
    let cancel = cancel_guard.token();
    let res = run_reference_pack_comfyui(
        &store,
        db_path,
        read_only,
        &p.pack_id,
        p.workflow_id.as_deref(),
        p.prompt_override.as_deref(),
        p.folder_id.as_deref(),
        cancel,
        |msg| {
            emit_qt_event(
                "ai.task_progress",
                &json!({ "label": "参考包投喂 ComfyUI", "done": 0, "total": 1, "item": msg }),
            );
        },
    );
    match res {
        Ok(out) => {
            emit_qt_event(
                "mcp.library_mutated",
                &json!({
                    "batchId": out.batch_id,
                    "scopes": ["assets", "board"],
                    "boardId": out.board_id,
                    "assetIds": out.generated_asset_ids,
                }),
            );
            ok_json(&out)
        }
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn e4_list_watch_inboxes_sync(db_path: &Path) -> MiaoFfiResult {
    match pool::with_ro(db_path, |db| watch_inboxes::list_rules(db.conn())) {
        Ok(rules) => {
            let statuses = WATCH_INBOX_MANAGER.active_statuses();
            ok_json(&json!({
                "rules": rules,
                "statuses": statuses,
            }))
        }
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveWatchInboxPayload {
    #[serde(default)]
    rule_id: Option<String>,
    #[serde(flatten)]
    upsert: WatchInboxUpsert,
}

pub fn e4_save_watch_inbox_sync(
    db_path: &Path,
    read_only: bool,
    payload_json: &str,
) -> MiaoFfiResult {
    let read_only = effective_read_only(db_path, read_only);
    if read_only {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "只读素材库禁止配置 Watch Inbox");
    }
    let p: SaveWatchInboxPayload = match serde_json::from_str(payload_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("监听规则参数无效: {e}"));
        }
    };
    let rule = match pool::with_rw(db_path, |db| {
        if let Some(rid) = p.rule_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            watch_inboxes::update_rule(db.conn(), rid, &p.upsert)
        } else {
            watch_inboxes::create_rule(db.conn(), &p.upsert)
        }
    }) {
        Ok(r) => r,
        Err(e) => return MiaoFfiResult::from_core_error(&e),
    };

    let statuses = WATCH_INBOX_MANAGER
        .reload(Some(db_path), read_only, Some(make_inbox_callback()))
        .unwrap_or_default();
    ok_json(&json!({ "rule": rule, "statuses": statuses }))
}

pub fn e4_delete_watch_inbox_sync(
    db_path: &Path,
    read_only: bool,
    rule_id: &str,
) -> MiaoFfiResult {
    let read_only = effective_read_only(db_path, read_only);
    if read_only {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "只读素材库禁止删除监听规则");
    }
    let deleted = match pool::with_rw(db_path, |db| watch_inboxes::delete_rule(db.conn(), rule_id)) {
        Ok(d) => d,
        Err(e) => return MiaoFfiResult::from_core_error(&e),
    };
    let statuses = WATCH_INBOX_MANAGER
        .reload(Some(db_path), read_only, Some(make_inbox_callback()))
        .unwrap_or_default();
    ok_json(&json!({ "ok": true, "deleted": deleted, "statuses": statuses }))
}

pub fn e4_reload_watch_inboxes_sync(db_path: Option<&Path>, read_only: bool) -> MiaoFfiResult {
    let read_only = db_path.map_or(read_only, |p| effective_read_only(p, read_only));
    match WATCH_INBOX_MANAGER.reload(db_path, read_only, Some(make_inbox_callback())) {
        Ok(statuses) => ok_json(&json!({ "statuses": statuses })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn e4_scan_watch_inbox_sync(
    db_path: &Path,
    read_only: bool,
    rule_id: &str,
) -> MiaoFfiResult {
    let read_only = effective_read_only(db_path, read_only);
    match scan_rule_now(db_path, read_only, rule_id, DEFAULT_STABILITY_DELAY.min(Duration::from_millis(300))) {
        Ok(rep) => {
            if !rep.imported_asset_ids.is_empty() {
                emit_qt_event(
                    "mcp.library_mutated",
                    &json!({
                        "batchId": "",
                        "scopes": ["assets", "tags", "stacks", "watch_inbox"],
                        "boardId": null,
                        "assetIds": rep.imported_asset_ids,
                        "ruleName": rep.rule_name,
                        "aiParsedCount": rep.ai_parsed_count,
                    }),
                );
            }
            ok_json(&rep)
        }
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}
