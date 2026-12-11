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
use serde_json::{json, Map, Value};

const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const MAX_JPEG_INSPECT_BYTES: usize = 8 * 1024 * 1024;
const MAX_PNG_TEXT_CHUNK_BYTES: usize = 4 * 1024 * 1024;
/// 整张 PNG 累计读取/解压文本元数据总预算上限（16 MB），防止多块拼接 OOM。
const MAX_PNG_TOTAL_TEXT_BYTES: usize = 16 * 1024 * 1024;
const MAX_PNG_CHUNKS: usize = 100_000;
const MAX_COMFY_GRAPH_DEPTH: usize = 16;

type JsonObj = Map<String, Value>;

pub fn run_extract_action(ctx: &mut ActionContext) -> Result<ActionOutcome, SdkError> {
    if ctx.asset_ids.is_empty() {
        return Ok(ActionOutcome::info("请先选择至少一张图片再解析 EXIF / AI 参数")
            .with_details(json!({ "scanned": 0, "parsedAssets": 0, "totalFields": 0 })));
    }

    let assets = ctx.host.get_asset_details(&ctx.asset_ids)?;
    let total = assets.len();
    let (mut parsed_assets, mut total_fields) = (0usize, 0usize);

    for (idx, asset) in assets.iter().enumerate() {
        let pct = ((idx + 1) as f64 / total.max(1) as f64) * 100.0;
        ctx.host.report_progress(Some(pct), format!("解析 ({}/{total}) {}", idx + 1, asset.file_name));

        let path = Path::new(&asset.abs_path);
        if !path.is_file() {
            continue;
        }
        let entries = inspect_file(path, &asset.ext);
        if !entries.is_empty() {
            total_fields += entries.len();
            ctx.host.set_asset_meta(&asset.id, &entries)?;
            parsed_assets += 1;
        }
    }

    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let _ = ctx.host.kv_set(
        "lastRun",
        &json!({ "timestamp": ts, "scanned": total, "parsedAssets": parsed_assets, "totalFields": total_fields }),
    );
    let summary = if parsed_assets > 0 {
        format!("已解析 {parsed_assets}/{total} 张素材，写入 {total_fields} 项 EXIF/AI 参数")
    } else {
        format!("已扫描 {total} 张素材，未发现内嵌 EXIF 或 AI 生成参数")
    };
    Ok(ActionOutcome::ok(summary)
        .with_details(json!({ "scanned": total, "parsedAssets": parsed_assets, "totalFields": total_fields }))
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
                .map(|(k, v)| MetaEntry::text(format!("png.{}", k.to_ascii_lowercase()), truncate_str(&v, 800)))
                .collect()
        }
        "jpg" | "jpeg" => {
            let mut buf = Vec::new();
            if f.take(MAX_JPEG_INSPECT_BYTES as u64).read_to_end(&mut buf).is_err() {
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
    parse_png_text_chunks_from_reader(&mut std::io::Cursor::new(buf))
}

pub fn parse_png_text_chunks_from_reader<R: Read + Seek>(reader: &mut R) -> BTreeMap<String, String> {
    let mut chunks = BTreeMap::new();
    let Ok(total_len) = reader.seek(SeekFrom::End(0)) else {
        return chunks;
    };
    let mut sig = [0u8; 8];
    if total_len < 24
        || reader.seek(SeekFrom::Start(0)).is_err()
        || reader.read_exact(&mut sig).is_err()
        || &sig != PNG_SIG
    {
        return chunks;
    }

    let mut header = [0u8; 8];
    let mut text_budget_used = 0usize;
    for _ in 0..MAX_PNG_CHUNKS {
        let Ok(pos) = reader.stream_position() else {
            break;
        };
        if pos.saturating_add(12) > total_len || reader.read_exact(&mut header).is_err() {
            break;
        }
        let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as u64;
        let ctype = [header[4], header[5], header[6], header[7]];
        let Some(next_offset) = pos
            .checked_add(8)
            .and_then(|v| v.checked_add(len))
            .and_then(|v| v.checked_add(4))
            .filter(|&end| end <= total_len)
        else {
            break;
        };

        if &ctype == b"IEND" {
            break;
        }
        if matches!(&ctype, b"tEXt" | b"zTXt" | b"iTXt")
            && (len as usize) <= MAX_PNG_TEXT_CHUNK_BYTES
            && text_budget_used.saturating_add(len as usize) <= MAX_PNG_TOTAL_TEXT_BYTES
        {
            let mut data = vec![0u8; len as usize];
            if reader.read_exact(&mut data).is_ok() {
                if let Some((k, v)) = parse_single_png_text_chunk(&ctype, &data) {
                    let added = k.len().saturating_add(v.len()).max(data.len());
                    if text_budget_used.saturating_add(added) <= MAX_PNG_TOTAL_TEXT_BYTES {
                        text_budget_used += added;
                        chunks.insert(k, v);
                    }
                }
            }
        }
        if reader.seek(SeekFrom::Start(next_offset)).is_err() {
            break;
        }
    }
    chunks
}

fn parse_single_png_text_chunk(ctype: &[u8; 4], data: &[u8]) -> Option<(String, String)> {
    let sep = data.iter().position(|&b| b == 0).filter(|&i| i > 0)?;
    let key = String::from_utf8_lossy(&data[..sep]).into_owned();
    let val = match ctype {
        b"tEXt" => String::from_utf8_lossy(&data[sep + 1..]).into_owned(),
        b"zTXt" => {
            if sep + 2 > data.len() || data[sep + 1] != 0 {
                return None;
            }
            inflate_utf8(&data[sep + 2..])?
        }
        b"iTXt" => {
            if sep + 3 > data.len() {
                return None;
            }
            let comp_flag = data[sep + 1];
            let rest = &data[sep + 3..];
            let lang_end = rest.iter().position(|&b| b == 0)?;
            let after_lang = &rest[lang_end + 1..];
            let trans_end = after_lang.iter().position(|&b| b == 0)?;
            let raw_val = &after_lang[trans_end + 1..];
            if comp_flag == 1 {
                inflate_utf8(raw_val)?
            } else {
                String::from_utf8_lossy(raw_val).into_owned()
            }
        }
        _ => return None,
    };
    Some((key, val))
}

fn inflate_utf8(compressed: &[u8]) -> Option<String> {
    let mut out = String::new();
    ZlibDecoder::new(compressed)
        .take(2 * 1024 * 1024)
        .read_to_string(&mut out)
        .ok()?;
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

    let prompt = lines[..neg_idx.or(param_idx).unwrap_or(lines.len())].join("\n");
    if !prompt.trim().is_empty() {
        entries.push(MetaEntry::text("ai.prompt", truncate_str(prompt.trim(), 2000)));
    }
    if let Some(ni) = neg_idx {
        let raw_neg = lines[ni..param_idx.filter(|&pi| pi > ni).unwrap_or(lines.len())].join("\n");
        let neg = raw_neg.strip_prefix("Negative prompt:").unwrap_or(&raw_neg).trim();
        if !neg.is_empty() {
            entries.push(MetaEntry::text("ai.negative_prompt", truncate_str(neg, 1200)));
        }
    }
    if let Some(pi) = param_idx {
        for part in lines[pi..].join(", ").split(',') {
            let Some((k, v)) = part.split_once(':') else {
                continue;
            };
            let val = v.trim();
            if val.is_empty() {
                continue;
            }
            let key = k.trim().to_ascii_lowercase();
            match key.as_str() {
                "model" => entries.push(MetaEntry::text("ai.model", val)),
                "sampler" => entries.push(MetaEntry::text("ai.sampler", val)),
                "steps" | "cfg scale" | "seed" => {
                    let meta_key = match key.as_str() {
                        "steps" => "ai.steps",
                        "cfg scale" => "ai.cfg",
                        _ => "ai.seed",
                    };
                    if let Ok(n) = val.parse::<f64>() {
                        entries.push(MetaEntry::number(meta_key, val, n));
                    }
                }
                _ => {}
            }
        }
    }
    entries
}

struct ComfyGraph<'a>(&'a JsonObj);

impl<'a> ComfyGraph<'a> {
    fn sorted_nodes(&self, pred: impl Fn(&str) -> bool) -> Vec<(&'a String, &'a JsonObj)> {
        let mut nodes: Vec<_> = self
            .0
            .iter()
            .filter_map(|(id, v)| {
                let obj = v.as_object()?;
                pred(&node_class_lower(obj)).then_some((id, obj))
            })
            .collect();
        nodes.sort_by(|a, b| a.0.cmp(b.0));
        nodes
    }

    fn linked_node(&self, val: &Value, vis: &mut HashSet<String>, depth: usize) -> Option<(&'a JsonObj, &'a JsonObj)> {
        if depth >= MAX_COMFY_GRAPH_DEPTH {
            return None;
        }
        let node_id = follow_link_id(val)?;
        if !vis.insert(node_id.clone()) {
            return None;
        }
        let node = self.0.get(&node_id)?.as_object()?;
        Some((node, node.get("inputs")?.as_object()?))
    }

    fn resolve_linked<T>(
        &self,
        val: &Value,
        keys: &[&str],
        fallback: &[&str],
        vis: &mut HashSet<String>,
        depth: usize,
        leaf: &impl Fn(&Value) -> Option<T>,
    ) -> Option<T> {
        if depth >= MAX_COMFY_GRAPH_DEPTH {
            return None;
        }
        if let Some(hit) = leaf(val) {
            return Some(hit);
        }
        let (_, inp) = self.linked_node(val, vis, depth)?;
        keys.iter()
            .chain(fallback.iter())
            .find_map(|k| self.resolve_linked(inp.get(*k)?, keys, fallback, vis, depth + 1, leaf))
    }

    fn resolve_str(&self, val: &Value, keys: &[&str], vis: &mut HashSet<String>, depth: usize) -> Option<String> {
        if depth >= MAX_COMFY_GRAPH_DEPTH {
            return None;
        }
        if let Some(s) = val.as_str() {
            let t = s.trim();
            return (!t.is_empty()).then(|| t.to_string());
        }
        let (_, inp) = self.linked_node(val, vis, depth)?;
        // 支持常见文本拼接节点（text_a + text_b）
        if let (Some(va), Some(vb)) = (inp.get("text_a"), inp.get("text_b")) {
            let a = self.resolve_str(va, keys, vis, depth + 1);
            let b = self.resolve_str(vb, keys, vis, depth + 1);
            let delim = inp.get("delimiter").and_then(Value::as_str).unwrap_or(", ");
            match (a, b) {
                (Some(sa), Some(sb)) => return Some(format!("{sa}{delim}{sb}")),
                (Some(s), None) | (None, Some(s)) => return Some(s),
                (None, None) => {}
            }
        }
        keys.iter()
            .chain(["text", "value", "string", "prompt", "text_g", "text_l", "t5xxl", "clip_l"].iter())
            .find_map(|k| self.resolve_str(inp.get(*k)?, keys, vis, depth + 1))
    }

    fn resolve_num(&self, val: &Value, keys: &[&str]) -> Option<f64> {
        let mut vis = HashSet::new();
        self.resolve_linked(
            val,
            keys,
            &["value", "int", "float", "number", "seed", "noise_seed", "steps", "cfg", "guidance"],
            &mut vis,
            0,
            &|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
                    .filter(|n| n.is_finite())
            },
        )
    }

    /// 完整保留 64 位整数 seed（u64 / i64 / 字符串），避免 f64 尾数截断大随机种子。
    fn resolve_seed(&self, val: &Value, keys: &[&str]) -> Option<(String, f64)> {
        let mut vis = HashSet::new();
        self.resolve_linked(
            val,
            keys,
            &["value", "int", "number", "seed", "noise_seed"],
            &mut vis,
            0,
            &|v| {
                if let Some(u) = v.as_u64() {
                    return Some((u.to_string(), u as f64));
                }
                if let Some(i) = v.as_i64() {
                    return Some((i.to_string(), i as f64));
                }
                if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    if let Ok(u) = s.parse::<u64>() {
                        return Some((s.to_string(), u as f64));
                    }
                    if let Ok(i) = s.parse::<i64>() {
                        return Some((s.to_string(), i as f64));
                    }
                    if let Some(f) = s.parse::<f64>().ok().filter(|n| n.is_finite()) {
                        return Some((s.to_string(), f));
                    }
                }
                v.as_f64().filter(|n| n.is_finite()).map(|f| (format!("{}", f as i64), f))
            },
        )
    }

    fn resolve_model(&self, val: &Value, vis: &mut HashSet<String>, depth: usize) -> Option<String> {
        let (_, inp) = self.linked_node(val, vis, depth)?;
        ["ckpt_name", "unet_name", "model_name"]
            .iter()
            .find_map(|k| self.resolve_str(inp.get(*k)?, &[k, "value", "string"], &mut HashSet::new(), 0))
            .or_else(|| inp.get("model").and_then(|up| self.resolve_model(up, vis, depth + 1)))
    }

    fn extract_prompt_texts(&self, inp: &JsonObj, vis: &HashSet<String>, depth: usize, out: &mut Vec<String>) -> bool {
        let mut found = false;
        for key in ["text", "t5xxl", "clip_l", "text_g", "text_l", "prompt"] {
            if let Some(s) = inp
                .get(key)
                .and_then(|v| self.resolve_str(v, &[key, "text", "value", "string"], &mut vis.clone(), depth + 1))
            {
                if !out.contains(&s) {
                    out.push(s);
                }
                found = true;
            }
        }
        found
    }

    /// `guider_pos`: `Some(true/false)` 时先解包 Guider 节点，否则直接沿 Conditioning 链路追溯文本。
    fn collect_conditioning(
        &self,
        val: &Value,
        guider_pos: Option<bool>,
        vis: &mut HashSet<String>,
        depth: usize,
        out: &mut Vec<String>,
    ) {
        let Some((node, inp)) = self.linked_node(val, vis, depth) else {
            return;
        };
        if let Some(pos) = guider_pos {
            let target = if pos { inp.get("positive").or_else(|| inp.get("conditioning")) } else { inp.get("negative") };
            if let Some(v) = target {
                self.collect_conditioning(v, None, vis, depth + 1, out);
            }
            return;
        }
        let cls = node_class_lower(node);
        if cls.contains("conditioningzeroout")
            || ((cls.contains("cliptextencode") || cls.contains("prompt"))
                && self.extract_prompt_texts(inp, vis, depth, out))
        {
            return;
        }
        let mut traversed = false;
        for key in ["conditioning", "conditioning_1", "conditioning_2", "conditioning_to", "conditioning_from", "positive"] {
            if let Some(v) = inp.get(key).filter(|v| follow_link_id(v).is_some()) {
                self.collect_conditioning(v, None, vis, depth + 1, out);
                traversed = true;
            }
        }
        if !traversed {
            let _ = self.extract_prompt_texts(inp, vis, depth, out);
        }
    }
}

