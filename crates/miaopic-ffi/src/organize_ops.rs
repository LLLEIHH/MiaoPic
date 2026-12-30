//! Step 1.3 素材整理与元数据读写 FFI 核心逻辑（详情 / 星标 / 备注 / 标签 / 多分组 / 回收站 / 文件夹 CRUD）。

use std::path::Path;

use miaopic_core::db::asset_detail::{self, AssetMetaPatch};
use miaopic_core::db::asset_ops::{self, AssetRemoveMode, AssignMode};
use miaopic_core::db::{folder_export, folders, indexed_fs, pool, tags};
use serde::Deserialize;
use serde_json::json;

use crate::error::MiaoFfiResult;
use crate::ffi_util::{core_result_json, parse_req, ro_json_op, rw_json_op};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateMetaReq {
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
struct AssignFoldersReq {
    asset_ids: Vec<String>,
    folder_ids: Vec<String>,
    #[serde(default = "default_add")]
    mode: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveAssetsReq {
    asset_ids: Vec<String>,
    #[serde(default = "default_trash")]
    mode: String,
}

fn default_add() -> String { "add".to_string() }
fn default_trash() -> String { "trash".to_string() }

pub(crate) fn asset_detail_sync(db_path: &Path, asset_id: &str) -> MiaoFfiResult {
    let initial = match pool::with_ro(db_path, |db| asset_detail::asset_detail(db.conn(), asset_id)) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    if let Some(ref d) = initial {
        let needs_enrich =
            !d.is_offline && (d.palettes.is_empty() || d.natural_width == 0 || d.file_hash.is_empty());
        if needs_enrich
            && crate::clipboard_import::guard_writable_for(db_path).is_none()
            && miaopic_core::media::asset_enrich::enrich_single_asset_on_demand(
                db_path,
                &d.id,
                Path::new(&d.abs_path),
                &d.file_hash,
            )
            .unwrap_or(false)
        {
            return ro_json_op(db_path, |db| asset_detail::asset_detail(db.conn(), asset_id));
        }
    }
    crate::ffi_util::json_ok(&initial)
}

pub(crate) fn update_meta_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: UpdateMetaReq = match parse_req(request_json, "request_json") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let patch = AssetMetaPatch {
        rating: req.rating,
        note: req.note,
        source_url: req.source_url,
        add_tags: req.add_tags,
        remove_tags: req.remove_tags,
    };
    rw_json_op(db_path, |db| {
        let updated = asset_detail::update_meta(db.conn_mut(), &req.asset_ids, &patch)?;
        Ok(json!({ "updated": updated }))
    })
}

pub(crate) fn assign_folders_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: AssignFoldersReq = match parse_req(request_json, "request_json") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mode = match AssignMode::parse(&req.mode) {
        Ok(m) => m,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    rw_json_op(db_path, |db| {
        let affected = asset_ops::assign_folders(db.conn_mut(), &req.asset_ids, &req.folder_ids, mode)?;
        Ok(json!({ "affected": affected }))
    })
}

pub(crate) fn remove_assets_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: RemoveAssetsReq = match parse_req(request_json, "request_json") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mode = match AssetRemoveMode::parse(&req.mode) {
        Ok(m) => m,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    rw_json_op(db_path, |db| {
        let r = asset_ops::remove_assets(db.conn_mut(), &req.asset_ids, mode)?;
        if matches!(mode, AssetRemoveMode::IndexOnly | AssetRemoveMode::Permanent) {
            let _ = tags::prune_orphan_tags(db.conn());
        }
        Ok(json!({
            "affected": r.affected,
            "referencedBoards": r.referenced_boards,
            "fileErrors": r.file_errors,
            "mode": req.mode,
        }))
    })
}

pub(crate) fn folder_create_sync(db_path: &Path, parent_id: Option<&str>, name: &str) -> MiaoFfiResult {
    folder_create_at_sync(db_path, parent_id, name, None, false)
}

pub(crate) fn folder_create_at_sync(
    db_path: &Path,
    parent_id: Option<&str>,
    name: &str,
    after_folder_id: Option<&str>,
    prepend: bool,
) -> MiaoFfiResult {
    rw_json_op(db_path, |db| {
        let pos = if prepend {
            folders::InsertPosition::Start
        } else if let Some(after) = after_folder_id.map(str::trim).filter(|s| !s.is_empty()) {
            folders::InsertPosition::After(after)
        } else {
            folders::InsertPosition::End
        };
        let f = folders::create_at(db.conn(), parent_id, name, pos)?;
        let _ = indexed_fs::sync_folder_create_disk(db.conn(), db_path, &f.id);
        Ok(json!({
            "id": f.id,
            "parentId": f.parent_id,
            "name": f.name,
            "path": f.path,
            "sortOrder": f.sort_order,
        }))
    })
}

pub(crate) fn folder_rename_sync(db_path: &Path, folder_id: &str, new_name: &str) -> MiaoFfiResult {
    rw_json_op(db_path, |db| {
        indexed_fs::rename_folder_synced(db.conn_mut(), db_path, folder_id, new_name)?;
        Ok(json!({ "id": folder_id, "name": new_name }))
    })
}

pub(crate) fn folder_move_sync(
    db_path: &Path,
    folder_id: &str,
    new_parent_id: Option<&str>,
) -> MiaoFfiResult {
    rw_json_op(db_path, |db| {
        indexed_fs::move_folder_synced(db.conn_mut(), db_path, folder_id, new_parent_id)?;
        Ok(json!({ "id": folder_id, "parentId": new_parent_id }))
    })
}

pub(crate) fn folder_reorder_sync(
    db_path: &Path,
    folder_id: &str,
    before_folder_id: Option<&str>,
) -> MiaoFfiResult {
    rw_json_op(db_path, |db| {
        let sort_order = folders::reorder(db.conn_mut(), folder_id, before_folder_id)?;
        Ok(json!({
            "id": folder_id,
            "beforeFolderId": before_folder_id,
            "sortOrder": sort_order,
        }))
    })
}

pub(crate) fn folder_set_color_sync(db_path: &Path, folder_id: &str, color: Option<&str>) -> MiaoFfiResult {
    rw_json_op(db_path, |db| {
        let norm = folders::set_color(db.conn(), folder_id, color)?;
        Ok(json!({ "id": folder_id, "color": norm }))
    })
}

pub(crate) fn folder_delete_sync(db_path: &Path, folder_id: &str) -> MiaoFfiResult {
    rw_json_op(db_path, |db| {
        folders::delete(db.conn(), folder_id)?;
        Ok(json!({ "id": folder_id }))
    })
}

pub(crate) fn folder_dissolve_plan_sync(db_path: &Path, folder_id: &str) -> MiaoFfiResult {
    ro_json_op(db_path, |db| folders::plan_dissolve(db.conn(), folder_id))
}

pub(crate) fn folder_export_sync(db_path: &Path, folder_id: &str, target_dir: &Path) -> MiaoFfiResult {
    core_result_json(folder_export::export_folder_tree_pooled(db_path, folder_id, target_dir))
}

pub(crate) fn folder_dissolve_sync(db_path: &Path, folder_id: &str) -> MiaoFfiResult {
    rw_json_op(db_path, |db| indexed_fs::dissolve_folder_synced(db.conn_mut(), db_path, folder_id))
}

pub(crate) fn folder_delete_plan_sync(db_path: &Path, folder_id: &str) -> MiaoFfiResult {
    ro_json_op(db_path, |db| {
        let p = indexed_fs::plan_folder_delete_synced(db.conn(), db_path, folder_id)?;
        let exclusive_list: Vec<_> = p
            .exclusive_assets
            .into_iter()
            .map(|e| json!({ "id": e.id, "absPath": e.abs_path }))
            .collect();
        Ok(json!({
            "folderId": p.folder_id,
            "folderName": p.folder_name,
            "subfolderCount": p.subfolder_count,
            "exclusiveCount": exclusive_list.len(),
            "sharedCount": p.shared_asset_count,
            "sharedRelocateCount": p.shared_relocate_count,
            "defaultRelocateTarget": p.default_relocate_target,
            "exclusiveAssets": exclusive_list,
        }))
    })
}

pub(crate) fn folder_delete_with_assets_sync(db_path: &Path, folder_id: &str) -> MiaoFfiResult {
    rw_json_op(db_path, |db| {
        let out = indexed_fs::delete_folder_with_assets_synced(db.conn_mut(), db_path, folder_id)?;
        let _ = tags::prune_orphan_tags(db.conn());
        Ok(out)
    })
}

pub(crate) fn tag_rename_sync(db_path: &Path, tag_id: &str, new_name: &str) -> MiaoFfiResult {
    rw_json_op(db_path, |db| {
        tags::rename_tag(db.conn(), tag_id, new_name)?;
        Ok(json!({ "id": tag_id, "name": new_name }))
    })
}

pub(crate) fn tag_delete_sync(db_path: &Path, tag_id: &str) -> MiaoFfiResult {
    rw_json_op(db_path, |db| {
        let detached = tags::delete_tag(db.conn(), tag_id)?;
        Ok(json!({ "id": tag_id, "detached": detached }))
    })
}
