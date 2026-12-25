//! 统一生图/修图闭环：支持 ComfyUI 模板与云端生图 API（OpenAI / Gemini），
//! 自动安全落盘入库（永不覆盖原图）、记录衍生血缘（`asset_lineage`）并在白板参考图旁自动落位。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use miaopic_core::agent_tools::{
    execute_tool, PermissionConfig, ToolContext, UiContextSnapshot,
};
use miaopic_core::board;
use miaopic_core::db::ai_audit::ActionSource;
use miaopic_core::db::ids::new_id;
use miaopic_core::db::migrate::now_ms;
use miaopic_core::db::plugin_store::{self, PluginMetaUpsert};
use miaopic_core::db::util::write_part_atomic;
use miaopic_core::db::{asset_detail, comfy_templates, fts, lineage, pool, roots};
use miaopic_core::error::{MiaoError, MiaoResult};
use miaopic_core::media::decode;
use miaopic_core::media::palette;

use crate::comfyui::{inject_workflow_bindings, submit_and_fetch_images, upload_image_multipart};
use crate::config::{AiConfigStore, AiProtocol};
use crate::provider_http::{json_headers, normalized_base_url, post_json};
use crate::vision::resolve_slot;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageGenRequest {
    /// `"comfyui" | "cloud"`
    pub provider: String,
    #[serde(default)]
    pub workflow_id: Option<String>,
    pub prompt: String,
    #[serde(default)]
    pub negative_prompt: Option<String>,
    #[serde(default)]
    pub reference_asset_ids: Vec<String>,
    /// 可选：按参考角色指定的额外槽位映射（例如 `character` / `style` / `lighting` / `composition` -> asset_id）
    #[serde(default)]
    pub reference_roles: HashMap<String, String>,
    #[serde(default)]
    pub params: HashMap<String, Value>,
    #[serde(default)]
    pub folder_id: Option<String>,
    #[serde(default)]
    pub place_on_board_id: Option<String>,
    #[serde(default)]
    pub anchor_node_id: Option<String>,
    #[serde(default = "default_relation")]
    pub relation_type: String,
}

fn default_relation() -> String {
    "img2img".to_string()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageGenOutcome {
    pub provider: String,
    pub model: String,
    pub generated_asset_ids: Vec<String>,
    pub placed_node_ids: Vec<String>,
    pub board_id: Option<String>,
    pub batch_id: Option<String>,
}

/// 执行统一生图/修图闭环：调用 ComfyUI 或云端 API → 安全落盘入库 → 写血缘与元数据 → 可选白板自动落位。
pub fn run_image_generation<F>(
    store: &AiConfigStore,
    db_path: &Path,
    read_only: bool,
    req: &ImageGenRequest,
    cancel_flag: Arc<AtomicBool>,
    mut on_progress: F,
) -> MiaoResult<ImageGenOutcome>
where
    F: FnMut(&str),
{
    if read_only {
        return Err(MiaoError::InvalidArgs("只读素材库禁止写入 AI 生图产物".into()));
    }
    if req.prompt.trim().is_empty() && req.provider != "comfyui" {
        return Err(MiaoError::InvalidArgs("请输入生图提示词".into()));
    }
    if cancel_flag.load(Ordering::Relaxed) {
        return Err(MiaoError::Cancelled("AI 生图任务已被用户中止".into()));
    }

    let (raw_images, engine_label, model_label, wf_id_used) = if req.provider == "comfyui" {
        run_via_comfyui(store, db_path, req, Arc::clone(&cancel_flag), &mut on_progress)?
    } else {
        run_via_cloud(store, db_path, req, &cancel_flag, &mut on_progress)?
    };

    on_progress("正在将生成图安全入库并记录衍生血缘...");
    let mut generated_ids = Vec::new();
    for (idx, bytes) in raw_images.into_iter().enumerate() {
        if cancel_flag.load(Ordering::Relaxed) {
            return Err(MiaoError::Cancelled("AI 生图任务已被用户中止".into()));
        }
        let aid = import_generated_image_bytes(
            db_path,
            &bytes,
            idx,
            &engine_label,
            &model_label,
            &wf_id_used,
            req,
        )?;
        generated_ids.push(aid);
    }

    // 若在白板上下文中触发，自动将产物落位至参考图右侧 +32px
    let mut placed_node_ids = Vec::new();
    let mut board_batch_id = None;
    if let Some(bid) = req.place_on_board_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if cancel_flag.load(Ordering::Relaxed) {
            return Err(MiaoError::Cancelled("AI 生图任务已被用户中止".into()));
        }
        on_progress("正在将生成图自动落位到白板画布...");
        let (nids, bid_batch) = place_generated_on_board(
            db_path,
            bid,
            req.anchor_node_id.as_deref(),
            &generated_ids,
        )?;
        placed_node_ids = nids;
        board_batch_id = bid_batch;
    }

    Ok(ImageGenOutcome {
        provider: engine_label,
        model: model_label,
        generated_asset_ids: generated_ids,
        placed_node_ids,
        board_id: req.place_on_board_id.clone(),
        batch_id: board_batch_id,
    })
}