pub fn extract_comfy_prompt(json_text: &str) -> Vec<MetaEntry> {
    let mut entries = Vec::new();
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(json_text) else {
        return entries;
    };
    let g = ComfyGraph(&map);
    let node_count = map.values().filter(|v| v.is_object()).count();
    entries.push(MetaEntry::text("ai.engine", "ComfyUI"));
    entries.push(MetaEntry::number("ai.workflow_nodes", node_count.to_string(), node_count as f64));

    let (mut model, mut steps, mut cfg, mut seed, mut sampler) = (None, None, None, None, None);
    let (mut positive_texts, mut negative_texts) = (Vec::new(), Vec::new());

    // 1. 优先沿采样器节点（KSampler / KSamplerAdvanced / SamplerCustom*）图连线回溯参数与提示词
    for (_, node) in g.sorted_nodes(|c| c.contains("ksampler") || c.contains("samplercustom")) {
        let Some(inp) = node.get("inputs").and_then(Value::as_object) else {
            continue;
        };
        if model.is_none() {
            model = first_inp(inp, &["model", "guider"]).and_then(|v| g.resolve_model(v, &mut HashSet::new(), 0));
        }
        if steps.is_none() {
            steps = first_inp(inp, &["steps", "sigmas"]).and_then(|v| g.resolve_num(v, &["steps", "value", "int"]));
        }
        if cfg.is_none() {
            cfg = first_inp(inp, &["cfg", "guider"]).and_then(|v| g.resolve_num(v, &["cfg", "guidance", "value", "float"]));
        }
        if seed.is_none() {
            seed = first_inp(inp, &["seed", "noise_seed", "noise"])
                .and_then(|v| g.resolve_seed(v, &["seed", "noise_seed", "value", "int"]));
        }
        if sampler.is_none() {
            sampler = first_inp(inp, &["sampler_name", "sampler"])
                .and_then(|v| g.resolve_str(v, &["sampler_name", "value", "string"], &mut HashSet::new(), 0));
        }
        for (key, is_pos, out) in [
            ("positive", true, &mut positive_texts),
            ("negative", false, &mut negative_texts),
        ] {
            if out.is_empty() {
                if let Some(v) = inp.get(key) {
                    g.collect_conditioning(v, None, &mut HashSet::new(), 0, out);
                } else if let Some(guider) = inp.get("guider") {
                    g.collect_conditioning(guider, Some(is_pos), &mut HashSet::new(), 0, out);
                }
            }
        }
    }

    // 2. 兜底回退扫描：若无标准采样器或局部工作流缺失连线，按确定顺序补齐缺省字段
    let mut fallback_texts = Vec::new();
    for (_, node) in g.sorted_nodes(|_| true) {
        let cls = node_class_lower(node);
        let Some(inp) = node.get("inputs").and_then(Value::as_object) else {
            continue;
        };
        if model.is_none()
            && (cls.contains("checkpointloader") || cls.contains("unetloader") || cls.contains("diffusionmodelloader"))
        {
            model = ["ckpt_name", "unet_name", "model_name"].iter().find_map(|k| {
                g.resolve_str(inp.get(*k)?, &[k, "value", "string"], &mut HashSet::new(), 0)
            });
        }
        if positive_texts.is_empty() && cls.contains("cliptextencode") {
            let _ = g.extract_prompt_texts(inp, &HashSet::new(), 0, &mut fallback_texts);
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
    if let Some((text, num)) = seed {
        entries.push(MetaEntry::number("ai.seed", text, num));
    }
    if let Some(s) = sampler {
        entries.push(MetaEntry::text("ai.sampler", s));
    }
    if !positive_texts.is_empty() {
        entries.push(MetaEntry::text("ai.prompt", truncate_str(&positive_texts.join(", "), 2000)));
    } else if let Some(p) = fallback_texts.first() {
        entries.push(MetaEntry::text("ai.prompt", truncate_str(p, 2000)));
    }
    if !negative_texts.is_empty() {
        entries.push(MetaEntry::text("ai.negative_prompt", truncate_str(&negative_texts.join(", "), 1200)));
    } else if positive_texts.is_empty() {
        if let Some(n) = fallback_texts.get(1) {
            entries.push(MetaEntry::text("ai.negative_prompt", truncate_str(n, 1200)));
        }
    }
    entries
}

fn first_inp<'a>(inp: &'a JsonObj, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|k| inp.get(*k))
}

