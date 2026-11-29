//! Sidecar 插件 → 宿主 JSON-RPC 权限校验与受控数据转发层（Step 2.1）。
//!
//! 严守 AGENTS.md 红线：插件进程绝不直接触碰 SQLite，一切库读/扩展元数据写/KV 读写/
//! ImageMagick 状态探测均经本模块核验 `manifest.permissions` 后委托 `miaopic-core` 执行。

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{json, Value};

use crate::db::asset_detail;
use crate::db::conn::{Db, OpenMode};
use crate::db::plugin_store::{self, PluginMetaUpsert};
use crate::media::magick;

use super::manifest::PluginManifest;
use super::protocol::{
    RpcRequest, RpcResponse, RPC_ERR_INTERNAL, RPC_ERR_INVALID_PARAMS, RPC_ERR_METHOD_NOT_FOUND,
    RPC_ERR_PERMISSION_DENIED, RPC_ERR_READ_ONLY,
};

/// 宿主执行上下文（只传递所需最小信息，不向插件进程暴露 `db_path`）。
pub struct HostRpcContext<'a> {
    pub manifest: &'a PluginManifest,
    pub plugin_dir: &'a Path,
    pub db_path: Option<&'a Path>,
    pub read_only: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssetIdsParams {
    asset_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetAssetMetaParams {
    asset_id: String,
    entries: Vec<MetaEntryParam>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MetaEntryParam {
    meta_key: String,
    meta_value: String,
    #[serde(default)]
    num_value: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListAssetMetaParams {
    asset_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KvGetParams {
    key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KvSetParams {
    key: String,
    value: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfigureMagickParams {
    #[serde(default)]
    user_path: Option<String>,
    #[serde(default)]
    max_concurrency: Option<usize>,
}

/// 执行单次 Plugin → Host JSON-RPC 回调请求。
pub fn dispatch_host_rpc(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    match req.method.as_str() {
        "library.getAssetDetails" => handle_get_asset_details(ctx, req),
        "meta.setAssetMeta" => handle_set_asset_meta(ctx, req),
        "meta.listAssetMeta" => handle_list_asset_meta(ctx, req),
        "kv.get" => handle_kv_get(ctx, req),
        "kv.set" => handle_kv_set(ctx, req),
        "media.magickStatus" => handle_magick_status(ctx, req),
        "media.configureMagick" => handle_configure_magick(ctx, req),
        other => RpcResponse::err(
            req.id,
            RPC_ERR_METHOD_NOT_FOUND,
            format!("未知宿主 RPC 方法: {other}"),
        ),
    }
}

fn require_perm(ctx: &HostRpcContext<'_>, req_id: u64, perm: &str) -> Result<(), RpcResponse> {
    if ctx.manifest.has_permission(perm) {
        Ok(())
    } else {
        Err(RpcResponse::err(
            req_id,
            RPC_ERR_PERMISSION_DENIED,
            format!(
                "ERR_PERMISSION_DENIED: 插件 {} 缺少必需权限 {perm}",
                ctx.manifest.id
            ),
        ))
    }
}

fn require_db<'a>(ctx: &'a HostRpcContext<'a>, req_id: u64) -> Result<&'a Path, RpcResponse> {
    ctx.db_path
        .ok_or_else(|| RpcResponse::err(req_id, RPC_ERR_INTERNAL, "当前未打开素材库"))
}

fn handle_get_asset_details(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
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
            list.push(json!({
                "id": d.id,
                "fileName": d.file_name,
                "ext": d.ext,
                "fileSize": d.file_size,
                "naturalWidth": d.natural_width,
                "naturalHeight": d.natural_height,
                "colorMode": d.color_mode,
                "bitDepth": d.bit_depth,
                "absPath": d.abs_path,
                "isOffline": d.is_offline,
            }));
        }
    }
    let _ = db.close();
    RpcResponse::ok(req.id, Value::Array(list))
}

fn handle_set_asset_meta(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "meta:write") {
        return resp;
    }
    if ctx.read_only {
        return RpcResponse::err(req.id, RPC_ERR_READ_ONLY, "当前素材库处于只读模式，禁止写入扩展元数据");
    }
    let db_path = match require_db(ctx, req.id) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let params: SetAssetMetaParams = match serde_json::from_value(req.params.clone()) {
        Ok(p) => p,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, format!("参数错误: {e}")),
    };
    let upserts: Vec<PluginMetaUpsert> = params
        .entries
        .into_iter()
        .map(|e| PluginMetaUpsert {
            meta_key: e.meta_key,
            meta_value: e.meta_value,
            num_value: e.num_value,
        })
        .collect();
    let mut db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };
    let res = plugin_store::meta_set_batch(db.conn_mut(), &ctx.manifest.id, &params.asset_id, &upserts);
    let _ = db.close();
    match res {
        Ok(written) => RpcResponse::ok(req.id, json!({ "written": written })),
        Err(e) => RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    }
}

fn handle_list_asset_meta(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "library:read") {
        return resp;
    }
    let db_path = match require_db(ctx, req.id) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let params: ListAssetMetaParams = match serde_json::from_value(req.params.clone()) {
        Ok(p) => p,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, format!("参数错误: {e}")),
    };
    let db = match Db::open(db_path, OpenMode::ReadOnly) {
        Ok(d) => d,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };
    let res = plugin_store::meta_list_for_asset(db.conn(), &params.asset_id, Some(&ctx.manifest.id));
    let _ = db.close();
    match res {
        Ok(entries) => {
            let arr: Vec<Value> = entries
                .into_iter()
                .map(|e| {
                    json!({
                        "metaKey": e.meta_key,
                        "metaValue": e.meta_value,
                        "numValue": e.num_value,
                        "updatedAt": e.updated_at,
                    })
                })
                .collect();
            RpcResponse::ok(req.id, Value::Array(arr))
        }
        Err(e) => RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    }
}

