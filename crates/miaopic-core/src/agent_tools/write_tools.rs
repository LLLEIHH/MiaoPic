//! 统一工具层：受控写操作（标签/备注/扩展元数据/目录/智能文件夹/图钉批注/白板编排）与批次撤销（Undo）。

use std::collections::{HashMap, HashSet};

use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::board::{
    self, arrange_nodes, ArrangeMode, BoardBgStyle, BoardNode, BoardNodeType, BoardNodeUpsert,
    BoardPatch, NodeGeo,
};
use crate::db::ai_audit::{self, ActionSource, NewActionOp};
use crate::db::asset_detail::{self, AssetMetaPatch};
use crate::db::asset_ops::{self, AssignMode};
use crate::db::ids::new_id;
use crate::db::plugin_store::{self, PluginMetaUpsert};
use crate::db::proposals::{self, ProposalOpInput};
use crate::db::taxonomy::TaxonomyGuard;
use crate::db::{annotations, asset_ctx, folders, pool, smart_folders, stacks};
use crate::error::{MiaoError, MiaoResult};

use super::{
    AgentPermissionTier, ConfirmRequest, MutationNotice, ProposalNotice, ToolContext, ToolOutput,
};

fn is_external_mcp_source(source: ActionSource) -> bool {
    matches!(source, ActionSource::McpHttp | ActionSource::McpStdio)
}

/// 在 `strict_diff` 模式下拦截无对应 Diff 提案结构体的外部 MCP 写工具：
/// 桌面离线直接返回 `ERR_APPROVAL_REQUIRED`，桌面在线则强制经桌面弹窗确认并复核实时权限。
fn require_strict_approval(
    ctx: &ToolContext<'_>,
    tier: AgentPermissionTier,
    title: &str,
    summary: String,
    affected_count: usize,
    risk_level: &str,
    preview_items: Vec<String>,
) -> MiaoResult<()> {
    if is_external_mcp_source(ctx.source) && ctx.permissions.is_strict_diff() {
        if !ctx.ui_context.desktop_online {
            return Err(MiaoError::InvalidArgs(format!(
                "ERR_APPROVAL_REQUIRED: 当前处于「严格先审后改（Strict Diff）」模式且 MiaoPic 桌面端离线，已拒绝直接落盘（{title}）。请打开 MiaoPic 桌面端审批或在偏好设置中切换审批策略。"
            )));
        }
        ctx.require_confirmation(ConfirmRequest {
            title: title.to_string(),
            summary,
            affected_count,
            risk_level: risk_level.to_string(),
            preview_items,
        })?;
    }
    ctx.verify_live_auth(Some(tier))
}

fn require_or_create_strict_proposal(
    ctx: &ToolContext<'_>,
    db_path: &std::path::Path,
    title: &str,
    summary: &str,
    ops: &[ProposalOpInput],
) -> MiaoResult<Option<ToolOutput>> {
    if !is_external_mcp_source(ctx.source) || !ctx.permissions.is_strict_diff() {
        return Ok(None);
    }
    if !ctx.ui_context.desktop_online {
        return Err(MiaoError::InvalidArgs(format!(
            "ERR_APPROVAL_REQUIRED: 当前处于「严格先审后改（Strict Diff）」模式且 MiaoPic 桌面端离线，已拒绝直接落盘（{}）。请打开 MiaoPic 桌面端审批或在偏好设置中切换审批策略。",
            title
        )));
    }
    let prop = pool::with_rw(db_path, |db| {
        proposals::create_proposal(db.conn(), ctx.read_only, ctx.source, ctx.client_name, title, summary, ops)
    })?;
    let notice = ProposalNotice {
        proposal_id: prop.id.clone(),
        source: prop.source.as_str().to_string(),
        client_name: prop.client_name.clone(),
        title: prop.title.clone(),
        summary: prop.summary.clone(),
        affected_count: prop.affected_count,
    };
    Ok(Some(ToolOutput::with_proposal(
        json!({
            "status": "pending_approval",
            "proposalId": prop.id,
            "title": prop.title,
            "summary": prop.summary,
            "affectedCount": prop.affected_count,
            "ops": prop.ops,
            "message": "已创建 Diff 预览提案，请在 MiaoPic 桌面端勾选并确认提交。"
        }),
        notice,
    )))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateMetaArgs {
    asset_ids: Vec<String>,
    #[serde(default)]
    add_tags: Vec<String>,
    #[serde(default)]
    remove_tags: Vec<String>,
    #[serde(default)]
    rating: Option<i64>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default = "default_note_mode")]
    note_mode: String,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

fn default_note_mode() -> String {
    "append".to_string()
}