fn run_via_comfyui<F>(
    store: &AiConfigStore,
    db_path: &Path,
    req: &ImageGenRequest,
    cancel_flag: Arc<AtomicBool>,
    on_progress: &mut F,
) -> MiaoResult<(Vec<Vec<u8>>, String, String, String)>
where
    F: FnMut(&str),
{
    let (provider, _key, _model, _edge) = resolve_slot(store, "comfyui")?;
    let wf_id = req
        .workflow_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(if req.reference_asset_ids.is_empty() {
            "builtin.comfy.txt2img"
        } else {
            "builtin.comfy.img2img"
        });
    let tpl = pool::with_ro(db_path, |db| comfy_templates::get_template(db.conn(), wf_id))?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("未找到 ComfyUI 模板: {wf_id}")))?;

    // 上传参考图至 ComfyUI
    let mut uploaded_map = HashMap::new();
    for (idx, ref_id) in req.reference_asset_ids.iter().enumerate() {
        if cancel_flag.load(Ordering::Relaxed) {
            return Err(MiaoError::Cancelled("ComfyUI 生图任务已被用户中止".into()));
        }
        let Some(det) = pool::with_ro(db_path, |db| asset_detail::asset_detail(db.conn(), ref_id))? else {
            continue;
        };
        on_progress(&format!("正在上传参考图 {} 至 ComfyUI...", det.file_name));
        let (_fmt, decoded) = decode::decode_file(Path::new(&det.abs_path))?;
        let png_bytes = encode_rgba_to_png(&decoded)?;
        let remote_name = upload_image_multipart(
            &provider.base_url,
            &format!("miaopic_ref_{}.png", det.id),
            &png_bytes,
        )?;
        if idx == 0 {
            uploaded_map.insert("referenceImage".to_string(), remote_name.clone());
            uploaded_map.insert("image".to_string(), remote_name.clone());
        }
        uploaded_map.insert(format!("referenceImage{}", idx + 1), remote_name);
    }

    // 若携带按角色命名的多图槽位（来自 ReferencePack），同步映射到 ComfyUI 模板对应参数键
    for (role_key, ref_id) in &req.reference_roles {
        if cancel_flag.load(Ordering::Relaxed) {
            return Err(MiaoError::Cancelled("ComfyUI 生图任务已被用户中止".into()));
        }
        let Some(det) = pool::with_ro(db_path, |db| asset_detail::asset_detail(db.conn(), ref_id))? else {
            continue;
        };
        if let Some(existing_idx) = req.reference_asset_ids.iter().position(|x| x == ref_id) {
            if let Some(remote) = uploaded_map.get(&format!("referenceImage{}", existing_idx + 1)).cloned() {
                uploaded_map.insert(role_key.clone(), remote.clone());
                uploaded_map.insert(format!("{role_key}Image"), remote);
                continue;
            }
        }
        on_progress(&format!("正在上传角色参考图 ({role_key}) {} 至 ComfyUI...", det.file_name));
        let (_fmt, decoded) = decode::decode_file(Path::new(&det.abs_path))?;
        let png_bytes = encode_rgba_to_png(&decoded)?;
        let remote_name = upload_image_multipart(
            &provider.base_url,
            &format!("miaopic_role_{role_key}_{}.png", det.id),
            &png_bytes,
        )?;
        uploaded_map.insert(role_key.clone(), remote_name.clone());
        uploaded_map.insert(format!("{role_key}Image"), remote_name);
    }

    let mut merged_params = req.params.clone();
    if !req.prompt.trim().is_empty() {
        merged_params.insert("prompt".to_string(), Value::String(req.prompt.clone()));
    }
    if let Some(neg) = req.negative_prompt.as_deref().filter(|s| !s.trim().is_empty()) {
        merged_params.insert("negativePrompt".to_string(), Value::String(neg.to_string()));
    }

    let patched = inject_workflow_bindings(&tpl.workflow_json, &tpl.bindings, &merged_params, &uploaded_map)?;
    let imgs = submit_and_fetch_images(
        &provider.base_url,
        &patched,
        &tpl.output_nodes,
        cancel_flag,
        on_progress,
    )?;
    Ok((imgs, "comfyui".into(), tpl.name, tpl.id))
}

