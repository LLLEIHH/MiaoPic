//! 统一工具层：三级视觉供给协议（L2 按需看图/局部裁切 + L2 白板渲染预览 + L3 工程转码导出）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{json, Value};

use crate::board::{self, to_world, BoardNodeType, NodeGeo};
use crate::color::parse_hex;
use crate::db::{asset_detail, pool};
use crate::error::{MiaoError, MiaoResult};
use crate::media::cache::CacheStore;
use crate::media::convert::{
    convert_single_image, paths_refer_to_same_file, ConvertSingleParams,
};
use crate::media::decode::{decode_file, DecodedImage};
use crate::media::resize::{encode_webp, fit_dimensions, resize_to};
use crate::media::Router;

use super::{AgentPermissionTier, ConfirmRequest, RenderedImage, ToolContext, ToolOutput};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CropRectArg {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectImageArgs {
    asset_id: String,
    #[serde(default = "default_inspect_edge")]
    max_edge: u32,
    #[serde(default = "default_webp_fmt")]
    format: String,
    #[serde(default)]
    crop: Option<CropRectArg>,
}

fn default_inspect_edge() -> u32 {
    1024
}

fn default_webp_fmt() -> String {
    "webp".to_string()
}

/// L2 按需看图：自动解码（含 PSD/RAW/HDR 色调映射）→ 可选归一化局部裁切 → Lanczos3 缩放 → WebP/JPEG 编码。
pub fn inspect_asset_image(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let p: InspectImageArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("inspect_asset_image 参数错误: {e}")))?;
    let max_edge = p.max_edge.clamp(128, 2048);

    let detail = pool::with_ro(db_path, |db| asset_detail::asset_detail(db.conn(), &p.asset_id))?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("素材 {} 不存在", p.asset_id)))?;
    if detail.is_offline {
        return Err(MiaoError::InvalidArgs(format!("素材 {} 所在存储卷已离线", p.asset_id)));
    }
    let src_path = PathBuf::from(&detail.abs_path);
    let (_fmt, mut img) = decode_file(&src_path)?;
    let orig_w = img.width;
    let orig_h = img.height;

    let mut applied_crop = Value::Null;
    if let Some(crop) = p.crop {
        let cx = ((crop.x.clamp(0.0, 1.0)) * f64::from(orig_w)).floor() as u32;
        let cy = ((crop.y.clamp(0.0, 1.0)) * f64::from(orig_h)).floor() as u32;
        let cw = ((crop.w.clamp(0.01, 1.0)) * f64::from(orig_w)).round().max(1.0) as u32;
        let ch = ((crop.h.clamp(0.01, 1.0)) * f64::from(orig_h)).round().max(1.0) as u32;
        let cx = cx.min(orig_w.saturating_sub(1));
        let cy = cy.min(orig_h.saturating_sub(1));
        let cw = cw.min(orig_w - cx).max(1);
        let ch = ch.min(orig_h - cy).max(1);
        img = crop_rgba(&img, cx, cy, cw, ch)?;
        applied_crop = json!({ "x": cx, "y": cy, "width": cw, "height": ch });
    }

    let (tw, th) = fit_dimensions(img.width, img.height, max_edge);
    if tw != img.width || th != img.height {
        img = resize_to(&img, tw, th)?;
    }

    let (mime_type, bytes) = encode_preview(&img, &p.format)?;
    let meta = json!({
        "assetId": detail.id,
        "fileName": detail.file_name,
        "originalWidth": orig_w,
        "originalHeight": orig_h,
        "renderedWidth": img.width,
        "renderedHeight": img.height,
        "mimeType": mime_type,
        "bytes": bytes.len(),
        "crop": applied_crop,
    });
    Ok(ToolOutput::with_image(
        meta.clone(),
        RenderedImage {
            mime_type,
            bytes,
            width: img.width,
            height: img.height,
            meta,
        },
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenderBoardArgs {
    board_id: String,
    #[serde(default)]
    frame_node_id: Option<String>,
    #[serde(default = "default_board_edge")]
    max_edge: u32,
    #[serde(default = "default_webp_fmt")]
    format: String,
}

fn default_board_edge() -> u32 {
    1280
}

/// L2 白板渲染预览：将白板 Frame / Image / Text 节点合成到 RGBA 画布供多模态 Agent 直观审阅排版。
pub fn render_board_preview(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let p: RenderBoardArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("render_board_preview 参数错误: {e}")))?;
    let max_edge = p.max_edge.clamp(256, 2048);

    let (meta, nodes) = pool::with_ro(db_path, |db| board::load_board(db.conn(), &p.board_id))?;
    if nodes.is_empty() {
        // 空画板渲染浅灰占位画布
        let canvas = solid_canvas(640, 360, [24, 26, 32, 255]);
        let (mime_type, bytes) = encode_preview(&canvas, &p.format)?;
        let info = json!({
            "boardId": meta.id,
            "boardName": meta.name,
            "nodeCount": 0,
            "renderedWidth": 640,
            "renderedHeight": 360,
        });
        return Ok(ToolOutput::with_image(
            info.clone(),
            RenderedImage { mime_type, bytes, width: 640, height: 360, meta: info },
        ));
    }

    let geos: Vec<NodeGeo> = nodes
        .iter()
        .map(|n| NodeGeo {
            id: n.id.clone(),
            parent_id: n.parent_id.clone(),
            x: n.x,
            y: n.y,
            width: n.width,
            height: n.height,
            rotation: n.rotation,
            natural_width: n.asset.as_ref().map(|a| a.natural_width as f64),
            natural_height: n.asset.as_ref().map(|a| a.natural_height as f64),
        })
        .collect();
    let geo_map: HashMap<&str, &NodeGeo> = geos.iter().map(|g| (g.id.as_str(), g)).collect();

    // 过滤目标范围（整板或指定 Frame 及其子节点）
    let mut world_boxes = Vec::new();
    for n in &nodes {
        let in_scope = match p.frame_node_id.as_deref().filter(|s| !s.is_empty()) {
            Some(fid) => n.id == fid || n.parent_id.as_deref() == Some(fid),
            None => true,
        };
        if !in_scope {
            continue;
        }
        let (wx, wy) = to_world(&n.id, &geo_map).unwrap_or((n.x, n.y));
        world_boxes.push((n, wx, wy));
    }

    if world_boxes.is_empty() {
        return Err(MiaoError::AssetNotFound("指定的白板或 Frame 中没有可渲染节点".into()));
    }

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for (n, wx, wy) in &world_boxes {
        min_x = min_x.min(*wx);
        min_y = min_y.min(*wy);
        max_x = max_x.max(*wx + n.width.max(1.0));
        max_y = max_y.max(*wy + n.height.max(1.0));
    }
    let pad = 32.0;
    min_x -= pad;
    min_y -= pad;
    max_x += pad;
    max_y += pad;

    let world_w = (max_x - min_x).max(64.0);
    let world_h = (max_y - min_y).max(64.0);
    let scale = (f64::from(max_edge) / world_w.max(world_h)).min(1.5);
    let canvas_w = ((world_w * scale).round() as u32).clamp(128, max_edge);
    let canvas_h = ((world_h * scale).round() as u32).clamp(128, max_edge);

    let cache_root = db_path
        .parent()
        .map(|p| p.join("cache"))
        .unwrap_or_else(|| PathBuf::from("cache"));
    let thumb_cache = CacheStore::new(&cache_root);

    let mut canvas = solid_canvas(canvas_w, canvas_h, [22, 24, 30, 255]);

    // 先画 Frame 底框，再按 z_index 顺序画 Image 与 Text 卡片
    for pass in 0..2 {
        for (n, wx, wy) in &world_boxes {
            let is_frame = n.node_type == BoardNodeType::Frame;
            if (pass == 0 && !is_frame) || (pass == 1 && is_frame) {
                continue;
            }
            let px = ((*wx - min_x) * scale).round() as i32;
            let py = ((*wy - min_y) * scale).round() as i32;
            let pw = ((n.width * scale).round() as i32).max(4);
            let ph = ((n.height * scale).round() as i32).max(4);

            match n.node_type {
                BoardNodeType::Frame => {
                    let fill = extract_node_rgba(&n.props_json, "bgColor").unwrap_or([38, 42, 54, 210]);
                    draw_rect(&mut canvas, px, py, pw, ph, fill);
                    draw_border(&mut canvas, px, py, pw, ph, 2, [110, 125, 160, 255]);
                }
                BoardNodeType::Image => {
                    let mut blitted = false;
                    if let Some(aref) = &n.asset {
                        if !aref.is_offline && !aref.is_trashed {
                            let want_edge = (pw.max(ph) as u32).max(128);
                            // 优先复用本机 L2 WebP 缩略图（避免为小卡片全分辨率解码 8K/PSD/RAW 原图）
                            let decoded_opt = (!aref.file_hash.is_empty())
                                .then(|| thumb_cache.find_best_thumb(&aref.file_hash, want_edge))
                                .flatten()
                                .and_then(|(_, path, bytes)| {
                                    Router::decode_bytes(&path, &bytes).ok().map(|(_, d)| d)
                                })
                                .or_else(|| {
                                    decode_file(Path::new(&aref.abs_path)).ok().map(|(_, d)| d)
                                });
                            if let Some(decoded) = decoded_opt {
                                if let Ok(resized) = resize_to(&decoded, pw as u32, ph as u32) {
                                    blit_rgba(&mut canvas, &resized, px, py);
                                    blitted = true;
                                }
                            }
                        }
                    }
                    if !blitted {
                        draw_rect(&mut canvas, px, py, pw, ph, [56, 62, 78, 255]);
                        draw_border(&mut canvas, px, py, pw, ph, 2, [180, 95, 95, 255]);
                    }
                }
                BoardNodeType::Text => {
                    let fill = extract_node_rgba(&n.props_json, "bgColor").unwrap_or([246, 232, 178, 240]);
                    draw_rect(&mut canvas, px, py, pw, ph, fill);
                    draw_border(&mut canvas, px, py, pw, ph, 1, [205, 180, 110, 255]);
                }
            }
        }
    }

    let (mime_type, bytes) = encode_preview(&canvas, &p.format)?;
    let info = json!({
        "boardId": meta.id,
        "boardName": meta.name,
        "nodeCount": world_boxes.len(),
        "bounds": { "minX": min_x, "minY": min_y, "width": world_w, "height": world_h },
        "renderedWidth": canvas.width,
        "renderedHeight": canvas.height,
        "mimeType": mime_type,
        "bytes": bytes.len(),
    });
    Ok(ToolOutput::with_image(
        info.clone(),
        RenderedImage { mime_type, bytes, width: canvas.width, height: canvas.height, meta: info },
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportAssetArgs {
    asset_id: String,
    output_path: String,
    #[serde(default = "default_webp_fmt")]
    format: String,
    #[serde(default = "default_quality")]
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
    background_hex: Option<String>,
}

fn default_quality() -> u8 {
    88
}
fn default_true() -> bool {
    true
}
fn default_tone_map() -> String {
    "auto".to_string()
}

fn canonicalize_export_target(raw: &Path) -> MiaoResult<PathBuf> {
    use std::path::Component;
    if raw.as_os_str().is_empty() {
        return Err(MiaoError::InvalidArgs("outputPath 不能为空".into()));
    }
    if raw.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(MiaoError::InvalidArgs("导出路径禁止包含 `..` 路径穿越段".into()));
    }
    let abs = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| MiaoError::IoPermission(format!("获取当前工作目录失败: {e}")))?
            .join(raw)
    };
    if abs.exists() {
        return std::fs::canonicalize(&abs).map_err(|e| {
            MiaoError::InvalidArgs(format!("无法规范化导出目标路径 {}: {e}", abs.display()))
        });
    }
    // 对尚不存在的目标文件，定位最深已存在祖先目录做真实符号链接规范化，再拼接剩余普通子段
    let mut existing = abs.as_path();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            return Err(MiaoError::InvalidArgs(format!(
                "导出目标路径的祖先目录无效: {}",
                abs.display()
            )));
        };
        tail.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            return Err(MiaoError::InvalidArgs(format!(
                "导出目标路径的祖先目录无效: {}",
                abs.display()
            )));
        };
        existing = parent;
    }
    let mut resolved = std::fs::canonicalize(existing).map_err(|e| {
        MiaoError::InvalidArgs(format!("无法规范化导出祖先目录 {}: {e}", existing.display()))
    })?;
    for seg in tail.into_iter().rev() {
        resolved.push(seg);
    }
    Ok(resolved)
}