pub fn update_assets_metadata(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Organize)?;
    let db_path = ctx.require_writable_db()?;
    let p: UpdateMetaArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("update_assets_metadata 参数错误: {e}")))?;
    if p.asset_ids.is_empty() {
        return Err(MiaoError::InvalidArgs("assetIds 不能为空".into()));
    }

    // E3：外部 MCP 在严格先审后改模式下自动拦截转为 Diff 提案（离线直接 ERR_APPROVAL_REQUIRED）
    if is_external_mcp_source(ctx.source) && ctx.permissions.is_strict_diff() {
        let plan_ops: Vec<ProposalOpInput> = p
            .asset_ids
            .iter()
            .map(|aid| ProposalOpInput::UpdateAssetMeta {
                asset_id: aid.clone(),
                add_tags: p.add_tags.clone(),
                remove_tags: p.remove_tags.clone(),
                rating: p.rating,
                note: p.note.clone(),
                note_mode: p.note_mode.clone(),
                source_url: p.source_url.clone(),
            })
            .collect();
        let title = p
            .reason
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("更新 {} 项素材元数据", p.asset_ids.len()));
        if let Some(out) = require_or_create_strict_proposal(
            ctx,
            db_path,
            &title,
            &format!("来自 {} 的批量元数据修改请求", ctx.client_name),
            &plan_ops,
        )? {
            return Ok(out);
        }
    }

    if p.asset_ids.len() > ctx.permissions.max_batch_items_without_confirm {
        ctx.require_confirmation(ConfirmRequest {
            title: "批量修改素材元数据".into(),
            summary: format!(
                "即将批量修改 {} 项素材的标签/备注/星标{}",
                p.asset_ids.len(),
                p.reason.as_deref().map(|r| format!("（原因：{r}）")).unwrap_or_default()
            ),
            affected_count: p.asset_ids.len(),
            risk_level: "medium".into(),
            preview_items: p.asset_ids.iter().take(5).cloned().collect(),
        })?;
    }

    type UpdateMetaTxResult = (String, usize, Vec<String>, Vec<String>, usize);
    let (batch_id, updated, touched_ids, blocked_tag_names, suggested_queued) = pool::with_rw(db_path, |db| {
        db.conn().execute_batch("SAVEPOINT sp_update_assets_meta;")?;
        let tx_res: MiaoResult<UpdateMetaTxResult> = (|| {
            let guard = TaxonomyGuard::load(db.conn())?;
            let filtered = guard.filter_tags(&p.add_tags);
            let blocked_names: Vec<String> = filtered.blocked.iter().map(|b| b.name.clone()).collect();

            let mut ops = Vec::new();
            let mut touched = Vec::new();
            let mut updated_total = 0usize;
            let mut queued_total = 0usize;

            for aid in &p.asset_ids {
                let Some(before) = asset_detail::asset_detail(db.conn(), aid)? else {
                    continue;
                };
                if !filtered.blocked.is_empty() {
                    queued_total += proposals::record_suggested_tags(db.conn(), aid, &filtered.blocked)?;
                }

                let before_tags: Vec<String> = before.tags.iter().map(|t| t.name.clone()).collect();
                let before_snap = json!({
                    "rating": before.rating,
                    "note": before.note,
                    "sourceUrl": before.source_url,
                    "tags": before_tags,
                });

                let computed_note = p.note.as_ref().map(|incoming| {
                    if p.note_mode.eq_ignore_ascii_case("replace") || before.note.trim().is_empty() {
                        incoming.clone()
                    } else {
                        format!("{}\n{}", before.note.trim_end(), incoming)
                    }
                });

                let patch = AssetMetaPatch {
                    rating: p.rating,
                    note: computed_note,
                    source_url: p.source_url.clone(),
                    add_tags: filtered.allowed.clone(),
                    remove_tags: p.remove_tags.clone(),
                };
                if patch.is_empty() {
                    continue;
                }
                updated_total += asset_detail::update_meta(db.conn_mut(), std::slice::from_ref(aid), &patch)?;
                let after = asset_detail::asset_detail(db.conn(), aid)?;
                let after_snap = after
                    .as_ref()
                    .map(|a| {
                        json!({
                            "rating": a.rating,
                            "note": a.note,
                            "sourceUrl": a.source_url,
                            "tags": a.tags.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                        })
                    })
                    .unwrap_or(Value::Null);

                ops.push(NewActionOp {
                    op_type: "asset_meta_patch".into(),
                    target_id: aid.clone(),
                    before_json: before_snap,
                    after_json: after_snap,
                });
                touched.push(aid.clone());
            }

            let summary = p
                .reason
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("更新 {} 项素材元数据", touched.len()));
            let batch_id = if ops.is_empty() {
                String::new()
            } else {
                ai_audit::record_batch(
                    db.conn(),
                    ctx.source,
                    ctx.client_name,
                    &summary,
                    touched.len(),
                    &ops,
                )?
            };
            Ok((batch_id, updated_total, touched, blocked_names, queued_total))
        })();

        match tx_res {
            Ok(out) => {
                db.conn().execute_batch("RELEASE SAVEPOINT sp_update_assets_meta;")?;
                Ok(out)
            }
            Err(e) => {
                let _ = db.conn().execute_batch(
                    "ROLLBACK TO SAVEPOINT sp_update_assets_meta; RELEASE SAVEPOINT sp_update_assets_meta;",
                );
                Err(e)
            }
        }
    })?;

    Ok(ToolOutput::with_mutation(
        json!({
            "batchId": batch_id,
            "updated": updated,
            "suggestedTagsBlocked": blocked_tag_names,
            "suggestedTagsQueued": suggested_queued,
        }),
        MutationNotice {
            batch_id,
            scopes: vec!["assets".into(), "tags".into()],
            board_id: None,
            asset_ids: touched_ids,
        },
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CustomMetaEntryArg {
    key: String,
    value: String,
    #[serde(default)]
    num_value: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetCustomMetaArgs {
    asset_id: String,
    #[serde(default = "default_ai_ns")]
    namespace: String,
    entries: Vec<CustomMetaEntryArg>,
}

fn default_ai_ns() -> String {
    "miaopic.ai".to_string()
}

pub fn set_asset_custom_meta(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Organize)?;
    let db_path = ctx.require_writable_db()?;
    let p: SetCustomMetaArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("set_asset_custom_meta 参数错误: {e}")))?;
    let ns = p.namespace.trim();
    if ns.is_empty() {
        return Err(MiaoError::InvalidArgs("namespace 不能为空".into()));
    }
    require_strict_approval(
        ctx,
        AgentPermissionTier::Organize,
        "写入素材扩展元数据",
        format!("来自 {}：为素材 {} 写入 {} 条扩展元数据（{}）", ctx.client_name, p.asset_id, p.entries.len(), ns),
        p.entries.len().max(1),
        "medium",
        vec![p.asset_id.clone()],
    )?;

    let (batch_id, written) = pool::with_rw(db_path, |db| {
        let existing = plugin_store::meta_list_for_asset(db.conn(), &p.asset_id, Some(ns))?;
        let existing_map: HashMap<String, (String, Option<f64>)> = existing
            .into_iter()
            .map(|e| (e.meta_key, (e.meta_value, e.num_value)))
            .collect();

        let keys: Vec<String> = p.entries.iter().map(|e| e.key.clone()).collect();
        let before_entries: Vec<Value> = keys
            .iter()
            .map(|k| match existing_map.get(k) {
                Some((v, n)) => json!({ "key": k, "exists": true, "value": v, "numValue": n }),
                None => json!({ "key": k, "exists": false }),
            })
            .collect();

        let upserts: Vec<PluginMetaUpsert> = p
            .entries
            .iter()
            .map(|e| PluginMetaUpsert {
                meta_key: e.key.clone(),
                meta_value: e.value.clone(),
                num_value: e.num_value,
            })
            .collect();
        let written = plugin_store::meta_set_batch(db.conn_mut(), ns, &p.asset_id, &upserts)?;
        let batch_id = ai_audit::record_batch(
            db.conn(),
            ctx.source,
            ctx.client_name,
            &format!("写入 {} 条扩展元数据 ({ns})", written),
            1,
            &[NewActionOp {
                op_type: "asset_custom_meta".into(),
                target_id: p.asset_id.clone(),
                before_json: json!({ "namespace": ns, "entries": before_entries }),
                after_json: json!({ "namespace": ns, "keys": keys }),
            }],
        )?;
        Ok((batch_id, written))
    })?;

    Ok(ToolOutput::with_mutation(
        json!({ "batchId": batch_id, "written": written }),
        MutationNotice {
            batch_id,
            scopes: vec!["assets".into()],
            board_id: None,
            asset_ids: vec![p.asset_id],
        },
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateFolderArgs {
    name: String,
    #[serde(default)]
    parent_id: Option<String>,
    #[serde(default)]
    color: Option<String>,
}

pub fn create_folder(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Organize)?;
    let db_path = ctx.require_writable_db()?;
    let p: CreateFolderArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("create_folder 参数错误: {e}")))?;

    if is_external_mcp_source(ctx.source) && ctx.permissions.is_strict_diff() {
        let plan_ops = vec![ProposalOpInput::CreateFolder {
            name: p.name.clone(),
            parent_id: p.parent_id.clone(),
            color: p.color.clone(),
        }];
        if let Some(out) = require_or_create_strict_proposal(
            ctx,
            db_path,
            &format!("新建文件夹「{}」", p.name.trim()),
            &format!("来自 {} 的新建目录请求", ctx.client_name),
            &plan_ops,
        )? {
            return Ok(out);
        }
    }

    let (batch_id, folder_val) = pool::with_rw(db_path, |db| {
        let mut f = folders::create(db.conn(), p.parent_id.as_deref(), &p.name)?;
        let _ = crate::db::indexed_fs::sync_folder_create_disk(db.conn(), db_path, &f.id);
        if let Some(col) = p.color.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            f.color = folders::set_color(db.conn(), &f.id, Some(col))?;
        }
        let val = json!({
            "id": f.id,
            "parentId": f.parent_id,
            "name": f.name,
            "path": f.path,
            "color": f.color,
        });
        let batch_id = ai_audit::record_batch(
            db.conn(),
            ctx.source,
            ctx.client_name,
            &format!("创建目录「{}」", f.name),
            1,
            &[NewActionOp {
                op_type: "folder_create".into(),
                target_id: f.id.clone(),
                before_json: json!({ "existed": false }),
                after_json: val.clone(),
            }],
        )?;
        Ok((batch_id, val))
    })?;

    Ok(ToolOutput::with_mutation(
        json!({ "batchId": batch_id, "folder": folder_val }),
        MutationNotice {
            batch_id,
            scopes: vec!["folders".into()],
            board_id: None,
            asset_ids: Vec::new(),
        },
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssignFoldersArgs {
    asset_ids: Vec<String>,
    folder_ids: Vec<String>,
    #[serde(default = "default_assign_mode")]
    mode: String,
}

fn default_assign_mode() -> String {
    "add".to_string()
}

pub fn assign_assets_to_folders(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Organize)?;
    let db_path = ctx.require_writable_db()?;
    let p: AssignFoldersArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("assign_assets_to_folders 参数错误: {e}")))?;
    if p.asset_ids.is_empty() {
        return Err(MiaoError::InvalidArgs("assetIds 不能为空".into()));
    }
    let mode = AssignMode::parse(&p.mode)?;

    if is_external_mcp_source(ctx.source) && ctx.permissions.is_strict_diff() {
        let plan_ops: Vec<ProposalOpInput> = p
            .asset_ids
            .iter()
            .map(|aid| ProposalOpInput::AssignFolders {
                asset_id: aid.clone(),
                folder_ids: p.folder_ids.clone(),
                mode: p.mode.clone(),
            })
            .collect();
        if let Some(out) = require_or_create_strict_proposal(
            ctx,
            db_path,
            &format!("归类 {} 项素材目录", p.asset_ids.len()),
            &format!("来自 {} 的目录归类请求 ({})", ctx.client_name, p.mode),
            &plan_ops,
        )? {
            return Ok(out);
        }
    }

    if p.asset_ids.len() > ctx.permissions.max_batch_items_without_confirm {
        ctx.require_confirmation(ConfirmRequest {
            title: "批量归类素材目录".into(),
            summary: format!("即将对 {} 项素材执行目录操作 ({})", p.asset_ids.len(), p.mode),
            affected_count: p.asset_ids.len(),
            risk_level: "medium".into(),
            preview_items: p.asset_ids.iter().take(5).cloned().collect(),
        })?;
    }

    let (batch_id, affected) = pool::with_rw(db_path, |db| {
        let mut ops = Vec::new();
        for aid in &p.asset_ids {
            let prev_folders = folders::folders_of_asset(db.conn(), aid)?;
            ops.push(NewActionOp {
                op_type: "asset_folder_assign".into(),
                target_id: aid.clone(),
                before_json: json!({ "folderIds": prev_folders }),
                after_json: json!({ "mode": p.mode, "folderIds": p.folder_ids }),
            });
        }
        let affected = asset_ops::assign_folders(db.conn_mut(), &p.asset_ids, &p.folder_ids, mode)?;
        let batch_id = ai_audit::record_batch(
            db.conn(),
            ctx.source,
            ctx.client_name,
            &format!("归类 {} 项素材到目录 ({})", p.asset_ids.len(), p.mode),
            p.asset_ids.len(),
            &ops,
        )?;
        Ok((batch_id, affected))
    })?;

    Ok(ToolOutput::with_mutation(
        json!({ "batchId": batch_id, "affected": affected }),
        MutationNotice {
            batch_id,
            scopes: vec!["assets".into(), "folders".into()],
            board_id: None,
            asset_ids: p.asset_ids,
        },
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpsertSmartFolderArgs {
    #[serde(default)]
    id: Option<String>,
    name: String,
    query_text: String,
}

pub fn upsert_smart_folder(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Organize)?;
    let db_path = ctx.require_writable_db()?;
    let p: UpsertSmartFolderArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("upsert_smart_folder 参数错误: {e}")))?;
    require_strict_approval(
        ctx,
        AgentPermissionTier::Organize,
        "创建或更新智能文件夹",
        format!("来自 {}：保存智能文件夹「{}」", ctx.client_name, p.name),
        1,
        "medium",
        vec![p.name.clone()],
    )?;

    let (batch_id, sf_val) = pool::with_rw(db_path, |db| {
        let (sf, op) = if let Some(id) = p.id.as_deref().filter(|s| !s.trim().is_empty()) {
            let prev = smart_folders::get(db.conn(), id)?
                .ok_or_else(|| MiaoError::AssetNotFound(format!("智能文件夹 {id} 不存在")))?;
            smart_folders::rename(db.conn(), id, &p.name)?;
            smart_folders::update_query(db.conn(), id, &p.query_text)?;
            let updated = smart_folders::get(db.conn(), id)?
                .ok_or_else(|| MiaoError::AssetNotFound(format!("智能文件夹 {id} 不存在")))?;
            let op = NewActionOp {
                op_type: "smart_folder_update".into(),
                target_id: id.to_string(),
                before_json: json!({ "name": prev.name, "queryText": prev.query_text }),
                after_json: json!({ "name": updated.name, "queryText": updated.query_text }),
            };
            (updated, op)
        } else {
            let created = smart_folders::create(db.conn(), &p.name, &p.query_text)?;
            let op = NewActionOp {
                op_type: "smart_folder_create".into(),
                target_id: created.id.clone(),
                before_json: json!({ "existed": false }),
                after_json: json!({ "name": created.name, "queryText": created.query_text }),
            };
            (created, op)
        };

        let val = json!({
            "id": sf.id,
            "name": sf.name,
            "queryText": sf.query_text,
            "sortOrder": sf.sort_order,
        });
        let batch_id = ai_audit::record_batch(
            db.conn(),
            ctx.source,
            ctx.client_name,
            &format!("保存智能文件夹「{}」", sf.name),
            1,
            &[op],
        )?;
        Ok((batch_id, val))
    })?;

    Ok(ToolOutput::with_mutation(
        json!({ "batchId": batch_id, "smartFolder": sf_val }),
        MutationNotice {
            batch_id,
            scopes: vec!["smartFolders".into()],
            board_id: None,
            asset_ids: Vec::new(),
        },
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PinInput {
    x_norm: f64,
    y_norm: f64,
    content: String,
    #[serde(default)]
    color: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddAnnotationsArgs {
    asset_id: String,
    pins: Vec<PinInput>,
}

pub fn add_asset_annotations(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Organize)?;
    let db_path = ctx.require_writable_db()?;
    let p: AddAnnotationsArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("add_asset_annotations 参数错误: {e}")))?;
    if p.pins.is_empty() {
        return Err(MiaoError::InvalidArgs("pins 不能为空".into()));
    }
    require_strict_approval(
        ctx,
        AgentPermissionTier::Organize,
        "添加图像空间图钉批注",
        format!("来自 {}：为素材 {} 添加 {} 条批注", ctx.client_name, p.asset_id, p.pins.len()),
        p.pins.len(),
        "medium",
        vec![p.asset_id.clone()],
    )?;

    let (batch_id, created) = pool::with_rw(db_path, |db| {
        let mut created = Vec::with_capacity(p.pins.len());
        let mut ops = Vec::with_capacity(p.pins.len());
        for pin in &p.pins {
            let ann = annotations::add_annotation(
                db.conn(),
                &p.asset_id,
                pin.x_norm,
                pin.y_norm,
                &pin.content,
                pin.color.as_deref(),
            )?;
            ops.push(NewActionOp {
                op_type: "annotation_create".into(),
                target_id: ann.id.clone(),
                before_json: json!({ "existed": false }),
                after_json: serde_json::to_value(&ann).unwrap_or(Value::Null),
            });
            created.push(ann);
        }
        let batch_id = ai_audit::record_batch(
            db.conn(),
            ctx.source,
            ctx.client_name,
            &format!("添加 {} 条图像空间图钉批注", created.len()),
            created.len(),
            &ops,
        )?;
        Ok((batch_id, created))
    })?;

    Ok(ToolOutput::with_mutation(
        json!({ "batchId": batch_id, "annotations": created }),
        MutationNotice {
            batch_id,
            scopes: vec!["annotations".into(), "assets".into()],
            board_id: None,
            asset_ids: vec![p.asset_id],
        },
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateBoardArgs {
    name: String,
    #[serde(default)]
    folder_id: Option<String>,
    #[serde(default)]
    bg_style: Option<String>,
}

pub fn create_board(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Board)?;
    let db_path = ctx.require_writable_db()?;
    let p: CreateBoardArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("create_board 参数错误: {e}")))?;
    let bg = match p.bg_style.as_deref() {
        Some(s) if !s.trim().is_empty() => Some(BoardBgStyle::parse(s.trim())?),
        _ => None,
    };
    require_strict_approval(
        ctx,
        AgentPermissionTier::Board,
        "新建白板",
        format!("来自 {}：新建白板「{}」", ctx.client_name, p.name),
        1,
        "medium",
        vec![p.name.clone()],
    )?;

    let (batch_id, meta) = pool::with_rw(db_path, |db| {
        let meta = board::create_board(db.conn(), &p.name, p.folder_id.as_deref(), bg)?;
        let batch_id = ai_audit::record_batch(
            db.conn(),
            ctx.source,
            ctx.client_name,
            &format!("新建白板「{}」", meta.name),
            1,
            &[NewActionOp {
                op_type: "board_create".into(),
                target_id: meta.id.clone(),
                before_json: json!({ "existed": false }),
                after_json: serde_json::to_value(&meta).unwrap_or(Value::Null),
            }],
        )?;
        Ok((batch_id, meta))
    })?;

    Ok(ToolOutput::with_mutation(
        json!({ "batchId": batch_id, "board": meta }),
        MutationNotice {
            batch_id,
            scopes: vec!["board".into()],
            board_id: Some(meta.id),
            asset_ids: Vec::new(),
        },
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BoardNodeInput {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    parent_id: Option<Value>,
    #[serde(default)]
    node_type: Option<String>,
    #[serde(default)]
    asset_id: Option<Value>,
    #[serde(default)]
    x: Option<f64>,
    #[serde(default)]
    y: Option<f64>,
    #[serde(default)]
    width: Option<f64>,
    #[serde(default)]
    height: Option<f64>,
    #[serde(default)]
    rotation: Option<f64>,
    #[serde(default)]
    z_index: Option<String>,
    #[serde(default)]
    props: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MutateBoardNodesArgs {
    board_id: String,
    #[serde(default)]
    upserts: Vec<BoardNodeInput>,
    #[serde(default)]
    delete_ids: Vec<String>,
}

pub fn mutate_board_nodes(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Board)?;
    let db_path = ctx.require_writable_db()?;
    let p: MutateBoardNodesArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("mutate_board_nodes 参数错误: {e}")))?;

    let total_ops = p.upserts.len() + p.delete_ids.len();
    if total_ops == 0 {
        return Err(MiaoError::InvalidArgs("upserts 与 deleteIds 不能同时为空".into()));
    }
    require_strict_approval(
        ctx,
        AgentPermissionTier::Board,
        "编排白板节点",
        format!(
            "来自 {}：对白板 {} 执行 {} 项节点变更（更新/新增 {}、删除 {}）",
            ctx.client_name, p.board_id, total_ops, p.upserts.len(), p.delete_ids.len()
        ),
        total_ops,
        if p.delete_ids.is_empty() { "medium" } else { "high" },
        vec![p.board_id.clone()],
    )?;
    if !ctx.permissions.is_strict_diff()
        && total_ops > ctx.permissions.max_batch_items_without_confirm
    {
        ctx.require_confirmation(ConfirmRequest {
            title: "批量编排白板节点".into(),
            summary: format!(
                "即将对白板 {} 执行 {} 项节点变更（更新/新增 {}、删除 {}）",
                p.board_id,
                total_ops,
                p.upserts.len(),
                p.delete_ids.len()
            ),
            affected_count: total_ops,
            risk_level: if p.delete_ids.is_empty() { "medium" } else { "high" }.into(),
            preview_items: vec![p.board_id.clone()],
        })?;
    }

    let (batch_id, created_ids, updated_count, removed_count) = pool::with_rw(db_path, |db| {
        let (_meta, before_nodes) = board::load_board(db.conn(), &p.board_id)?;
        let existing_ids: HashSet<String> = before_nodes.iter().map(|n| n.id.clone()).collect();
        let mut last_z = before_nodes.last().map(|n| n.z_index.clone());

        let mut upserts = Vec::with_capacity(p.upserts.len());
        let mut created_ids = Vec::new();
        let mut updated_count = 0usize;

        for item in &p.upserts {
            let id = match item.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(s) => s.to_string(),
                None => new_id(),
            };
            let is_new = !existing_ids.contains(&id);
            if is_new {
                created_ids.push(id.clone());
            } else {
                updated_count += 1;
            }

            let node_type = match item.node_type.as_deref() {
                Some(t) => Some(BoardNodeType::parse(t)?),
                None => None,
            };
            let parent_id = item.parent_id.as_ref().map(|v| v.as_str().map(str::to_string));
            let asset_id = item.asset_id.as_ref().map(|v| v.as_str().map(str::to_string));
            let z_index = if let Some(z) = item.z_index.clone() {
                last_z = Some(z.clone());
                Some(z)
            } else if is_new {
                let z_slice: Vec<&str> = last_z.as_deref().into_iter().collect();
                let next_z = board::next_top(&z_slice)?;
                last_z = Some(next_z.clone());
                Some(next_z)
            } else {
                None
            };
            let props_json = match &item.props {
                Some(v) => Some(serde_json::to_string(v).map_err(|e| {
                    MiaoError::InvalidArgs(format!("序列化节点 props 失败: {e}"))
                })?),
                None => None,
            };

            upserts.push(BoardNodeUpsert {
                id,
                parent_id,
                node_type,
                asset_id,
                x: item.x,
                y: item.y,
                width: item.width,
                height: item.height,
                rotation: item.rotation,
                z_index,
                props_json,
            });
        }

        let removed_count = p.delete_ids.iter().filter(|id| existing_ids.contains(*id)).count();
        let patch = BoardPatch {
            viewport: None,
            bg_style: None,
            upserts,
            delete_ids: p.delete_ids.clone(),
        };
        board::commit_patch(db.conn_mut(), &p.board_id, &patch)?;

        let (_meta_after, after_nodes) = board::load_board(db.conn(), &p.board_id)?;
        let batch_id = ai_audit::record_batch(
            db.conn(),
            ctx.source,
            ctx.client_name,
            &format!(
                "编排白板节点（新增 {}、更新 {}、移除 {}）",
                created_ids.len(),
                updated_count,
                removed_count
            ),
            total_ops,
            &[NewActionOp {
                op_type: "board_nodes_snapshot".into(),
                target_id: p.board_id.clone(),
                before_json: snapshot_board_nodes(&before_nodes),
                after_json: snapshot_board_nodes(&after_nodes),
            }],
        )?;
        Ok((batch_id, created_ids, updated_count, removed_count))
    })?;

    Ok(ToolOutput::with_mutation(
        json!({
            "batchId": batch_id,
            "boardId": p.board_id,
            "createdIds": created_ids,
            "updatedCount": updated_count,
            "removedCount": removed_count,
        }),
        MutationNotice {
            batch_id,
            scopes: vec!["board".into()],
            board_id: Some(p.board_id),
            asset_ids: Vec::new(),
        },
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArrangeBoardArgs {
    board_id: String,
    #[serde(default)]
    frame_node_id: Option<String>,
    #[serde(default)]
    node_ids: Vec<String>,
    #[serde(default = "default_arrange_mode")]
    mode: String,
    #[serde(default = "default_gap")]
    gap: f64,
}

fn default_arrange_mode() -> String {
    "grid".to_string()
}

fn default_gap() -> f64 {
    18.0
}

pub fn arrange_board_layout(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Board)?;
    let db_path = ctx.require_writable_db()?;
    let p: ArrangeBoardArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("arrange_board_layout 参数错误: {e}")))?;

    let mode = match p.mode.to_lowercase().as_str() {
        "compact" | "masonry" => ArrangeMode::Compact,
        "grid" => ArrangeMode::Grid,
        "row" => ArrangeMode::Row,
        "column" | "columns" => ArrangeMode::Column,
        other => return Err(MiaoError::InvalidArgs(format!("未知排版模式: {other}"))),
    };
    require_strict_approval(
        ctx,
        AgentPermissionTier::Board,
        "自动排版白板节点",
        format!("来自 {}：以 {} 模式重排白板 {}", ctx.client_name, p.mode, p.board_id),
        p.node_ids.len().max(1),
        "medium",
        vec![p.board_id.clone()],
    )?;

    let (batch_id, arranged_count) = pool::with_rw(db_path, |db| {
        let (_meta, before_nodes) = board::load_board(db.conn(), &p.board_id)?;
        let geos: Vec<NodeGeo> = before_nodes
            .iter()
            .map(|n| NodeGeo {
                id: n.id.clone(),
                parent_id: n.parent_id.clone(),
                x: n.x,
                y: n.y,
                width: n.width,
                height: n.height,
                rotation: n.rotation,
                natural_width: n.asset.as_ref().map(|a| a.natural_width as f64),
                natural_height: n.asset.as_ref().map(|a| a.natural_height as f64),
            })
            .collect();

        let target_ids: Vec<String> = if !p.node_ids.is_empty() {
            p.node_ids.clone()
        } else if let Some(fid) = p.frame_node_id.as_deref().filter(|s| !s.is_empty()) {
            before_nodes
                .iter()
                .filter(|n| n.parent_id.as_deref() == Some(fid))
                .map(|n| n.id.clone())
                .collect()
        } else {
            before_nodes
                .iter()
                .filter(|n| n.parent_id.is_none())
                .map(|n| n.id.clone())
                .collect()
        };

        let moves = arrange_nodes(&target_ids, &geos, mode, p.gap)?;
        let arranged_count = moves.len();
        if arranged_count == 0 {
            return Ok((String::new(), 0));
        }

        let upserts: Vec<BoardNodeUpsert> = moves
            .into_iter()
            .map(|(id, x, y)| BoardNodeUpsert {
                id,
                x: Some(x),
                y: Some(y),
                ..Default::default()
            })
            .collect();
        board::commit_patch(
            db.conn_mut(),
            &p.board_id,
            &BoardPatch { upserts, ..Default::default() },
        )?;
        let (_meta_after, after_nodes) = board::load_board(db.conn(), &p.board_id)?;
        let batch_id = ai_audit::record_batch(
            db.conn(),
            ctx.source,
            ctx.client_name,
            &format!("自动排版白板 {} 个节点 ({})", arranged_count, p.mode),
            arranged_count,
            &[NewActionOp {
                op_type: "board_nodes_snapshot".into(),
                target_id: p.board_id.clone(),
                before_json: snapshot_board_nodes(&before_nodes),
                after_json: snapshot_board_nodes(&after_nodes),
            }],
        )?;
        Ok((batch_id, arranged_count))
    })?;

    if arranged_count == 0 {
        return Ok(ToolOutput::json(json!({
            "batchId": null,
            "arrangedCount": 0,
            "message": "可排版节点不足 2 个，未作变更",
        })));
    }

    Ok(ToolOutput::with_mutation(
        json!({ "batchId": batch_id, "boardId": p.board_id, "arrangedCount": arranged_count }),
        MutationNotice {
            batch_id,
            scopes: vec!["board".into()],
            board_id: Some(p.board_id),
            asset_ids: Vec::new(),
        },
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UndoBatchArgs {
    batch_id: String,
}

pub fn undo_action_batch(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Organize)?;
    let db_path = ctx.require_writable_db()?;
    let p: UndoBatchArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("undo_action_batch 参数错误: {e}")))?;
    require_strict_approval(
        ctx,
        AgentPermissionTier::Organize,
        "撤销历史操作批次",
        format!("来自 {}：回滚操作批次 {}", ctx.client_name, p.batch_id),
        1,
        "high",
        vec![p.batch_id.clone()],
    )?;

    let (undone_ops, summary, scopes, board_id, asset_ids) = pool::with_rw(db_path, |db| {
        let Some((batch, ops)) = ai_audit::load_batch_with_ops(db.conn(), &p.batch_id)? else {
            return Err(MiaoError::AssetNotFound(format!("未找到操作批次 {}", p.batch_id)));
        };
        if batch.status == "undone" {
            return Err(MiaoError::InvalidArgs(format!("批次 {} 已被撤销", p.batch_id)));
        }

        let mut scope_set = HashSet::new();
        let mut board_touched = None;
        let mut assets_touched = Vec::new();
        let mut undone = 0usize;

        // 阶段 1（SQLite SAVEPOINT 之外）：执行涉及磁盘的物理重命名回滚并记录补偿表；
        // 避免磁盘重命名与 SQLite SAVEPOINT 回滚产生 DB/磁盘状态脱节，且绝不吞错将失败批次标为 undone。
        let mut applied_renames: Vec<(String, String)> = Vec::new();
        for op in ops.iter().rev().filter(|o| o.op_type == "asset_rename") {
            let Some(old_name) = op
                .before_json
                .get("fileName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let current_name = asset_detail::asset_detail(db.conn(), &op.target_id)?
                .map(|d| d.file_name)
                .unwrap_or_default();
            let rep = asset_ctx::rename_assets(
                db.conn(),
                std::slice::from_ref(&op.target_id),
                false,
                old_name,
                "",
                1,
            );
            let failed_msg = match rep {
                Ok(r) if r.renamed > 0 && r.errors.is_empty() => {
                    if !current_name.is_empty() {
                        applied_renames.push((op.target_id.clone(), current_name));
                    }
                    scope_set.insert("assets".to_string());
                    assets_touched.push(op.target_id.clone());
                    undone += 1;
                    None
                }
                Ok(r) => Some(if r.errors.is_empty() {
                    "目标素材不存在或未发生重命名".to_string()
                } else {
                    r.errors.join("; ")
                }),
                Err(e) => Some(e.to_string()),
            };
            if let Some(msg) = failed_msg {
                for (done_id, prev_name) in applied_renames.into_iter().rev() {
                    let _ = asset_ctx::rename_assets(db.conn(), &[done_id], false, &prev_name, "", 1);
                }
                return Err(MiaoError::IoPermission(format!(
                    "撤销素材 {} 物理重命名失败（已补偿还原先前重命名）: {msg}",
                    op.target_id
                )));
            }
        }

        // 阶段 2：纯 SQLite 回滚放入单一 SAVEPOINT（按操作逆序 seq DESC），失败时连同阶段 1 物理重命名一并补偿回滚
        let mut pending_empty_dirs: Vec<std::path::PathBuf> = Vec::new();
        db.conn().execute_batch("SAVEPOINT undo_action_batch;")?;
        let run_res: MiaoResult<()> = (|| {
            for op in ops.iter().rev() {
            match op.op_type.as_str() {
                "asset_rename" => {}
                "asset_meta_patch" => {
                    let rating = op.before_json.get("rating").and_then(Value::as_i64);
                    let note = op.before_json.get("note").and_then(Value::as_str).map(str::to_string);
                    let source_url =
                        op.before_json.get("sourceUrl").and_then(Value::as_str).map(str::to_string);
                    let want_tags: Vec<String> = op
                        .before_json
                        .get("tags")
                        .and_then(Value::as_array)
                        .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_string).collect())
                        .unwrap_or_default();

                    if let Some(cur) = asset_detail::asset_detail(db.conn(), &op.target_id)? {
                        let cur_tags: HashSet<String> =
                            cur.tags.iter().map(|t| t.name.clone()).collect();
                        let want_set: HashSet<String> = want_tags.iter().cloned().collect();
                        let add_tags: Vec<String> =
                            want_tags.iter().filter(|t| !cur_tags.contains(*t)).cloned().collect();
                        let remove_tags: Vec<String> =
                            cur_tags.iter().filter(|t| !want_set.contains(*t)).cloned().collect();
                        let patch = AssetMetaPatch {
                            rating,
                            note,
                            source_url,
                            add_tags,
                            remove_tags,
                        };
                        asset_detail::update_meta(
                            db.conn_mut(),
                            std::slice::from_ref(&op.target_id),
                            &patch,
                        )?;
                    }
                    scope_set.insert("assets".to_string());
                    scope_set.insert("tags".to_string());
                    assets_touched.push(op.target_id.clone());
                    undone += 1;
                }
                "asset_custom_meta" => {
                    if let Some(ns) = op.before_json.get("namespace").and_then(Value::as_str) {
                        let mut to_restore = Vec::new();
                        let mut to_delete = Vec::new();
                        if let Some(arr) = op.before_json.get("entries").and_then(Value::as_array) {
                            for item in arr {
                                let Some(k) = item.get("key").and_then(Value::as_str) else { continue };
                                if item.get("exists").and_then(Value::as_bool).unwrap_or(false) {
                                    to_restore.push(PluginMetaUpsert {
                                        meta_key: k.to_string(),
                                        meta_value: item
                                            .get("value")
                                            .and_then(Value::as_str)
                                            .unwrap_or("")
                                            .to_string(),
                                        num_value: item.get("numValue").and_then(Value::as_f64),
                                    });
                                } else {
                                    to_delete.push(k.to_string());
                                }
                            }
                        }
                        if !to_delete.is_empty() {
                            plugin_store::meta_delete_for_asset(
                                db.conn_mut(),
                                ns,
                                &op.target_id,
                                Some(&to_delete),
                            )?;
                        }
                        if !to_restore.is_empty() {
                            plugin_store::meta_set_batch(
                                db.conn_mut(),
                                ns,
                                &op.target_id,
                                &to_restore,
                            )?;
                        }
                    }
                    scope_set.insert("assets".to_string());
                    assets_touched.push(op.target_id.clone());
                    undone += 1;
                }
                "folder_create" => {
                    if let Ok(Some(dir)) = crate::db::indexed_fs::resolve_indexed_folder_disk_dir(
                        db.conn(),
                        db_path,
                        &op.target_id,
                    ) {
                        pending_empty_dirs.push(dir);
                    }
                    let _ = folders::delete(db.conn(), &op.target_id);
                    scope_set.insert("folders".to_string());
                    undone += 1;
                }
                "asset_folder_assign" => {
                    let prev: Vec<String> = op
                        .before_json
                        .get("folderIds")
                        .and_then(Value::as_array)
                        .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_string).collect())
                        .unwrap_or_default();
                    asset_ops::assign_folders(
                        db.conn_mut(),
                        std::slice::from_ref(&op.target_id),
                        &prev,
                        AssignMode::Replace,
                    )?;
                    scope_set.insert("assets".to_string());
                    scope_set.insert("folders".to_string());
                    assets_touched.push(op.target_id.clone());
                    undone += 1;
                }
                "smart_folder_create" => {
                    let _ = smart_folders::delete(db.conn(), &op.target_id);
                    scope_set.insert("smartFolders".to_string());
                    undone += 1;
                }
                "smart_folder_update" => {
                    if let (Some(name), Some(qt)) = (
                        op.before_json.get("name").and_then(Value::as_str),
                        op.before_json.get("queryText").and_then(Value::as_str),
                    ) {
                        smart_folders::rename(db.conn(), &op.target_id, name)?;
                        smart_folders::update_query(db.conn(), &op.target_id, qt)?;
                    }
                    scope_set.insert("smartFolders".to_string());
                    undone += 1;
                }
                "annotation_create" => {
                    let _ = annotations::delete_annotation(db.conn(), &op.target_id);
                    scope_set.insert("annotations".to_string());
                    scope_set.insert("assets".to_string());
                    undone += 1;
                }
                "board_create" => {
                    let _ = board::delete_board(db.conn_mut(), &op.target_id);
                    scope_set.insert("board".to_string());
                    board_touched = Some(op.target_id.clone());
                    undone += 1;
                }
                "board_nodes_snapshot" => {
                    restore_board_nodes_snapshot(db.conn_mut(), &op.target_id, &op.before_json)?;
                    scope_set.insert("board".to_string());
                    board_touched = Some(op.target_id.clone());
                    undone += 1;
                }
                "stack_create" => {
                    if op.before_json.get("stacks").is_some() {
                        stacks::restore_stacks_snapshot(
                            db.conn(),
                            &op.before_json,
                            Some(&op.target_id),
                        )?;
                    } else {
                        stacks::dissolve_stack(db.conn(), &op.target_id)?;
                    }
                    scope_set.insert("assets".to_string());
                    undone += 1;
                }
                "stack_add" => {
                    if op.before_json.get("stacks").is_some() {
                        stacks::restore_stacks_snapshot(db.conn(), &op.before_json, None)?;
                    } else {
                        let added_ids: Vec<String> = op
                            .after_json
                            .get("assetIds")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter().filter_map(Value::as_str).map(str::to_string).collect()
                            })
                            .unwrap_or_default();
                        if !added_ids.is_empty() {
                            stacks::remove_assets_from_stacks(db.conn(), &added_ids)?;
                            assets_touched.extend(added_ids);
                        }
                    }
                    scope_set.insert("assets".to_string());
                    undone += 1;
                }
                "stack_remove" | "stack_dissolve" => {
                    stacks::restore_stacks_snapshot(db.conn(), &op.before_json, None)?;
                    scope_set.insert("assets".to_string());
                    undone += 1;
                }
                "stack_cover_update" | "stack_set_cover" => {
                    if op.before_json.get("stacks").is_some() {
                        stacks::restore_stacks_snapshot(db.conn(), &op.before_json, None)?;
                    } else if let Some(prev_cover) = op
                        .before_json
                        .get("coverAssetId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        let _ = stacks::set_stack_cover(db.conn(), &op.target_id, prev_cover)?;
                    }
                    scope_set.insert("assets".to_string());
                    undone += 1;
                }
                "provenance_update" => {
                    let prev_str = op
                        .before_json
                        .get("provenanceType")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    let prev_prov = crate::db::ai_meta::ProvenanceType::parse(prev_str)
                        .unwrap_or(crate::db::ai_meta::ProvenanceType::Unknown);
                    crate::db::ai_meta::set_provenance_type(db.conn(), &op.target_id, prev_prov)?;
                    scope_set.insert("assets".to_string());
                    assets_touched.push(op.target_id.clone());
                    undone += 1;
                }
                "reference_pack_create" => {
                    crate::db::reference_packs::delete_pack(db.conn(), &op.target_id)?;
                    scope_set.insert("reference_packs".to_string());
                    undone += 1;
                }
                _ => {}
            }
            }

            ai_audit::mark_batch_undone(db.conn(), &p.batch_id)?;
            Ok(())
        })();

        match run_res {
            Ok(()) => {
                db.conn().execute_batch("RELEASE SAVEPOINT undo_action_batch;")?;
                for dir in pending_empty_dirs {
                    crate::watcher::suppress_path(&dir);
                    let _ = std::fs::remove_dir(&dir);
                }
            }
            Err(e) => {
                let _ = db
                    .conn()
                    .execute_batch("ROLLBACK TO SAVEPOINT undo_action_batch; RELEASE SAVEPOINT undo_action_batch;");
                for (done_id, prev_name) in applied_renames.into_iter().rev() {
                    let _ = asset_ctx::rename_assets(db.conn(), &[done_id], false, &prev_name, "", 1);
                }
                return Err(e);
            }
        }
        let scopes: Vec<String> = scope_set.into_iter().collect();
        Ok((undone, batch.summary, scopes, board_touched, assets_touched))
    })?;

    Ok(ToolOutput::with_mutation(
        json!({
            "batchId": p.batch_id,
            "undoneOps": undone_ops,
            "summary": format!("已撤销：{}", summary),
        }),
        MutationNotice {
            batch_id: p.batch_id,
            scopes,
            board_id,
            asset_ids,
        },
    ))
}

