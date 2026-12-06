//! Sidecar 插件 → 宿主 JSON-RPC 权限校验与受控数据转发层（v3 完整版）。
//!
//! 严守 AGENTS.md 红线 7：插件进程绝不直接触碰 SQLite，一切库读写、扩展元数据、
//! KV 隔离存储与媒体处理均经本模块核验 `manifest.permissions` 后委托 `miaopic-core` 执行。

use std::cell::Cell;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{json, Value};

use crate::db::conn::{Db, OpenMode};
use crate::db::plugin_store::{self, PluginMetaUpsert};
use crate::media::magick;

use super::manifest::PluginManifest;
use super::protocol::{
    RpcRequest, RpcResponse, RPC_ERR_INTERNAL, RPC_ERR_INVALID_PARAMS, RPC_ERR_METHOD_NOT_FOUND,
    RPC_ERR_PERMISSION_DENIED, RPC_ERR_READ_ONLY,
};
use super::rpc_handlers;
use super::rpc_media_export;

/// 宿主应用版本号常量（返回给 `host.info` 及环境变量）。
pub const HOST_APP_VERSION: &str = "3.0.0";

/// 宿主执行上下文（只传递所需最小信息，不向插件进程暴露 `db_path`）。
pub struct HostRpcContext<'a> {
    pub manifest: &'a PluginManifest,
    pub plugin_dir: &'a Path,
    pub data_dir: Option<&'a Path>,
    pub db_path: Option<&'a Path>,
    pub read_only: bool,
    pub mutated_library: Cell<bool>,
    pub mutated_meta: Cell<bool>,
}

impl<'a> HostRpcContext<'a> {
    pub fn new(
        manifest: &'a PluginManifest,
        plugin_dir: &'a Path,
        data_dir: Option<&'a Path>,
        db_path: Option<&'a Path>,
        read_only: bool,
    ) -> Self {
        Self {
            manifest,
            plugin_dir,
            data_dir,
            db_path,
            read_only,
            mutated_library: Cell::new(false),
            mutated_meta: Cell::new(false),
        }
    }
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
struct DeleteAssetMetaParams {
    asset_id: String,
    #[serde(default)]
    meta_keys: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KvKeyParams {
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
        "host.info" => handle_host_info(ctx, req),
        "library.getAssetDetails" => rpc_handlers::handle_get_asset_details(ctx, req),
        "library.queryAssets" => rpc_handlers::handle_query_assets(ctx, req),
        "library.listFolders" => rpc_handlers::handle_list_folders(ctx, req),
        "library.listTags" => rpc_handlers::handle_list_tags(ctx, req),
        "library.updateAssetMeta" => rpc_handlers::handle_update_asset_meta(ctx, req),
        "library.assignFolders" => rpc_handlers::handle_assign_folders(ctx, req),
        "library.createFolder" => rpc_handlers::handle_create_folder(ctx, req),
        "meta.setAssetMeta" => handle_set_asset_meta(ctx, req),
        "meta.listAssetMeta" => handle_list_asset_meta(ctx, req),
        "meta.deleteAssetMeta" => handle_delete_asset_meta(ctx, req),
        "kv.get" => handle_kv_get(ctx, req),
        "kv.set" => handle_kv_set(ctx, req),
        "kv.delete" => handle_kv_delete(ctx, req),
        "kv.list" => handle_kv_list(ctx, req),
        "media.magickStatus" => handle_magick_status(ctx, req),
        "media.configureMagick" => handle_configure_magick(ctx, req),
        "media.probe" => rpc_handlers::handle_media_probe(ctx, req),
        "media.extractColors" => rpc_handlers::handle_media_extract_colors(ctx, req),
        "media.exportImage" => rpc_media_export::handle_media_export_image(ctx, req),
        other => RpcResponse::err(
            req.id,
            RPC_ERR_METHOD_NOT_FOUND,
            format!("未知宿主 RPC 方法: {other}"),
        ),
    }
}

pub(super) fn require_perm(
    ctx: &HostRpcContext<'_>,
    req_id: u64,
    perm: &str,
) -> Result<(), RpcResponse> {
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

pub(super) fn require_db<'a>(
    ctx: &'a HostRpcContext<'a>,
    req_id: u64,
) -> Result<&'a Path, RpcResponse> {
    ctx.db_path
        .ok_or_else(|| RpcResponse::err(req_id, RPC_ERR_INTERNAL, "当前未打开素材库"))
}

