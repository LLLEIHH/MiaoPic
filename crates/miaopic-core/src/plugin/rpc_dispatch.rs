//! Sidecar 插件 → 宿主 JSON-RPC 权限校验与受控数据转发层（v3 完整版）。
//!
//! 严守 AGENTS.md 红线 7：插件进程绝不直接触碰 SQLite，一切库读写、扩展元数据、
//! KV 隔离存储与媒体处理均经本模块核验 `manifest.permissions` 后委托 `miaopic-core` 执行。

use std::cell::Cell;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::db::plugin_store::{self, PluginMetaUpsert};
use crate::db::{pool, Db};
use crate::error::{MiaoError, MiaoResult};

use super::host::ProgressCallback;
use super::manifest::PluginManifest;
use super::protocol::{
    RpcRequest, RpcResponse, RPC_ERR_CANCELLED, RPC_ERR_INTERNAL, RPC_ERR_INVALID_PARAMS,
    RPC_ERR_IO, RPC_ERR_METHOD_NOT_FOUND, RPC_ERR_NOT_FOUND, RPC_ERR_PERMISSION_DENIED,
    RPC_ERR_READ_ONLY,
};
use super::{rpc_handlers, rpc_media_export};

/// 宿主应用版本号常量（与 `miaopic-core` Cargo.toml 同源，返回给 `host.info` 及环境变量）。
pub const HOST_APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 宿主执行上下文（只传递所需最小信息，不向插件进程暴露 `db_path`）。
pub struct HostRpcContext<'a> {
    pub manifest: &'a PluginManifest,
    pub plugin_dir: &'a Path,
    pub data_dir: Option<&'a Path>,
    pub db_path: Option<&'a Path>,
    pub read_only: bool,
    /// 标记是否来自官方内置插件目录
    pub official: bool,
    /// 宿主已核验用户完成了本次动作的二次覆盖确认（禁止轻信插件进程自报的 `overwriteConfirmed`）
    pub overwrite_confirmed: bool,
    pub cancel_token: Option<&'a AtomicBool>,
    pub progress_cb: Option<&'a ProgressCallback>,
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
            official: false,
            overwrite_confirmed: false,
            cancel_token: None,
            progress_cb: None,
            mutated_library: Cell::new(false),
            mutated_meta: Cell::new(false),
        }
    }

    pub fn with_official(mut self, official: bool) -> Self {
        self.official = official;
        self
    }

    pub fn with_overwrite_confirmed(mut self, confirmed: bool) -> Self {
        self.overwrite_confirmed = confirmed;
        self
    }

    pub fn with_cancel_token(mut self, token: Option<&'a AtomicBool>) -> Self {
        self.cancel_token = token;
        self
    }

    pub fn with_progress_cb(mut self, cb: Option<&'a ProgressCallback>) -> Self {
        self.progress_cb = cb;
        self
    }
}

pub(super) type RpcResult<T = Value> = Result<T, RpcResponse>;

/// 接受任意 JSON（`{}` / `null` 等）的无参占位符，避免空参 RPC 校验失败。
pub(super) struct NoParams;
impl<'de> Deserialize<'de> for NoParams {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let _ = serde::de::IgnoredAny::deserialize(d)?;
        Ok(Self)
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
struct AssetIdParam {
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

pub(super) fn run_rpc<R: Serialize>(req_id: u64, f: impl FnOnce() -> RpcResult<R>) -> RpcResponse {
    match f().and_then(|v| {
        serde_json::to_value(v).map_err(|e| RpcResponse::err(req_id, RPC_ERR_INTERNAL, e.to_string()))
    }) {
        Ok(v) => RpcResponse::ok(req_id, v),
        Err(resp) => resp,
    }
}

pub(super) fn require_any_perm(ctx: &HostRpcContext<'_>, req_id: u64, perms: &[&str]) -> RpcResult<()> {
    if perms.is_empty() || perms.iter().any(|p| ctx.manifest.has_permission(p)) {
        Ok(())
    } else {
        Err(RpcResponse::err(
            req_id,
            RPC_ERR_PERMISSION_DENIED,
            format!("ERR_PERMISSION_DENIED: 插件 {} 缺少必需权限 {}", ctx.manifest.id, perms.join(" / ")),
        ))
    }
}

pub(super) fn require_perm(ctx: &HostRpcContext<'_>, req_id: u64, perm: &str) -> RpcResult<()> {
    require_any_perm(ctx, req_id, &[perm])
}

pub(super) fn require_db<'a>(ctx: &HostRpcContext<'a>, req_id: u64) -> RpcResult<&'a Path> {
    ctx.db_path
        .ok_or_else(|| RpcResponse::err(req_id, RPC_ERR_INTERNAL, "当前未打开素材库"))
}

