//! MiaoPic v3 Studio 扩展 FFI 核心实现：
//! - 全库重复/相似图扫描
//! - 素材库统计洞察
//! - 空间图钉批注 CRUD
//! - 批量转码/缩放/模板重命名导出
//! - Lightbox 实时像素吸管采样

use std::path::Path;

use miaopic_core::db::annotations;
use miaopic_core::db::conn::{Db, OpenMode};
use miaopic_core::db::studio::{self, BatchExportReq};
use miaopic_core::db::sync_safety;
use miaopic_core::media::decode;
use serde::{Deserialize, Serialize};

use crate::clipboard_import::guard_writable;
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::library::json_ok;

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

fn default_exact() -> String {
    "exact".to_string()
}
fn default_dist() -> u32 {
    8
}
fn default_groups() -> usize {
    120
}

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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PixelSampleDto {
    hex: String,
    r: u8,
    g: u8,
    b: u8,
    h: i32,
    s: i32,
    l: i32,
    px: u32,
    py: u32,
    width: u32,
    height: u32,
}

pub(crate) fn scan_duplicates_sync(
    db_path: &Path,
    cache_root: &Path,
    request_json: &str,
) -> MiaoFfiResult {
    let req: ScanDuplicatesReq = if request_json.trim().is_empty() {
        ScanDuplicatesReq {
            mode: default_exact(),
            max_distance: default_dist(),
            max_groups: default_groups(),
        }
    } else {
        match serde_json::from_str(request_json) {
            Ok(v) => v,
            Err(e) => {
                return MiaoFfiResult::err(
                    MiaoFfiErrorCode::InvalidArgs,
                    format!("scan_duplicates 参数解析失败: {e}"),
                );
            }
        }
    };

    let read_only = sync_safety::is_current_read_only();
    let mode = if read_only {
        OpenMode::ReadOnly
    } else {
        OpenMode::ReadWrite
    };
    let db = match Db::open(db_path, mode) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = studio::scan_duplicates(
        db.conn(),
        cache_root,
        &req.mode,
        req.max_distance,
        req.max_groups,
        !read_only,
    );
    let _ = db.close();
    match res {
        Ok(report) => json_ok(&report),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn library_insights_sync(db_path: &Path) -> MiaoFfiResult {
    if !db_path.exists() {
        return MiaoFfiResult::err(MiaoFfiErrorCode::AssetNotFound, "素材库文件不存在");
    }
    let db = match Db::open(db_path, OpenMode::ReadOnly) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = studio::library_insights(db.conn());
    let _ = db.close();
    match res {
        Ok(insights) => json_ok(&insights),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn annotations_list_sync(db_path: &Path, asset_id: &str) -> MiaoFfiResult {
    if !db_path.exists() {
        return MiaoFfiResult::ok_json("[]".to_string());
    }
    let db = match Db::open(db_path, OpenMode::ReadOnly) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = annotations::list_annotations(db.conn(), asset_id);
    let _ = db.close();
    match res {
        Ok(list) => json_ok(&list),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn annotation_add_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let req: AddAnnotationReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("annotation_add 参数解析失败: {e}"),
            );
        }
    };
    let db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = annotations::add_annotation(
        db.conn(),
        &req.asset_id,
        req.x_norm,
        req.y_norm,
        &req.content,
        req.color.as_deref(),
    );
    let _ = db.close();
    match res {
        Ok(pin) => json_ok(&pin),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn annotation_update_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let req: UpdateAnnotationReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("annotation_update 参数解析失败: {e}"),
            );
        }
    };
    let db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = annotations::update_annotation(
        db.conn(),
        &req.id,
        req.content.as_deref(),
        req.x_norm,
        req.y_norm,
        req.color.as_deref(),
    );
    let _ = db.close();
    match res {
        Ok(pin) => json_ok(&pin),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn annotation_delete_sync(db_path: &Path, annotation_id: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = annotations::delete_annotation(db.conn(), annotation_id);
    let _ = db.close();
    match res {
        Ok(deleted) => json_ok(&serde_json::json!({ "deleted": deleted, "id": annotation_id })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn batch_export_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: BatchExportReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("batch_export 参数解析失败: {e}"),
            );
        }
    };
    let db = match Db::open(db_path, OpenMode::ReadOnly) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = studio::batch_transcode_export(db.conn(), &req);
    let _ = db.close();
    match res {
        Ok(report) => json_ok(&report),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (i32, i32, i32) {
    let rf = f64::from(r) / 255.0;
    let gf = f64::from(g) / 255.0;
    let bf = f64::from(b) / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d < 1e-6 {
        return (0, 0, (l * 100.0).round() as i32);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - rf).abs() < 1e-6 {
        (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
    } else if (max - gf).abs() < 1e-6 {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    h *= 60.0;
    (h.round() as i32 % 360, (s * 100.0).round() as i32, (l * 100.0).round() as i32)
}

pub(crate) fn sample_pixel_sync(source_path: &Path, norm_x: f64, norm_y: f64) -> MiaoFfiResult {
    let (_, img) = match decode::decode_file(source_path) {
        Ok(v) => v,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    if img.width == 0 || img.height == 0 || img.rgba.len() < 4 {
        return MiaoFfiResult::err(MiaoFfiErrorCode::DecodeFailed, "图像尺寸为空");
    }
    let px = ((norm_x.clamp(0.0, 1.0) * (img.width - 1) as f64).round() as u32).min(img.width - 1);
    let py = ((norm_y.clamp(0.0, 1.0) * (img.height - 1) as f64).round() as u32).min(img.height - 1);
    let idx = (py as usize * img.width as usize + px as usize) * 4;
    let r = img.rgba.get(idx).copied().unwrap_or(0);
    let g = img.rgba.get(idx + 1).copied().unwrap_or(0);
    let b = img.rgba.get(idx + 2).copied().unwrap_or(0);
    let (h, s, l) = rgb_to_hsl(r, g, b);
    json_ok(&PixelSampleDto {
        hex: format!("#{r:02X}{g:02X}{b:02X}"),
        r,
        g,
        b,
        h,
        s,
        l,
        px,
        py,
        width: img.width,
        height: img.height,
    })
}