fn snapshot_board_nodes(nodes: &[BoardNode]) -> Value {
    let arr: Vec<Value> = nodes
        .iter()
        .map(|n| {
            json!({
                "id": n.id,
                "parentId": n.parent_id,
                "nodeType": n.node_type.as_str(),
                "assetId": n.asset_id,
                "x": n.x,
                "y": n.y,
                "width": n.width,
                "height": n.height,
                "rotation": n.rotation,
                "zIndex": n.z_index,
                "propsJson": n.props_json,
            })
        })
        .collect();
    json!({ "nodes": arr })
}

fn restore_board_nodes_snapshot(
    conn: &mut rusqlite::Connection,
    board_id: &str,
    snapshot: &Value,
) -> MiaoResult<()> {
    let (_meta, cur_nodes) = board::load_board(conn, board_id)?;
    let want_arr = snapshot
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| MiaoError::InvalidArgs("无效的白板回滚快照".into()))?;
    let mut want_ids = HashSet::new();
    let mut upserts = Vec::with_capacity(want_arr.len());

    for item in want_arr {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| MiaoError::InvalidArgs("快照节点缺少 id".into()))?
            .to_string();
        want_ids.insert(id.clone());
        let node_type = item
            .get("nodeType")
            .and_then(Value::as_str)
            .map(BoardNodeType::parse)
            .transpose()?;
        let resolved_asset_id = match item.get("assetId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            Some(aid) => conn
                .query_row("SELECT 1 FROM assets WHERE id = ?1 LIMIT 1", [aid], |_| Ok(true))
                .optional()?
                .map(|_| aid.to_string()),
            None => None,
        };
        upserts.push(BoardNodeUpsert {
            id,
            parent_id: Some(item.get("parentId").and_then(Value::as_str).map(str::to_string)),
            node_type,
            asset_id: Some(resolved_asset_id),
            x: item.get("x").and_then(Value::as_f64),
            y: item.get("y").and_then(Value::as_f64),
            width: item.get("width").and_then(Value::as_f64),
            height: item.get("height").and_then(Value::as_f64),
            rotation: item.get("rotation").and_then(Value::as_f64),
            z_index: item.get("zIndex").and_then(Value::as_str).map(str::to_string),
            props_json: item.get("propsJson").and_then(Value::as_str).map(str::to_string),
        });
    }

    let delete_ids: Vec<String> =
        cur_nodes.into_iter().filter(|n| !want_ids.contains(&n.id)).map(|n| n.id).collect();
    board::commit_patch(
        conn,
        board_id,
        &BoardPatch { upserts, delete_ids, ..Default::default() },
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManageStackArgs {
    action: String,
    #[serde(default)]
    stack_id: Option<String>,
    #[serde(default)]
    asset_ids: Vec<String>,
    #[serde(default)]
    cover_asset_id: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    title: Option<String>,
}

pub fn manage_asset_stack(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Organize)?;
    let db_path = ctx.require_writable_db()?;
    let p: ManageStackArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("manage_asset_stack 参数错误: {e}")))?;
    require_strict_approval(
        ctx,
        AgentPermissionTier::Organize,
        "调整素材叠放分组",
        format!("来自 {}：执行叠放操作 {}（涉及 {} 项素材）", ctx.client_name, p.action, p.asset_ids.len()),
        p.asset_ids.len().max(1),
        if p.action.eq_ignore_ascii_case("dissolve") { "high" } else { "medium" },
        p.asset_ids.iter().take(5).cloned().collect(),
    )?;

    let (batch_id, result_json, affected_ids) = pool::with_rw(db_path, |db| {
        let conn = db.conn();
        let (mut res_val, affected, op, summary) = match p.action.trim().to_ascii_lowercase().as_str() {
            "create" => {
                let kind = crate::db::stacks::StackKind::parse(p.kind.as_deref().unwrap_or("manual"))?;
                let before_snap =
                    crate::db::stacks::snapshot_stacks_for_mutation(conn, &[], &p.asset_ids)?;
                let info = crate::db::stacks::create_stack(
                    conn,
                    kind,
                    p.title.as_deref().unwrap_or(""),
                    &p.asset_ids,
                    p.cover_asset_id.as_deref(),
                )?;
                let op = NewActionOp {
                    op_type: "stack_create".into(),
                    target_id: info.id.clone(),
                    before_json: before_snap,
                    after_json: json!({ "assetIds": p.asset_ids, "title": info.title }),
                };
                (
                    json!({ "stack": info }),
                    p.asset_ids.clone(),
                    op,
                    format!("创建素材叠放分组（{} 项素材）", p.asset_ids.len()),
                )
            }
            "add" => {
                let sid = p.stack_id.as_deref().filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| MiaoError::InvalidArgs("add 操作缺少 stackId".into()))?;
                let before_snap =
                    crate::db::stacks::snapshot_stacks_for_mutation(conn, &[sid], &p.asset_ids)?;
                let info = crate::db::stacks::add_assets_to_stack(conn, sid, &p.asset_ids)?;
                let op = NewActionOp {
                    op_type: "stack_add".into(),
                    target_id: sid.to_string(),
                    before_json: before_snap,
                    after_json: json!({ "assetIds": p.asset_ids }),
                };
                (
                    json!({ "stack": info }),
                    p.asset_ids.clone(),
                    op,
                    format!("向叠放分组 {} 添加 {} 项素材", sid, p.asset_ids.len()),
                )
            }
            "remove" => {
                let explicit: Vec<&str> = p
                    .stack_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .into_iter()
                    .collect();
                let before_snap = crate::db::stacks::snapshot_stacks_for_mutation(
                    conn,
                    &explicit,
                    &p.asset_ids,
                )?;
                let removed = crate::db::stacks::remove_assets_from_stacks(conn, &p.asset_ids)?;
                let op = NewActionOp {
                    op_type: "stack_remove".into(),
                    target_id: p.stack_id.clone().unwrap_or_else(|| "batch".into()),
                    before_json: before_snap,
                    after_json: json!({ "removed": removed }),
                };
                (
                    json!({ "removed": removed }),
                    p.asset_ids.clone(),
                    op,
                    format!("从叠放分组移除 {} 项素材", removed),
                )
            }
            "dissolve" => {
                let sid = p.stack_id.as_deref().filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| MiaoError::InvalidArgs("dissolve 操作缺少 stackId".into()))?;
                let before_snap =
                    crate::db::stacks::snapshot_stacks_for_mutation(conn, &[sid], &[])?;
                let dissolved = crate::db::stacks::dissolve_stack(conn, sid)?;
                let op = NewActionOp {
                    op_type: "stack_dissolve".into(),
                    target_id: sid.to_string(),
                    before_json: before_snap,
                    after_json: json!({ "dissolved": dissolved }),
                };
                (
                    json!({ "dissolved": dissolved }),
                    Vec::new(),
                    op,
                    format!("解散叠放分组 {sid}"),
                )
            }
            "set_cover" | "setcover" => {
                let sid = p.stack_id.as_deref().filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| MiaoError::InvalidArgs("set_cover 操作缺少 stackId".into()))?;
                let cid = p.cover_asset_id.as_deref().filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| MiaoError::InvalidArgs("set_cover 操作缺少 coverAssetId".into()))?;
                let before_snap =
                    crate::db::stacks::snapshot_stacks_for_mutation(conn, &[sid], &[])?;
                let info = crate::db::stacks::set_stack_cover(conn, sid, cid)?;
                let op = NewActionOp {
                    op_type: "stack_set_cover".into(),
                    target_id: sid.to_string(),
                    before_json: before_snap,
                    after_json: json!({ "coverAssetId": cid }),
                };
                (
                    json!({ "stack": info }),
                    vec![cid.to_string()],
                    op,
                    format!("设置叠放分组 {sid} 封面"),
                )
            }
            other => return Err(MiaoError::InvalidArgs(format!("未知叠放操作: {other}"))),
        };
        let bid = ai_audit::record_batch(
            conn,
            ctx.source,
            ctx.client_name,
            &summary,
            affected.len().max(1),
            &[op],
        )?;
        if let Some(obj) = res_val.as_object_mut() {
            obj.insert("batchId".into(), Value::String(bid.clone()));
        }
        Ok((bid, res_val, affected))
    })?;

    Ok(ToolOutput::with_mutation(
        result_json,
        MutationNotice {
            batch_id,
            scopes: vec!["assets".into()],
            board_id: None,
            asset_ids: affected_ids,
        },
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetProvenanceArgs {
    asset_id: String,
    provenance_type: String,
}

pub fn set_asset_provenance(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Organize)?;
    let db_path = ctx.require_writable_db()?;
    let p: SetProvenanceArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("set_asset_provenance 参数错误: {e}")))?;
    let prov = crate::db::ai_meta::ProvenanceType::parse(&p.provenance_type)?;
    require_strict_approval(
        ctx,
        AgentPermissionTier::Organize,
        "修改素材溯源标记",
        format!("来自 {}：将素材 {} 溯源标记改为 {}", ctx.client_name, p.asset_id, prov.as_str()),
        1,
        "medium",
        vec![p.asset_id.clone()],
    )?;
    let batch_id = pool::with_rw(db_path, |db| {
        let prev = crate::db::ai_meta::get_ai_metadata(db.conn(), &p.asset_id)?
            .map(|m| m.provenance_type)
            .unwrap_or(crate::db::ai_meta::ProvenanceType::Unknown);
        crate::db::ai_meta::set_provenance_type(db.conn(), &p.asset_id, prov)?;
        let op = NewActionOp {
            op_type: "provenance_update".into(),
            target_id: p.asset_id.clone(),
            before_json: json!({ "provenanceType": prev.as_str() }),
            after_json: json!({ "provenanceType": prov.as_str() }),
        };
        ai_audit::record_batch(
            db.conn(),
            ctx.source,
            ctx.client_name,
            &format!("修改素材 {} 溯源标记为 {}", p.asset_id, prov.as_str()),
            1,
            &[op],
        )
    })?;
    Ok(ToolOutput::with_mutation(
        json!({ "batchId": batch_id, "assetId": p.asset_id, "provenanceType": prov.as_str() }),
        MutationNotice {
            batch_id,
            scopes: vec!["assets".into()],
            board_id: None,
            asset_ids: vec![p.asset_id],
        },
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProposeBatchOrganizeArgs {
    #[serde(default)]
    title: String,
    #[serde(default)]
    summary: String,
    ops: Vec<ProposalOpInput>,
}

/// E3 核心工具：生成持久化 Diff 预览提案并唤醒桌面端审批弹窗。
pub fn propose_batch_organize(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Organize)?;
    let db_path = ctx.require_writable_db()?;
    let p: ProposeBatchOrganizeArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("propose_batch_organize 参数错误: {e}")))?;

    let prop = pool::with_rw(db_path, |db| {
        proposals::create_proposal(
            db.conn(),
            ctx.read_only,
            ctx.source,
            ctx.client_name,
            &p.title,
            &p.summary,
            &p.ops,
        )
    })?;

    let notice = ProposalNotice {
        proposal_id: prop.id.clone(),
        source: prop.source.as_str().to_string(),
        client_name: prop.client_name.clone(),
        title: prop.title.clone(),
        summary: prop.summary.clone(),
        affected_count: prop.affected_count,
    };

    Ok(ToolOutput::with_proposal(
        json!({
            "status": "pending_approval",
            "proposalId": prop.id,
            "proposal": prop,
            "desktopOnline": ctx.ui_context.desktop_online,
        }),
        notice,
    ))
}