pub(super) fn require_writable_db<'a>(
    ctx: &HostRpcContext<'a>,
    req_id: u64,
    ro_msg: &str,
) -> RpcResult<&'a Path> {
    if ctx.read_only {
        return Err(RpcResponse::err(req_id, RPC_ERR_READ_ONLY, ro_msg));
    }
    require_db(ctx, req_id)
}

pub(super) fn parse_params<P: DeserializeOwned>(req: &RpcRequest) -> RpcResult<P> {
    serde_json::from_value(req.params.clone())
        .map_err(|e| RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, format!("参数错误: {e}")))
}

pub(super) fn miao_err_to_rpc(req_id: u64, err: MiaoError) -> RpcResponse {
    match err {
        MiaoError::InvalidArgs(msg) => RpcResponse::err(req_id, RPC_ERR_INVALID_PARAMS, msg),
        MiaoError::IoPermission(msg) => RpcResponse::err(req_id, RPC_ERR_IO, msg),
        MiaoError::AssetNotFound(msg) => RpcResponse::err(req_id, RPC_ERR_NOT_FOUND, msg),
        MiaoError::Cancelled(msg) => RpcResponse::err(req_id, RPC_ERR_CANCELLED, msg),
        other => RpcResponse::err(req_id, RPC_ERR_INTERNAL, other.to_string()),
    }
}