fn run_via_cloud<F>(
    store: &AiConfigStore,
    db_path: &Path,
    req: &ImageGenRequest,
    cancel_flag: &AtomicBool,
    on_progress: &mut F,
) -> MiaoResult<(Vec<Vec<u8>>, String, String, String)>
where
    F: FnMut(&str),
{
    if cancel_flag.load(Ordering::Relaxed) {
        return Err(MiaoError::Cancelled("云端生图任务已被用户中止".into()));
    }
    let (provider, api_key, model, max_edge) = resolve_slot(store, "imageGen")
        .or_else(|_| resolve_slot(store, "vlm"))?;
    let base = normalized_base_url(&provider)?;
    let headers = json_headers(provider.protocol, api_key.as_deref());
    on_progress(&format!("正在调用云端生图模型 {model}..."));

    match provider.protocol {
        AiProtocol::OpenaiCompatible => {
            if cancel_flag.load(Ordering::Relaxed) {
                return Err(MiaoError::Cancelled("云端生图任务已被用户中止".into()));
            }
            let payload = json!({
                "model": model,
                "prompt": req.prompt,
                "n": 1,
                "size": "1024x1024",
                "response_format": "b64_json"
            });
            let v = post_json(
                format!("{base}/images/generations"),
                headers,
                &payload,
                120_000,
                "云端生图",
            )?;
            if cancel_flag.load(Ordering::Relaxed) {
                return Err(MiaoError::Cancelled("云端生图任务已被用户中止".into()));
            }
            let mut out = Vec::new();
            if let Some(arr) = v.get("data").and_then(Value::as_array) {
                for item in arr {
                    if let Some(b64) = item.get("b64_json").and_then(Value::as_str) {
                        if let Ok(bytes) = BASE64.decode(b64.as_bytes()) {
                            out.push(bytes);
                        }
                    }
                }
            }
            if out.is_empty() {
                return Err(MiaoError::InvalidArgs("云端生图响应中未找到 b64_json 图像数据".into()));
            }
            Ok((out, provider.id, model, String::new()))
        }
        AiProtocol::Gemini => {
            let mut parts = vec![json!({ "text": req.prompt })];
            for ref_id in req.reference_asset_ids.iter().take(2) {
                if cancel_flag.load(Ordering::Relaxed) {
                    return Err(MiaoError::Cancelled("云端生图任务已被用户中止".into()));
                }
                if let Some(det) = pool::with_ro(db_path, |db| asset_detail::asset_detail(db.conn(), ref_id))? {
                    if let Ok((_, decoded)) = decode::decode_file(Path::new(&det.abs_path)) {
                        let (tw, th) = miaopic_core::media::resize::fit_dimensions(decoded.width, decoded.height, max_edge);
                        let small = if tw != decoded.width || th != decoded.height {
                            miaopic_core::media::resize::resize_to(&decoded, tw, th).unwrap_or(decoded)
                        } else {
                            decoded
                        };
                        let webp = miaopic_core::media::resize::encode_webp(&small, 86);
                        parts.push(json!({
                            "inlineData": { "mimeType": "image/webp", "data": BASE64.encode(webp) }
                        }));
                    }
                }
            }
            if cancel_flag.load(Ordering::Relaxed) {
                return Err(MiaoError::Cancelled("云端生图任务已被用户中止".into()));
            }
            let payload = json!({
                "contents": [{ "role": "user", "parts": parts }],
                "generationConfig": { "responseModalities": ["IMAGE", "TEXT"] }
            });
            let v = post_json(
                format!("{base}/models/{model}:generateContent"),
                headers,
                &payload,
                120_000,
                "Gemini 生图",
            )?;
            if cancel_flag.load(Ordering::Relaxed) {
                return Err(MiaoError::Cancelled("云端生图任务已被用户中止".into()));
            }
            let mut out = Vec::new();
            if let Some(parts_arr) = v.pointer("/candidates/0/content/parts").and_then(Value::as_array) {
                for p in parts_arr {
                    if let Some(b64) = p.pointer("/inlineData/data").and_then(Value::as_str) {
                        if let Ok(bytes) = BASE64.decode(b64.as_bytes()) {
                            out.push(bytes);
                        }
                    }
                }
            }
            if out.is_empty() {
                return Err(MiaoError::InvalidArgs("Gemini 响应中未包含生成的图像数据（请确认所选模型支持图像输出）".into()));
            }
            Ok((out, provider.id, model, String::new()))
        }
        other => Err(MiaoError::InvalidArgs(format!(
            "协议 {:?} 不支持云端生图，请配置 OpenAI 兼容、Gemini 或 ComfyUI 槽位",
            other
        ))),
    }
}

