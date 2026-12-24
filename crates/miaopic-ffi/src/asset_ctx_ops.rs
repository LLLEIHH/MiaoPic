//! 素材右键菜单高频扩展 FFI 薄桥接层（核心逻辑位于 `miaopic-core::db::asset_ctx` / `asset_similar`）。

use std::path::Path;

use miaopic_core::db::{asset_ctx, asset_similar, sync_safety};
use miaopic_core::media::convert::{self, ConvertBatchRequest};
use serde::Deserialize;
use serde_json::json;

use crate::clipboard_import::guard_writable_for;
use crate::error::MiaoFfiResult;
use crate::ffi_util::{core_result_json, json_ok, parse_req, rw_json_op};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RenameAssetsReq {
    asset_ids: Vec<String>,
    mode: String,
    new_name: String,
    pattern: String,
    start_index: usize,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AssetIdsReq {
    asset_ids: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct FindSimilarReq {
    asset_id: String,
    max_distance: u32,
    limit: usize,
    config_dir: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct PinterestSearchReq {
    asset_id: String,
}

pub(crate) fn assets_rename_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: RenameAssetsReq = match parse_req(request_json, "rename 参数") {
        Ok(v) => v,
        Err(e) => return e,
    };
    rw_json_op(db_path, |db| {
        let rep = asset_ctx::rename_assets(
            db.conn(),
            &req.asset_ids,
            req.mode == "batch",
            &req.new_name,
            &req.pattern,
            req.start_index,
        )?;
        Ok(json!({ "renamed": rep.renamed, "errors": rep.errors, "items": rep.items }))
    })
}

pub(crate) fn assets_refresh_thumbs_sync(db_path: &Path, cache_root: &Path, request_json: &str) -> MiaoFfiResult {
    let req: AssetIdsReq = match parse_req(request_json, "refresh 参数") {
        Ok(v) => v,
        Err(e) => return e,
    };
    if let Some(ro) = guard_writable_for(db_path) {
        return ro;
    }
    let engine = crate::thumb::get_or_create_engine_for_cache(cache_root);
    let out = core_result_json(
        asset_ctx::refresh_asset_thumbs_pooled(db_path, cache_root, engine.as_ref(), &req.asset_ids)
            .map(|rep| json!({ "refreshed": rep.refreshed, "errors": rep.errors })),
    );
    if engine.is_none() {
        crate::thumb::invalidate_assets_for_cache(cache_root, &req.asset_ids);
    }
    out
}

pub(crate) fn assets_find_similar_sync(db_path: &Path, cache_root: &Path, request_json: &str) -> MiaoFfiResult {
    let req: FindSimilarReq = match parse_req(request_json, "similar 参数") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let persist = guard_writable_for(db_path).is_none();
    if let Some(cfg_dir) = req
        .config_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let store = miaopic_ai::AiConfigStore::in_dir(Path::new(cfg_dir));
        if let Ok(Some(vrep)) = miaopic_ai::find_similar_visual_for_asset(
            &store,
            db_path,
            !persist,
            &req.asset_id,
            req.limit,
        ) {
            if !vrep.asset_ids.is_empty() {
                return json_ok(&json!({
                    "targetId": vrep.target_id,
                    "targetName": vrep.target_name,
                    "count": vrep.asset_ids.len(),
                    "assetIds": vrep.asset_ids,
                    "mode": "visual",
                    "engine": vrep.engine,
                    "modelKey": vrep.model_key,
                }));
            }
        }
    }
    let dhash_limit = if req.limit == 0 { 500 } else { req.limit };
    let res = asset_similar::find_similar_assets_pooled(
        db_path,
        cache_root,
        &req.asset_id,
        req.max_distance,
        dhash_limit,
        persist,
    );
    core_result_json(res.map(|rep| {
        json!({
            "targetId": rep.target_id,
            "targetName": rep.target_name,
            "count": rep.asset_ids.len(),
            "assetIds": rep.asset_ids,
            "mode": "dhash",
            "engine": "dhash64",
            "modelKey": "",
        })
    }))
}

pub(crate) fn board_append_assets_sync(db_path: &Path, board_id: &str, asset_ids_json: &str) -> MiaoFfiResult {
    let asset_ids: Vec<String> = match parse_req(asset_ids_json, "assetIds") {
        Ok(v) => v,
        Err(e) => return e,
    };
    rw_json_op(db_path, |db| {
        let rep = asset_ctx::append_assets_to_board(db.conn_mut(), board_id, &asset_ids)?;
        Ok(json!({ "boardId": rep.board_id, "boardName": rep.board_name, "added": rep.added }))
    })
}

pub(crate) fn assets_convert_format_sync(db_path: &Path, cache_root: &Path, request_json: &str) -> MiaoFfiResult {
    let req: ConvertBatchRequest = match parse_req(request_json, "convert_format 参数") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let read_only = sync_safety::is_read_only_for(db_path);
    core_result_json(convert::convert_assets_batch(db_path, read_only, &req).inspect(|report| {
        if report.overwritten {
            crate::thumb::invalidate_assets_for_cache(cache_root, &req.asset_ids);
        }
    }))
}

pub(crate) fn assets_pinterest_search_sync(
    db_path: &Path,
    cache_root: &Path,
    request_json: &str,
) -> MiaoFfiResult {
    let req: PinterestSearchReq = match parse_req(request_json, "pinterest_search 参数") {
        Ok(v) => v,
        Err(e) => return e,
    };
    core_result_json(
        crate::ai_mcp_ops::start_pinterest_search_session(db_path, cache_root, &req.asset_id)
            .map(|s| json!(s)),
    )
}