/// 通用强类型 RPC 分发器：统一权限检查、参数反序列化与结果序列化。
pub(super) fn handle_rpc<P: DeserializeOwned, R: Serialize>(
    ctx: &HostRpcContext<'_>,
    req: &RpcRequest,
    perms_any: &[&str],
    f: impl FnOnce(&HostRpcContext<'_>, P) -> RpcResult<R>,
) -> RpcResponse {
    run_rpc(req.id, || {
        require_any_perm(ctx, req.id, perms_any)?;
        f(ctx, parse_params(req)?)
    })
}

/// 通用只读 DB RPC 分发器：权限校验 → DB 存在校验 → 参数解析 → `pool::with_ro` 执行。
pub(super) fn rpc_ro<P: DeserializeOwned, R: Serialize>(
    ctx: &HostRpcContext<'_>,
    req: &RpcRequest,
    perms_any: &[&str],
    f: impl FnOnce(&HostRpcContext<'_>, &Db, P) -> MiaoResult<R>,
) -> RpcResponse {
    run_rpc(req.id, || {
        require_any_perm(ctx, req.id, perms_any)?;
        let db_path = require_db(ctx, req.id)?;
        let params = parse_params(req)?;
        pool::with_ro(db_path, |db| f(ctx, db, params))
            .map_err(|e| RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()))
    })
}

/// 通用读写 DB RPC 分发器：权限校验 → 只读门控 → DB 存在校验 → 参数解析 → `pool::with_rw` 执行。
pub(super) fn rpc_rw<P: DeserializeOwned, R: Serialize>(
    ctx: &HostRpcContext<'_>,
    req: &RpcRequest,
    perm: &str,
    ro_msg: &str,
    f: impl FnOnce(&HostRpcContext<'_>, &mut Db, P) -> MiaoResult<R>,
) -> RpcResponse {
    run_rpc(req.id, || {
        require_perm(ctx, req.id, perm)?;
        let db_path = require_writable_db(ctx, req.id, ro_msg)?;
        let params = parse_params(req)?;
        pool::with_rw(db_path, |db| f(ctx, db, params))
            .map_err(|e| RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()))
    })
}

/// 执行单次 Plugin → Host JSON-RPC 回调请求。
pub fn dispatch_host_rpc(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    match req.method.as_str() {
        "host.info" => RpcResponse::ok(
            req.id,
            json!({
                "appVersion": HOST_APP_VERSION, "apiVersion": ctx.manifest.api_version,
                "pluginId": ctx.manifest.id, "pluginDir": ctx.plugin_dir.to_string_lossy(),
                "dataDir": ctx.data_dir.map(|p| p.to_string_lossy().into_owned()),
                "readOnly": ctx.read_only, "libraryOpen": ctx.db_path.is_some(),
                "permissions": ctx.manifest.permissions,
            }),
        ),
        "library.getAssetDetails" => rpc_handlers::handle_get_asset_details(ctx, req),
        "library.queryAssets" => rpc_handlers::handle_query_assets(ctx, req),
        "library.listFolders" => rpc_handlers::handle_list_folders(ctx, req),
        "library.listTags" => rpc_handlers::handle_list_tags(ctx, req),
        "library.updateAssetMeta" => rpc_handlers::handle_update_asset_meta(ctx, req),
        "library.assignFolders" => rpc_handlers::handle_assign_folders(ctx, req),
        "library.createFolder" => rpc_handlers::handle_create_folder(ctx, req),
        "library.inspectExternal" => rpc_handlers::handle_inspect_external_library(ctx, req),
        "library.convertExternal" => rpc_handlers::handle_convert_external_library(ctx, req),
        "meta.setAssetMeta" => rpc_rw(ctx, req, "meta:write", "当前素材库处于只读模式，禁止写入扩展元数据", |ctx, db, p: SetAssetMetaParams| {
            let upserts: Vec<PluginMetaUpsert> = p
                .entries
                .into_iter()
                .map(|e| PluginMetaUpsert { meta_key: e.meta_key, meta_value: e.meta_value, num_value: e.num_value })
                .collect();
            let written = plugin_store::meta_set_batch(db.conn_mut(), &ctx.manifest.id, &p.asset_id, &upserts)?;
            if written > 0 { ctx.mutated_meta.set(true); }
            Ok(json!({ "written": written }))
        }),
        "meta.listAssetMeta" => rpc_ro(ctx, req, &["library:read"], |ctx, db, p: AssetIdParam| {
            Ok(plugin_store::meta_list_for_asset(db.conn(), &p.asset_id, Some(&ctx.manifest.id))?
                .into_iter()
                .map(|e| json!({ "metaKey": e.meta_key, "metaValue": e.meta_value, "numValue": e.num_value, "updatedAt": e.updated_at }))
                .collect::<Vec<_>>())
        }),
        "meta.deleteAssetMeta" => rpc_rw(ctx, req, "meta:write", "当前素材库处于只读模式，禁止删除扩展元数据", |ctx, db, p: DeleteAssetMetaParams| {
            let deleted = plugin_store::meta_delete_for_asset(db.conn_mut(), &ctx.manifest.id, &p.asset_id, p.meta_keys.as_deref())?;
            if deleted > 0 { ctx.mutated_meta.set(true); }
            Ok(json!({ "deleted": deleted }))
        }),
        "kv.get" => rpc_ro(ctx, req, &["library:read", "kv:write"], |ctx, db, p: KvKeyParams| {
            Ok(match plugin_store::kv_get(db.conn(), &ctx.manifest.id, &p.key)? {
                Some(raw) => serde_json::from_str::<Value>(&raw).unwrap_or(Value::String(raw)),
                None => Value::Null,
            })
        }),
        "kv.set" => rpc_rw(ctx, req, "kv:write", "当前素材库处于只读模式，禁止写入插件配置", |ctx, db, p: KvSetParams| {
            let raw = serde_json::to_string(&p.value).map_err(|e| MiaoError::InvalidArgs(e.to_string()))?;
            plugin_store::kv_set(db.conn(), &ctx.manifest.id, &p.key, &raw)?;
            Ok(json!({ "ok": true }))
        }),
        "kv.delete" => rpc_rw(ctx, req, "kv:write", "当前素材库处于只读模式，禁止删除插件配置", |ctx, db, p: KvKeyParams| {
            Ok(json!({ "deleted": plugin_store::kv_delete(db.conn(), &ctx.manifest.id, &p.key)? }))
        }),
        "kv.list" => rpc_ro(ctx, req, &["library:read", "kv:write"], |ctx, db, _: NoParams| {
            Ok(plugin_store::kv_list(db.conn(), &ctx.manifest.id)?
                .into_iter()
                .map(|r| {
                    let val = serde_json::from_str::<Value>(&r.value_json).unwrap_or(Value::String(r.value_json));
                    json!({ "key": r.key, "value": val, "updatedAt": r.updated_at })
                })
                .collect::<Vec<_>>())
        }),
        "media.probe" => rpc_handlers::handle_media_probe(ctx, req),
        "media.extractColors" => rpc_handlers::handle_media_extract_colors(ctx, req),
        "media.exportImage" => rpc_media_export::handle_media_export_image(ctx, req),
        other => {
            if let Some(resp) = super::rpc_ai_board::dispatch_v1_1_rpc(ctx, req) {
                return resp;
            }
            RpcResponse::err(req.id, RPC_ERR_METHOD_NOT_FOUND, format!("未知宿主 RPC 方法: {other}"))
        }
    }
}
