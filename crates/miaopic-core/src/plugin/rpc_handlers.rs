//! Sidecar 插件 → 宿主 JSON-RPC 扩展处理器：`library.*` 读写与 `media.*` 处理管线。

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{json, Value};

use crate::db::asset_detail::{self, AssetMetaPatch};
use crate::db::asset_ops::{self, AssignMode};
use crate::db::query::{self, AssetQuery};
use crate::db::{folders, pool, tags};
use crate::media::{decode, format as media_format, palette, DecodedImage, ImageFormat};
use crate::search::{self, SearchRequest};

use super::protocol::{
    RpcRequest, RpcResponse, RPC_ERR_INTERNAL, RPC_ERR_INVALID_PARAMS, RPC_ERR_IO,
    RPC_ERR_NOT_FOUND,
};
use super::rpc_dispatch::{
    handle_rpc, parse_params, require_db, require_perm, require_writable_db, rpc_ro, rpc_rw,
    run_rpc, HostRpcContext, NoParams, RpcResult,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssetIdsParams {
    asset_ids: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct QueryAssetsParams {
    query_text: Option<String>,
    folder_id: Option<String>,
    tag_ids: Vec<String>,
    min_rating: Option<i64>,
    limit: Option<i64>,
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

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct MediaSourceParams {
    asset_id: Option<String>,
    source_path: Option<String>,
}

pub(super) fn handle_get_asset_details(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    rpc_ro(ctx, req, &["library:read"], |_, db, p: AssetIdsParams| {
        Ok(p.asset_ids
            .iter()
            .filter_map(|id| asset_detail::asset_detail(db.conn(), id).ok().flatten())
            .collect::<Vec<_>>())
    })
}

pub(super) fn handle_query_assets(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    rpc_ro(ctx, req, &["library:read"], |_, db, p: QueryAssetsParams| {
        let limit = p.limit.unwrap_or(100).clamp(1, 500);
        let offset = p.offset.unwrap_or(0).max(0);
        let folder_id = p.folder_id.filter(|s| !s.is_empty());
        let (total, items) = if let Some(qt) =
            p.query_text.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            let sr = search::search(
                db.conn(),
                &SearchRequest {
                    query_text: qt.to_string(),
                    current_folder_id: folder_id,
                    limit: Some(limit),
                    offset: Some(offset),
                    ..Default::default()
                },
            )?;
            (sr.total, sr.cards)
        } else {
            let q = AssetQuery {
                folder_id,
                tag_ids: p.tag_ids,
                min_rating: p.min_rating.unwrap_or(0),
                limit: Some(limit),
                offset: Some(offset),
                ..Default::default()
            };
            (query::count_assets(db.conn(), &q)?, query::query_assets(db.conn(), &q)?)
        };
        Ok(json!({ "total": total, "items": items }))
    })
}

pub(super) fn handle_list_folders(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    rpc_ro(ctx, req, &["library:read"], |_, db, _: NoParams| query::folder_tree(db.conn()))
}

pub(super) fn handle_list_tags(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    rpc_ro(ctx, req, &["library:read"], |_, db, _: NoParams| tags::list_tags(db.conn()))
}

pub(super) fn handle_update_asset_meta(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    rpc_rw(ctx, req, "library:write", "当前素材库处于只读模式，禁止修改素材属性", |ctx, db, p: UpdateAssetMetaParams| {
        let patch = AssetMetaPatch {
            rating: p.rating,
            note: p.note,
            source_url: p.source_url,
            add_tags: p.add_tags,
            remove_tags: p.remove_tags,
        };
        let updated = asset_detail::update_meta(db.conn_mut(), &p.asset_ids, &patch)?;
        if updated > 0 {
            ctx.mutated_library.set(true);
        }
        Ok(json!({ "updated": updated }))
    })
}

pub(super) fn handle_assign_folders(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    run_rpc(req.id, || {
        require_perm(ctx, req.id, "library:write")?;
        let db_path = require_writable_db(ctx, req.id, "当前素材库处于只读模式，禁止修改分组")?;
        let p: AssignFoldersParams = parse_params(req)?;
        let mode = AssignMode::parse(&p.mode)
            .map_err(|e| RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, e.to_string()))?;
        let affected = pool::with_rw(db_path, |db| {
            asset_ops::assign_folders(db.conn_mut(), &p.asset_ids, &p.folder_ids, mode)
        })
        .map_err(|e| RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()))?;
        if affected > 0 {
            ctx.mutated_library.set(true);
        }
        Ok(json!({ "affected": affected }))
    })
}

pub(super) fn handle_create_folder(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    rpc_rw(ctx, req, "library:write", "当前素材库处于只读模式，禁止创建文件夹", |ctx, db, p: CreateFolderParams| {
        let f = folders::create(db.conn(), p.parent_id.as_deref().filter(|s| !s.is_empty()), &p.name)?;
        ctx.mutated_library.set(true);
        Ok(json!({ "id": f.id, "parentId": f.parent_id, "name": f.name, "path": f.path }))
    })
}

