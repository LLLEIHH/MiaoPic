//! 素材右键菜单高频扩展 FFI 薄桥接层（核心逻辑位于 `miaopic-core::db::asset_ctx` / `asset_similar`）。

use std::path::Path;

use miaopic_core::db::{asset_ctx, asset_similar, pool, sync_safety};
use miaopic_core::media::convert::{self, ConvertBatchRequest};
use serde::Deserialize;
use serde_json::json;

use crate::clipboard_import::guard_writable_for;
use crate::error::MiaoFfiResult;
use crate::ffi_util::{core_result_json, parse_req, rw_json_op};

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
    let engine = crate::thumb::get_or_create_engine_for_cache(cache_root);
    let out = rw_json_op(db_path, |db| {
        let rep = asset_ctx::refresh_asset_thumbs_with_engine(db.conn(), cache_root, engine.as_ref(), &req.asset_ids)?;
        Ok(json!({ "refreshed": rep.refreshed, "errors": rep.errors }))
    });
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
    let run_ro = || {
        pool::with_ro(db_path, |db| {
            asset_similar::find_similar_assets(db.conn(), cache_root, &req.asset_id, req.max_distance, req.limit, false)
        })
    };
    let res = if guard_writable_for(db_path).is_none() {
        pool::with_rw(db_path, |db| {
            asset_similar::find_similar_assets(db.conn(), cache_root, &req.asset_id, req.max_distance, req.limit, true)
        })
        .or_else(|_| run_ro())
    } else {
        run_ro()
    };
    core_result_json(res.map(|rep| {
        json!({
            "targetId": rep.target_id,
            "targetName": rep.target_name,
            "count": rep.asset_ids.len(),
            "assetIds": rep.asset_ids,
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
    core_result_json(convert::convert_assets_batch(db_path, read_only, &req).map(|report| {
        if report.overwritten {
            crate::thumb::invalidate_assets_for_cache(cache_root, &req.asset_ids);
        }
        report
    }))
}
