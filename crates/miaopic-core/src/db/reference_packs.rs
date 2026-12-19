//! 多模态参考包（`reference_packs` / `reference_pack_items`，Schema v15）。
//!
//! 职责：
//! 1. 一等实体 CRUD：角色/风格/光影/构图等多图参考包 + Prompt 模板 + 风格便签；
//! 2. 双向打通 Moodboard 白板：支持从白板指定 `Frame` 一键创建/同步参考包；
//! 3. 纯 Rust 离线导出：生成带角色色条与索引角标的参考拼图（PNG/WebP）+ 标准 `reference-pack.json`。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::board::{self, BoardNodeType};
use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::{decode_file, DecodedImage};
use crate::media::resize::{encode_webp, fit_dimensions, resize_to, DEFAULT_WEBP_QUALITY};

use super::fractional;
use super::ids::new_id;
use super::migrate::now_ms;
use super::util::{join_root_rel, with_savepoint, write_part_atomic};

/// 允许的参考角色类型（统一规范化存储）。
pub const VALID_ROLES: &[&str] = &["character", "style", "lighting", "composition", "reference"];

pub fn normalize_role(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "character" | "char" | "角色" => "character".into(),
        "style" | "风格" => "style".into(),
        "lighting" | "light" | "光影" => "lighting".into(),
        "composition" | "comp" | "layout" | "构图" => "composition".into(),
        _ => "reference".into(),
    }
}

/// 参考包列表摘要。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferencePackSummary {
    pub id: String,
    pub name: String,
    pub prompt_template: String,
    pub negative_prompt: String,
    pub style_notes: String,
    pub source_board_id: Option<String>,
    pub source_frame_id: Option<String>,
    pub item_count: i64,
    pub cover_asset_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 参考包成员写入条目。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferencePackItemInput {
    pub asset_id: String,
    #[serde(default = "default_role")]
    pub role: String,
    #[serde(default = "default_weight")]
    pub weight: f64,
}

fn default_role() -> String {
    "reference".into()
}

fn default_weight() -> f64 {
    1.0
}

/// 参考包成员详情（带素材文件信息）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferencePackItemDetail {
    pub asset_id: String,
    pub role: String,
    pub weight: f64,
    pub sort_order: String,
    pub added_at: i64,
    pub file_name: String,
    pub ext: String,
    pub natural_width: i64,
    pub natural_height: i64,
    pub abs_path: String,
    pub is_offline: bool,
}

/// 参考包完整详情。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferencePackDetail {
    pub pack: ReferencePackSummary,
    pub items: Vec<ReferencePackItemDetail>,
}

/// 创建或更新参考包的请求体。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferencePackUpsert {
    pub name: String,
    #[serde(default)]
    pub prompt_template: String,
    #[serde(default)]
    pub negative_prompt: String,
    #[serde(default)]
    pub style_notes: String,
    #[serde(default)]
    pub source_board_id: Option<String>,
    #[serde(default)]
    pub source_frame_id: Option<String>,
    #[serde(default)]
    pub items: Vec<ReferencePackItemInput>,
}

/// 参考拼图 + JSON 导出参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferencePackExportRequest {
    pub output_dir: String,
    #[serde(default = "default_export_fmt")]
    pub format: String,
    #[serde(default = "default_tile_size")]
    pub tile_size: u32,
    #[serde(default)]
    pub columns: u32,
}

fn default_export_fmt() -> String {
    "png".into()
}

fn default_tile_size() -> u32 {
    512
}

/// 参考拼图 + JSON 导出结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferencePackExportOutcome {
    pub pack_id: String,
    pub pack_name: String,
    pub collage_path: String,
    pub manifest_path: String,
    pub width: u32,
    pub height: u32,
    pub exported_items: usize,
}

