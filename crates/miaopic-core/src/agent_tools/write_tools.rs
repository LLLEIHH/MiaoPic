//! 统一工具层：受控写操作（标签/备注/扩展元数据/目录/智能文件夹/图钉批注/白板编排）与批次撤销（Undo）。

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::{json, Value};

use crate::board::{
    self, arrange_nodes, ArrangeMode, BoardBgStyle, BoardNode, BoardNodeType, BoardNodeUpsert,
    BoardPatch, NodeGeo,
};
use crate::db::ai_audit::{self, NewActionOp};
use crate::db::asset_detail::{self, AssetMetaPatch};
use crate::db::asset_ops::{self, AssignMode};
use crate::db::ids::new_id;
use crate::db::plugin_store::{self, PluginMetaUpsert};
use crate::db::{annotations, folders, pool, smart_folders};
use crate::error::{MiaoError, MiaoResult};

use super::{AgentPermissionTier, ConfirmRequest, MutationNotice, ToolContext, ToolOutput};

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

    let (batch_id, updated, touched_ids) = pool::with_rw(db_path, |db| {
        let mut ops = Vec::new();
        let mut touched = Vec::new();
        let mut updated_total = 0usize;

        for aid in &p.asset_ids {
            let Some(before) = asset_detail::asset_detail(db.conn(), aid)? else {
                continue;
            };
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
                add_tags: p.add_tags.clone(),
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
        let batch_id = ai_audit::record_batch(
            db.conn(),
            ctx.source,
            ctx.client_name,
            &summary,
            touched.len(),
            &ops,
        )?;
        Ok((batch_id, updated_total, touched))
    })?;

    Ok(ToolOutput::with_mutation(
        json!({ "batchId": batch_id, "updated": updated }),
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

    let (batch_id, folder_val) = pool::with_rw(db_path, |db| {
        let mut f = folders::create(db.conn(), p.parent_id.as_deref(), &p.name)?;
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

        for op in &ops {
            match op.op_type.as_str() {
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
                _ => {}
            }
        }

        ai_audit::mark_batch_undone(db.conn(), &p.batch_id)?;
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
        upserts.push(BoardNodeUpsert {
            id,
            parent_id: Some(item.get("parentId").and_then(Value::as_str).map(str::to_string)),
            node_type,
            asset_id: Some(item.get("assetId").and_then(Value::as_str).map(str::to_string)),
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
