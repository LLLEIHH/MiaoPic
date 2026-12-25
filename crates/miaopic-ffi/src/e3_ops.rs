//! E3 业务实现：Diff 审批提案（`ai_change_proposals`）、受控词表建议标签池（`ai_suggested_tags`）、
//! 单库受控词表策略与近似废片选优工作室（Near-Duplicate Culling）。

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{json, Value};

use miaopic_core::culling::{
    apply_cluster_stack_cover, apply_cluster_tag_cleanup, scan_near_duplicate_clusters,
    CullingScanOptions,
};
use miaopic_core::db::ai_audit::ActionSource;
use miaopic_core::db::{pool, proposals, taxonomy};
use miaopic_core::error::MiaoError;

use crate::ai_mcp_ops::emit_qt_event;
use crate::clipboard_import::{effective_read_only, guard_writable_for};
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::json_ok as ok_json;

pub fn e3_list_proposals_sync(db_path: &Path, status: Option<&str>, limit: usize) -> MiaoFfiResult {
    let res = pool::with_ro(db_path, |db| {
        let list = proposals::list_proposals(db.conn(), status, limit)?;
        let counts = proposals::pending_review_counts(db.conn())?;
        Ok((list, counts))
    });
    match res {
        Ok((list, counts)) => ok_json(&json!({
            "proposals": list,
            "pendingProposals": counts.get("pendingProposals").copied().unwrap_or(0),
            "pendingSuggestedTags": counts.get("pendingSuggestedTags").copied().unwrap_or(0),
        })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ApproveProposalPayload {
    proposal_id: String,
    selected_indices: Option<Vec<usize>>,
}

pub fn e3_approve_proposal_sync(
    db_path: &Path,
    read_only: bool,
    payload_json: &str,
) -> MiaoFfiResult {
    let p: ApproveProposalPayload = match serde_json::from_str(payload_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("审批提案参数错误: {e}"),
            );
        }
    };
    if p.proposal_id.trim().is_empty() {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "proposalId 不能为空");
    }

    let read_only = effective_read_only(db_path, read_only);
    let res = pool::with_rw(db_path, |db| {
        proposals::approve_proposal(
            db.conn_mut(),
            p.proposal_id.trim(),
            p.selected_indices.as_deref(),
            read_only,
        )
    });
    match res {
        Ok(out) => {
            if out.applied_ops > 0 {
                emit_qt_event(
                    "mcp.library_mutated",
                    &json!({
                        "batchId": out.batch_id.clone().unwrap_or_default(),
                        "scopes": out.scopes,
                        "boardId": Value::Null,
                        "assetIds": out.affected_asset_ids,
                    }),
                );
            }
            ok_json(&out)
        }
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn e3_reject_proposal_sync(db_path: &Path, proposal_id: &str) -> MiaoFfiResult {
    if let Some(ro_err) = guard_writable_for(db_path) {
        return ro_err;
    }
    let res = pool::with_rw(db_path, |db| proposals::reject_proposal(db.conn(), proposal_id));
    match res {
        Ok(prop) => ok_json(&json!({ "proposal": prop })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn e3_list_suggested_tags_sync(
    db_path: &Path,
    status: Option<&str>,
    limit: usize,
) -> MiaoFfiResult {
    let res = pool::with_ro(db_path, |db| {
        let items = proposals::list_suggested_tags(db.conn(), status, limit)?;
        let policy = taxonomy::get_taxonomy_policy(db.conn())?;
        Ok((items, policy))
    });
    match res {
        Ok((items, policy)) => ok_json(&json!({
            "suggestedTags": items,
            "policy": policy,
        })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolveSuggestedTagPayload {
    id: String,
    /// `"accept" | "map" | "ignore"`
    action: String,
    #[serde(default)]
    custom_name: Option<String>,
    #[serde(default)]
    group_name: Option<String>,
    #[serde(default)]
    target_tag_id: Option<String>,
}

pub fn e3_resolve_suggested_tag_sync(
    db_path: &Path,
    read_only: bool,
    payload_json: &str,
) -> MiaoFfiResult {
    if effective_read_only(db_path, read_only) {
        return MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            "只读素材库禁止修改建议标签",
        );
    }
    let p: ResolveSuggestedTagPayload = match serde_json::from_str(payload_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("处理建议标签参数错误: {e}"),
            );
        }
    };
    let act = p.action.trim().to_ascii_lowercase();
    let res = pool::with_rw(db_path, |db| match act.as_str() {
        "accept" => proposals::accept_suggested_tag(
            db.conn_mut(),
            &p.id,
            p.custom_name.as_deref(),
            p.group_name.as_deref(),
        ),
        "map" => {
            let tid = p.target_tag_id.as_deref().unwrap_or("").trim();
            if tid.is_empty() {
                return Err(miaopic_core::error::MiaoError::InvalidArgs(
                    "映射到已有标签时必须提供 targetTagId".into(),
                ));
            }
            proposals::map_suggested_tag(db.conn_mut(), &p.id, tid)
        }
        "ignore" => proposals::ignore_suggested_tag(db.conn(), &p.id),
        other => Err(miaopic_core::error::MiaoError::InvalidArgs(format!(
            "未知建议标签动作: {other}"
        ))),
    });
    match res {
        Ok(out) => {
            if out.updated_assets > 0 || out.action == "accept" {
                emit_qt_event(
                    "mcp.library_mutated",
                    &json!({
                        "batchId": out.batch_id.clone().unwrap_or_default(),
                        "scopes": ["assets", "tags"],
                        "boardId": Value::Null,
                        "assetIds": [],
                    }),
                );
            }
            ok_json(&out)
        }
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetTaxonomyPolicyPayload {
    allow_ai_free_tags: bool,
}

pub fn e3_set_taxonomy_policy_sync(
    db_path: &Path,
    read_only: bool,
    payload_json: &str,
) -> MiaoFfiResult {
    if effective_read_only(db_path, read_only) {
        return MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            "只读素材库禁止修改受控词表策略",
        );
    }
    let p: SetTaxonomyPolicyPayload = match serde_json::from_str(payload_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("受控词表策略参数错误: {e}"),
            );
        }
    };
    match pool::with_rw(db_path, |db| {
        taxonomy::set_allow_ai_free_tags(db.conn(), p.allow_ai_free_tags)
    }) {
        Ok(policy) => ok_json(&json!({ "policy": policy })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn e3_scan_culling_sync(db_path: &Path, options_json: Option<&str>) -> MiaoFfiResult {
    let opts: CullingScanOptions = match options_json.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(e) => {
                return MiaoFfiResult::err(
                    MiaoFfiErrorCode::InvalidArgs,
                    format!("废片聚类参数错误: {e}"),
                );
            }
        },
        None => CullingScanOptions::default(),
    };
    let cache_root = db_path
        .parent()
        .map(|p| p.join("cache"))
        .unwrap_or_else(|| PathBuf::from("cache"));

    // 可写库使用 with_rw 以便把新计算的拉普拉斯清晰度分缓存回写至 asset_ai_metadata；
    // 仅当写打开/写入遭遇只读或库锁错误时才降级到 with_ro，避免无关错误触发整轮聚类重跑
    let res = if effective_read_only(db_path, false) {
        pool::with_ro(db_path, |db| {
            scan_near_duplicate_clusters(db.conn(), &cache_root, &opts)
        })
    } else {
        match pool::with_rw(db_path, |db| {
            scan_near_duplicate_clusters(db.conn(), &cache_root, &opts)
        }) {
            Ok(report) => Ok(report),
            Err(err) if is_readonly_or_locked_db_error(&err) => pool::with_ro(db_path, |db| {
                scan_near_duplicate_clusters(db.conn(), &cache_root, &opts)
            }),
            Err(err) => Err(err),
        }
    };

    match res {
        Ok(report) => ok_json(&report),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

fn is_readonly_or_locked_db_error(err: &MiaoError) -> bool {
    match err {
        MiaoError::DbLocked(_) => true,
        MiaoError::IoPermission(msg) => {
            let lower = msg.to_ascii_lowercase();
            lower.contains("readonly")
                || lower.contains("read-only")
                || lower.contains("read only")
                || lower.contains("只读")
                || lower.contains("locked")
                || lower.contains("busy")
                || lower.contains("permission")
                || lower.contains("access is denied")
                || lower.contains("unable to open database")
        }
        _ => false,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CullingActionPayload {
    /// `"stack_cover" | "tag_cleanup"`
    action: String,
    #[serde(default)]
    asset_ids: Vec<String>,
    #[serde(default)]
    cover_asset_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    tag_name: Option<String>,
    #[serde(default)]
    target_folder_id: Option<String>,
}

pub fn e3_apply_culling_action_sync(
    db_path: &Path,
    read_only: bool,
    payload_json: &str,
) -> MiaoFfiResult {
    if effective_read_only(db_path, read_only) {
        return MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            "只读素材库禁止执行选优处置动作",
        );
    }
    let p: CullingActionPayload = match serde_json::from_str(payload_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("选优处置参数错误: {e}"),
            );
        }
    };
    let act = p.action.trim().to_ascii_lowercase();
    let res = pool::with_rw(db_path, |db| match act.as_str() {
        "stack_cover" => {
            let cover = p
                .cover_asset_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| p.asset_ids.first().map(String::as_str))
                .ok_or_else(|| {
                    miaopic_core::error::MiaoError::InvalidArgs("缺少 coverAssetId".into())
                })?;
            apply_cluster_stack_cover(
                db.conn(),
                &p.asset_ids,
                cover,
                p.title.as_deref().unwrap_or("选优抽卡叠"),
                ActionSource::BuiltinAction,
                "CullingStudio",
            )
        }
        "tag_cleanup" => apply_cluster_tag_cleanup(
            db.conn_mut(),
            &p.asset_ids,
            p.tag_name.as_deref(),
            p.target_folder_id.as_deref(),
            ActionSource::BuiltinAction,
            "CullingStudio",
        ),
        other => Err(miaopic_core::error::MiaoError::InvalidArgs(format!(
            "未知废片选优动作: {other}"
        ))),
    });
    match res {
        Ok(out) => {
            emit_qt_event(
                "mcp.library_mutated",
                &json!({
                    "batchId": out.batch_id.clone().unwrap_or_default(),
                    "scopes": ["assets", "tags", "folders"],
                    "boardId": Value::Null,
                    "assetIds": p.asset_ids,
                }),
            );
            ok_json(&out)
        }
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}
