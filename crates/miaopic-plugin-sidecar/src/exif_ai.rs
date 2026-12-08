//! 官方插件：EXIF / AI 生成参数解析器（PNG Info / A1111 / ComfyUI / JPEG EXIF）。
//!
//! 纯 Rust 无 Node.js 依赖实现，通过宿主 JSON-RPC 获取文件路径并回写 `plugin_asset_meta`，
//! 绝不直接触碰 SQLite。

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::read::ZlibDecoder;
pub use miaopic_plugin_sdk::MetaEntry;
use miaopic_plugin_sdk::{ActionContext, ActionOutcome, SdkError};
use serde_json::{json, Value};

const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const MAX_JPEG_INSPECT_BYTES: usize = 8 * 1024 * 1024;
const MAX_PNG_TEXT_CHUNK_BYTES: usize = 4 * 1024 * 1024;
const MAX_PNG_CHUNKS: usize = 100_000;
const MAX_COMFY_GRAPH_DEPTH: usize = 16;

pub fn run_extract_action(ctx: &mut ActionContext) -> Result<ActionOutcome, SdkError> {
    if ctx.asset_ids.is_empty() {
        return Ok(ActionOutcome::info("请先选择至少一张图片再解析 EXIF / AI 参数")
            .with_details(json!({ "scanned": 0, "parsedAssets": 0, "totalFields": 0 })));
    }

    let assets = ctx.host.get_asset_details(&ctx.asset_ids)?;
    let total = assets.len();
    let mut parsed_assets = 0usize;
    let mut total_fields = 0usize;

    for (idx, asset) in assets.iter().enumerate() {
        let pct = ((idx + 1) as f64 / total.max(1) as f64) * 100.0;
        ctx.host
            .report_progress(Some(pct), format!("解析 ({}/{total}) {}", idx + 1, asset.file_name));

        let path = Path::new(&asset.abs_path);
        if !path.is_file() {
            continue;
        }
        let entries = inspect_file(path, &asset.ext);
        if !entries.is_empty() {
            let count = entries.len();
            ctx.host.set_asset_meta(&asset.id, &entries)?;
            parsed_assets += 1;
            total_fields += count;
        }
    }

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let _ = ctx.host.kv_set(
        "lastRun",
        &json!({
            "timestamp": ts,
            "scanned": total,
            "parsedAssets": parsed_assets,
            "totalFields": total_fields
        }),
    );

    let summary = if parsed_assets > 0 {
        format!("已解析 {parsed_assets}/{total} 张素材，写入 {total_fields} 项 EXIF/AI 参数")
    } else {
        format!("已扫描 {total} 张素材，未发现内嵌 EXIF 或 AI 生成参数")
    };

    Ok(ActionOutcome::ok(summary)
        .with_details(json!({
            "scanned": total,
            "parsedAssets": parsed_assets,
            "totalFields": total_fields
        }))
        .refresh_inspector())
}