fn path_is_within_dir(target: &Path, dir: &Path) -> bool {
    let Ok(canon_dir) = std::fs::canonicalize(dir) else {
        return false;
    };
    target == canon_dir || target.starts_with(&canon_dir)
}

/// L3 工程转码导出：受 `GenerateExport` 权限与二次确认门控，严禁覆盖源文件或写入素材库目录。
pub fn export_asset(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::GenerateExport)?;
    let db_path = ctx.require_db()?;
    let p: ExportAssetArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("export_asset 参数错误: {e}")))?;
    let out_path = canonicalize_export_target(Path::new(p.output_path.trim()))?;

    let (detail, root_paths) = pool::with_ro(db_path, |db| {
        let det = asset_detail::asset_detail(db.conn(), &p.asset_id)?;
        let roots = crate::db::roots::list(db.conn())?
            .into_iter()
            .map(|r| PathBuf::from(r.root_path))
            .collect::<Vec<_>>();
        Ok((det, roots))
    })?;
    let detail = detail.ok_or_else(|| MiaoError::AssetNotFound(format!("素材 {} 不存在", p.asset_id)))?;
    let src_path = PathBuf::from(&detail.abs_path);

    if paths_refer_to_same_file(&src_path, &out_path) {
        return Err(MiaoError::InvalidArgs("禁止覆盖素材原图，请指定独立的导出路径".into()));
    }
    if let Some(db_dir) = db_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        if path_is_within_dir(&out_path, db_dir) {
            return Err(MiaoError::InvalidArgs(
                "禁止导出到素材库数据库目录内，请指定素材库外部的独立导出路径".into(),
            ));
        }
    }
    if root_paths.iter().any(|rp| !rp.as_os_str().is_empty() && path_is_within_dir(&out_path, rp)) {
        return Err(MiaoError::InvalidArgs(
            "禁止直接导出覆盖素材库根目录内文件，请指定素材库外部的独立导出路径".into(),
        ));
    }

    // 使用真实规范化路径比对白名单目录，彻底消除 `..`/符号链接词法绕过
    let in_allowlist = ctx.permissions.allowed_export_dirs.iter().any(|dir| {
        let d = Path::new(dir.trim());
        !d.as_os_str().is_empty() && path_is_within_dir(&out_path, d)
    });
    if !in_allowlist {
        ctx.require_confirmation(ConfirmRequest {
            title: "导出图片文件到磁盘".into(),
            summary: format!("即将把「{}」转码为 {} 并写出到：{}", detail.file_name, p.format, out_path.display()),
            affected_count: 1,
            risk_level: "high".into(),
            preview_items: vec![out_path.to_string_lossy().into_owned()],
        })?;
    }
    ctx.verify_live_auth(Some(AgentPermissionTier::GenerateExport))?;

    let res = convert_single_image(
        &ConvertSingleParams {
            src_path,
            output_path: out_path,
            asset_id: Some(detail.id),
            format: p.format,
            quality: p.quality.clamp(1, 100),
            lossless: p.lossless,
            max_edge: p.max_edge,
            hdr_to_sdr: p.hdr_to_sdr,
            tone_map: p.tone_map,
            exposure_ev: 0.0,
            background_hex: p.background_hex,
            overwrite_original: false,
            overwrite_confirmed: false,
            color_space: String::new(),
            strip_metadata: true,
            rotate_degrees: 0,
        },
        Some(db_path),
        ctx.read_only,
    )?;

    Ok(ToolOutput::json(serde_json::to_value(&res).unwrap_or_else(|_| json!({}))))
}

