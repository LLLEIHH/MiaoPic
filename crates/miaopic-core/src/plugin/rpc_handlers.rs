//! Sidecar 插件 → 宿主 JSON-RPC 扩展处理器：`library.*` 读写与 `media.*` 处理管线。

use std::fs;
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::db::asset_detail::{self, AssetMetaPatch};
use crate::db::asset_ops::{self, AssignMode};
use crate::db::conn::{Db, OpenMode};
use crate::db::folders;
use crate::db::query::{self, AssetQuery, FolderNode};
use crate::db::tags;
use crate::media::{decode, format as media_format, palette};
use crate::search::{self, SearchRequest};

use super::protocol::{
    RpcRequest, RpcResponse, RPC_ERR_INTERNAL, RPC_ERR_INVALID_PARAMS, RPC_ERR_IO,
    RPC_ERR_NOT_FOUND, RPC_ERR_READ_ONLY,
};
use super::rpc_dispatch::{require_db, require_perm, HostRpcContext};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssetIdsParams {
    asset_ids: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct QueryAssetsParams {
    #[serde(default)]
    query_text: Option<String>,
    #[serde(default)]
    folder_id: Option<String>,
    #[serde(default)]
    tag_ids: Vec<String>,
    #[serde(default)]
    min_rating: Option<i64>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    offset: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateAssetMetaParams {
    asset_ids: Vec<String>,
    #[serde(default)]
    rating: Option<i64>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    add_tags: Vec<String>,
    #[serde(default)]
    remove_tags: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssignFoldersParams {
    asset_ids: Vec<String>,
    #[serde(default)]
    folder_ids: Vec<String>,
    #[serde(default = "default_assign_mode")]
    mode: String,
}

fn default_assign_mode() -> String {
    "add".to_string()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateFolderParams {
    #[serde(default)]
    parent_id: Option<String>,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MediaSourceParams {
    #[serde(default)]
    asset_id: Option<String>,
    #[serde(default)]
    source_path: Option<String>,
}

fn folder_node_to_json(node: &FolderNode) -> Value {
    json!({
        "id": node.id,
        "name": node.name,
        "assetCount": node.asset_count,
        "totalCount": node.total_count,
        "color": node.color,
        "icon": node.icon,
        "children": node.children.iter().map(folder_node_to_json).collect::<Vec<_>>(),
    })
}

pub(super) fn handle_get_asset_details(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "library:read") {
        return resp;
    }
    let db_path = match require_db(ctx, req.id) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let params: AssetIdsParams = match serde_json::from_value(req.params.clone()) {
        Ok(p) => p,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, format!("参数错误: {e}")),
    };
    let db = match Db::open(db_path, OpenMode::ReadOnly) {
        Ok(d) => d,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };
    let mut list = Vec::with_capacity(params.asset_ids.len());
    for id in &params.asset_ids {
        if let Ok(Some(d)) = asset_detail::asset_detail(db.conn(), id) {
            let tag_list: Vec<Value> = d
                .tags
                .iter()
                .map(|t| json!({ "id": t.id, "name": t.name, "color": t.color }))
                .collect();
            let folder_list: Vec<Value> = d
                .folders
                .iter()
                .map(|f| json!({ "id": f.id, "name": f.name }))
                .collect();
            let palette_list: Vec<Value> = d
                .palettes
                .iter()
                .map(|p| {
                    json!({
                        "rank": p.rank,
                        "hex": p.hex,
                        "labL": p.lab_l,
                        "labA": p.lab_a,
                        "labB": p.lab_b,
                        "ratio": p.ratio,
                    })
                })
                .collect();
            list.push(json!({
                "id": d.id,
                "fileName": d.file_name,
                "ext": d.ext,
                "fileHash": d.file_hash,
                "fileSize": d.file_size,
                "naturalWidth": d.natural_width,
                "naturalHeight": d.natural_height,
                "aspectRatio": d.aspect_ratio,
                "colorMode": d.color_mode,
                "bitDepth": d.bit_depth,
                "iccProfile": d.icc_profile,
                "hdrType": d.hdr_type,
                "rating": d.rating,
                "note": d.note,
                "sourceUrl": d.source_url,
                "importedAt": d.imported_at,
                "mtimeMs": d.mtime_ms,
                "rootName": d.root_name,
                "absPath": d.abs_path,
                "isOffline": d.is_offline,
                "tags": tag_list,
                "folders": folder_list,
                "palettes": palette_list,
            }));
        }
    }
    let _ = db.close();
    RpcResponse::ok(req.id, Value::Array(list))
}

pub(super) fn handle_query_assets(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "library:read") {
        return resp;
    }
    let db_path = match require_db(ctx, req.id) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let params: QueryAssetsParams = match serde_json::from_value(req.params.clone()) {
        Ok(p) => p,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, format!("参数错误: {e}")),
    };
    let limit = params.limit.unwrap_or(100).clamp(1, 500);
    let offset = params.offset.unwrap_or(0).max(0);
    let db = match Db::open(db_path, OpenMode::ReadOnly) {
        Ok(d) => d,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };

    let res = if let Some(qt) = params
        .query_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        search::search(
            db.conn(),
            &SearchRequest {
                query_text: qt.to_string(),
                current_folder_id: params.folder_id.filter(|s| !s.is_empty()),
                limit: Some(limit),
                offset: Some(offset),
            },
        )
        .map(|sr| (sr.total, sr.cards))
    } else {
        let q = AssetQuery {
            folder_id: params.folder_id.filter(|s| !s.is_empty()),
            tag_ids: params.tag_ids,
            min_rating: params.min_rating.unwrap_or(0),
            limit: Some(limit),
            offset: Some(offset),
            ..Default::default()
        };
        query::count_assets(db.conn(), &q)
            .and_then(|total| query::query_assets(db.conn(), &q).map(|cards| (total, cards)))
    };
    let _ = db.close();

    match res {
        Ok((total, cards)) => {
            let items: Vec<Value> = cards
                .into_iter()
                .map(|c| {
                    json!({
                        "id": c.id,
                        "fileName": c.file_name,
                        "ext": c.ext,
                        "fileHash": c.file_hash,
                        "naturalWidth": c.natural_width,
                        "naturalHeight": c.natural_height,
                        "aspectRatio": c.aspect_ratio,
                        "rating": c.rating,
                        "note": c.note,
                        "sourceUrl": c.source_url,
                        "absPath": c.abs_path,
                        "isOffline": c.is_offline,
                        "hdrType": c.hdr_type,
                    })
                })
                .collect();
            RpcResponse::ok(req.id, json!({ "total": total, "items": items }))
        }
        Err(e) => RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    }
}

