//! MiaoPic v3 Studio 扩展 FFI 核心实现（全库去重 / 库洞察 / 空间批注 CRUD / 批量转码导出）。

use std::path::Path;

use miaopic_core::db::annotations;
use miaopic_core::db::studio::{self, BatchExportReq};
use miaopic_core::db::sync_safety;
use serde::Deserialize;
use serde_json::json;

use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{parse_opt_req, parse_req, ro_json_op, rw_json_op};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScanDuplicatesReq {
    #[serde(default = "default_exact")]
    mode: String,
    #[serde(default = "default_dist")]
    max_distance: u32,
    #[serde(default = "default_groups")]
    max_groups: usize,
}

impl Default for ScanDuplicatesReq {
    fn default() -> Self {
        Self { mode: default_exact(), max_distance: default_dist(), max_groups: default_groups() }
    }
}

fn default_exact() -> String { "exact".to_string() }
fn default_dist() -> u32 { 8 }
fn default_groups() -> usize { 120 }

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddAnnotationReq {
    asset_id: String,
    x_norm: f64,
    y_norm: f64,
    content: String,
    #[serde(default)]
    color: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateAnnotationReq {
    id: String,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    x_norm: Option<f64>,
    #[serde(default)]
    y_norm: Option<f64>,
    #[serde(default)]
    color: Option<String>,
}

pub(crate) fn scan_duplicates_sync(db_path: &Path, cache_root: &Path, request_json: &str) -> MiaoFfiResult {
    let req: ScanDuplicatesReq = match parse_opt_req(request_json, "scan_duplicates 参数") {
        Ok(v) => v,
        Err(e) => return e,
    };
    if sync_safety::is_read_only_for(db_path) {
        ro_json_op(db_path, |db| {
            studio::scan_duplicates(db.conn(), cache_root, &req.mode, req.max_distance, req.max_groups, false)
        })
    } else {
        rw_json_op(db_path, |db| {
            studio::scan_duplicates(db.conn(), cache_root, &req.mode, req.max_distance, req.max_groups, true)
        })
    }
}

pub(crate) fn library_insights_sync(db_path: &Path) -> MiaoFfiResult {
    if !db_path.exists() {
        return MiaoFfiResult::err(MiaoFfiErrorCode::AssetNotFound, "素材库文件不存在");
    }
    ro_json_op(db_path, |db| studio::library_insights(db.conn()))
}

pub(crate) fn annotations_list_sync(db_path: &Path, asset_id: &str) -> MiaoFfiResult {
    if !db_path.exists() {
        return MiaoFfiResult::ok_json("[]".to_string());
    }
    ro_json_op(db_path, |db| annotations::list_annotations(db.conn(), asset_id))
}

pub(crate) fn annotation_add_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: AddAnnotationReq = match parse_req(request_json, "annotation_add 参数") {
        Ok(v) => v,
        Err(e) => return e,
    };
    rw_json_op(db_path, |db| {
        annotations::add_annotation(db.conn(), &req.asset_id, req.x_norm, req.y_norm, &req.content, req.color.as_deref())
    })
}

pub(crate) fn annotation_update_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: UpdateAnnotationReq = match parse_req(request_json, "annotation_update 参数") {
        Ok(v) => v,
        Err(e) => return e,
    };
    rw_json_op(db_path, |db| {
        annotations::update_annotation(db.conn(), &req.id, req.content.as_deref(), req.x_norm, req.y_norm, req.color.as_deref())
    })
}

pub(crate) fn annotation_delete_sync(db_path: &Path, annotation_id: &str) -> MiaoFfiResult {
    rw_json_op(db_path, |db| {
        let deleted = annotations::delete_annotation(db.conn(), annotation_id)?;
        Ok(json!({ "deleted": deleted, "id": annotation_id }))
    })
}

pub(crate) fn batch_export_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: BatchExportReq = match parse_req(request_json, "batch_export 参数") {
        Ok(v) => v,
        Err(e) => return e,
    };
    ro_json_op(db_path, |db| studio::batch_transcode_export(db.conn(), &req))
}