fn with_conn_savepoint<T>(
    conn: &mut rusqlite::Connection,
    name: &str,
    f: impl FnOnce(&mut rusqlite::Connection) -> MiaoResult<T>,
) -> MiaoResult<T> {
    conn.execute_batch(&format!("SAVEPOINT {name};"))?;
    let res = {
        let reborrowed: &mut rusqlite::Connection = conn;
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || f(reborrowed)))
    };
    match res {
        Ok(Ok(val)) => {
            conn.execute_batch(&format!("RELEASE SAVEPOINT {name};"))?;
            Ok(val)
        }
        Ok(Err(err)) => {
            let _ = conn.execute_batch(&format!(
                "ROLLBACK TO SAVEPOINT {name}; RELEASE SAVEPOINT {name};"
            ));
            Err(err)
        }
        Err(payload) => {
            let _ = conn.execute_batch(&format!(
                "ROLLBACK TO SAVEPOINT {name}; RELEASE SAVEPOINT {name};"
            ));
            std::panic::resume_unwind(payload);
        }
    }
}

fn import_generated_image_bytes(
    db_path: &Path,
    bytes: &[u8],
    index: usize,
    engine_label: &str,
    model_label: &str,
    workflow_id: &str,
    req: &ImageGenRequest,
) -> MiaoResult<String> {
    let ext = if bytes.starts_with(b"\x89PNG") {
        "png"
    } else if bytes.starts_with(b"RIFF") && bytes.len() > 12 && &bytes[8..12] == b"WEBP" {
        "webp"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpg"
    } else {
        "png"
    };

    let (root_id, root_path) = pool::with_ro(db_path, |db| {
        let all = roots::list(db.conn())?;
        all.into_iter()
            .find(|r| !r.is_offline)
            .map(|r| (r.id, PathBuf::from(r.root_path)))
            .ok_or_else(|| MiaoError::InvalidArgs("素材库没有可用的在线根目录，无法保存 AI 生成图".into()))
    })?;

    let asset_id = new_id();
    let file_name = format!("ai_gen_{}_{}.{}", &asset_id[..10], index + 1, ext);
    let rel_path = format!("_ai_outputs/{file_name}");
    let out_dir = root_path.join("_ai_outputs");
    fs::create_dir_all(&out_dir)
        .map_err(|e| MiaoError::IoPermission(format!("创建 AI 产物目录失败: {e}")))?;
    let abs_path = out_dir.join(&file_name);
    write_part_atomic(&abs_path, bytes)?;

    let hash = blake3::hash(bytes).to_hex().to_string();
    let (_fmt, decoded) = match decode::decode_file(&abs_path) {
        Ok(v) => v,
        Err(e) => {
            let _ = fs::remove_file(&abs_path);
            return Err(e);
        }
    };
    let w = i64::from(decoded.width);
    let h = i64::from(decoded.height);
    let ratio = if h > 0 { (w as f64) / (h as f64) } else { 1.0 };
    let colors = palette::extract(&decoded);
    let now = now_ms();

    let db_res = pool::with_rw(db_path, |db| {
        with_conn_savepoint(db.conn_mut(), "sp_import_generated", |conn| {
            conn.execute(
                "INSERT INTO assets
                    (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                     natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                     rating, note, source_url, is_offline, is_trashed, mtime_ms, imported_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'RGB', 8, 0, ?11, '', 0, 0, ?12, ?12, ?12)",
                rusqlite::params![
                    asset_id,
                    root_id,
                    rel_path,
                    file_name,
                    ext,
                    bytes.len() as i64,
                    hash,
                    w,
                    h,
                    ratio,
                    format!("[AI 生成] {}", req.prompt.trim()),
                    now
                ],
            )?;

            for (rank, c) in colors.iter().enumerate() {
                conn.execute(
                    "INSERT OR REPLACE INTO asset_colors (asset_id, rank, hex, lab_l, lab_a, lab_b, ratio)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    rusqlite::params![asset_id, rank as i64, c.hex, c.lab_l, c.lab_a, c.lab_b, c.ratio],
                )?;
            }

            if let Some(fid) = req.folder_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                conn.execute(
                    "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at)
                     SELECT ?1, id, ?3 FROM folders WHERE id = ?2",
                    rusqlite::params![asset_id, fid, now],
                )?;
            }

            // 写入扩展元数据（可在检查器展示并支持 Omni-Bar 检索）
            let mut entries = vec![
                PluginMetaUpsert { meta_key: "ai.engine".into(), meta_value: engine_label.into(), num_value: None },
                PluginMetaUpsert { meta_key: "ai.model".into(), meta_value: model_label.into(), num_value: None },
            ];
            if !req.prompt.trim().is_empty() {
                entries.push(PluginMetaUpsert {
                    meta_key: "ai.prompt".into(),
                    meta_value: req.prompt.trim().into(),
                    num_value: None,
                });
            }
            if let Some(neg) = req.negative_prompt.as_deref().filter(|s| !s.trim().is_empty()) {
                entries.push(PluginMetaUpsert {
                    meta_key: "ai.negative_prompt".into(),
                    meta_value: neg.trim().into(),
                    num_value: None,
                });
            }
            plugin_store::meta_set_batch(conn, "miaopic.ai", &asset_id, &entries)?;

            fts::refresh_for_assets(conn, std::slice::from_ref(&asset_id))?;

            // 写入衍生血缘关系（N:M 支持多参考图；若参考图在生成期间被删除则安全跳过）
            let params_val = serde_json::to_value(&req.params).unwrap_or_else(|_| json!({}));
            for parent_id in &req.reference_asset_ids {
                if parent_id == &asset_id {
                    continue;
                }
                let parent_exists: Option<i64> = conn
                    .query_row("SELECT 1 FROM assets WHERE id = ?1", [parent_id], |r| r.get(0))
                    .optional()?;
                if parent_exists.is_some() {
                    lineage::upsert_lineage(
                        conn,
                        &asset_id,
                        parent_id,
                        &req.relation_type,
                        engine_label,
                        model_label,
                        workflow_id,
                        req.prompt.trim(),
                        &params_val,
                    )?;
                }
            }
            Ok(())
        })
    });

    if let Err(e) = db_res {
        let _ = fs::remove_file(&abs_path);
        return Err(e);
    }

    Ok(asset_id)
}