fn handle_host_info(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    RpcResponse::ok(
        req.id,
        json!({
            "appVersion": HOST_APP_VERSION,
            "apiVersion": ctx.manifest.api_version,
            "pluginId": ctx.manifest.id,
            "pluginDir": ctx.plugin_dir.to_string_lossy(),
            "dataDir": ctx.data_dir.map(|p| p.to_string_lossy().into_owned()),
            "readOnly": ctx.read_only,
            "libraryOpen": ctx.db_path.is_some(),
            "permissions": ctx.manifest.permissions,
        }),
    )
}

fn handle_set_asset_meta(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "meta:write") {
        return resp;
    }
    if ctx.read_only {
        return RpcResponse::err(
            req.id,
            RPC_ERR_READ_ONLY,
            "当前素材库处于只读模式，禁止写入扩展元数据",
        );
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
    let res =
        plugin_store::meta_set_batch(db.conn_mut(), &ctx.manifest.id, &params.asset_id, &upserts);
    let _ = db.close();
    match res {
        Ok(written) => {
            if written > 0 {
                ctx.mutated_meta.set(true);
            }
            RpcResponse::ok(req.id, json!({ "written": written }))
        }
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

fn handle_delete_asset_meta(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "meta:write") {
        return resp;
    }
    if ctx.read_only {
        return RpcResponse::err(
            req.id,
            RPC_ERR_READ_ONLY,
            "当前素材库处于只读模式，禁止删除扩展元数据",
        );
    }
    let db_path = match require_db(ctx, req.id) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let params: DeleteAssetMetaParams = match serde_json::from_value(req.params.clone()) {
        Ok(p) => p,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, format!("参数错误: {e}")),
    };
    let mut db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };
    let res = plugin_store::meta_delete_for_asset(
        db.conn_mut(),
        &ctx.manifest.id,
        &params.asset_id,
        params.meta_keys.as_deref(),
    );
    let _ = db.close();
    match res {
        Ok(deleted) => {
            if deleted > 0 {
                ctx.mutated_meta.set(true);
            }
            RpcResponse::ok(req.id, json!({ "deleted": deleted }))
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
    let params: KvKeyParams = match serde_json::from_value(req.params.clone()) {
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
        return RpcResponse::err(
            req.id,
            RPC_ERR_READ_ONLY,
            "当前素材库处于只读模式，禁止写入插件配置",
        );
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

fn handle_kv_delete(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "kv:write") {
        return resp;
    }
    if ctx.read_only {
        return RpcResponse::err(
            req.id,
            RPC_ERR_READ_ONLY,
            "当前素材库处于只读模式，禁止删除插件配置",
        );
    }
    let db_path = match require_db(ctx, req.id) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let params: KvKeyParams = match serde_json::from_value(req.params.clone()) {
        Ok(p) => p,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, format!("参数错误: {e}")),
    };
    let db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };
    let res = plugin_store::kv_delete(db.conn(), &ctx.manifest.id, &params.key);
    let _ = db.close();
    match res {
        Ok(deleted) => RpcResponse::ok(req.id, json!({ "deleted": deleted })),
        Err(e) => RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    }
}

fn handle_kv_list(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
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
    let db = match Db::open(db_path, OpenMode::ReadOnly) {
        Ok(d) => d,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()),
    };
    let res = plugin_store::kv_list(db.conn(), &ctx.manifest.id);
    let _ = db.close();
    match res {
        Ok(rows) => {
            let arr: Vec<Value> = rows
                .into_iter()
                .map(|r| {
                    let val = serde_json::from_str::<Value>(&r.value_json)
                        .unwrap_or(Value::String(r.value_json));
                    json!({
                        "key": r.key,
                        "value": val,
                        "updatedAt": r.updated_at,
                    })
                })
                .collect();
            RpcResponse::ok(req.id, Value::Array(arr))
        }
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
    match magick::register_global(user_pb.as_deref(), Some(ctx.plugin_dir), params.max_concurrency)
    {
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
