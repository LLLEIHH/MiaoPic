//! Step 1.3 素材整理与元数据读写 FFI 核心逻辑（详情 / 星标 / 备注 / 标签 / 多分组 / 回收站 / 文件夹 CRUD）。

use std::path::Path;

use miaopic_core::db::asset_detail::{self, AssetDetail, AssetMetaPatch, FolderRef, PaletteSwatch};
use miaopic_core::db::asset_ops::{self, AssetRemoveMode, AssignMode};
use miaopic_core::db::folder_export;
use miaopic_core::db::folders::{self, Folder};
use miaopic_core::db::pool;
use miaopic_core::db::tags::{self, TagRef};
use serde::{Deserialize, Serialize};

use crate::clipboard_import::guard_writable;
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::library::json_ok;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PaletteSwatchDto {
    rank: i64,
    hex: String,
    lab_l: f64,
    lab_a: f64,
    lab_b: f64,
    ratio: f64,
}

impl From<PaletteSwatch> for PaletteSwatchDto {
    fn from(s: PaletteSwatch) -> Self {
        Self {
            rank: s.rank,
            hex: s.hex,
            lab_l: s.lab_l,
            lab_a: s.lab_a,
            lab_b: s.lab_b,
            ratio: s.ratio,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FolderRefDto {
    id: String,
    name: String,
}

impl From<FolderRef> for FolderRefDto {
    fn from(f: FolderRef) -> Self {
        Self { id: f.id, name: f.name }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TagRefDto {
    id: String,
    name: String,
    color: Option<String>,
}

impl From<TagRef> for TagRefDto {
    fn from(t: TagRef) -> Self {
        Self { id: t.id, name: t.name, color: t.color }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AssetDetailDto {
    id: String,
    file_name: String,
    ext: String,
    file_hash: String,
    file_size: i64,
    natural_width: i64,
    natural_height: i64,
    aspect_ratio: f64,
    color_mode: String,
    bit_depth: i64,
    icc_profile: Option<String>,
    hdr_type: String,
    rating: i64,
    note: String,
    source_url: String,
    imported_at: i64,
    mtime_ms: i64,
    abs_path: String,
    root_name: String,
    is_offline: bool,
    palettes: Vec<PaletteSwatchDto>,
    folders: Vec<FolderRefDto>,
    tags: Vec<TagRefDto>,
}

impl From<AssetDetail> for AssetDetailDto {
    fn from(d: AssetDetail) -> Self {
        Self {
            id: d.id,
            file_name: d.file_name,
            ext: d.ext,
            file_hash: d.file_hash,
            file_size: d.file_size,
            natural_width: d.natural_width,
            natural_height: d.natural_height,
            aspect_ratio: d.aspect_ratio,
            color_mode: d.color_mode,
            bit_depth: d.bit_depth,
            icc_profile: d.icc_profile,
            hdr_type: d.hdr_type,
            rating: d.rating,
            note: d.note,
            source_url: d.source_url,
            imported_at: d.imported_at,
            mtime_ms: d.mtime_ms,
            abs_path: d.abs_path,
            root_name: d.root_name,
            is_offline: d.is_offline,
            palettes: d.palettes.into_iter().map(PaletteSwatchDto::from).collect(),
            folders: d.folders.into_iter().map(FolderRefDto::from).collect(),
            tags: d.tags.into_iter().map(TagRefDto::from).collect(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FolderDto {
    id: String,
    parent_id: Option<String>,
    name: String,
    path: String,
}

impl From<Folder> for FolderDto {
    fn from(f: Folder) -> Self {
        Self { id: f.id, parent_id: f.parent_id, name: f.name, path: f.path }
    }
}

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

fn default_add() -> String {
    "add".to_string()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveAssetsReq {
    asset_ids: Vec<String>,
    #[serde(default = "default_trash")]
    mode: String,
}

fn default_trash() -> String {
    "trash".to_string()
}

pub(crate) fn asset_detail_sync(db_path: &Path, asset_id: &str) -> MiaoFfiResult {
    match pool::with_ro(db_path, |db| asset_detail::asset_detail(db.conn(), asset_id)) {
        Ok(Some(detail)) => json_ok(&AssetDetailDto::from(detail)),
        Ok(None) => MiaoFfiResult::ok_json("null".to_string()),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn update_meta_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let req: UpdateMetaReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("request_json 解析失败: {e}"));
        }
    };
    let patch = AssetMetaPatch {
        rating: req.rating,
        note: req.note,
        source_url: req.source_url,
        add_tags: req.add_tags,
        remove_tags: req.remove_tags,
    };
    match pool::with_rw(db_path, |db| {
        asset_detail::update_meta(db.conn_mut(), &req.asset_ids, &patch)
    }) {
        Ok(updated) => json_ok(&serde_json::json!({ "updated": updated })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn assign_folders_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let req: AssignFoldersReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("request_json 解析失败: {e}"));
        }
    };
    let mode = match AssignMode::parse(&req.mode) {
        Ok(m) => m,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    match pool::with_rw(db_path, |db| {
        asset_ops::assign_folders(db.conn_mut(), &req.asset_ids, &req.folder_ids, mode)
    }) {
        Ok(affected) => json_ok(&serde_json::json!({ "affected": affected })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn remove_assets_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let req: RemoveAssetsReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("request_json 解析失败: {e}"));
        }
    };
    let mode = match AssetRemoveMode::parse(&req.mode) {
        Ok(m) => m,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = pool::with_rw(db_path, |db| {
        let out = asset_ops::remove_assets(db.conn_mut(), &req.asset_ids, mode)?;
        if matches!(mode, AssetRemoveMode::IndexOnly | AssetRemoveMode::Permanent) {
            let _ = tags::prune_orphan_tags(db.conn());
        }
        Ok(out)
    });
    match res {
        Ok(r) => json_ok(&serde_json::json!({
            "affected": r.affected,
            "referencedBoards": r.referenced_boards,
            "fileErrors": r.file_errors,
            "mode": req.mode,
        })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn folder_create_sync(db_path: &Path, parent_id: Option<&str>, name: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let res = pool::with_rw(db_path, |db| {
        let f = folders::create(db.conn(), parent_id, name)?;
        let _ = miaopic_core::db::indexed_fs::sync_folder_create_disk(db.conn(), db_path, &f.id);
        Ok(f)
    });
    match res {
        Ok(f) => json_ok(&FolderDto::from(f)),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn folder_rename_sync(db_path: &Path, folder_id: &str, new_name: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let res = pool::with_rw(db_path, |db| {
        let old_rel = miaopic_core::db::indexed_fs::folder_rel_dir(db.conn(), Some(folder_id))
            .unwrap_or_default();
        folders::rename(db.conn(), folder_id, new_name)?;
        let _ = miaopic_core::db::indexed_fs::sync_folder_rename_disk(
            db.conn(),
            db_path,
            folder_id,
            &old_rel,
        );
        Ok(())
    });
    match res {
        Ok(()) => json_ok(&serde_json::json!({ "id": folder_id, "name": new_name })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn folder_set_color_sync(
    db_path: &Path,
    folder_id: &str,
    color: Option<&str>,
) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    match pool::with_rw(db_path, |db| folders::set_color(db.conn(), folder_id, color)) {
        Ok(norm) => json_ok(&serde_json::json!({ "id": folder_id, "color": norm })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn folder_move_sync(db_path: &Path, folder_id: &str, new_parent_id: Option<&str>) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    match pool::with_rw(db_path, |db| folders::move_to(db.conn_mut(), folder_id, new_parent_id)) {
        Ok(()) => json_ok(&serde_json::json!({ "id": folder_id, "parentId": new_parent_id })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn folder_delete_sync(db_path: &Path, folder_id: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    match pool::with_rw(db_path, |db| folders::delete(db.conn(), folder_id)) {
        Ok(()) => json_ok(&serde_json::json!({ "id": folder_id })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn folder_dissolve_plan_sync(db_path: &Path, folder_id: &str) -> MiaoFfiResult {
    match pool::with_ro(db_path, |db| folders::plan_dissolve(db.conn(), folder_id)) {
        Ok(p) => json_ok(&serde_json::json!({
            "folderId": p.folder_id,
            "folderName": p.folder_name,
            "parentId": p.parent_id,
            "parentName": p.parent_name,
            "directChildFolderCount": p.direct_child_folder_count,
            "directAssetCount": p.direct_asset_count,
            "uncategorizedAssetCount": p.uncategorized_asset_count,
        })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn folder_export_sync(
    db_path: &Path,
    folder_id: &str,
    target_dir: &Path,
) -> MiaoFfiResult {
    match pool::with_ro(db_path, |db| {
        folder_export::export_folder_tree(db.conn(), folder_id, target_dir)
    }) {
        Ok(r) => json_ok(&serde_json::json!({
            "folderId": r.folder_id,
            "folderName": r.folder_name,
            "exportRootPath": r.export_root_path,
            "exportedFolders": r.exported_folders,
            "exportedFiles": r.exported_files,
            "missingFiles": r.missing_files,
            "failedFiles": r.failed_files,
            "totalBytes": r.total_bytes,
        })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn folder_dissolve_sync(db_path: &Path, folder_id: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    match pool::with_rw(db_path, |db| folders::dissolve(db.conn_mut(), folder_id)) {
        Ok(r) => json_ok(&serde_json::json!({
            "id": r.folder_id,
            "parentId": r.parent_id,
            "movedChildren": r.moved_children,
            "movedAssets": r.moved_assets,
            "uncategorizedAssets": r.uncategorized_assets,
        })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn folder_delete_plan_sync(db_path: &Path, folder_id: &str) -> MiaoFfiResult {
    match pool::with_ro(db_path, |db| folders::plan_delete_with_assets(db.conn(), folder_id)) {
        Ok(p) => {
            let exclusive_list: Vec<serde_json::Value> = p
                .exclusive_assets
                .into_iter()
                .map(|e| serde_json::json!({ "id": e.id, "absPath": e.abs_path }))
                .collect();
            json_ok(&serde_json::json!({
                "folderId": p.folder_id,
                "folderName": p.folder_name,
                "subfolderCount": p.subfolder_count,
                "exclusiveCount": exclusive_list.len(),
                "sharedCount": p.shared_asset_count,
                "exclusiveAssets": exclusive_list,
            }))
        }
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn folder_delete_with_assets_sync(db_path: &Path, folder_id: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let res = pool::with_rw(db_path, |db| {
        let out = folders::delete_with_exclusive_assets(db.conn_mut(), folder_id)?;
        let _ = tags::prune_orphan_tags(db.conn());
        Ok(out)
    });
    match res {
        Ok(r) => json_ok(&serde_json::json!({
            "id": r.folder_id,
            "deletedExclusive": r.deleted_exclusive_assets,
            "preservedShared": r.preserved_shared_assets,
        })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn tag_rename_sync(db_path: &Path, tag_id: &str, new_name: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    match pool::with_rw(db_path, |db| tags::rename_tag(db.conn(), tag_id, new_name)) {
        Ok(()) => json_ok(&serde_json::json!({ "id": tag_id, "name": new_name })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn tag_delete_sync(db_path: &Path, tag_id: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    match pool::with_rw(db_path, |db| tags::delete_tag(db.conn(), tag_id)) {
        Ok(detached) => json_ok(&serde_json::json!({ "id": tag_id, "detached": detached })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}