fn place_generated_on_board(
    db_path: &Path,
    board_id: &str,
    anchor_node_id: Option<&str>,
    generated_ids: &[String],
) -> MiaoResult<(Vec<String>, Option<String>)> {
    if generated_ids.is_empty() {
        return Ok((Vec::new(), None));
    }
    let (_meta, nodes) = pool::with_ro(db_path, |db| board::load_board(db.conn(), board_id))?;

    let anchor = anchor_node_id
        .and_then(|aid| nodes.iter().find(|n| n.id == aid))
        .or_else(|| nodes.last());

    let (base_x, mut cursor_y, parent_id, target_w) = match anchor {
        Some(n) => (n.x + n.width + 32.0, n.y, n.parent_id.clone(), n.width.clamp(220.0, 420.0)),
        None => (80.0, 80.0, None, 320.0),
    };

    let mut upserts = Vec::with_capacity(generated_ids.len());
    for gid in generated_ids {
        let ratio = pool::with_ro(db_path, |db| asset_detail::asset_detail(db.conn(), gid))?
            .map(|d| d.aspect_ratio.clamp(0.25, 4.0))
            .unwrap_or(1.0);
        let h = (target_w / ratio).clamp(120.0, 560.0);
        upserts.push(json!({
            "parentId": parent_id,
            "nodeType": "image",
            "assetId": gid,
            "x": base_x,
            "y": cursor_y,
            "width": target_w,
            "height": h
        }));
        cursor_y += h + 24.0;
    }

    let perms = PermissionConfig { board: true, ..Default::default() };
    let ui = UiContextSnapshot::default();
    let ctx = ToolContext {
        db_path: Some(db_path),
        read_only: false,
        source: ActionSource::BuiltinAction,
        client_name: "AI-Gen",
        permissions: &perms,
        ui_context: &ui,
        confirm_hook: None,
        write_guard: None,
    };
    let out = execute_tool(
        &ctx,
        "mutate_board_nodes",
        json!({ "boardId": board_id, "upserts": upserts }),
    )?;
    let created: Vec<String> = out
        .data
        .get("createdIds")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let batch_id = out.data.get("batchId").and_then(Value::as_str).map(str::to_string);
    Ok((created, batch_id))
}