fn node_class_lower(node: &JsonObj) -> String {
    node.get("class_type").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase()
}

fn follow_link_id(val: &Value) -> Option<String> {
    let arr = val.as_array().filter(|a| a.len() >= 2)?;
    if arr[1].as_u64().is_none() && arr[1].as_i64().is_none() {
        return None;
    }
    arr[0].as_str().map(str::to_string).or_else(|| arr[0].as_i64().map(|n| n.to_string()))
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
        buf.extend_from_slice(&0u32.to_be_bytes());
    }

    #[test]
    fn png_streaming_reads_tail_text_chunk_past_8mb_idat() {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("miaopic-large-png-{nonce}.png"));
        {
            let mut f = File::create(&path).unwrap();
            f.write_all(PNG_SIG).unwrap();
            let mut ihdr = Vec::new();
            push_png_chunk(&mut ihdr, b"IHDR", &[0u8; 13]);
            f.write_all(&ihdr).unwrap();

            let big_idat_len: u32 = 9 * 1024 * 1024;
            f.write_all(&big_idat_len.to_be_bytes()).unwrap();
            f.write_all(b"IDAT").unwrap();
            f.seek(SeekFrom::Current(big_idat_len as i64)).unwrap();
            f.write_all(&0u32.to_be_bytes()).unwrap();

            let mut tail = Vec::new();
            let payload = b"parameters\0cyberpunk cat\nNegative prompt: blurry\nSteps: 28, Sampler: Euler a, CFG scale: 7, Seed: 4242, Model: fluxDev";
            push_png_chunk(&mut tail, b"tEXt", payload);
            push_png_chunk(&mut tail, b"IEND", &[]);
            f.write_all(&tail).unwrap();
        }

        let entries = inspect_file(&path, "png");
        let _ = std::fs::remove_file(&path);
        let map: BTreeMap<String, String> = entries.into_iter().map(|e| (e.meta_key, e.meta_value)).collect();
        assert_eq!(map.get("ai.prompt").map(String::as_str), Some("cyberpunk cat"));
        assert_eq!(map.get("ai.negative_prompt").map(String::as_str), Some("blurry"));
        assert_eq!(map.get("ai.model").map(String::as_str), Some("fluxDev"));
        assert_eq!(map.get("ai.steps").map(String::as_str), Some("28"));

        let mut mini = PNG_SIG.to_vec();
        push_png_chunk(&mut mini, b"tEXt", b"Software\0MiaoPic");
        push_png_chunk(&mut mini, b"IEND", &[]);
        assert_eq!(parse_png_text_chunks(&mini).get("Software").map(String::as_str), Some("MiaoPic"));
    }

    #[test]
    fn comfy_graph_follows_links_for_order_independent_prompts_and_relays() {
        let prompt_json = r#"{
            "1": { "class_type": "CLIPTextEncode", "inputs": { "text": ["11", 0] } },
            "2": { "class_type": "UNETLoader", "inputs": { "unet_name": "flux1-dev.safetensors" } },
            "3": { "class_type": "LoraLoader", "inputs": { "model": ["2", 0], "lora_name": "detail.safetensors" } },
            "4": { "class_type": "FluxGuidance", "inputs": { "conditioning": ["9", 0], "guidance": 3.5 } },
            "5": {
                "class_type": "KSampler",
                "inputs": {
                    "model": ["3", 0], "positive": ["4", 0], "negative": ["1", 0],
                    "steps": ["12", 0], "cfg": 6.5, "seed": ["13", 0], "sampler_name": "dpmpp_2m"
                }
            },
            "9": { "class_type": "CLIPTextEncode", "inputs": { "text": ["10", 0] } },
            "10": { "class_type": "PrimitiveNode", "inputs": { "value": "masterpiece neon cat portrait" } },
            "11": { "class_type": "PrimitiveNode", "inputs": { "string": "watermark, lowres" } },
            "12": { "class_type": "PrimitiveNode", "inputs": { "int": 30 } },
            "13": { "class_type": "SeedGenerator", "inputs": { "seed": 987654321 } }
        }"#;

        let map: BTreeMap<String, String> = extract_comfy_prompt(prompt_json)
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