pub(super) fn resolve_media_source(
    ctx: &HostRpcContext<'_>,
    req_id: u64,
    asset_id: Option<&str>,
    source_path: Option<&str>,
) -> RpcResult<PathBuf> {
    if let Some(aid) = asset_id.map(str::trim).filter(|s| !s.is_empty()) {
        require_perm(ctx, req_id, "library:read")?;
        let db_path = require_db(ctx, req_id)?;
        let d = pool::with_ro(db_path, |db| asset_detail::asset_detail(db.conn(), aid))
            .map_err(|e| RpcResponse::err(req_id, RPC_ERR_INTERNAL, e.to_string()))?
            .ok_or_else(|| RpcResponse::err(req_id, RPC_ERR_NOT_FOUND, format!("未找到素材 {aid}")))?;
        if d.is_offline {
            return Err(RpcResponse::err(req_id, RPC_ERR_IO, format!("素材 {aid} 所在卷离线")));
        }
        return Ok(PathBuf::from(d.abs_path));
    }
    if let Some(sp) = source_path.map(str::trim).filter(|s| !s.is_empty()) {
        require_perm(ctx, req_id, "fs:read")?;
        return Ok(PathBuf::from(sp));
    }
    Err(RpcResponse::err(req_id, RPC_ERR_INVALID_PARAMS, "必须提供 assetId 或 sourcePath"))
}

/// 宿主进程内插件媒体 RPC 单文件整读上限（128 MiB），防止超大原始素材撑爆桌面进程内存。
const MAX_PLUGIN_MEDIA_READ_BYTES: u64 = 128 * 1024 * 1024;

fn read_bounded_media_file(path: &Path, req_id: u64) -> RpcResult<Vec<u8>> {
    let file = File::open(path)
        .map_err(|e| RpcResponse::err(req_id, RPC_ERR_IO, format!("读取文件失败: {e}")))?;
    let file_size = file
        .metadata()
        .map(|m| m.len())
        .map_err(|e| RpcResponse::err(req_id, RPC_ERR_IO, format!("读取文件信息失败: {e}")))?;
    if file_size > MAX_PLUGIN_MEDIA_READ_BYTES {
        return Err(RpcResponse::err(
            req_id,
            RPC_ERR_IO,
            format!(
                "媒体文件体积超过插件宿主 {}MB 安全上限，请改用流式导出接口",
                MAX_PLUGIN_MEDIA_READ_BYTES / (1024 * 1024)
            ),
        ));
    }
    let mut bytes = Vec::with_capacity(file_size as usize);
    file.take(MAX_PLUGIN_MEDIA_READ_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| RpcResponse::err(req_id, RPC_ERR_IO, format!("读取文件失败: {e}")))?;
    if (bytes.len() as u64) > MAX_PLUGIN_MEDIA_READ_BYTES {
        return Err(RpcResponse::err(
            req_id,
            RPC_ERR_IO,
            format!(
                "媒体文件体积超过插件宿主 {}MB 安全上限",
                MAX_PLUGIN_MEDIA_READ_BYTES / (1024 * 1024)
            ),
        ));
    }
    Ok(bytes)
}

fn decode_media_source(
    ctx: &HostRpcContext<'_>,
    req_id: u64,
    p: &MediaSourceParams,
) -> RpcResult<(ImageFormat, usize, DecodedImage)> {
    let path = resolve_media_source(ctx, req_id, p.asset_id.as_deref(), p.source_path.as_deref())?;
    let bytes = read_bounded_media_file(&path, req_id)?;
    let probe = &bytes[..bytes.len().min(media_format::MAGIC_PROBE_LEN)];
    let fmt = media_format::detect_format(&path, probe)
        .map_err(|e| RpcResponse::err(req_id, RPC_ERR_INTERNAL, e.to_string()))?;
    let pre = crate::media::mem_budget::precheck_image_header_bytes(fmt, &bytes);
    if pre.is_progressive_jpeg_bomb() {
        return Err(RpcResponse::err(req_id, RPC_ERR_IO, "已拦截超大 Progressive JPEG 解压炸弹"));
    }
    let decoded = decode::decode(fmt, &bytes)
        .map_err(|e| RpcResponse::err(req_id, RPC_ERR_INTERNAL, e.to_string()))?;
    Ok((fmt, bytes.len(), decoded))
}