fn handle_kv_get(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if !ctx.manifest.has_permission("library:read") && !ctx.manifest.has_permission("kv:write") {
        return RpcResponse::err(
            req.id,
            RPC_ERR_PERMISSION_DENIED,
            format!("ERR_PERMISSION_DENIED: 插件 {} 缺少 KV 读取权限", ctx.manifest.id),
        );
    }
    let db_path = match require_db(ctx, req.id) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let params: KvGetParams = match serde_json::from_value(req.params.clone()) {
        Ok(p) => p,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, format!("参数错误: {e}")),
    };
    let db = match Db::open(db_path, OpenMode::ReadOnly) {
        Ok(d) => d,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };
    let res = plugin_store::kv_get(db.conn(), &ctx.manifest.id, &params.key);
    let _ = db.close();
    match res {
        Ok(Some(raw)) => {
            let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::String(raw));
            RpcResponse::ok(req.id, parsed)
        }
        Ok(None) => RpcResponse::ok(req.id, Value::Null),
        Err(e) => RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    }
}

fn handle_kv_set(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "kv:write") {
        return resp;
    }
    if ctx.read_only {
        return RpcResponse::err(req.id, RPC_ERR_READ_ONLY, "当前素材库处于只读模式，禁止写入插件配置");
    }
    let db_path = match require_db(ctx, req.id) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let params: KvSetParams = match serde_json::from_value(req.params.clone()) {
        Ok(p) => p,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, format!("参数错误: {e}")),
    };
    let raw = match serde_json::to_string(&params.value) {
        Ok(s) => s,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, e.to_string()),
    };
    let db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };
    let res = plugin_store::kv_set(db.conn(), &ctx.manifest.id, &params.key, &raw);
    let _ = db.close();
    match res {
        Ok(()) => RpcResponse::ok(req.id, json!({ "ok": true })),
        Err(e) => RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    }
}

fn handle_magick_status(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "media:process") {
        return resp;
    }
    let st = magick::global_status();
    RpcResponse::ok(
        req.id,
        json!({
            "available": st.available,
            "binPath": st.bin_path,
            "source": st.source,
            "configDir": st.config_dir,
            "maxConcurrency": st.max_concurrency,
        }),
    )
}

fn handle_configure_magick(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "media:process") {
        return resp;
    }
    let params: ConfigureMagickParams = match serde_json::from_value(req.params.clone()) {
        Ok(p) => p,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, format!("参数错误: {e}")),
    };
    let user_pb = params
        .user_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    match magick::register_global(user_pb.as_deref(), Some(ctx.plugin_dir), params.max_concurrency) {
        Ok(st) => RpcResponse::ok(
            req.id,
            json!({
                "available": st.available,
                "binPath": st.bin_path,
                "source": st.source,
                "configDir": st.config_dir,
                "maxConcurrency": st.max_concurrency,
            }),
        ),
        Err(e) => RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    }
}