pub(super) fn handle_list_folders(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "library:read") {
        return resp;
    }
    let db_path = match require_db(ctx, req.id) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let db = match Db::open(db_path, OpenMode::ReadOnly) {
        Ok(d) => d,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };
    let res = query::folder_tree(db.conn());
    let _ = db.close();
    match res {
        Ok(tree) => {
            let arr: Vec<Value> = tree.iter().map(folder_node_to_json).collect();
            RpcResponse::ok(req.id, Value::Array(arr))
        }
        Err(e) => RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    }
}

pub(super) fn handle_list_tags(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "library:read") {
        return resp;
    }
    let db_path = match require_db(ctx, req.id) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let db = match Db::open(db_path, OpenMode::ReadOnly) {
        Ok(d) => d,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };
    let res = tags::list_tags(db.conn());
    let _ = db.close();
    match res {
        Ok(list) => {
            let arr: Vec<Value> = list
                .into_iter()
                .map(|t| {
                    json!({
                        "id": t.id,
                        "name": t.name,
                        "groupName": t.group_name,
                        "color": t.color,
                        "assetCount": t.asset_count,
                    })
                })
                .collect();
            RpcResponse::ok(req.id, Value::Array(arr))
        }
        Err(e) => RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    }
}

pub(super) fn handle_update_asset_meta(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "library:write") {
        return resp;
    }
    if ctx.read_only {
        return RpcResponse::err(req.id, RPC_ERR_READ_ONLY, "当前素材库处于只读模式，禁止修改素材属性");
    }
    let db_path = match require_db(ctx, req.id) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let params: UpdateAssetMetaParams = match serde_json::from_value(req.params.clone()) {
        Ok(p) => p,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, format!("参数错误: {e}")),
    };
    let patch = AssetMetaPatch {
        rating: params.rating,
        note: params.note,
        source_url: params.source_url,
        add_tags: params.add_tags,
        remove_tags: params.remove_tags,
    };
    let mut db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };
    let res = asset_detail::update_meta(db.conn_mut(), &params.asset_ids, &patch);
    let _ = db.close();
    match res {
        Ok(updated) => {
            if updated > 0 {
                ctx.mutated_library.set(true);
            }
            RpcResponse::ok(req.id, json!({ "updated": updated }))
        }
        Err(e) => RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    }
}

pub(super) fn handle_assign_folders(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "library:write") {
        return resp;
    }
    if ctx.read_only {
        return RpcResponse::err(req.id, RPC_ERR_READ_ONLY, "当前素材库处于只读模式，禁止修改分组");
    }
    let db_path = match require_db(ctx, req.id) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let params: AssignFoldersParams = match serde_json::from_value(req.params.clone()) {
        Ok(p) => p,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, format!("参数错误: {e}")),
    };
    let mode = match AssignMode::parse(&params.mode) {
        Ok(m) => m,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, e.to_string()),
    };
    let mut db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };
    let res = asset_ops::assign_folders(db.conn_mut(), &params.asset_ids, &params.folder_ids, mode);
    let _ = db.close();
    match res {
        Ok(affected) => {
            if affected > 0 {
                ctx.mutated_library.set(true);
            }
            RpcResponse::ok(req.id, json!({ "affected": affected }))
        }
        Err(e) => RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    }
}