fn crop_rgba(src: &DecodedImage, x: u32, y: u32, w: u32, h: u32) -> MiaoResult<DecodedImage> {
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let src_stride = (src.width as usize) * 4;
    let dst_stride = (w as usize) * 4;
    for row in 0..(h as usize) {
        let src_off = ((y as usize) + row) * src_stride + (x as usize) * 4;
        let dst_off = row * dst_stride;
        out[dst_off..dst_off + dst_stride]
            .copy_from_slice(&src.rgba[src_off..src_off + dst_stride]);
    }
    DecodedImage::new_with_alpha(w, h, out, src.has_alpha)
}

fn encode_preview(img: &DecodedImage, fmt: &str) -> MiaoResult<(String, Vec<u8>)> {
    if fmt.eq_ignore_ascii_case("jpeg") || fmt.eq_ignore_ascii_case("jpg") {
        let mut rgb = Vec::with_capacity((img.width as usize) * (img.height as usize) * 3);
        for px in img.rgba.chunks_exact(4) {
            let a = u16::from(px[3]);
            let inv = 255 - a;
            rgb.push(((u16::from(px[0]) * a + 24 * inv) / 255) as u8);
            rgb.push(((u16::from(px[1]) * a + 26 * inv) / 255) as u8);
            rgb.push(((u16::from(px[2]) * a + 32 * inv) / 255) as u8);
        }
        let mut buf = Vec::new();
        let enc = jpeg_encoder::Encoder::new(&mut buf, 86);
        enc.encode(&rgb, img.width as u16, img.height as u16, jpeg_encoder::ColorType::Rgb)
            .map_err(|e| MiaoError::DecodeFailed(format!("JPEG 预览编码失败: {e}")))?;
        Ok(("image/jpeg".to_string(), buf))
    } else {
        Ok(("image/webp".to_string(), encode_webp(img, 84)))
    }
}

