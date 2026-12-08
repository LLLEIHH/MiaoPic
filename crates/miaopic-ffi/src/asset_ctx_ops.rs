//! 素材右键菜单高频扩展 FFI 薄桥接层（核心逻辑全部位于 `miaopic-core::db::asset_ctx` / `asset_similar`）。

use std::path::Path;

use miaopic_core::db::asset_ctx;
use miaopic_core::db::asset_similar;
use miaopic_core::db::pool;
use miaopic_core::db::sync_safety;
use miaopic_core::media::convert::{self, ConvertBatchRequest};
use serde::Deserialize;
use serde_json::json;

use crate::clipboard_import::guard_writable;
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::library::json_ok;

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
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let req: RenameAssetsReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("rename 参数错误: {e}")),
    };
    let res = pool::with_rw(db_path, |db| {
        asset_ctx::rename_assets(
            db.conn(),
            &req.asset_ids,
            req.mode == "batch",
            &req.new_name,
            &req.pattern,
            req.start_index,
        )
    });
    match res {
        Ok(rep) => json_ok(&json!({
            "renamed": rep.renamed,
            "errors": rep.errors,
            "items": rep.items,
        })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn assets_refresh_thumbs_sync(
    db_path: &Path,
    cache_root: &Path,
    request_json: &str,
) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let req: AssetIdsReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("refresh 参数错误: {e}")),
    };
    let engine = crate::thumb::get_or_create_engine_for_cache(cache_root);
    let res = pool::with_rw(db_path, |db| {
        asset_ctx::refresh_asset_thumbs_with_engine(
            db.conn(),
            cache_root,
            engine.as_ref(),
            &req.asset_ids,
        )
    });
    if engine.is_none() {
        crate::thumb::invalidate_assets_for_cache(cache_root, &req.asset_ids);
    }
    match res {
        Ok(rep) => json_ok(&json!({ "refreshed": rep.refreshed, "errors": rep.errors })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn assets_find_similar_sync(
    db_path: &Path,
    cache_root: &Path,
    request_json: &str,
) -> MiaoFfiResult {
    let req: FindSimilarReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("similar 参数错误: {e}")),
    };
    let writable = guard_writable().is_none();
    let res = if writable {
        pool::with_rw(db_path, |db| {
            asset_similar::find_similar_assets(
                db.conn(),
                cache_root,
                &req.asset_id,
                req.max_distance,
                req.limit,
                true,
            )
        })
        .or_else(|_| {
            pool::with_ro(db_path, |db| {
                asset_similar::find_similar_assets(
                    db.conn(),
                    cache_root,
                    &req.asset_id,
                    req.max_distance,
                    req.limit,
                    false,
                )
            })
        })
    } else {
        pool::with_ro(db_path, |db| {
            asset_similar::find_similar_assets(
                db.conn(),
                cache_root,
                &req.asset_id,
                req.max_distance,
                req.limit,
                false,
            )
        })
    };
    match res {
        Ok(rep) => json_ok(&json!({
            "targetId": rep.target_id,
            "targetName": rep.target_name,
            "count": rep.asset_ids.len(),
            "assetIds": rep.asset_ids,
        })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn board_append_assets_sync(
    db_path: &Path,
    board_id: &str,
    asset_ids_json: &str,
) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let asset_ids: Vec<String> = match serde_json::from_str(asset_ids_json) {
        Ok(v) => v,
        Err(e) => return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("assetIds 解析错误: {e}")),
    };
    let res = pool::with_rw(db_path, |db| {
        asset_ctx::append_assets_to_board(db.conn_mut(), board_id, &asset_ids)
    });
    match res {
        Ok(rep) => json_ok(&json!({
            "boardId": rep.board_id,
            "boardName": rep.board_name,
            "added": rep.added,
        })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn assets_convert_format_sync(
    db_path: &Path,
    cache_root: &Path,
    request_json: &str,
) -> MiaoFfiResult {
    let req: ConvertBatchRequest = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("convert_format 参数错误: {e}"),
            );
        }
    };
    let read_only = sync_safety::is_current_read_only();
    match convert::convert_assets_batch(db_path, read_only, &req) {
        Ok(report) => {
            if report.overwritten {
                crate::thumb::invalidate_assets_for_cache(cache_root, &req.asset_ids);
            }
            json_ok(&report)
        }
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}