pub fn create_reference_pack(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Organize)?;
    let db_path = ctx.require_writable_db()?;
    let input: crate::db::reference_packs::ReferencePackUpsert = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("create_reference_pack 参数错误: {e}")))?;
    require_strict_approval(
        ctx,
        AgentPermissionTier::Organize,
        "创建参考包",
        format!("来自 {}：创建参考包「{}」（{} 项素材）", ctx.client_name, input.name, input.items.len()),
        input.items.len().max(1),
        "medium",
        vec![input.name.clone()],
    )?;

    let (batch_id, detail) = pool::with_rw(db_path, |db| {
        let source_bid = input
            .source_board_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let detail = if let (true, Some(bid)) = (input.items.is_empty(), source_bid) {
            let custom = (!input.name.trim().is_empty()).then_some(input.name.as_str());
            crate::db::reference_packs::create_or_sync_from_board_frame(
                db.conn(),
                bid,
                input.source_frame_id.as_deref(),
                custom,
            )?
        } else {
            crate::db::reference_packs::create_pack(db.conn(), &input)?
        };
        let op = NewActionOp {
            op_type: "reference_pack_create".into(),
            target_id: detail.pack.id.clone(),
            before_json: Value::Null,
            after_json: json!({ "name": detail.pack.name, "itemCount": detail.items.len() }),
        };
        let bid = ai_audit::record_batch(
            db.conn(),
            ctx.source,
            ctx.client_name,
            &format!("创建参考包「{}」（{} 项素材）", detail.pack.name, detail.items.len()),
            detail.items.len().max(1),
            &[op],
        )?;
        Ok((bid, detail))
    })?;

    let mut payload = serde_json::to_value(&detail).unwrap_or_else(|_| json!({}));
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("batchId".into(), Value::String(batch_id.clone()));
    }
    Ok(ToolOutput::with_mutation(
        payload,
        MutationNotice {
            batch_id,
            scopes: vec!["reference_packs".into()],
            board_id: detail.pack.source_board_id.clone(),
            asset_ids: detail.items.iter().map(|i| i.asset_id.clone()).collect(),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_tools::{PermissionConfig, UiContextSnapshot};
    use crate::db::{LibrarySession, OpenOptions};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tempfile::TempDir;

    fn setup_test_library() -> (TempDir, std::path::PathBuf) {
        let tmp = TempDir::new().unwrap();
        let lib_dir = tmp.path().join("lib");
        std::fs::create_dir_all(&lib_dir).unwrap();
        let session = LibrarySession::open(OpenOptions::new(&lib_dir)).unwrap();
        let db_path = session.db_path().to_path_buf();
        let conn = session.db().conn();
        conn.execute(
            "INSERT INTO library_roots (id, name, root_path, mode, is_offline, created_at, updated_at)
             VALUES ('r1', '主库', ?1, 'managed', 0, 1, 1)",
            [lib_dir.to_string_lossy().as_ref()],
        )
        .unwrap();
        for (aid, name) in [("a1", "one.png"), ("a2", "two.png")] {
            conn.execute(
                "INSERT INTO assets (id, root_id, file_name, rel_path, ext, file_size, file_hash, natural_width, natural_height, aspect_ratio, hdr_type, mtime_ms, imported_at, updated_at)
                 VALUES (?1, 'r1', ?2, ?2, 'png', 100, ?1, 64, 64, 1.0, 'none', 1, 1, 1)",
                rusqlite::params![aid, name],
            )
            .unwrap();
        }
        session.close().unwrap();
        (tmp, db_path)
    }

    #[test]
    fn mutate_board_nodes_enforces_batch_threshold_in_trust_mode() {
        let (_tmp, db_path) = setup_test_library();
        let board_id = pool::with_rw(&db_path, |db| {
            Ok(board::create_board(db.conn(), "TestBoard", None, None)?.id)
        })
        .unwrap();

        let confirm_hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&confirm_hits);
        let perms = PermissionConfig {
            approval_mode: "trust".into(),
            max_batch_items_without_confirm: 1,
            ..PermissionConfig::default()
        };
        let ui = UiContextSnapshot {
            desktop_online: true,
            ..UiContextSnapshot::default()
        };
        let ctx = ToolContext {
            db_path: Some(&db_path),
            read_only: false,
            source: ActionSource::Sidebar,
            client_name: "Test",
            permissions: &perms,
            ui_context: &ui,
            confirm_hook: Some(Arc::new(move |_| {
                hits_clone.fetch_add(1, Ordering::SeqCst);
                Ok(false) // 用户拒绝批量编排
            })),
            write_guard: None,
        };

        let res = mutate_board_nodes(
            &ctx,
            json!({
                "boardId": board_id,
                "upserts": [
                    { "nodeType": "text", "x": 0.0, "y": 0.0, "width": 100.0, "height": 50.0 },
                    { "nodeType": "text", "x": 120.0, "y": 0.0, "width": 100.0, "height": 50.0 }
                ]
            }),
        );
        assert!(res.is_err(), "trust 模式下超阈值批量编排被用户拒绝时必须中止");
        assert_eq!(confirm_hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn stack_provenance_and_ref_pack_record_audit_batches_and_undo_cleanly() {
        let (_tmp, db_path) = setup_test_library();
        let perms = PermissionConfig {
            approval_mode: "trust".into(),
            ..PermissionConfig::default()
        };
        let ui = UiContextSnapshot {
            desktop_online: true,
            ..UiContextSnapshot::default()
        };
        let ctx = ToolContext {
            db_path: Some(&db_path),
            read_only: false,
            source: ActionSource::Sidebar,
            client_name: "Test",
            permissions: &perms,
            ui_context: &ui,
            confirm_hook: None,
            write_guard: None,
        };

        // 1. 溯源标记 -> 记录 batch_id -> 撤销恢复为 unknown
        let prov_out = set_asset_provenance(
            &ctx,
            json!({ "assetId": "a1", "provenanceType": "ai_generated" }),
        )
        .unwrap();
        let prov_bid = prov_out.mutation.as_ref().unwrap().batch_id.clone();
        assert!(!prov_bid.is_empty());
        undo_action_batch(&ctx, json!({ "batchId": prov_bid })).unwrap();
        let restored = pool::with_ro(&db_path, |db| {
            crate::db::ai_meta::get_ai_metadata(db.conn(), "a1")
        })
        .unwrap()
        .unwrap();
        assert_eq!(restored.provenance_type, crate::db::ai_meta::ProvenanceType::Unknown);

        // 2. 创建叠放 -> 记录 batch_id -> 撤销解散
        let stack_out = manage_asset_stack(
            &ctx,
            json!({ "action": "create", "title": "组1", "assetIds": ["a1", "a2"] }),
        )
        .unwrap();
        let stack_bid = stack_out.mutation.as_ref().unwrap().batch_id.clone();
        assert!(!stack_bid.is_empty());
        undo_action_batch(&ctx, json!({ "batchId": stack_bid })).unwrap();
        let stack_count: i64 = pool::with_ro(&db_path, |db| {
            Ok(db.conn().query_row("SELECT COUNT(*) FROM asset_stacks", [], |r| r.get(0))?)
        })
        .unwrap();
        assert_eq!(stack_count, 0);

        // 3. 创建参考包 -> 记录 batch_id -> 撤销删除
        let pack_out = create_reference_pack(
            &ctx,
            json!({
                "name": "测试参考包",
                "items": [{ "assetId": "a1", "role": "style" }]
            }),
        )
        .unwrap();
        let pack_bid = pack_out.mutation.as_ref().unwrap().batch_id.clone();
        assert!(!pack_bid.is_empty());
        undo_action_batch(&ctx, json!({ "batchId": pack_bid })).unwrap();
        let pack_count: i64 = pool::with_ro(&db_path, |db| {
            Ok(db.conn().query_row("SELECT COUNT(*) FROM reference_packs", [], |r| r.get(0))?)
        })
        .unwrap();
        assert_eq!(pack_count, 0);
    }

    #[test]
    fn undo_action_batch_does_not_mark_undone_when_disk_rename_fails() {
        let (tmp, db_path) = setup_test_library();
        let lib_dir = tmp.path().join("lib");
        // 索引库模式下物理重命名遇到已占用目标文件时必须报错且不误标 undone
        pool::with_rw(&db_path, |db| {
            db.conn().execute("UPDATE library_roots SET mode = 'indexed' WHERE id = 'r1'", [])?;
            Ok(())
        })
        .unwrap();
        // 同时创建源文件 one.png 与已占用的目标冲突文件 orig.png，触发真实物理重命名失败
        std::fs::write(lib_dir.join("one.png"), b"source-bytes").unwrap();
        std::fs::write(lib_dir.join("orig.png"), b"collision-bytes").unwrap();
        let bid = pool::with_rw(&db_path, |db| {
            ai_audit::record_batch(
                db.conn(),
                ActionSource::Sidebar,
                "Test",
                "重命名测试",
                1,
                &[NewActionOp {
                    op_type: "asset_rename".into(),
                    target_id: "a1".into(),
                    before_json: json!({ "fileName": "orig.png" }),
                    after_json: json!({ "fileName": "one.png" }),
                }],
            )
        })
        .unwrap();

        let perms = PermissionConfig {
            approval_mode: "trust".into(),
            ..PermissionConfig::default()
        };
        let ui = UiContextSnapshot {
            desktop_online: true,
            ..UiContextSnapshot::default()
        };
        let ctx = ToolContext {
            db_path: Some(&db_path),
            read_only: false,
            source: ActionSource::Sidebar,
            client_name: "Test",
            permissions: &perms,
            ui_context: &ui,
            confirm_hook: None,
            write_guard: None,
        };

        // 目标文件名 orig.png 已占用，物理重命名必须报错，且批次状态保持 active（不得误标 undone）
        assert!(undo_action_batch(&ctx, json!({ "batchId": bid })).is_err());
        assert_eq!(std::fs::read(lib_dir.join("one.png")).unwrap(), b"source-bytes");
        assert_eq!(std::fs::read(lib_dir.join("orig.png")).unwrap(), b"collision-bytes");
        let (batch, _) = pool::with_ro(&db_path, |db| ai_audit::load_batch_with_ops(db.conn(), &bid))
            .unwrap()
            .unwrap();
        assert_ne!(batch.status, "undone");
    }

    #[test]
    fn undo_restores_stack_dissolve_remove_and_cleans_indexed_empty_folder_and_managed_rename_keeps_cas() {
        let (tmp, db_path) = setup_test_library();
        let lib_dir = tmp.path().join("lib");
        let perms = PermissionConfig {
            approval_mode: "trust".into(),
            ..PermissionConfig::default()
        };
        let ui = UiContextSnapshot {
            desktop_online: true,
            ..UiContextSnapshot::default()
        };
        let ctx = ToolContext {
            db_path: Some(&db_path),
            read_only: false,
            source: ActionSource::Sidebar,
            client_name: "Test",
            permissions: &perms,
            ui_context: &ui,
            confirm_hook: None,
            write_guard: None,
        };

        // 1) [P1-10] 托管库含点号单图重命名：保留 .png 扩展名与 CAS 物理路径，同桶不同资产改同名不冲突
        std::fs::write(lib_dir.join("one.png"), b"cas1").unwrap();
        std::fs::write(lib_dir.join("two.png"), b"cas2").unwrap();
        pool::with_rw(&db_path, |db| {
            let r1 = asset_ctx::rename_assets(db.conn(), &["a1".into()], false, "角色设定 v1.2", "", 1)?;
            assert_eq!(r1.renamed, 1);
            assert_eq!(r1.items[0].file_name, "角色设定 v1.2.png");
            assert_eq!(r1.items[0].ext, "png");
            let r2 = asset_ctx::rename_assets(db.conn(), &["a2".into()], false, "角色设定 v1.2", "", 1)?;
            assert_eq!(r2.renamed, 1, "托管库同桶不同素材逻辑重命名为同名不得报磁盘文件冲突");
            let rel1: String = db.conn().query_row("SELECT rel_path FROM assets WHERE id = 'a1'", [], |r| r.get(0))?;
            assert_eq!(rel1, "one.png", "托管库物理路径必须保持不变");
            Ok(())
        })
        .unwrap();

        // 2) [P2-21] 素材叠 remove（触发 2 图叠自动解散）与 dissolve 的撤销均须完整恢复原叠
        let created = manage_asset_stack(
            &ctx,
            json!({ "action": "create", "title": "精选组", "assetIds": ["a1", "a2"], "coverAssetId": "a2" }),
        )
        .unwrap();
        let stack_id = created.data["stack"]["id"].as_str().unwrap().to_string();

        let rem_out = manage_asset_stack(
            &ctx,
            json!({ "action": "remove", "stackId": stack_id, "assetIds": ["a2"] }),
        )
        .unwrap();
        let rem_bid = rem_out.mutation.unwrap().batch_id;
        undo_action_batch(&ctx, json!({ "batchId": rem_bid })).unwrap();
        let restored = pool::with_ro(&db_path, |db| stacks::get_stack_info(db.conn(), &stack_id))
            .unwrap()
            .expect("撤销 stack_remove 后已解散的 2 图叠必须恢复");
        assert_eq!(restored.title, "精选组");
        assert_eq!(restored.cover_asset_id.as_deref(), Some("a2"));
        assert_eq!(restored.item_count, 2);

        let dis_out = manage_asset_stack(
            &ctx,
            json!({ "action": "dissolve", "stackId": stack_id }),
        )
        .unwrap();
        let dis_bid = dis_out.mutation.unwrap().batch_id;
        undo_action_batch(&ctx, json!({ "batchId": dis_bid })).unwrap();
        let restored2 = pool::with_ro(&db_path, |db| stacks::get_stack_info(db.conn(), &stack_id))
            .unwrap()
            .expect("撤销 stack_dissolve 后素材叠必须完整恢复");
        assert_eq!(restored2.item_count, 2);

        // 3) [P2-21] LocalIndexed 库新建文件夹并撤销时，应同步清理刚创建的空物理目录
        pool::with_rw(&db_path, |db| {
            db.conn().execute("UPDATE library_roots SET mode = 'indexed' WHERE id = 'r1'", [])?;
            crate::db::indexed_fs::persist_library_kind(
                db.conn(),
                crate::db::indexed_fs::LibraryKind::LocalIndexed,
                Some("r1"),
            )?;
            Ok(())
        })
        .unwrap();
        let f_out = create_folder(&ctx, json!({ "name": "临时空目录" })).unwrap();
        assert!(lib_dir.join("临时空目录").is_dir());
        let f_bid = f_out.mutation.unwrap().batch_id;
        undo_action_batch(&ctx, json!({ "batchId": f_bid })).unwrap();
        assert!(
            !lib_dir.join("临时空目录").exists(),
            "索引库撤销新建空文件夹后必须同步移除磁盘空目录，防止扫盘复活"
        );
    }
}
