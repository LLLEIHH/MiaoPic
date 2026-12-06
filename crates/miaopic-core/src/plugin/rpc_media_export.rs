//! `media.exportImage` 宿主 RPC 薄包装：权限/只读校验后委托 [`crate::media::convert::convert_single_image`]。

use std::path::PathBuf;

use serde::Deserialize;
use serde_json::json;

use crate::error::MiaoError;
use crate::media::convert::{convert_single_image, ConvertSingleParams};

use super::protocol::{
    RpcRequest, RpcResponse, RPC_ERR_INTERNAL, RPC_ERR_INVALID_PARAMS, RPC_ERR_IO,
    RPC_ERR_READ_ONLY,
};
use super::rpc_dispatch::{require_perm, HostRpcContext};
use super::rpc_handlers::resolve_media_source;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportImageParams {
    #[serde(default)]
    asset_id: Option<String>,
    #[serde(default)]
    source_path: Option<String>,
    output_path: String,
    #[serde(default = "default_export_format")]
    format: String,
    #[serde(default = "default_export_quality")]
    quality: u8,
    #[serde(default)]
    lossless: bool,
    #[serde(default)]
    max_edge: u32,
    #[serde(default = "default_true")]
    hdr_to_sdr: bool,
    #[serde(default = "default_tone_map")]
    tone_map: String,
    #[serde(default)]
    exposure_ev: f32,
    #[serde(default)]
    background_hex: Option<String>,
    #[serde(default)]
    overwrite_original: bool,
    #[serde(default)]
    overwrite_confirmed: bool,
}

fn default_export_format() -> String {
    "webp".to_string()
}
fn default_export_quality() -> u8 {
    88
}
fn default_true() -> bool {
    true
}
fn default_tone_map() -> String {
    "auto".to_string()
}

pub(super) fn handle_media_export_image(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    if let Err(resp) = require_perm(ctx, req.id, "media:process") {
        return resp;
    }
    if let Err(resp) = require_perm(ctx, req.id, "fs:write") {
        return resp;
    }
    let params: ExportImageParams = match serde_json::from_value(req.params.clone()) {
        Ok(p) => p,
        Err(e) => return RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, format!("参数错误: {e}")),
    };

    if params.overwrite_original {
        if !params.overwrite_confirmed {
            return RpcResponse::err(
                req.id,
                RPC_ERR_INVALID_PARAMS,
                "覆盖原图属于不可撤销操作，必须先完成用户二次确认（overwriteConfirmed=true）",
            );
        }
        if ctx.read_only {
            return RpcResponse::err(
                req.id,
                RPC_ERR_READ_ONLY,
                "当前素材库处于只读模式，禁止覆盖原图",
            );
        }
        if params.asset_id.as_deref().is_some_and(|s| !s.trim().is_empty()) {
            if let Err(resp) = require_perm(ctx, req.id, "library:write") {
                return resp;
            }
        }
    }

    let src_path = match resolve_media_source(
        ctx,
        req.id,
        params.asset_id.as_deref(),
        params.source_path.as_deref(),
    ) {
        Ok(p) => p,
        Err(resp) => return resp,
    };

    let req_single = ConvertSingleParams {
        src_path,
        output_path: PathBuf::from(params.output_path.trim()),
        asset_id: params.asset_id,
        format: params.format,
        quality: params.quality,
        lossless: params.lossless,
        max_edge: params.max_edge,
        hdr_to_sdr: params.hdr_to_sdr,
        tone_map: params.tone_map,
        exposure_ev: params.exposure_ev,
        background_hex: params.background_hex,
        overwrite_original: params.overwrite_original,
        overwrite_confirmed: params.overwrite_confirmed,
    };

    match convert_single_image(&req_single, ctx.db_path, ctx.read_only) {
        Ok(res) => {
            if res.mutated_library {
                ctx.mutated_library.set(true);
            }
            RpcResponse::ok(
                req.id,
                json!({
                    "outputPath": res.output_path,
                    "width": res.width,
                    "height": res.height,
                    "bytes": res.bytes,
                    "format": res.format,
                    "hdrConverted": res.hdr_converted,
                    "sourceHdrKind": res.source_hdr_kind,
                    "toneMapUsed": res.tone_map_used,
                    "overwritten": res.overwritten,
                    "removedOriginalPath": res.removed_original_path,
                }),
            )
        }
        Err(MiaoError::InvalidArgs(msg)) => RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, msg),
        Err(MiaoError::IoPermission(msg)) => RpcResponse::err(req.id, RPC_ERR_IO, msg),
        Err(other) => RpcResponse::err(req.id, RPC_ERR_INTERNAL, other.to_string()),
    }
}
