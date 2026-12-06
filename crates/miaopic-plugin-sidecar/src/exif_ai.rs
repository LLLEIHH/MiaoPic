//! 官方插件：EXIF / AI 生成参数解析器（PNG Info / A1111 / ComfyUI / JPEG EXIF）。
//!
//! 纯 Rust 无 Node.js 依赖实现，通过宿主 JSON-RPC 获取文件路径并回写 `plugin_asset_meta`，
//! 绝不直接触碰 SQLite。

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::read::ZlibDecoder;
pub use miaopic_plugin_sdk::MetaEntry;
use miaopic_plugin_sdk::{ActionContext, ActionOutcome, SdkError};
use serde_json::{json, Value};

const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const MAX_INSPECT_BYTES: usize = 8 * 1024 * 1024;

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
    let Ok(f) = File::open(path) else {
        return Vec::new();
    };
    let mut buf = Vec::new();
    if f.take(MAX_INSPECT_BYTES as u64).read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    match ext.to_ascii_lowercase().as_str() {
        "png" => {
            let chunks = parse_png_text_chunks(&buf);
            if let Some(params) = chunks.get("parameters") {
                return extract_a1111(params);
            }
            if let Some(prompt_json) = chunks.get("prompt") {
                return extract_comfy_prompt(prompt_json);
            }
            chunks
                .into_iter()
                .filter(|(_, v)| !v.trim().is_empty())
                .map(|(k, v)| MetaEntry::text(format!("png.{}", k.to_ascii_lowercase()), truncate_str(&v, 800)))
                .collect()
        }
        "jpg" | "jpeg" => crate::jpeg_exif::parse_jpeg_exif(&buf),
        _ => Vec::new(),
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

pub fn parse_png_text_chunks(buf: &[u8]) -> BTreeMap<String, String> {
    let mut chunks = BTreeMap::new();
    if buf.len() < 24 || &buf[0..8] != PNG_SIG {
        return chunks;
    }
    let mut offset = 8usize;
    while offset + 12 <= buf.len() {
        let len = u32::from_be_bytes([buf[offset], buf[offset + 1], buf[offset + 2], buf[offset + 3]]) as usize;
        let ctype = &buf[offset + 4..offset + 8];
        let data_start = offset + 8;
        let Some(data_end) = data_start.checked_add(len) else {
            break;
        };
        if data_end + 4 > buf.len() {
            break;
        }
        let data = &buf[data_start..data_end];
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
            b"IEND" => break,
            _ => {}
        }
        offset = data_end + 4;
    }
    chunks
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
    let nodes: Vec<&serde_json::Map<String, Value>> =
        map.values().filter_map(Value::as_object).collect();
    entries.push(MetaEntry::text("ai.engine", "ComfyUI"));
    entries.push(MetaEntry::number(
        "ai.workflow_nodes",
        nodes.len().to_string(),
        nodes.len() as f64,
    ));

    let mut texts = Vec::new();
    for node in nodes {
        let cls = node
            .get("class_type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let Some(inp) = node.get("inputs").and_then(Value::as_object) else {
            continue;
        };
        if (cls.contains("checkpointloader") || cls.contains("unetloader"))
            && inp.get("ckpt_name").and_then(Value::as_str).is_some()
        {
            if let Some(m) = inp.get("ckpt_name").and_then(Value::as_str) {
                entries.push(MetaEntry::text("ai.model", m));
            }
        }
        if cls.contains("ksampler") {
            if let Some(v) = inp.get("steps").and_then(Value::as_f64) {
                entries.push(MetaEntry::number("ai.steps", format!("{}", v as i64), v));
            }
            if let Some(v) = inp.get("cfg").and_then(Value::as_f64) {
                entries.push(MetaEntry::number("ai.cfg", v.to_string(), v));
            }
            if let Some(v) = inp.get("seed").and_then(Value::as_f64) {
                entries.push(MetaEntry::number("ai.seed", format!("{}", v as i64), v));
            }
            if let Some(s) = inp.get("sampler_name").and_then(Value::as_str) {
                entries.push(MetaEntry::text("ai.sampler", s));
            }
        }
        if cls.contains("cliptextencode") {
            if let Some(t) = inp.get("text").and_then(Value::as_str) {
                let trimmed = t.trim();
                if !trimmed.is_empty() {
                    texts.push(trimmed.to_string());
                }
            }
        }
    }
    if let Some(p) = texts.first() {
        entries.push(MetaEntry::text("ai.prompt", truncate_str(p, 2000)));
    }
    if let Some(n) = texts.get(1) {
        entries.push(MetaEntry::text("ai.negative_prompt", truncate_str(n, 1200)));
    }
    entries
}