pub(super) fn handle_media_probe(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    handle_rpc(ctx, req, &["media:process"], |ctx, p: MediaSourceParams| {
        let path = resolve_media_source(ctx, req.id, p.asset_id.as_deref(), p.source_path.as_deref())?;
        let mut file = File::open(&path)
            .map_err(|e| RpcResponse::err(req.id, RPC_ERR_IO, format!("读取文件失败: {e}")))?;
        let file_size = file
            .metadata()
            .map(|m| m.len())
            .map_err(|e| RpcResponse::err(req.id, RPC_ERR_IO, format!("读取文件信息失败: {e}")))?;

        let mut header = Vec::with_capacity(crate::media::mem_budget::HEADER_PRECHECK_BYTES.min(8192));
        (&mut file)
            .take(crate::media::mem_budget::HEADER_PRECHECK_BYTES as u64)
            .read_to_end(&mut header)
            .map_err(|e| RpcResponse::err(req.id, RPC_ERR_IO, format!("读取文件头失败: {e}")))?;
        if header.is_empty() {
            return Err(RpcResponse::err(req.id, RPC_ERR_INTERNAL, "文件内容为空"));
        }

        let probe_slice = &header[..header.len().min(media_format::MAGIC_PROBE_LEN)];
        let fmt = media_format::detect_format(&path, probe_slice)
            .map_err(|e| RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()))?;

        // 优先走轻量化文件头尺寸探测（免全像素解码），无法确定尺寸时才回退完整解码
        let fast_dims = decode::probe_fast_dimensions(fmt, &header).or_else(|| match fmt {
            ImageFormat::PsdRgb8 => crate::media::psd::header::parse_header_bytes(&header)
                .ok()
                .filter(|h| h.width > 0 && h.height > 0)
                .map(|h| (h.width, h.height)),
            ImageFormat::Tiff => File::open(&path)
                .ok()
                .and_then(|f| tiff::decoder::Decoder::new(BufReader::new(f)).ok())
                .and_then(|mut d| d.dimensions().ok())
                .filter(|&(w, h)| w > 0 && h > 0)
                .map(|(w, h)| {
                    if matches!(decode::extract_exif_orientation(ImageFormat::Tiff, &header), 5..=8) {
                        (h, w)
                    } else {
                        (w, h)
                    }
                }),
            _ => {
                let pre = crate::media::mem_budget::precheck_image_header_bytes(fmt, &header);
                (pre.width > 0 && pre.height > 0).then_some((pre.width, pre.height))
            }
        });

        let (width, height) = match fast_dims {
            Some((w, h)) if w > 0 && h > 0 => (w, h),
            _ => {
                let bytes = read_bounded_media_file(&path, req.id)?;
                let decoded = decode::decode(fmt, &bytes)
                    .map_err(|e| RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string()))?;
                (decoded.width, decoded.height)
            }
        };

        let aspect_ratio = if height == 0 { 1.0 } else { f64::from(width) / f64::from(height) };
        Ok(json!({
            "format": fmt.ext(), "width": width, "height": height,
            "aspectRatio": aspect_ratio, "fileSize": file_size,
            "supportsAlpha": fmt.supports_alpha(),
        }))
    })
}

pub(super) fn handle_media_extract_colors(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    handle_rpc(ctx, req, &["media:process"], |ctx, p: MediaSourceParams| {
        let (_, _, decoded) = decode_media_source(ctx, req.id, &p)?;
        Ok(palette::extract(&decoded)
            .into_iter()
            .enumerate()
            .map(|(rank, c)| {
                json!({ "rank": rank, "hex": c.hex, "labL": c.lab_l, "labA": c.lab_a, "labB": c.lab_b, "ratio": c.ratio })
            })
            .collect::<Vec<Value>>())
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectExternalLibraryParams {
    source_path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConvertExternalLibraryParams {
    source_path: String,
    target_kind: String,
    output_parent_dir: String,
    #[serde(default)]
    library_name: Option<String>,
    #[serde(default)]
    include_deleted: bool,
}

pub(super) fn handle_inspect_external_library(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    handle_rpc(ctx, req, &["fs:read"], |_ctx, p: InspectExternalLibraryParams| {
        let src = p.source_path.trim();
        if src.is_empty() {
            return Err(RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, "请先选择要转换的素材库目录"));
        }
        crate::library_convert::inspect_external_library(Path::new(src))
            .map_err(|e| super::rpc_dispatch::miao_err_to_rpc(req.id, e))
    })
}

pub(super) fn handle_convert_external_library(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    run_rpc(req.id, || {
        require_perm(ctx, req.id, "fs:read")?;
        require_perm(ctx, req.id, "fs:write")?;
        require_perm(ctx, req.id, "library:write")?;
        let p: ConvertExternalLibraryParams = parse_params(req)?;
        let src = p.source_path.trim();
        let out_parent = p.output_parent_dir.trim();
        if src.is_empty() {
            return Err(RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, "请先选择要转换的源素材库目录"));
        }
        if out_parent.is_empty() {
            return Err(RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, "请先选择转换后的保存路径"));
        }
        let target_kind = crate::library_convert::TargetLibraryKind::parse(&p.target_kind)
            .map_err(|e| super::rpc_dispatch::miao_err_to_rpc(req.id, e))?;
        let opts = crate::library_convert::LibraryConvertOptions {
            source_dir: PathBuf::from(src),
            target_kind,
            output_parent_dir: PathBuf::from(out_parent),
            library_name: p.library_name.filter(|s| !s.trim().is_empty()),
            include_deleted: p.include_deleted,
        };
        let progress_closure = |pct: Option<f64>, msg: String| {
            if let Some(cb) = ctx.progress_cb {
                cb(pct, msg);
            }
        };
        let progress_opt = ctx
            .progress_cb
            .map(|_| &progress_closure as crate::library_convert::ConvertProgressFn<'_>);
        crate::library_convert::convert_external_library(&opts, ctx.cancel_token, progress_opt)
            .map_err(|e| super::rpc_dispatch::miao_err_to_rpc(req.id, e))
    })
}