pub fn inspect_file(path: &Path, ext: &str) -> Vec<MetaEntry> {
    let Ok(mut f) = File::open(path) else {
        return Vec::new();
    };
    match ext.to_ascii_lowercase().as_str() {
        "png" => {
            // 流式遍历全部 PNG chunk，直接 seek 跳过大体积 IDAT，完整捕获位于尾部 IEND 前的文本元数据
            let chunks = parse_png_text_chunks_from_reader(&mut f);
            if let Some(params) = chunks.get("parameters") {
                return extract_a1111(params);
            }
            if let Some(prompt_json) = chunks.get("prompt") {
                return extract_comfy_prompt(prompt_json);
            }
            chunks
                .into_iter()
                .filter(|(_, v)| !v.trim().is_empty())
                .map(|(k, v)| {
                    MetaEntry::text(format!("png.{}", k.to_ascii_lowercase()), truncate_str(&v, 800))
                })
                .collect()
        }
        "jpg" | "jpeg" => {
            let mut buf = Vec::new();
            if f.take(MAX_JPEG_INSPECT_BYTES as u64)
                .read_to_end(&mut buf)
                .is_err()
            {
                return Vec::new();
            }
            crate::jpeg_exif::parse_jpeg_exif(&buf)
        }
        _ => Vec::new(),
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

#[cfg(test)]
pub fn parse_png_text_chunks(buf: &[u8]) -> BTreeMap<String, String> {
    let mut cursor = std::io::Cursor::new(buf);
    parse_png_text_chunks_from_reader(&mut cursor)
}

pub fn parse_png_text_chunks_from_reader<R: Read + Seek>(reader: &mut R) -> BTreeMap<String, String> {
    let mut chunks = BTreeMap::new();
    let Ok(total_len) = reader.seek(SeekFrom::End(0)) else {
        return chunks;
    };
    if total_len < 24 || reader.seek(SeekFrom::Start(0)).is_err() {
        return chunks;
    }

    let mut sig = [0u8; 8];
    if reader.read_exact(&mut sig).is_err() || &sig != PNG_SIG {
        return chunks;
    }

    let mut header = [0u8; 8];
    for _ in 0..MAX_PNG_CHUNKS {
        let Ok(pos) = reader.stream_position() else {
            break;
        };
        if pos.saturating_add(12) > total_len {
            break;
        }
        if reader.read_exact(&mut header).is_err() {
            break;
        }
        let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as u64;
        let ctype = [header[4], header[5], header[6], header[7]];
        let Some(next_offset) = pos.checked_add(8).and_then(|v| v.checked_add(len)).and_then(|v| v.checked_add(4)) else {
            break;
        };
        if next_offset > total_len {
            break;
        }

        match &ctype {
            b"tEXt" | b"zTXt" | b"iTXt" => {
                if len as usize <= MAX_PNG_TEXT_CHUNK_BYTES {
                    let mut data = vec![0u8; len as usize];
                    if reader.read_exact(&mut data).is_ok() {
                        parse_single_png_text_chunk(&ctype, &data, &mut chunks);
                    }
                }
                if reader.seek(SeekFrom::Start(next_offset)).is_err() {
                    break;
                }
            }
            b"IEND" => break,
            _ => {
                if reader.seek(SeekFrom::Start(next_offset)).is_err() {
                    break;
                }
            }
        }
    }
    chunks
}

fn parse_single_png_text_chunk(ctype: &[u8; 4], data: &[u8], chunks: &mut BTreeMap<String, String>) {
    match ctype {
        b"tEXt" => {
            if let Some(sep) = data.iter().position(|&b| b == 0) {
                if sep > 0 {
                    let key = String::from_utf8_lossy(&data[..sep]).into_owned();
                    let val = String::from_utf8_lossy(&data[sep + 1..]).into_owned();
                    chunks.insert(key, val);
                }
            }
        }
        b"zTXt" => {
            if let Some(sep) = data.iter().position(|&b| b == 0) {
                if sep > 0 && sep + 2 <= data.len() && data[sep + 1] == 0 {
                    let key = String::from_utf8_lossy(&data[..sep]).into_owned();
                    if let Some(val) = inflate_utf8(&data[sep + 2..]) {
                        chunks.insert(key, val);
                    }
                }
            }
        }
        b"iTXt" => {
            if let Some(sep) = data.iter().position(|&b| b == 0) {
                if sep > 0 && sep + 3 <= data.len() {
                    let key = String::from_utf8_lossy(&data[..sep]).into_owned();
                    let comp_flag = data[sep + 1];
                    let rest = &data[sep + 3..];
                    if let Some(lang_end) = rest.iter().position(|&b| b == 0) {
                        let after_lang = &rest[lang_end + 1..];
                        if let Some(trans_end) = after_lang.iter().position(|&b| b == 0) {
                            let raw_val = &after_lang[trans_end + 1..];
                            let decoded = if comp_flag == 1 {
                                inflate_utf8(raw_val)
                            } else {
                                Some(String::from_utf8_lossy(raw_val).into_owned())
                            };
                            if let Some(val) = decoded {
                                chunks.insert(key, val);
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

fn inflate_utf8(compressed: &[u8]) -> Option<String> {
    let mut dec = ZlibDecoder::new(compressed);
    let mut out = String::new();
    dec.by_ref().take(2 * 1024 * 1024).read_to_string(&mut out).ok()?;
    Some(out)
}

pub fn extract_a1111(text: &str) -> Vec<MetaEntry> {
    let mut entries = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let neg_idx = lines.iter().position(|l| l.starts_with("Negative prompt:"));
    let param_idx = lines.iter().position(|l| {
        let t = l.trim_start();
        t.starts_with("Steps:") || t.starts_with("steps:")
    });

    let prompt_end = neg_idx.or(param_idx).unwrap_or(lines.len());
    let prompt = lines[..prompt_end].join("\n").trim().to_string();
    if !prompt.is_empty() {
        entries.push(MetaEntry::text("ai.prompt", truncate_str(&prompt, 2000)));
    }
    if let Some(ni) = neg_idx {
        let neg_end = param_idx.filter(|&pi| pi > ni).unwrap_or(lines.len());
        let raw_neg = lines[ni..neg_end].join("\n");
        let neg = raw_neg
            .strip_prefix("Negative prompt:")
            .unwrap_or(&raw_neg)
            .trim();
        if !neg.is_empty() {
            entries.push(MetaEntry::text("ai.negative_prompt", truncate_str(neg, 1200)));
        }
    }
    if let Some(pi) = param_idx {
        let merged = lines[pi..].join(", ");
        for part in merged.split(',') {
            let Some((k, v)) = part.split_once(':') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if val.is_empty() {
                continue;
            }
            match key.as_str() {
                "model" => entries.push(MetaEntry::text("ai.model", val)),
                "sampler" => entries.push(MetaEntry::text("ai.sampler", val)),
                "steps" => {
                    if let Ok(n) = val.parse::<f64>() {
                        entries.push(MetaEntry::number("ai.steps", val, n));
                    }
                }
                "cfg scale" => {
                    if let Ok(n) = val.parse::<f64>() {
                        entries.push(MetaEntry::number("ai.cfg", val, n));
                    }
                }
                "seed" => {
                    if let Ok(n) = val.parse::<f64>() {
                        entries.push(MetaEntry::number("ai.seed", val, n));
                    }
                }
                _ => {}
            }
        }
    }
    entries
}

pub fn extract_comfy_prompt(json_text: &str) -> Vec<MetaEntry> {
    let mut entries = Vec::new();
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(json_text) else {
        return entries;
    };
    let node_count = map.values().filter(|v| v.is_object()).count();
    entries.push(MetaEntry::text("ai.engine", "ComfyUI"));
    entries.push(MetaEntry::number(
        "ai.workflow_nodes",
        node_count.to_string(),
        node_count as f64,
    ));

    let mut model: Option<String> = None;
    let mut steps: Option<f64> = None;
    let mut cfg: Option<f64> = None;
    let mut seed: Option<f64> = None;
    let mut sampler: Option<String> = None;
    let mut positive_texts: Vec<String> = Vec::new();
    let mut negative_texts: Vec<String> = Vec::new();

    // 1. 优先沿采样器节点（KSampler / KSamplerAdvanced / SamplerCustom*）的图连线精确回溯模型、参数与正反向提示词
    let mut sampler_nodes: Vec<(&String, &serde_json::Map<String, Value>)> = map
        .iter()
        .filter_map(|(id, v)| {
            let obj = v.as_object()?;
            let cls = node_class_lower(obj);
            if cls.contains("ksampler") || cls.contains("samplercustom") {
                Some((id, obj))
            } else {
                None
            }
        })
        .collect();
    sampler_nodes.sort_by(|a, b| a.0.cmp(b.0));

    for (_id, node) in &sampler_nodes {
        let Some(inp) = node.get("inputs").and_then(Value::as_object) else {
            continue;
        };
        if model.is_none() {
            if let Some(v) = inp.get("model").or_else(|| inp.get("guider")) {
                let mut vis = HashSet::new();
                model = resolve_model_name(&map, v, &mut vis, 0);
            }
        }
        if steps.is_none() {
            if let Some(v) = inp.get("steps").or_else(|| inp.get("sigmas")) {
                let mut vis = HashSet::new();
                steps = resolve_number(&map, v, &["steps", "value", "int"], &mut vis, 0);
            }
        }
        if cfg.is_none() {
            if let Some(v) = inp.get("cfg").or_else(|| inp.get("guider")) {
                let mut vis = HashSet::new();
                cfg = resolve_number(&map, v, &["cfg", "guidance", "value", "float"], &mut vis, 0);
            }
        }
        if seed.is_none() {
            if let Some(v) = inp
                .get("seed")
                .or_else(|| inp.get("noise_seed"))
                .or_else(|| inp.get("noise"))
            {
                let mut vis = HashSet::new();
                seed = resolve_number(&map, v, &["seed", "noise_seed", "value", "int"], &mut vis, 0);
            }
        }
        if sampler.is_none() {
            if let Some(v) = inp.get("sampler_name").or_else(|| inp.get("sampler")) {
                let mut vis = HashSet::new();
                sampler = resolve_string(&map, v, &["sampler_name", "value", "string"], &mut vis, 0);
            }
        }
        if positive_texts.is_empty() {
            if let Some(v) = inp.get("positive") {
                let mut vis = HashSet::new();
                collect_conditioning_texts(&map, v, &mut vis, 0, &mut positive_texts);
            } else if let Some(guider) = inp.get("guider") {
                let mut vis = HashSet::new();
                collect_guider_conditioning(&map, guider, true, &mut vis, 0, &mut positive_texts);
            }
        }
        if negative_texts.is_empty() {
            if let Some(v) = inp.get("negative") {
                let mut vis = HashSet::new();
                collect_conditioning_texts(&map, v, &mut vis, 0, &mut negative_texts);
            } else if let Some(guider) = inp.get("guider") {
                let mut vis = HashSet::new();
                collect_guider_conditioning(&map, guider, false, &mut vis, 0, &mut negative_texts);
            }
        }
    }

    // 2. 兜底回退扫描：若无标准采样器或局部工作流缺失连线，按确定顺序补齐缺省字段
    let mut all_nodes: Vec<(&String, &serde_json::Map<String, Value>)> = map
        .iter()
        .filter_map(|(id, v)| Some((id, v.as_object()?)))
        .collect();
    all_nodes.sort_by(|a, b| a.0.cmp(b.0));

    let mut fallback_texts = Vec::new();
    for (_id, node) in all_nodes {
        let cls = node_class_lower(node);
        let Some(inp) = node.get("inputs").and_then(Value::as_object) else {
            continue;
        };
        if model.is_none()
            && (cls.contains("checkpointloader")
                || cls.contains("unetloader")
                || cls.contains("diffusionmodelloader"))
        {
            for key in ["ckpt_name", "unet_name", "model_name"] {
                if let Some(v) = inp.get(key) {
                    let mut vis = HashSet::new();
                    if let Some(m) = resolve_string(&map, v, &[key, "value", "string"], &mut vis, 0) {
                        model = Some(m);
                        break;
                    }
                }
            }
        }
        if positive_texts.is_empty() && cls.contains("cliptextencode") {
            let mut vis = HashSet::new();
            extract_node_prompt_texts(&map, inp, &mut vis, 0, &mut fallback_texts);
        }
    }

    if let Some(m) = model {
        entries.push(MetaEntry::text("ai.model", m));
    }
    if let Some(v) = steps {
        entries.push(MetaEntry::number("ai.steps", format!("{}", v as i64), v));
    }
    if let Some(v) = cfg {
        entries.push(MetaEntry::number("ai.cfg", v.to_string(), v));
    }
    if let Some(v) = seed {
        entries.push(MetaEntry::number("ai.seed", format!("{}", v as i64), v));
    }
    if let Some(s) = sampler {
        entries.push(MetaEntry::text("ai.sampler", s));
    }

    if !positive_texts.is_empty() {
        entries.push(MetaEntry::text(
            "ai.prompt",
            truncate_str(&positive_texts.join(", "), 2000),
        ));
    } else if let Some(p) = fallback_texts.first() {
        entries.push(MetaEntry::text("ai.prompt", truncate_str(p, 2000)));
    }

    if !negative_texts.is_empty() {
        entries.push(MetaEntry::text(
            "ai.negative_prompt",
            truncate_str(&negative_texts.join(", "), 1200),
        ));
    } else if positive_texts.is_empty() {
        if let Some(n) = fallback_texts.get(1) {
            entries.push(MetaEntry::text("ai.negative_prompt", truncate_str(n, 1200)));
        }
    }
    entries
}

fn node_class_lower(node: &serde_json::Map<String, Value>) -> String {
    node.get("class_type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn follow_link_id(val: &Value) -> Option<String> {
    let arr = val.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    // ComfyUI 连线形如 ["6", 0] 或 [6, 0]，第二元素为整数输出槽号
    if arr[1].as_u64().is_none() && arr[1].as_i64().is_none() {
        return None;
    }
    if let Some(s) = arr[0].as_str() {
        return Some(s.to_string());
    }
    if let Some(n) = arr[0].as_i64() {
        return Some(n.to_string());
    }
    None
}

fn resolve_string(
    map: &serde_json::Map<String, Value>,
    val: &Value,
    candidate_keys: &[&str],
    visited: &mut HashSet<String>,
    depth: usize,
) -> Option<String> {
    if depth >= MAX_COMFY_GRAPH_DEPTH {
        return None;
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
        return None;
    }
    let node_id = follow_link_id(val)?;
    if !visited.insert(node_id.clone()) {
        return None;
    }
    let node = map.get(&node_id)?.as_object()?;
    let inp = node.get("inputs")?.as_object()?;

    // 支持常见的文本拼接节点（text_a + text_b）
    if let (Some(va), Some(vb)) = (inp.get("text_a"), inp.get("text_b")) {
        let a = resolve_string(map, va, candidate_keys, visited, depth + 1);
        let b = resolve_string(map, vb, candidate_keys, visited, depth + 1);
        let delim = inp.get("delimiter").and_then(Value::as_str).unwrap_or(", ");
        match (a, b) {
            (Some(sa), Some(sb)) => return Some(format!("{sa}{delim}{sb}")),
            (Some(sa), None) => return Some(sa),
            (None, Some(sb)) => return Some(sb),
            (None, None) => {}
        }
    }

    for key in candidate_keys {
        if let Some(v) = inp.get(*key) {
            if let Some(resolved) = resolve_string(map, v, candidate_keys, visited, depth + 1) {
                return Some(resolved);
            }
        }
    }
    for key in ["text", "value", "string", "prompt", "text_g", "text_l", "t5xxl", "clip_l"] {
        if let Some(v) = inp.get(key) {
            if let Some(resolved) = resolve_string(map, v, candidate_keys, visited, depth + 1) {
                return Some(resolved);
            }
        }
    }
    None
}

fn resolve_number(
    map: &serde_json::Map<String, Value>,
    val: &Value,
    candidate_keys: &[&str],
    visited: &mut HashSet<String>,
    depth: usize,
) -> Option<f64> {
    if depth >= MAX_COMFY_GRAPH_DEPTH {
        return None;
    }
    if let Some(n) = val.as_f64() {
        if n.is_finite() {
            return Some(n);
        }
    }
    if let Some(s) = val.as_str() {
        if let Ok(n) = s.trim().parse::<f64>() {
            if n.is_finite() {
                return Some(n);
            }
        }
    }
    let node_id = follow_link_id(val)?;
    if !visited.insert(node_id.clone()) {
        return None;
    }
    let node = map.get(&node_id)?.as_object()?;
    let inp = node.get("inputs")?.as_object()?;
    for key in candidate_keys {
        if let Some(v) = inp.get(*key) {
            if let Some(n) = resolve_number(map, v, candidate_keys, visited, depth + 1) {
                return Some(n);
            }
        }
    }
    for key in ["value", "int", "float", "number", "seed", "noise_seed", "steps", "cfg", "guidance"]
    {
        if let Some(v) = inp.get(key) {
            if let Some(n) = resolve_number(map, v, candidate_keys, visited, depth + 1) {
                return Some(n);
            }
        }
    }
    None
}

fn resolve_model_name(
    map: &serde_json::Map<String, Value>,
    val: &Value,
    visited: &mut HashSet<String>,
    depth: usize,
) -> Option<String> {
    if depth >= MAX_COMFY_GRAPH_DEPTH {
        return None;
    }
    let node_id = follow_link_id(val)?;
    if !visited.insert(node_id.clone()) {
        return None;
    }
    let node = map.get(&node_id)?.as_object()?;
    let inp = node.get("inputs")?.as_object()?;
    for key in ["ckpt_name", "unet_name", "model_name"] {
        if let Some(v) = inp.get(key) {
            let mut str_vis = HashSet::new();
            if let Some(m) = resolve_string(map, v, &[key, "value", "string"], &mut str_vis, 0) {
                return Some(m);
            }
        }
    }
    if let Some(upstream_model) = inp.get("model") {
        return resolve_model_name(map, upstream_model, visited, depth + 1);
    }
    None
}

fn collect_guider_conditioning(
    map: &serde_json::Map<String, Value>,
    val: &Value,
    positive: bool,
    visited: &mut HashSet<String>,
    depth: usize,
    out: &mut Vec<String>,
) {
    if depth >= MAX_COMFY_GRAPH_DEPTH {
        return;
    }
    let Some(node_id) = follow_link_id(val) else {
        return;
    };
    if !visited.insert(node_id.clone()) {
        return;
    }
    let Some(inp) = map
        .get(&node_id)
        .and_then(Value::as_object)
        .and_then(|n| n.get("inputs"))
        .and_then(Value::as_object)
    else {
        return;
    };
    let target = if positive {
        inp.get("positive").or_else(|| inp.get("conditioning"))
    } else {
        inp.get("negative")
    };
    if let Some(v) = target {
        collect_conditioning_texts(map, v, visited, depth + 1, out);
    }
}

fn extract_node_prompt_texts(
    map: &serde_json::Map<String, Value>,
    inp: &serde_json::Map<String, Value>,
    visited: &mut HashSet<String>,
    depth: usize,
    out: &mut Vec<String>,
) -> bool {
    let mut found = false;
    // Flux / SDXL / 标准 CLIPTextEncode 文本字段优先级
    for key in ["text", "t5xxl", "clip_l", "text_g", "text_l", "prompt"] {
        if let Some(v) = inp.get(key) {
            let mut str_vis = visited.clone();
            if let Some(s) = resolve_string(map, v, &[key, "text", "value", "string"], &mut str_vis, depth + 1) {
                if !out.contains(&s) {
                    out.push(s);
                }
                found = true;
            }
        }
    }
    found
}

fn collect_conditioning_texts(
    map: &serde_json::Map<String, Value>,
    val: &Value,
    visited: &mut HashSet<String>,
    depth: usize,
    out: &mut Vec<String>,
) {
    if depth >= MAX_COMFY_GRAPH_DEPTH {
        return;
    }
    let Some(node_id) = follow_link_id(val) else {
        return;
    };
    if !visited.insert(node_id.clone()) {
        return;
    }
    let Some(node) = map.get(&node_id).and_then(Value::as_object) else {
        return;
    };
    let cls = node_class_lower(node);
    let Some(inp) = node.get("inputs").and_then(Value::as_object) else {
        return;
    };

    if cls.contains("conditioningzeroout") {
        return;
    }

    if cls.contains("cliptextencode") || cls.contains("prompt") {
        if extract_node_prompt_texts(map, inp, visited, depth, out) {
            return;
        }
    }

    // 穿透中间 Conditioning 修饰节点（FluxGuidance / ControlNetApply / ConditioningCombine 等）
    let mut traversed = false;
    for key in [
        "conditioning",
        "conditioning_1",
        "conditioning_2",
        "conditioning_to",
        "conditioning_from",
        "positive",
    ] {
        if let Some(v) = inp.get(key) {
            if follow_link_id(v).is_some() {
                collect_conditioning_texts(map, v, visited, depth + 1, out);
                traversed = true;
            }
        }
    }

    if !traversed {
        let _ = extract_node_prompt_texts(map, inp, visited, depth, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn push_png_chunk(buf: &mut Vec<u8>, ctype: &[u8; 4], data: &[u8]) {
        buf.extend_from_slice(&(data.len() as u32).to_be_bytes());
        buf.extend_from_slice(ctype);
        buf.extend_from_slice(data);
        buf.extend_from_slice(&0u32.to_be_bytes()); // CRC placeholder (not validated by parser)
    }

    #[test]
    fn png_streaming_reads_tail_text_chunk_past_8mb_idat() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("miaopic-large-png-{nonce}.png"));

        {
            let mut f = File::create(&path).unwrap();
            f.write_all(PNG_SIG).unwrap();

            let mut ihdr = Vec::new();
            push_png_chunk(&mut ihdr, b"IHDR", &[0u8; 13]);
            f.write_all(&ihdr).unwrap();

            // 写入超过 8MB 的 IDAT 块（9 MB），模拟高分辨率 16-bit PNG
            let big_idat_len: u32 = 9 * 1024 * 1024;
            f.write_all(&big_idat_len.to_be_bytes()).unwrap();
            f.write_all(b"IDAT").unwrap();
            f.seek(SeekFrom::Current(big_idat_len as i64)).unwrap();
            f.write_all(&0u32.to_be_bytes()).unwrap();

            // 位于 IDAT 之后、IEND 之前的尾部 tEXt 元数据块
            let mut tail = Vec::new();
            let payload = b"parameters\0cyberpunk cat\nNegative prompt: blurry\nSteps: 28, Sampler: Euler a, CFG scale: 7, Seed: 4242, Model: fluxDev";
            push_png_chunk(&mut tail, b"tEXt", payload);
            push_png_chunk(&mut tail, b"IEND", &[]);
            f.write_all(&tail).unwrap();
        }

        let entries = inspect_file(&path, "png");
        let _ = std::fs::remove_file(&path);

        let map: BTreeMap<String, String> = entries
            .into_iter()
            .map(|e| (e.meta_key, e.meta_value))
            .collect();
        assert_eq!(map.get("ai.prompt").map(String::as_str), Some("cyberpunk cat"));
        assert_eq!(map.get("ai.negative_prompt").map(String::as_str), Some("blurry"));
        assert_eq!(map.get("ai.model").map(String::as_str), Some("fluxDev"));
        assert_eq!(map.get("ai.steps").map(String::as_str), Some("28"));

        // 验证内存切片入口同样解析 tEXt
        let mut mini = PNG_SIG.to_vec();
        push_png_chunk(&mut mini, b"tEXt", b"Software\0MiaoPic");
        push_png_chunk(&mut mini, b"IEND", &[]);
        assert_eq!(
            parse_png_text_chunks(&mini).get("Software").map(String::as_str),
            Some("MiaoPic")
        );
    }

    #[test]
    fn comfy_graph_follows_links_for_order_independent_prompts_and_relays() {
        // 故意让负面提示词节点 ID ("1") 排在正面提示词节点 ID ("9") 前面，
        // 且经过 LoraLoader、FluxGuidance、PrimitiveNode 等多层连线
        let prompt_json = r#"{
            "1": {
                "class_type": "CLIPTextEncode",
                "inputs": { "text": ["11", 0] }
            },
            "2": {
                "class_type": "UNETLoader",
                "inputs": { "unet_name": "flux1-dev.safetensors" }
            },
            "3": {
                "class_type": "LoraLoader",
                "inputs": { "model": ["2", 0], "lora_name": "detail.safetensors" }
            },
            "4": {
                "class_type": "FluxGuidance",
                "inputs": { "conditioning": ["9", 0], "guidance": 3.5 }
            },
            "5": {
                "class_type": "KSampler",
                "inputs": {
                    "model": ["3", 0],
                    "positive": ["4", 0],
                    "negative": ["1", 0],
                    "steps": ["12", 0],
                    "cfg": 6.5,
                    "seed": ["13", 0],
                    "sampler_name": "dpmpp_2m"
                }
            },
            "9": {
                "class_type": "CLIPTextEncode",
                "inputs": { "text": ["10", 0] }
            },
            "10": {
                "class_type": "PrimitiveNode",
                "inputs": { "value": "masterpiece neon cat portrait" }
            },
            "11": {
                "class_type": "PrimitiveNode",
                "inputs": { "string": "watermark, lowres" }
            },
            "12": {
                "class_type": "PrimitiveNode",
                "inputs": { "int": 30 }
            },
            "13": {
                "class_type": "SeedGenerator",
                "inputs": { "seed": 987654321 }
            }
        }"#;

        let entries = extract_comfy_prompt(prompt_json);
        let map: BTreeMap<String, String> = entries
            .into_iter()
            .map(|e| (e.meta_key, e.meta_value))
            .collect();

        assert_eq!(map.get("ai.engine").map(String::as_str), Some("ComfyUI"));
        assert_eq!(map.get("ai.model").map(String::as_str), Some("flux1-dev.safetensors"));
        assert_eq!(map.get("ai.prompt").map(String::as_str), Some("masterpiece neon cat portrait"));
        assert_eq!(map.get("ai.negative_prompt").map(String::as_str), Some("watermark, lowres"));
        assert_eq!(map.get("ai.steps").map(String::as_str), Some("30"));
        assert_eq!(map.get("ai.cfg").map(String::as_str), Some("6.5"));
        assert_eq!(map.get("ai.seed").map(String::as_str), Some("987654321"));
        assert_eq!(map.get("ai.sampler").map(String::as_str), Some("dpmpp_2m"));
    }
}