fn solid_canvas(w: u32, h: u32, rgba: [u8; 4]) -> DecodedImage {
    let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
    for px in buf.chunks_exact_mut(4) {
        px.copy_from_slice(&rgba);
    }
    DecodedImage { width: w, height: h, rgba: buf, has_alpha: false }
}

fn extract_node_rgba(props_json: &str, key: &str) -> Option<[u8; 4]> {
    let v: Value = serde_json::from_str(props_json).ok()?;
    let hex = v.get(key)?.as_str()?;
    let (r, g, b) = parse_hex(hex)?;
    Some([r, g, b, 230])
}

fn draw_rect(canvas: &mut DecodedImage, x: i32, y: i32, w: i32, h: i32, color: [u8; 4]) {
    let x0 = x.max(0) as u32;
    let y0 = y.max(0) as u32;
    let x1 = (x + w).min(canvas.width as i32).max(0) as u32;
    let y1 = (y + h).min(canvas.height as i32).max(0) as u32;
    let a = u16::from(color[3]);
    let inv = 255 - a;
    for py in y0..y1 {
        let row = (py as usize) * (canvas.width as usize) * 4;
        for px in x0..x1 {
            let off = row + (px as usize) * 4;
            canvas.rgba[off] = ((u16::from(color[0]) * a + u16::from(canvas.rgba[off]) * inv) / 255) as u8;
            canvas.rgba[off + 1] = ((u16::from(color[1]) * a + u16::from(canvas.rgba[off + 1]) * inv) / 255) as u8;
            canvas.rgba[off + 2] = ((u16::from(color[2]) * a + u16::from(canvas.rgba[off + 2]) * inv) / 255) as u8;
            canvas.rgba[off + 3] = 255;
        }
    }
}