fn encode_rgba_to_png(img: &miaopic_core::media::DecodedImage) -> MiaoResult<Vec<u8>> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, img.width, img.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc
        .write_header()
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 头写入失败: {e}")))?;
    writer
        .write_image_data(&img.rgba)
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 像素编码失败: {e}")))?;
    drop(writer);
    Ok(out)
}

/// 一键将 `ReferencePack` 投喂到 ComfyUI 工作流模板：
/// 自动映射参考图角色槽位（`character`/`style`/`lighting`/`composition`/`referenceImage1..N`）、
/// 正反向 Prompt 与风格便签，并走统一生图落盘 + 血缘记录闭环。
#[allow(clippy::too_many_arguments)]
pub fn run_reference_pack_comfyui<F>(
    store: &AiConfigStore,
    db_path: &Path,
    read_only: bool,
    pack_id: &str,
    workflow_id: Option<&str>,
    prompt_override: Option<&str>,
    folder_id: Option<&str>,
    cancel_flag: Arc<AtomicBool>,
    on_progress: F,
) -> MiaoResult<ImageGenOutcome>
where
    F: FnMut(&str),
{
    let detail = pool::with_ro(db_path, |db| {
        miaopic_core::db::reference_packs::get_pack_detail(db.conn(), pack_id)
    })?
    .ok_or_else(|| MiaoError::AssetNotFound(format!("参考包 {pack_id} 不存在")))?;

    let mut ref_ids = Vec::with_capacity(detail.items.len());
    let mut role_map = HashMap::new();
    let mut params = HashMap::new();
    for item in &detail.items {
        if item.is_offline {
            continue;
        }
        ref_ids.push(item.asset_id.clone());
        role_map.entry(item.role.clone()).or_insert_with(|| item.asset_id.clone());
        params
            .entry(format!("{}Weight", item.role))
            .or_insert_with(|| json!(item.weight));
    }
    if !detail.pack.style_notes.trim().is_empty() {
        params.insert("styleNotes".into(), Value::String(detail.pack.style_notes.clone()));
    }
    params.insert("referencePackId".into(), Value::String(detail.pack.id.clone()));

    let effective_prompt = prompt_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if !detail.pack.prompt_template.trim().is_empty() {
                detail.pack.prompt_template.clone()
            } else {
                detail.pack.style_notes.clone()
            }
        });

    let req = ImageGenRequest {
        provider: "comfyui".into(),
        workflow_id: workflow_id.map(str::to_string),
        prompt: effective_prompt,
        negative_prompt: (!detail.pack.negative_prompt.trim().is_empty())
            .then_some(detail.pack.negative_prompt),
        reference_asset_ids: ref_ids,
        reference_roles: role_map,
        params,
        folder_id: folder_id.map(str::to_string),
        place_on_board_id: detail.pack.source_board_id,
        anchor_node_id: detail.pack.source_frame_id,
        relation_type: "reference_pack".into(),
    };
    run_image_generation(store, db_path, read_only, &req, cancel_flag, on_progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use miaopic_core::db::{migrate, Db, OpenMode};
    use tempfile::TempDir;

    #[test]
    fn cloud_image_gen_returns_cancelled_when_cancel_flag_is_set() {
        let tmp = TempDir::new().unwrap();
        let store = AiConfigStore::in_dir(tmp.path());
        let db_path = tmp.path().join("lib.db");
        let req = ImageGenRequest {
            provider: "cloud".into(),
            workflow_id: None,
            prompt: "minimalist chair".into(),
            negative_prompt: None,
            reference_asset_ids: vec![],
            reference_roles: HashMap::new(),
            params: HashMap::new(),
            folder_id: None,
            place_on_board_id: None,
            anchor_node_id: None,
            relation_type: "txt2img".into(),
        };
        let cancel = Arc::new(AtomicBool::new(true));
        let err = run_via_cloud(&store, &db_path, &req, &cancel, &mut |_| {}).unwrap_err();
        assert!(matches!(err, MiaoError::Cancelled(_)), "取消应返回 MiaoError::Cancelled，实际: {err:?}");
    }

    #[test]
    fn with_conn_savepoint_rolls_back_all_writes_on_error() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("atomic.db");
        let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        db.conn()
            .execute(
                "INSERT INTO library_roots (id, name, root_path, mode, is_offline, created_at, updated_at)
                 VALUES ('r1', '主库', ?1, 'managed', 0, 1, 1)",
                [tmp.path().to_string_lossy().as_ref()],
            )
            .unwrap();

        let err = with_conn_savepoint(db.conn_mut(), "sp_test_atomic", |conn| {
            conn.execute(
                "INSERT INTO assets
                    (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                     natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                     rating, note, source_url, is_offline, is_trashed, mtime_ms, imported_at, updated_at)
                 VALUES ('a_roll', 'r1', 'a.png', 'a.png', 'png', 10, 'h', 4, 4, 1.0, 'RGB', 8, 0, '', '', 0, 0, 1, 1, 1)",
                [],
            )?;
            Err::<(), MiaoError>(MiaoError::Unknown("simulated failure".into()))
        })
        .unwrap_err();
        assert!(matches!(err, MiaoError::Unknown(_)));

        let count: i64 = db
            .conn()
            .query_row("SELECT COUNT(*) FROM assets WHERE id = 'a_roll'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0, "事务内后续步骤失败时，已插入的 assets 行必须原子回滚");
    }
}