/// 创建新参考包。
pub fn create_pack(conn: &Connection, input: &ReferencePackUpsert) -> MiaoResult<ReferencePackDetail> {
    let name = input.name.trim();
    if name.is_empty() {
        return Err(MiaoError::InvalidArgs("参考包名称不能为空".into()));
    }
    let id = new_id();
    let now = now_ms();
    with_savepoint(conn, "create_ref_pack", || {
        conn.execute(
            "INSERT INTO reference_packs
             (id, name, prompt_template, negative_prompt, style_notes, source_board_id, source_frame_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            params![
                id,
                name,
                input.prompt_template.trim(),
                input.negative_prompt.trim(),
                input.style_notes.trim(),
                input.source_board_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
                input.source_frame_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
                now,
            ],
        )?;
        replace_pack_items_inner(conn, &id, &input.items, now)?;
        get_pack_detail(conn, &id)?
            .ok_or_else(|| MiaoError::Unknown("创建参考包后读取失败".into()))
    })
}

/// 更新参考包元信息与有序成员列表。
pub fn update_pack(
    conn: &Connection,
    pack_id: &str,
    input: &ReferencePackUpsert,
) -> MiaoResult<ReferencePackDetail> {
    let name = input.name.trim();
    if name.is_empty() {
        return Err(MiaoError::InvalidArgs("参考包名称不能为空".into()));
    }
    let now = now_ms();
    with_savepoint(conn, "update_ref_pack", || {
        let changed = conn.execute(
            "UPDATE reference_packs
             SET name = ?2,
                 prompt_template = ?3,
                 negative_prompt = ?4,
                 style_notes = ?5,
                 updated_at = ?6
             WHERE id = ?1",
            params![
                pack_id,
                name,
                input.prompt_template.trim(),
                input.negative_prompt.trim(),
                input.style_notes.trim(),
                now,
            ],
        )?;
        if changed == 0 {
            return Err(MiaoError::AssetNotFound(format!("参考包 {pack_id} 不存在")));
        }
        replace_pack_items_inner(conn, pack_id, &input.items, now)?;
        get_pack_detail(conn, pack_id)?
            .ok_or_else(|| MiaoError::AssetNotFound(format!("参考包 {pack_id} 不存在")))
    })
}

/// 删除参考包（级联删除 `reference_pack_items`，绝不触碰原素材文件）。
pub fn delete_pack(conn: &Connection, pack_id: &str) -> MiaoResult<bool> {
    let n = conn.execute("DELETE FROM reference_packs WHERE id = ?1", [pack_id])?;
    Ok(n > 0)
}

/// 列出参考包摘要（按更新时间倒序）。
pub fn list_packs(conn: &Connection, limit: usize) -> MiaoResult<Vec<ReferencePackSummary>> {
    let lim = limit.clamp(1, 500) as i64;
    let mut stmt = conn.prepare(
        "SELECT p.id, p.name, p.prompt_template, p.negative_prompt, p.style_notes,
                p.source_board_id, p.source_frame_id, p.created_at, p.updated_at,
                (SELECT COUNT(*) FROM reference_pack_items i WHERE i.pack_id = p.id) AS item_count,
                (SELECT i.asset_id FROM reference_pack_items i
                 WHERE i.pack_id = p.id ORDER BY i.sort_order ASC LIMIT 1) AS cover_asset_id
         FROM reference_packs p
         ORDER BY p.updated_at DESC
         LIMIT ?1",
    )?;
    let rows = stmt
        .query_map([lim], |r| {
            Ok(ReferencePackSummary {
                id: r.get(0)?,
                name: r.get(1)?,
                prompt_template: r.get(2)?,
                negative_prompt: r.get(3)?,
                style_notes: r.get(4)?,
                source_board_id: r.get(5)?,
                source_frame_id: r.get(6)?,
                created_at: r.get(7)?,
                updated_at: r.get(8)?,
                item_count: r.get(9)?,
                cover_asset_id: r.get(10)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 读取单个参考包完整详情（含排序后的成员与素材路径）。
pub fn get_pack_detail(conn: &Connection, pack_id: &str) -> MiaoResult<Option<ReferencePackDetail>> {
    let summary: Option<ReferencePackSummary> = conn
        .query_row(
            "SELECT p.id, p.name, p.prompt_template, p.negative_prompt, p.style_notes,
                    p.source_board_id, p.source_frame_id, p.created_at, p.updated_at,
                    (SELECT COUNT(*) FROM reference_pack_items i WHERE i.pack_id = p.id) AS item_count,
                    (SELECT i.asset_id FROM reference_pack_items i
                     WHERE i.pack_id = p.id ORDER BY i.sort_order ASC LIMIT 1) AS cover_asset_id
             FROM reference_packs p
             WHERE p.id = ?1",
            [pack_id],
            |r| {
                Ok(ReferencePackSummary {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    prompt_template: r.get(2)?,
                    negative_prompt: r.get(3)?,
                    style_notes: r.get(4)?,
                    source_board_id: r.get(5)?,
                    source_frame_id: r.get(6)?,
                    created_at: r.get(7)?,
                    updated_at: r.get(8)?,
                    item_count: r.get(9)?,
                    cover_asset_id: r.get(10)?,
                })
            },
        )
        .optional()?;
    let Some(pack) = summary else {
        return Ok(None);
    };

    let mut stmt = conn.prepare(
        "SELECT i.asset_id, i.role, i.weight, i.sort_order, i.added_at,
                a.file_name, a.ext, a.natural_width, a.natural_height,
                r.root_path, a.rel_path, (a.is_offline != 0 OR r.is_offline != 0) AS is_offline
         FROM reference_pack_items i
         JOIN assets a ON a.id = i.asset_id
         JOIN library_roots r ON r.id = a.root_id
         WHERE i.pack_id = ?1
         ORDER BY i.sort_order ASC",
    )?;
    let items = stmt
        .query_map([pack_id], |r| {
            let root_path: String = r.get(9)?;
            let rel_path: String = r.get(10)?;
            Ok(ReferencePackItemDetail {
                asset_id: r.get(0)?,
                role: r.get(1)?,
                weight: r.get(2)?,
                sort_order: r.get(3)?,
                added_at: r.get(4)?,
                file_name: r.get(5)?,
                ext: r.get(6)?,
                natural_width: r.get(7)?,
                natural_height: r.get(8)?,
                abs_path: join_root_rel(&root_path, &rel_path),
                is_offline: r.get::<_, i64>(11)? != 0,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    Ok(Some(ReferencePackDetail { pack, items }))
}

/// 从 Moodboard 白板的指定 Frame（或整张白板）一键创建或双向同步为 `ReferencePack`。
///
/// - 若 `(source_board_id, source_frame_id)` 已关联参考包，则保留已配置的角色/权重与 Prompt 模板，增量同步成员与风格便签。
/// - 自动把 Frame 内的图片节点收为参考项，文本便签节点聚合为 `style_notes`。
pub fn create_or_sync_from_board_frame(
    conn: &Connection,
    board_id: &str,
    frame_node_id: Option<&str>,
    custom_name: Option<&str>,
) -> MiaoResult<ReferencePackDetail> {
    let (board_meta, nodes) = board::load_board(conn, board_id)?;
    let fid = frame_node_id.map(str::trim).filter(|s| !s.is_empty());

    let frame_node = fid.and_then(|id| {
        nodes
            .iter()
            .find(|n| n.id == id && n.node_type == BoardNodeType::Frame)
    });
    if fid.is_some() && frame_node.is_none() {
        return Err(MiaoError::AssetNotFound(format!(
            "白板 {board_id} 中未找到 Frame 节点 {}",
            fid.unwrap_or("")
        )));
    }

    let mut image_asset_ids: Vec<String> = Vec::new();
    let mut note_lines: Vec<String> = Vec::new();
    for n in &nodes {
        let in_scope = match fid {
            Some(target_fid) => n.parent_id.as_deref() == Some(target_fid),
            None => true,
        };
        if !in_scope {
            continue;
        }
        match n.node_type {
            BoardNodeType::Image => {
                if let Some(aid) = n.asset_id.as_deref().filter(|s| !s.is_empty()) {
                    if !image_asset_ids.iter().any(|x| x == aid) {
                        image_asset_ids.push(aid.to_string());
                    }
                }
            }
            BoardNodeType::Text => {
                if let Ok(v) = serde_json::from_str::<Value>(&n.props_json) {
                    let txt = v
                        .get("text")
                        .or_else(|| v.get("content"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if !txt.is_empty() {
                        note_lines.push(txt.to_string());
                    }
                }
            }
            BoardNodeType::Frame => {}
        }
    }

    let frame_title = frame_node.and_then(|f| {
        serde_json::from_str::<Value>(&f.props_json)
            .ok()
            .and_then(|v| {
                v.get("title")
                    .or_else(|| v.get("name"))
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
            })
            .filter(|s| !s.is_empty())
    });

    let derived_name = custom_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(frame_title)
        .unwrap_or_else(|| format!("{} 参考包", board_meta.name));

    let style_notes = note_lines.join("\n");

    // 查找是否已有同源绑定参考包
    let existing_id: Option<String> = match fid {
        Some(f) => conn
            .query_row(
                "SELECT id FROM reference_packs WHERE source_board_id = ?1 AND source_frame_id = ?2 LIMIT 1",
                params![board_id, f],
                |r| r.get(0),
            )
            .optional()?,
        None => conn
            .query_row(
                "SELECT id FROM reference_packs WHERE source_board_id = ?1 AND source_frame_id IS NULL LIMIT 1",
                params![board_id],
                |r| r.get(0),
            )
            .optional()?,
    };

    if let Some(pack_id) = existing_id {
        let prev = get_pack_detail(conn, &pack_id)?;
        let prev_roles: HashMap<String, (String, f64)> = prev
            .as_ref()
            .map(|d| {
                d.items
                    .iter()
                    .map(|i| (i.asset_id.clone(), (i.role.clone(), i.weight)))
                    .collect()
            })
            .unwrap_or_default();
        let items: Vec<ReferencePackItemInput> = image_asset_ids
            .into_iter()
            .map(|aid| {
                let (role, weight) = prev_roles
                    .get(&aid)
                    .cloned()
                    .unwrap_or_else(|| ("reference".into(), 1.0));
                ReferencePackItemInput { asset_id: aid, role, weight }
            })
            .collect();
        let upsert = ReferencePackUpsert {
            name: derived_name,
            prompt_template: prev
                .as_ref()
                .map(|d| d.pack.prompt_template.clone())
                .unwrap_or_default(),
            negative_prompt: prev
                .as_ref()
                .map(|d| d.pack.negative_prompt.clone())
                .unwrap_or_default(),
            style_notes: if style_notes.is_empty() {
                prev.as_ref()
                    .map(|d| d.pack.style_notes.clone())
                    .unwrap_or_default()
            } else {
                style_notes
            },
            source_board_id: Some(board_id.to_string()),
            source_frame_id: fid.map(str::to_string),
            items,
        };
        return update_pack(conn, &pack_id, &upsert);
    }

    let items: Vec<ReferencePackItemInput> = image_asset_ids
        .into_iter()
        .map(|aid| ReferencePackItemInput {
            asset_id: aid,
            role: "reference".into(),
            weight: 1.0,
        })
        .collect();
    create_pack(
        conn,
        &ReferencePackUpsert {
            name: derived_name,
            prompt_template: String::new(),
            negative_prompt: String::new(),
            style_notes,
            source_board_id: Some(board_id.to_string()),
            source_frame_id: fid.map(str::to_string),
            items,
        },
    )
}

/// 导出带角色色条与索引标签的参考拼图（PNG / WebP）+ 标准 `reference-pack.json`。
///
/// 绝不修改或覆盖库中原图文件。
pub fn export_reference_pack(
    conn: &Connection,
    pack_id: &str,
    req: &ReferencePackExportRequest,
) -> MiaoResult<ReferencePackExportOutcome> {
    let detail = get_pack_detail(conn, pack_id)?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("参考包 {pack_id} 不存在")))?;
    let out_dir = PathBuf::from(req.output_dir.trim());
    if req.output_dir.trim().is_empty() {
        return Err(MiaoError::InvalidArgs("导出目录不能为空".into()));
    }
    fs::create_dir_all(&out_dir)
        .map_err(|e| MiaoError::IoPermission(format!("创建参考包导出目录失败: {e}")))?;

    let mut tile_size = req.tile_size.clamp(192, 1024);
    let fmt = if req.format.trim().eq_ignore_ascii_case("webp") {
        "webp"
    } else {
        "png"
    };

    let online_items: Vec<&ReferencePackItemDetail> = detail
        .items
        .iter()
        .filter(|i| !i.is_offline && Path::new(&i.abs_path).is_file())
        .collect();

    let count = online_items.len().max(1);
    let cols = if req.columns > 0 {
        req.columns.min(count as u32).max(1)
    } else {
        (count as f64).sqrt().ceil() as u32
    };
    let rows = ((count as u32) + cols - 1) / cols;

    let pad: u32 = 20;
    let gap: u32 = 16;
    let header_h: u32 = 34;

    // 限制拼图总边长（≤ 16384）与总像素数（≤ 64M，约 256 MB RGBA），防止超大参考包触发 OOM
    const MAX_SHEET_EDGE: u64 = 16_384;
    const MAX_SHEET_PIXELS: u64 = 64_000_000;
    let calc_dims = |ts: u32| -> (u64, u64) {
        let cw = u64::from(pad) * 2 + u64::from(cols) * u64::from(ts) + u64::from(cols.saturating_sub(1)) * u64::from(gap);
        let ch = u64::from(pad) * 2 + u64::from(rows) * u64::from(ts + header_h) + u64::from(rows.saturating_sub(1)) * u64::from(gap);
        (cw, ch)
    };
    while tile_size > 128 {
        let (cw, ch) = calc_dims(tile_size);
        if cw <= MAX_SHEET_EDGE && ch <= MAX_SHEET_EDGE && cw.saturating_mul(ch) <= MAX_SHEET_PIXELS {
            break;
        }
        tile_size = (tile_size * 3 / 4).max(128);
    }
    let (cw64, ch64) = calc_dims(tile_size);
    if cw64 > MAX_SHEET_EDGE || ch64 > MAX_SHEET_EDGE || cw64.saturating_mul(ch64) > MAX_SHEET_PIXELS {
        return Err(MiaoError::InvalidArgs(format!(
            "参考包条目过多（{count} 项，画布 {cw64}×{ch64} 超出 16384 边长或 64MP 内存安全上限），请减少条目后导出"
        )));
    }
    let cell_w = tile_size;
    let cell_h = tile_size + header_h;
    let canvas_w = cw64 as u32;
    let canvas_h = ch64 as u32;
    let mut canvas = DecodedImage {
        width: canvas_w,
        height: canvas_h,
        rgba: vec![0u8; (canvas_w as usize) * (canvas_h as usize) * 4],
        has_alpha: false,
    };
    fill_rect(&mut canvas, 0, 0, canvas_w as i32, canvas_h as i32, [18, 20, 26, 255]);

    let mut exported_count = 0usize;
    for (idx, item) in online_items.iter().enumerate() {
        let col = (idx as u32) % cols;
        let row = (idx as u32) / cols;
        let cx = (pad + col * (cell_w + gap)) as i32;
        let cy = (pad + row * (cell_h + gap)) as i32;

        // 卡片底板 + 角色顶条
        fill_rect(&mut canvas, cx, cy, cell_w as i32, cell_h as i32, [29, 33, 43, 255]);
        let stripe = role_accent_rgba(&item.role);
        fill_rect(&mut canvas, cx, cy, cell_w as i32, header_h as i32, [34, 39, 51, 255]);
        fill_rect(&mut canvas, cx, cy, 8, header_h as i32, stripe);

        // 绘制极简位图角色标签（例如 "#1 CHAR 1.0"）
        let badge = format!(
            "#{} {} {:.1}",
            idx + 1,
            role_short_code(&item.role),
            item.weight
        );
        draw_ascii_5x7(&mut canvas, cx + 16, cy + 10, 2, &badge, [238, 242, 248, 255]);

        // 解码并等比居中绘制参考图
        if let Ok((_, decoded)) = decode_file(Path::new(&item.abs_path)) {
            let (fw, fh) = fit_dimensions(decoded.width, decoded.height, tile_size);
            if let Ok(resized) = resize_to(&decoded, fw, fh) {
                let ox = cx + ((tile_size.saturating_sub(fw)) / 2) as i32;
                let oy = cy + header_h as i32 + ((tile_size.saturating_sub(fh)) / 2) as i32;
                blit_rgba(&mut canvas, &resized, ox, oy);
                exported_count += 1;
            }
        }
    }

    let safe_slug = sanitize_file_stem(&detail.pack.name);
    let collage_name = format!("{safe_slug}_collage.{fmt}");
    let manifest_name = format!("{safe_slug}_reference-pack.json");
    let collage_path = out_dir.join(&collage_name);
    let manifest_path = out_dir.join(&manifest_name);

    let encoded = if fmt == "webp" {
        encode_webp(&canvas, DEFAULT_WEBP_QUALITY)
    } else {
        encode_rgba_png(&canvas)?
    };
    write_part_atomic(&collage_path, &encoded)?;

    let manifest = json!({
        "schema": "miaopic.reference_pack.v1",
        "exportedAt": now_ms(),
        "id": detail.pack.id,
        "name": detail.pack.name,
        "promptTemplate": detail.pack.prompt_template,
        "negativePrompt": detail.pack.negative_prompt,
        "styleNotes": detail.pack.style_notes,
        "sourceBoardId": detail.pack.source_board_id,
        "sourceFrameId": detail.pack.source_frame_id,
        "collageFile": collage_name,
        "collageDimensions": { "width": canvas_w, "height": canvas_h },
        "items": detail.items.iter().enumerate().map(|(i, it)| json!({
            "index": i + 1,
            "assetId": it.asset_id,
            "role": it.role,
            "weight": it.weight,
            "fileName": it.file_name,
            "ext": it.ext,
            "width": it.natural_width,
            "height": it.natural_height,
            "absPath": it.abs_path,
            "isOffline": it.is_offline,
        })).collect::<Vec<_>>(),
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| MiaoError::InvalidArgs(format!("序列化参考包 JSON 失败: {e}")))?;
    write_part_atomic(&manifest_path, &manifest_bytes)?;

    Ok(ReferencePackExportOutcome {
        pack_id: detail.pack.id,
        pack_name: detail.pack.name,
        collage_path: collage_path.to_string_lossy().into_owned(),
        manifest_path: manifest_path.to_string_lossy().into_owned(),
        width: canvas_w,
        height: canvas_h,
        exported_items: exported_count,
    })
}

fn replace_pack_items_inner(
    conn: &Connection,
    pack_id: &str,
    items: &[ReferencePackItemInput],
    now: i64,
) -> MiaoResult<()> {
    conn.execute("DELETE FROM reference_pack_items WHERE pack_id = ?1", [pack_id])?;
    let mut seen = HashSet::new();
    let mut prev_order: Option<String> = None;
    let mut ins = conn.prepare_cached(
        "INSERT INTO reference_pack_items (pack_id, asset_id, role, weight, sort_order, added_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for item in items {
        let aid = item.asset_id.trim();
        if aid.is_empty() || !seen.insert(aid.to_string()) {
            continue;
        }
        // 仅写入库中真实存在的素材，避免外键失败
        let exists: bool = conn
            .query_row("SELECT 1 FROM assets WHERE id = ?1 LIMIT 1", [aid], |_| Ok(true))
            .optional()?
            .unwrap_or(false);
        if !exists {
            continue;
        }
        let ord = fractional::between(prev_order.as_deref(), None)?;
        let role = normalize_role(&item.role);
        let weight = item.weight.clamp(0.05, 3.0);
        ins.execute(params![pack_id, aid, role, weight, ord, now])?;
        prev_order = Some(ord);
    }
    Ok(())
}

fn role_accent_rgba(role: &str) -> [u8; 4] {
    match role {
        "character" => [94, 158, 255, 255],
        "style" => [186, 118, 255, 255],
        "lighting" => [255, 186, 73, 255],
        "composition" => [72, 212, 160, 255],
        _ => [148, 163, 184, 255],
    }
}

fn role_short_code(role: &str) -> &'static str {
    match role {
        "character" => "CHAR",
        "style" => "STYLE",
        "lighting" => "LIGHT",
        "composition" => "COMP",
        _ => "REF",
    }
}

fn sanitize_file_stem(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().chars() {
        if matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || ch.is_control() {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim_matches(|c| c == '.' || c == ' ' || c == '_');
    if trimmed.is_empty() {
        "reference_pack".into()
    } else {
        trimmed.chars().take(64).collect()
    }
}

fn encode_rgba_png(img: &DecodedImage) -> MiaoResult<Vec<u8>> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, img.width, img.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc
        .write_header()
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 头写入失败: {e}")))?;
    writer
        .write_image_data(&img.rgba)
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 编码失败: {e}")))?;
    drop(writer);
    Ok(out)
}

fn fill_rect(canvas: &mut DecodedImage, x: i32, y: i32, w: i32, h: i32, color: [u8; 4]) {
    let x0 = x.max(0) as u32;
    let y0 = y.max(0) as u32;
    let x1 = (x + w).min(canvas.width as i32).max(0) as u32;
    let y1 = (y + h).min(canvas.height as i32).max(0) as u32;
    for py in y0..y1 {
        let row_off = (py as usize) * (canvas.width as usize) * 4;
        for px in x0..x1 {
            let off = row_off + (px as usize) * 4;
            canvas.rgba[off..off + 4].copy_from_slice(&color);
        }
    }
}

fn blit_rgba(dst: &mut DecodedImage, src: &DecodedImage, ox: i32, oy: i32) {
    for sy in 0..src.height {
        let dy = oy + sy as i32;
        if dy < 0 || dy >= dst.height as i32 {
            continue;
        }
        for sx in 0..src.width {
            let dx = ox + sx as i32;
            if dx < 0 || dx >= dst.width as i32 {
                continue;
            }
            let soff = ((sy as usize) * (src.width as usize) + (sx as usize)) * 4;
            let doff = ((dy as usize) * (dst.width as usize) + (dx as usize)) * 4;
            let a = src.rgba[soff + 3] as u32;
            if a == 255 {
                dst.rgba[doff..doff + 4].copy_from_slice(&src.rgba[soff..soff + 4]);
            } else if a > 0 {
                let inv = 255 - a;
                for c in 0..3 {
                    let blended = (src.rgba[soff + c] as u32 * a + dst.rgba[doff + c] as u32 * inv) / 255;
                    dst.rgba[doff + c] = blended as u8;
                }
                dst.rgba[doff + 3] = 255;
            }
        }
    }
}

/// 极简 5x7 ASCII 位图字形（用于拼图角标 `#1 CHAR 1.0`，零外部字体依赖）。
fn draw_ascii_5x7(canvas: &mut DecodedImage, x: i32, y: i32, scale: i32, text: &str, color: [u8; 4]) {
    let mut cx = x;
    for ch in text.chars() {
        let glyph = ascii_glyph_5x7(ch.to_ascii_uppercase());
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..5 {
                if (bits & (1 << (4 - col))) != 0 {
                    fill_rect(
                        canvas,
                        cx + (col as i32) * scale,
                        y + (row as i32) * scale,
                        scale,
                        scale,
                        color,
                    );
                }
            }
        }
        cx += 6 * scale;
    }
}

fn ascii_glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        _ => [0x00; 7],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{BoardNodeUpsert, BoardPatch};
    use crate::db::roots::{self, NewLibraryRoot, RootMode};
    use crate::db::{migrate, Db, OpenMode};
    use crate::import::import_clipboard_bytes;
    use tempfile::TempDir;

    fn setup_db_with_assets() -> (TempDir, Db, Vec<String>) {
        let tmp = TempDir::new().unwrap();
        let mut db = Db::open(tmp.path().join("ref.db"), OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        let root = roots::create(
            db.conn(),
            NewLibraryRoot {
                name: "主库",
                root_path: &tmp.path().to_string_lossy().replace('\\', "/"),
                volume_id: None,
                mode: RootMode::Managed,
            },
        )
        .unwrap();

        let p1 = crate::media::testdata::solid_png(64, 48, [220, 80, 60, 255]);
        let p2 = crate::media::testdata::solid_png(48, 64, [60, 140, 220, 255]);
        let a1 = import_clipboard_bytes(db.conn(), &root.id, tmp.path(), &p1, Some("char.png"), None)
            .unwrap()
            .asset_id;
        let a2 = import_clipboard_bytes(db.conn(), &root.id, tmp.path(), &p2, Some("style.png"), None)
            .unwrap()
            .asset_id;
        (tmp, db, vec![a1, a2])
    }

    #[test]
    fn reference_pack_crud_and_collage_export() {
        let (tmp, db, ids) = setup_db_with_assets();
        let created = create_pack(
            db.conn(),
            &ReferencePackUpsert {
                name: "赛博女武神角色包".into(),
                prompt_template: "cyberpunk valkyrie, neon rain".into(),
                negative_prompt: "blurry, lowres".into(),
                style_notes: "冷暖撞色、高对比轮廓光".into(),
                source_board_id: None,
                source_frame_id: None,
                items: vec![
                    ReferencePackItemInput { asset_id: ids[0].clone(), role: "character".into(), weight: 1.2 },
                    ReferencePackItemInput { asset_id: ids[1].clone(), role: "style".into(), weight: 0.8 },
                ],
            },
        )
        .unwrap();

        assert_eq!(created.pack.item_count, 2);
        assert_eq!(created.items[0].role, "character");
        assert_eq!(created.items[1].role, "style");

        let list = list_packs(db.conn(), 20).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].cover_asset_id.as_deref(), Some(ids[0].as_str()));

        let export_dir = tmp.path().join("exported");
        let outcome = export_reference_pack(
            db.conn(),
            &created.pack.id,
            &ReferencePackExportRequest {
                output_dir: export_dir.to_string_lossy().into_owned(),
                format: "png".into(),
                tile_size: 256,
                columns: 2,
            },
        )
        .unwrap();
        assert_eq!(outcome.exported_items, 2);
        assert!(Path::new(&outcome.collage_path).is_file());
        assert!(Path::new(&outcome.manifest_path).is_file());

        let manifest: Value =
            serde_json::from_slice(&fs::read(&outcome.manifest_path).unwrap()).unwrap();
        assert_eq!(manifest["items"].as_array().unwrap().len(), 2);
        assert_eq!(manifest["promptTemplate"], "cyberpunk valkyrie, neon rain");

        assert!(delete_pack(db.conn(), &created.pack.id).unwrap());
        assert!(list_packs(db.conn(), 20).unwrap().is_empty());
    }

    #[test]
    fn reference_pack_syncs_from_board_frame_and_preserves_roles() {
        let (_tmp, mut db, ids) = setup_db_with_assets();
        let b = board::create_board(db.conn(), "角色设定白板", None, None).unwrap();
        let fid = new_id();
        let img1 = new_id();
        let txt1 = new_id();
        board::commit_patch(
            db.conn_mut(),
            &b.id,
            &BoardPatch {
                viewport: None,
                bg_style: None,
                upserts: vec![
                    BoardNodeUpsert {
                        id: fid.clone(),
                        parent_id: Some(None),
                        node_type: Some(BoardNodeType::Frame),
                        x: Some(0.0),
                        y: Some(0.0),
                        width: Some(600.0),
                        height: Some(400.0),
                        z_index: Some("a0".into()),
                        props_json: Some(r#"{"title":"主角光影分区"}"#.into()),
                        ..Default::default()
                    },
                    BoardNodeUpsert {
                        id: img1,
                        parent_id: Some(Some(fid.clone())),
                        node_type: Some(BoardNodeType::Image),
                        asset_id: Some(Some(ids[0].clone())),
                        x: Some(20.0),
                        y: Some(20.0),
                        width: Some(200.0),
                        height: Some(200.0),
                        z_index: Some("a1".into()),
                        ..Default::default()
                    },
                    BoardNodeUpsert {
                        id: txt1,
                        parent_id: Some(Some(fid.clone())),
                        node_type: Some(BoardNodeType::Text),
                        x: Some(240.0),
                        y: Some(20.0),
                        width: Some(200.0),
                        height: Some(100.0),
                        z_index: Some("a2".into()),
                        props_json: Some(r#"{"text":"金属冷光 + 霓虹紫逆光"}"#.into()),
                        ..Default::default()
                    },
                ],
                delete_ids: vec![],
            },
        )
        .unwrap();

        let pack = create_or_sync_from_board_frame(db.conn(), &b.id, Some(&fid), None).unwrap();
        assert_eq!(pack.pack.name, "主角光影分区");
        assert_eq!(pack.items.len(), 1);
        assert!(pack.pack.style_notes.contains("金属冷光"));

        // 用户手动修改角色和 Prompt 后再从 Frame 同步，应保留既有角色与 Prompt
        let updated = update_pack(
            db.conn(),
            &pack.pack.id,
            &ReferencePackUpsert {
                name: pack.pack.name.clone(),
                prompt_template: "custom prompt".into(),
                negative_prompt: "bad hands".into(),
                style_notes: pack.pack.style_notes.clone(),
                source_board_id: pack.pack.source_board_id.clone(),
                source_frame_id: pack.pack.source_frame_id.clone(),
                items: vec![ReferencePackItemInput {
                    asset_id: ids[0].clone(),
                    role: "lighting".into(),
                    weight: 1.5,
                }],
            },
        )
        .unwrap();
        assert_eq!(updated.items[0].role, "lighting");

        let synced_again = create_or_sync_from_board_frame(db.conn(), &b.id, Some(&fid), None).unwrap();
        assert_eq!(synced_again.pack.id, pack.pack.id);
        assert_eq!(synced_again.pack.prompt_template, "custom prompt");
        assert_eq!(synced_again.items[0].role, "lighting");
        assert!((synced_again.items[0].weight - 1.5).abs() < 1e-6);
    }
}