pub(super) fn handle_create_folder(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "library:write") {
        return resp;
    }
    if ctx.read_only {
        return RpcResponse::err(req.id, RPC_ERR_READ_ONLY, "当前素材库处于只读模式，禁止创建文件夹");
    }
    let db_path = match require_db(ctx, req.id) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let params: CreateFolderParams = match serde_json::from_value(req.params.clone()) {
        Ok(p) => p,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, format!("参数错误: {e}")),
    };
    let db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };
    let res = folders::create(
        db.conn(),
        params.parent_id.as_deref().filter(|s| !s.is_empty()),
        &params.name,
    );
    let _ = db.close();
    match res {
        Ok(f) => {
            ctx.mutated_library.set(true);
            RpcResponse::ok(
                req.id,
                json!({
                    "id": f.id,
                    "parentId": f.parent_id,
                    "name": f.name,
                    "path": f.path,
                }),
            )
        }
        Err(e) => RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    }
}

pub(super) fn resolve_media_source(
    ctx: &HostRpcContext<'_>,
    req_id: u64,
    asset_id: Option<&str>,
    source_path: Option<&str>,
) -> Result<PathBuf, RpcResponse> {
    if let Some(aid) = asset_id.map(str::trim).filter(|s| !s.is_empty()) {
        require_perm(ctx, req_id, "library:read")?;
        let db_path = require_db(ctx, req_id)?;
        let db = Db::open(db_path, OpenMode::ReadOnly)
            .map_err(|e| RpcResponse::err(req_id, RPC_ERR_INTERNAL, e.to_string()))?;
        let detail = asset_detail::asset_detail(db.conn(), aid)
            .map_err(|e| RpcResponse::err(req_id, RPC_ERR_INTERNAL, e.to_string()))?;
        let _ = db.close();
        let Some(d) = detail else {
            return Err(RpcResponse::err(req_id, RPC_ERR_NOT_FOUND, format!("未找到素材 {aid}")));
        };
        if d.is_offline {
            return Err(RpcResponse::err(req_id, RPC_ERR_IO, format!("素材 {aid} 所在卷离线")));
        }
        return Ok(PathBuf::from(d.abs_path));
    }
    if let Some(sp) = source_path.map(str::trim).filter(|s| !s.is_empty()) {
        require_perm(ctx, req_id, "fs:read")?;
        return Ok(PathBuf::from(sp));
    }
    Err(RpcResponse::err(
        req_id,
        RPC_ERR_INVALID_PARAMS,
        "必须提供 assetId 或 sourcePath",
    ))
}

pub(super) fn handle_media_probe(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "media:process") {
        return resp;
    }
    let params: MediaSourceParams = match serde_json::from_value(req.params.clone()) {
        Ok(p) => p,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, format!("参数错误: {e}")),
    };
    let path = match resolve_media_source(
        ctx,
        req.id,
        params.asset_id.as_deref(),
        params.source_path.as_deref(),
    ) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_IO, format!("读取文件失败: {e}")),
    };
    let probe = &bytes[..bytes.len().min(media_format::MAGIC_PROBE_LEN)];
    let fmt = match media_format::detect_format(&path, probe) {
        Ok(f) => f,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };
    let decoded = match decode::decode(fmt, &bytes) {
        Ok(d) => d,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };
    RpcResponse::ok(
        req.id,
        json!({
            "format": fmt.ext(),
            "width": decoded.width,
            "height": decoded.height,
            "aspectRatio": decoded.aspect_ratio(),
            "fileSize": bytes.len(),
            "supportsAlpha": fmt.supports_alpha(),
        }),
    )
}

pub(super) fn handle_media_extract_colors(
    ctx: &HostRpcContext<'_>,
    req: &RpcRequest,
) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "media:process") {
        return resp;
    }
    let params: MediaSourceParams = match serde_json::from_value(req.params.clone()) {
        Ok(p) => p,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, format!("参数错误: {e}")),
    };
    let path = match resolve_media_source(
        ctx,
        req.id,
        params.asset_id.as_deref(),
        params.source_path.as_deref(),
    ) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_IO, format!("读取文件失败: {e}")),
    };
    let probe = &bytes[..bytes.len().min(media_format::MAGIC_PROBE_LEN)];
    let fmt = match media_format::detect_format(&path, probe) {
        Ok(f) => f,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };
    let decoded = match decode::decode(fmt, &bytes) {
        Ok(d) => d,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };
    let colors: Vec<Value> = palette::extract(&decoded)
        .into_iter()
        .enumerate()
        .map(|(rank, c)| {
            json!({
                "rank": rank,
                "hex": c.hex,
                "labL": c.lab_l,
                "labA": c.lab_a,
                "labB": c.lab_b,
                "ratio": c.ratio,
            })
        })
        .collect();
    RpcResponse::ok(req.id, Value::Array(colors))
}