fn draw_border(canvas: &mut DecodedImage, x: i32, y: i32, w: i32, h: i32, thick: i32, color: [u8; 4]) {
    draw_rect(canvas, x, y, w, thick, color);
    draw_rect(canvas, x, y + h - thick, w, thick, color);
    draw_rect(canvas, x, y, thick, h, color);
    draw_rect(canvas, x + w - thick, y, thick, h, color);
}

fn blit_rgba(canvas: &mut DecodedImage, src: &DecodedImage, x: i32, y: i32) {
    for sy in 0..src.height {
        let dy = y + sy as i32;
        if dy < 0 || dy >= canvas.height as i32 {
            continue;
        }
        for sx in 0..src.width {
            let dx = x + sx as i32;
            if dx < 0 || dx >= canvas.width as i32 {
                continue;
            }
            let soff = ((sy as usize) * (src.width as usize) + (sx as usize)) * 4;
            let doff = ((dy as usize) * (canvas.width as usize) + (dx as usize)) * 4;
            let a = u16::from(src.rgba[soff + 3]);
            let inv = 255 - a;
            canvas.rgba[doff] = ((u16::from(src.rgba[soff]) * a + u16::from(canvas.rgba[doff]) * inv) / 255) as u8;
            canvas.rgba[doff + 1] = ((u16::from(src.rgba[soff + 1]) * a + u16::from(canvas.rgba[doff + 1]) * inv) / 255) as u8;
            canvas.rgba[doff + 2] = ((u16::from(src.rgba[soff + 2]) * a + u16::from(canvas.rgba[doff + 2]) * inv) / 255) as u8;
            canvas.rgba[doff + 3] = 255;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalize_export_target_blocks_parent_dir_traversal() {
        let tmp = tempfile::TempDir::new().unwrap();
        let traversal = tmp.path().join("sub").join("..").join("escape.png");
        assert!(canonicalize_export_target(&traversal).is_err());

        let clean = tmp.path().join("safe_out.png");
        let canon = canonicalize_export_target(&clean).unwrap();
        assert!(canon.ends_with("safe_out.png"));
    }

    #[test]
    fn render_board_preview_reuses_l2_thumb_cache_without_original_decode() {
        use crate::agent_tools::{PermissionConfig, UiContextSnapshot};
        use crate::board::{BoardNodeUpsert, BoardPatch};
        use crate::db::ai_audit::ActionSource;
        use crate::db::{LibrarySession, OpenOptions};

        let tmp = tempfile::TempDir::new().unwrap();
        let lib_dir = tmp.path().join("lib");
        std::fs::create_dir_all(&lib_dir).unwrap();
        let mut session = LibrarySession::open(OpenOptions::new(&lib_dir)).unwrap();
        let db_path = session.db_path().to_path_buf();
        let file_hash = "0123456789abcdef0123456789abcdef";

        {
            let conn = session.db().conn();
            conn.execute(
                "INSERT INTO library_roots (id, name, root_path, mode, is_offline, created_at, updated_at)
                 VALUES ('r1', '主库', ?1, 'managed', 0, 1, 1)",
                [lib_dir.to_string_lossy().as_ref()],
            )
            .unwrap();
            // 故意让原图 missing.psd 不存在，验证仅靠 L2 WebP 缩略图缓存也能成功渲染非错误占位像素
            conn.execute(
                "INSERT INTO assets (id, root_id, file_name, rel_path, ext, file_size, file_hash, natural_width, natural_height, aspect_ratio, hdr_type, mtime_ms, imported_at, updated_at)
                 VALUES ('a1', 'r1', 'missing.psd', 'missing.psd', 'psd', 1024, ?1, 200, 200, 1.0, 'none', 1, 1, 1)",
                [file_hash],
            )
            .unwrap();
        }
        let board_meta =
            board::create_board(session.db().conn(), "ThumbBoard", None, None).unwrap();
        board::commit_patch(
            session.db_mut().conn_mut(),
            &board_meta.id,
            &BoardPatch {
                upserts: vec![BoardNodeUpsert {
                    id: "n1".into(),
                    parent_id: None,
                    node_type: Some(BoardNodeType::Image),
                    asset_id: Some(Some("a1".into())),
                    x: Some(0.0),
                    y: Some(0.0),
                    width: Some(120.0),
                    height: Some(120.0),
                    rotation: Some(0.0),
                    z_index: Some("a0".into()),
                    props_json: None,
                }],
                ..Default::default()
            },
        )
        .unwrap();
        session.close().unwrap();

        // 写入纯绿色 L2 缩略图至 cache/thumbs/256/01/<hash>.webp
        let cache_store = CacheStore::new(db_path.parent().unwrap().join("cache"));
        let green_img = DecodedImage {
            width: 32,
            height: 32,
            rgba: [20u8, 220, 40, 255].repeat(32 * 32),
            has_alpha: false,
        };
        let webp_bytes = encode_webp(&green_img, 90);
        let thumb_path = cache_store.bucket_thumb_path(256, file_hash).unwrap();
        std::fs::create_dir_all(thumb_path.parent().unwrap()).unwrap();
        std::fs::write(&thumb_path, &webp_bytes).unwrap();

        let perms = PermissionConfig::default();
        let ui = UiContextSnapshot::default();
        let tctx = ToolContext {
            db_path: Some(&db_path),
            read_only: true,
            source: ActionSource::BuiltinAction,
            client_name: "Test",
            permissions: &perms,
            ui_context: &ui,
            confirm_hook: None,
            write_guard: None,
        };
        let out = render_board_preview(
            &tctx,
            json!({ "boardId": board_meta.id, "maxEdge": 256 }),
        )
        .unwrap();
        let rendered = out.image.expect("应返回白板预览图");
        let (_, preview) = Router::decode_bytes(Path::new("preview.webp"), &rendered.bytes).unwrap();
        // 中心像素应反映绿色 L2 缩略图，而非未命中错误占位色 [56, 62, 78]
        let cx = (preview.width / 2) as usize;
        let cy = (preview.height / 2) as usize;
        let off = (cy * preview.width as usize + cx) * 4;
        assert!(
            preview.rgba[off + 1] > 160 && preview.rgba[off] < 90,
            "中心像素应由 L2 绿色缩略图绘制，实际 RGBA={:?}",
            &preview.rgba[off..off + 4]
        );
    }
}
