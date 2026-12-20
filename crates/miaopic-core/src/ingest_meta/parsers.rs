//! AI 生成参数、LoRA、XMP 与 C2PA 内容凭证综合解析器。
//!
//! 支持：
//! - A1111 / Forge / reForge / SD.Next（引号/花括号/方括号感知切分、`<lora:>`/`<lyco:>`、`Lora hashes` 回填）
//! - ComfyUI（详见 `comfy_parser.rs`，含 `SamplerCustomAdvanced` / Flux / GGUF / WebP EXIF / UI workflow 兜底）
//! - NovelAI v3 / v4（`v4_prompt` / `v4_negative_prompt` / `Comment` JSON）
//! - SwarmUI（`sui_image_params`）
//! - Fooocus（`fooocus_scheme` / `Software: Fooocus`）
//! - InvokeAI（`invokeai_metadata` / `sd-metadata`）
//! - Draw Things（XMP / `UserComment` JSON）
//! - Midjourney（`--no`、`--v`、`--niji`、`--seed`、`--ar`、`--s`/`--stylize`、`--c`/`--chaos`、`--style`、`--q`）
//! - XMP / C2PA（Firefly / OpenAI / ChatGPT / DALL-E / Imagen / Gemini / Ideogram / 即梦 / 可灵 / 相机厂商）

use serde_json::{json, Map, Value};

use crate::db::ai_meta::{AssetAiMetadata, LoraRef, ProvenanceType};
use crate::db::exif_meta::AssetExifMetadata;

use super::comfy_parser::{parse_comfy_into, parse_comfy_ui_workflow_fallback};
use super::containers::{contains_ascii, RawContainerMeta};
use super::CURRENT_PARSER_VERSION;

/// 单次解析输出的完整内置元数据（结构化 AI + 相机 EXIF）。
#[derive(Debug, Clone, Default)]
pub struct ParsedAssetMetadata {
    pub ai: AssetAiMetadata,
    pub exif: AssetExifMetadata,
}

/// 综合解析结构化 AI 参数与相机 EXIF。
pub fn parse_raw_container_full_meta(
    asset_id: &str,
    file_hash: &str,
    raw: &RawContainerMeta,
) -> ParsedAssetMetadata {
    let mut exif = raw.exif.clone().unwrap_or_default();
    exif.asset_id = asset_id.to_string();
    exif.parsed_hash = file_hash.to_string();
    exif.parser_version = CURRENT_PARSER_VERSION;

    let ai = parse_raw_container_meta(asset_id, file_hash, raw);
    ParsedAssetMetadata { ai, exif }
}

/// 兼容接口：从容器原始元数据综合解析结构化 `AssetAiMetadata`。
pub fn parse_raw_container_meta(
    asset_id: &str,
    file_hash: &str,
    raw: &RawContainerMeta,
) -> AssetAiMetadata {
    let mut meta = AssetAiMetadata {
        asset_id: asset_id.to_string(),
        parsed_hash: file_hash.to_string(),
        parser_version: CURRENT_PARSER_VERSION,
        ..Default::default()
    };

    let mut parsed_ai = false;

    // 1) PNG / WebP / JPEG 文本块：SwarmUI / Fooocus / InvokeAI / A1111 / ComfyUI / NovelAI / Midjourney
    if let Some(params_text) = raw.text_chunks.get("parameters") {
        let t = params_text.trim();
        if t.starts_with('{') && parse_json_generator_payload(t, raw, &mut meta) {
            parsed_ai = true;
        } else if !t.is_empty() {
            parse_a1111_into(t, &mut meta);
            parsed_ai = true;
        }
    }

    if !parsed_ai {
        if let Some(inv_json) = raw
            .text_chunks
            .get("invokeai_metadata")
            .or_else(|| raw.text_chunks.get("sd-metadata"))
        {
            if parse_invokeai_into(inv_json, &mut meta) {
                parsed_ai = true;
            }
        }
    }

    if !parsed_ai {
        if let Some(prompt_json) = raw.text_chunks.get("prompt") {
            if parse_comfy_into(prompt_json, raw.text_chunks.get("workflow").map(String::as_str), &mut meta) {
                parsed_ai = true;
            }
        }
    }
    if !parsed_ai {
        if let Some(wf_json) = raw.text_chunks.get("workflow") {
            if parse_comfy_ui_workflow_fallback(wf_json, &mut meta) {
                parsed_ai = true;
            }
        }
    }

    // 2) 检查 EXIF 文本块（A1111 / ComfyUI / Draw Things / SwarmUI / Fooocus）
    let mut has_camera_make = raw.has_camera_make;
    for text in &raw.exif_texts {
        if let Some(make) = text.strip_prefix("EXIF_MAKE:") {
            let m = make.trim();
            if !m.is_empty() && !is_ai_software_name(m) {
                has_camera_make = true;
            }
            continue;
        }
        if let Some(sw) = text.strip_prefix("EXIF_SOFTWARE:") {
            detect_generator_from_software(sw, &mut meta);
            continue;
        }
        if !parsed_ai {
            let trimmed = text.trim();
            if trimmed.starts_with('{') {
                if parse_comfy_into(trimmed, None, &mut meta)
                    || parse_json_generator_payload(trimmed, raw, &mut meta)
                {
                    parsed_ai = true;
                }
            } else if looks_like_a1111(trimmed) {
                parse_a1111_into(trimmed, &mut meta);
                parsed_ai = true;
            }
        }
    }

    // 3) 优先检查 Comment JSON（NovelAI v3/v4、Fooocus、SwarmUI 等），再回退 Description（Midjourney/NovelAI 文本）
    if !parsed_ai {
        if let Some(comment) = raw.text_chunks.get("Comment") {
            let t = comment.trim();
            if t.starts_with('{') && parse_json_generator_payload(t, raw, &mut meta) {
                parsed_ai = true;
            }
        }
    }
    if !parsed_ai {
        if let Some(desc) = raw
            .text_chunks
            .get("Description")
            .or_else(|| raw.text_chunks.get("Comment"))
        {
            let trimmed = desc.trim();
            if trimmed.starts_with('{') && parse_json_generator_payload(trimmed, raw, &mut meta) {
                parsed_ai = true;
            } else if !trimmed.is_empty()
                && (raw.text_chunks.contains_key("Author")
                    || raw.text_chunks.contains_key("Job ID")
                    || trimmed.contains(" --v ")
                    || trimmed.contains(" --niji ")
                    || trimmed.contains(" --ar "))
            {
                parse_midjourney_into(trimmed, &mut meta);
                parsed_ai = true;
            }
        }
    }

    if let Some(sw) = raw.text_chunks.get("Software").or_else(|| raw.text_chunks.get("Source")) {
        detect_generator_from_software(sw, &mut meta);
    }

    // 4) 解析 XMP XML（IPTC DigitalSourceType、CreatorTool、dc:description、Draw Things UserComment）
    let mut xmp_digital_source: Option<String> = None;
    for xml in &raw.xmp_xml {
        if let Some(dst) = extract_xml_attr_or_tag(xml, "DigitalSourceType") {
            xmp_digital_source = Some(dst);
        }
        if let Some(tool) = extract_xml_attr_or_tag(xml, "CreatorTool") {
            detect_generator_from_software(&tool, &mut meta);
        }
        if !parsed_ai {
            for tag in ["exif:UserComment", "dc:description", "rdf:li"] {
                if let Some(body) = extract_xml_tag_body(xml, tag) {
                    let trimmed = body.trim();
                    if looks_like_a1111(trimmed) {
                        parse_a1111_into(trimmed, &mut meta);
                        parsed_ai = true;
                        break;
                    } else if trimmed.starts_with('{')
                        && (parse_comfy_into(trimmed, None, &mut meta)
                            || parse_json_generator_payload(trimmed, raw, &mut meta))
                    {
                        parsed_ai = true;
                        break;
                    }
                }
            }
        }
    }

    // 5) 解析 C2PA（JUMBF / caBX / APP11 载荷）
    let mut c2pa_ai_claim = false;
    let mut c2pa_camera_claim = false;
    if !raw.c2pa_raw.is_empty()
        && (contains_ascii(&raw.c2pa_raw, b"c2pa") || contains_ascii(&raw.c2pa_raw, b"jumb"))
    {
        let (c2pa_val, is_ai, is_cam, gen_hint) = extract_c2pa_summary(&raw.c2pa_raw);
        c2pa_ai_claim = is_ai;
        c2pa_camera_claim = is_cam;
        meta.c2pa_json = c2pa_val.to_string();
        if meta.generator.is_empty() {
            if let Some(g) = gen_hint {
                meta.generator = g.into();
            }
        }
    }

    // 6) 综合推断版权溯源类型
    let xmp_ai = xmp_digital_source
        .as_deref()
        .is_some_and(|s| {
            let l = s.to_ascii_lowercase();
            l.contains("algorithmic") || l.contains("trained")
        });
    let xmp_capture = xmp_digital_source
        .as_deref()
        .is_some_and(|s| s.to_ascii_lowercase().contains("digitalcapture"));

    if parsed_ai || c2pa_ai_claim || xmp_ai || !meta.generator.is_empty() {
        meta.provenance_type = ProvenanceType::AiGenerated;
    } else if c2pa_camera_claim || xmp_capture || has_camera_make {
        meta.provenance_type = ProvenanceType::OriginalCommercial;
    } else {
        meta.provenance_type = ProvenanceType::Unknown;
    }

    meta
}

/// 统一分发 JSON 类 AI 元数据载荷（SwarmUI / Fooocus / InvokeAI / NovelAI v3&v4 / Draw Things）。
fn parse_json_generator_payload(
    json_str: &str,
    raw: &RawContainerMeta,
    meta: &mut AssetAiMetadata,
) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(json_str) else {
        return false;
    };
    let Some(obj) = v.as_object() else {
        return false;
    };

    // SwarmUI: {"sui_image_params": {...}}
    if let Some(sui) = obj.get("sui_image_params").and_then(Value::as_object) {
        meta.generator = "swarmui".into();
        if let Some(p) = sui.get("prompt").and_then(Value::as_str) {
            meta.positive_prompt = truncate_str(p.trim(), 4000);
        }
        if let Some(n) = sui.get("negativeprompt").and_then(Value::as_str) {
            meta.negative_prompt = truncate_str(n.trim(), 2000);
        }
        if let Some(m) = sui.get("model").and_then(Value::as_str) {
            meta.base_model = m.trim().to_string();
        }
        meta.steps = val_i64(sui.get("steps"));
        meta.cfg_scale = val_f64(sui.get("cfgscale"));
        meta.seed = val_seed(sui.get("seed"));
        if let Some(s) = sui.get("sampler").and_then(Value::as_str) {
            meta.sampler = s.trim().to_string();
        }
        if let Some(s) = sui.get("scheduler").and_then(Value::as_str) {
            meta.scheduler = s.trim().to_string();
        }
        if let Some(vae) = sui.get("vae").and_then(Value::as_str) {
            meta.vae = vae.trim().to_string();
        }
        if let Some(loras) = sui.get("loras").and_then(Value::as_array) {
            let weights = sui.get("loraweights").and_then(Value::as_array);
            for (i, item) in loras.iter().enumerate() {
                if let Some(name) = item.as_str() {
                    let wt = weights
                        .and_then(|w| w.get(i))
                        .and_then(|x| val_f64(Some(x)))
                        .unwrap_or(1.0);
                    push_unique_lora(&mut meta.loras, name, wt);
                }
            }
        }
        if let (Some(w), Some(h)) = (val_i64(sui.get("width")), val_i64(sui.get("height"))) {
            meta.extra_params_json = json!({ "size": format!("{w}x{h}") }).to_string();
        }
        return true;
    }

    // Fooocus: {"prompt": ..., "fooocus_scheme": ...} or Software == "Fooocus"
    let sw_fooocus = raw
        .text_chunks
        .get("Software")
        .is_some_and(|s| s.to_ascii_lowercase().contains("fooocus"));
    if obj.contains_key("fooocus_scheme")
        || sw_fooocus
        || (obj.contains_key("base_model")
            && (obj.contains_key("sharpness") || obj.contains_key("guidance_scale")))
    {
        meta.generator = "fooocus".into();
        if let Some(p) = obj.get("prompt").and_then(Value::as_str) {
            meta.positive_prompt = truncate_str(p.trim(), 4000);
        }
        if let Some(n) = obj.get("negative_prompt").and_then(Value::as_str) {
            meta.negative_prompt = truncate_str(n.trim(), 2000);
        }
        if let Some(m) = obj.get("base_model").and_then(Value::as_str) {
            meta.base_model = m.trim().to_string();
        }
        meta.steps = val_i64(obj.get("steps"));
        meta.cfg_scale = val_f64(obj.get("guidance_scale").or_else(|| obj.get("cfg_scale")));
        meta.seed = val_seed(obj.get("seed"));
        if let Some(s) = obj.get("sampler").and_then(Value::as_str) {
            meta.sampler = s.trim().to_string();
        }
        if let Some(s) = obj.get("scheduler").and_then(Value::as_str) {
            meta.scheduler = s.trim().to_string();
        }
        if let Some(arr) = obj.get("loras").and_then(Value::as_array) {
            for item in arr {
                if let Some(pair) = item.as_array() {
                    if let Some(name) = pair.first().and_then(Value::as_str) {
                        let wt = pair.get(1).and_then(Value::as_f64).unwrap_or(1.0);
                        push_unique_lora(&mut meta.loras, name, wt);
                    }
                } else if let Some(lo) = item.as_object() {
                    if let Some(name) = lo.get("name").or_else(|| lo.get("model")).and_then(Value::as_str) {
                        let wt = lo.get("weight").and_then(Value::as_f64).unwrap_or(1.0);
                        push_unique_lora(&mut meta.loras, name, wt);
                    }
                }
            }
        }
        return true;
    }

    // InvokeAI
    if obj.contains_key("generation_mode") || (obj.contains_key("positive_prompt") && obj.contains_key("model")) {
        return parse_invokeai_obj(obj, meta);
    }

    // Draw Things: {"c": "...", "uc": "...", "model": "...", "scale": ..., "steps": ..., "seed": ...}
    // 必须先于 NovelAI 判断，因为两者都包含 "uc" 字段
    if obj.contains_key("c") && (obj.contains_key("model") || obj.contains_key("scale") || obj.contains_key("steps")) {
        meta.generator = "draw_things".into();
        if let Some(p) = obj.get("c").and_then(Value::as_str) {
            meta.positive_prompt = truncate_str(p.trim(), 4000);
        }
        if let Some(n) = obj.get("uc").and_then(Value::as_str) {
            meta.negative_prompt = truncate_str(n.trim(), 2000);
        }
        if let Some(m) = obj.get("model").and_then(Value::as_str) {
            meta.base_model = m.trim().to_string();
        }
        meta.steps = val_i64(obj.get("steps"));
        meta.cfg_scale = val_f64(obj.get("scale"));
        meta.seed = val_seed(obj.get("seed"));
        if let Some(s) = obj.get("sampler").and_then(Value::as_str) {
            meta.sampler = s.trim().to_string();
        }
        if let Some(arr) = obj.get("loras").and_then(Value::as_array) {
            for item in arr {
                if let Some(lo) = item.as_object() {
                    if let Some(name) = lo.get("file").or_else(|| lo.get("name")).and_then(Value::as_str) {
                        let wt = lo.get("weight").and_then(Value::as_f64).unwrap_or(1.0);
                        push_unique_lora(&mut meta.loras, name, wt);
                    }
                }
            }
        }
        return true;
    }

    // NovelAI v3 / v4
    let sw_nai = raw
        .text_chunks
        .get("Software")
        .is_some_and(|s| s.to_ascii_lowercase().contains("novelai"));
    let src_nai = raw
        .text_chunks
        .get("Source")
        .is_some_and(|s| s.to_ascii_lowercase().contains("novelai"));
    if sw_nai || src_nai || obj.contains_key("v4_prompt") || obj.contains_key("uc") || obj.contains_key("noise_schedule") {
        let mut hit = false;
        let v4_pos = obj
            .get("v4_prompt")
            .and_then(|x| x.get("caption"))
            .and_then(|x| x.get("base_caption"))
            .and_then(Value::as_str);
        if let Some(p) = v4_pos
            .or_else(|| obj.get("prompt").and_then(Value::as_str))
            .or_else(|| raw.text_chunks.get("Description").map(String::as_str))
        {
            meta.positive_prompt = truncate_str(p.trim(), 4000);
            hit = true;
        }
        let v4_neg = obj
            .get("v4_negative_prompt")
            .and_then(|x| x.get("caption"))
            .and_then(|x| x.get("base_caption"))
            .and_then(Value::as_str);
        if let Some(uc) = v4_neg.or_else(|| obj.get("uc").and_then(Value::as_str)) {
            meta.negative_prompt = truncate_str(uc.trim(), 2000);
            hit = true;
        }
        if hit || obj.contains_key("steps") || obj.contains_key("scale") {
            meta.generator = "novelai".into();
            meta.steps = val_i64(obj.get("steps"));
            meta.cfg_scale = val_f64(obj.get("scale"));
            meta.seed = val_seed(obj.get("seed"));
            if let Some(s) = obj.get("sampler").and_then(Value::as_str) {
                meta.sampler = s.trim().to_string();
            }
            if let Some(s) = obj.get("noise_schedule").and_then(Value::as_str) {
                meta.scheduler = s.trim().to_string();
            }
            if let Some(src) = raw.text_chunks.get("Source").map(String::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                meta.base_model = src.to_string();
            }
            return true;
        }
    }

    // 兜底：通用含 prompt 字段的 JSON
    if let Some(p) = obj.get("prompt").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        meta.positive_prompt = truncate_str(p, 4000);
        meta.generator = "other".into();
        if let Some(n) = obj.get("negative_prompt").or_else(|| obj.get("uc")).and_then(Value::as_str) {
            meta.negative_prompt = truncate_str(n.trim(), 2000);
        }
        meta.steps = val_i64(obj.get("steps"));
        meta.cfg_scale = val_f64(obj.get("cfg_scale").or_else(|| obj.get("scale")));
        meta.seed = val_seed(obj.get("seed"));
        return true;
    }

    false
}

fn parse_invokeai_into(json_str: &str, meta: &mut AssetAiMetadata) -> bool {
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(json_str) else {
        return false;
    };
    parse_invokeai_obj(&obj, meta)
}

fn parse_invokeai_obj(obj: &Map<String, Value>, meta: &mut AssetAiMetadata) -> bool {
    meta.generator = "invokeai".into();
    if let Some(p) = obj.get("positive_prompt").or_else(|| obj.get("prompt")).and_then(Value::as_str) {
        meta.positive_prompt = truncate_str(p.trim(), 4000);
    }
    if let Some(n) = obj.get("negative_prompt").and_then(Value::as_str) {
        meta.negative_prompt = truncate_str(n.trim(), 2000);
    }
    if let Some(m) = obj
        .get("model")
        .and_then(|v| v.as_object().and_then(|o| o.get("name").or_else(|| o.get("model_name"))).or(Some(v)))
        .and_then(Value::as_str)
    {
        meta.base_model = m.trim().to_string();
    }
    meta.steps = val_i64(obj.get("steps"));
    meta.cfg_scale = val_f64(obj.get("cfg_scale"));
    meta.seed = val_seed(obj.get("seed"));
    if let Some(s) = obj.get("scheduler").and_then(Value::as_str) {
        meta.scheduler = s.trim().to_string();
        if meta.sampler.is_empty() {
            meta.sampler = s.trim().to_string();
        }
    }
    if let Some(arr) = obj.get("loras").and_then(Value::as_array) {
        for item in arr {
            if let Some(lo) = item.as_object() {
                if let Some(name) = lo
                    .get("model")
                    .and_then(|m| m.get("name"))
                    .or_else(|| lo.get("name"))
                    .and_then(Value::as_str)
                {
                    let wt = lo.get("weight").and_then(Value::as_f64).unwrap_or(1.0);
                    push_unique_lora(&mut meta.loras, name, wt);
                }
            }
        }
    }
    true
}

fn parse_midjourney_into(trimmed: &str, meta: &mut AssetAiMetadata) {
    meta.generator = "midjourney".into();
    if let Some(no_idx) = trimmed.find(" --no ") {
        let after = &trimmed[no_idx + 6..];
        let end = after.find(" --").unwrap_or(after.len());
        let neg = after[..end].trim();
        if !neg.is_empty() {
            meta.negative_prompt = truncate_str(neg, 2000);
        }
    }
    let clean_pos = trimmed.split(" --").next().unwrap_or(trimmed).trim();
    meta.positive_prompt = truncate_str(if clean_pos.is_empty() { trimmed } else { clean_pos }, 4000);

    if let Some(v_ver) = extract_mj_flag(trimmed, "--v") {
        meta.base_model = format!("Midjourney v{v_ver}");
    } else if let Some(niji) = extract_mj_flag(trimmed, "--niji") {
        meta.base_model = format!("Midjourney Niji {niji}");
    }
    if let Some(seed) = extract_mj_flag(trimmed, "--seed") {
        meta.seed = seed;
    }
    let mut extras = Map::new();
    for (flag, key) in [
        ("--ar", "ar"),
        ("--stylize", "stylize"),
        ("--s", "stylize"),
        ("--chaos", "chaos"),
        ("--c", "chaos"),
        ("--style", "style"),
        ("--quality", "quality"),
        ("--q", "quality"),
    ] {
        if !extras.contains_key(key) {
            if let Some(val) = extract_mj_flag(trimmed, flag) {
                extras.insert(key.into(), Value::String(val));
            }
        }
    }
    if !extras.is_empty() {
        meta.extra_params_json = Value::Object(extras).to_string();
    }
}

/// 解析 A1111 / Forge / reForge / SD.Next `parameters` 文本（引号/花括号/方括号感知切分）。
pub fn parse_a1111_into(text: &str, meta: &mut AssetAiMetadata) {
    meta.generator = "a1111".into();
    let lines: Vec<&str> = text.lines().collect();
    let neg_idx = lines.iter().position(|l| l.starts_with("Negative prompt:"));
    let param_idx = lines.iter().position(|l| {
        let t = l.trim_start();
        t.starts_with("Steps:") || t.starts_with("steps:")
    });

    let prompt = lines[..neg_idx.or(param_idx).unwrap_or(lines.len())].join("\n");
    let trimmed_prompt = prompt.trim();
    if !trimmed_prompt.is_empty() {
        meta.positive_prompt = truncate_str(trimmed_prompt, 4000);
        extract_angle_loras(trimmed_prompt, &mut meta.loras);
    }
    if let Some(ni) = neg_idx {
        let raw_neg = lines[ni..param_idx.filter(|&pi| pi > ni).unwrap_or(lines.len())].join("\n");
        let neg = raw_neg.strip_prefix("Negative prompt:").unwrap_or(&raw_neg).trim();
        if !neg.is_empty() {
            meta.negative_prompt = truncate_str(neg, 2000);
        }
    }
    if let Some(pi) = param_idx {
        let param_line = lines[pi..].join(", ");
        let mut extras = Map::new();
        let mut distilled_cfg: Option<f64> = None;

        for (k, raw_v) in split_a1111_kv_pairs(&param_line) {
            let val = raw_v.trim().trim_matches('"');
            if val.is_empty() {
                continue;
            }
            match k.to_ascii_lowercase().as_str() {
                "model" if meta.base_model.is_empty() => meta.base_model = val.to_string(),
                "model hash" if meta.model_hash.is_empty() => meta.model_hash = val.to_string(),
                "sampler" if meta.sampler.is_empty() => meta.sampler = val.to_string(),
                "schedule type" | "scheduler" if meta.scheduler.is_empty() => {
                    meta.scheduler = val.to_string();
                }
                "steps" if meta.steps.is_none() => meta.steps = val.parse::<i64>().ok(),
                "cfg scale" if meta.cfg_scale.is_none() => meta.cfg_scale = val.parse::<f64>().ok(),
                "distilled cfg scale" => {
                    distilled_cfg = val.parse::<f64>().ok();
                    extras.insert("distilledCfg".into(), Value::String(val.to_string()));
                }
                "clip skip" if meta.clip_skip.is_none() => {
                    meta.clip_skip = val.parse::<i64>().ok();
                }
                "vae" if meta.vae.is_empty() => meta.vae = val.to_string(),
                "seed" if meta.seed.is_empty() => meta.seed = val.to_string(),
                "lora hashes" => {
                    for item in val.split(',') {
                        if let Some((name, _hash)) = item.split_once(':') {
                            push_unique_lora(&mut meta.loras, name.trim(), 1.0);
                        }
                    }
                }
                "size" => {
                    extras.insert("size".into(), Value::String(val.to_string()));
                }
                "denoising strength" => {
                    extras.insert("denoising".into(), Value::String(val.to_string()));
                }
                "hires upscale" => {
                    extras.insert("hiresUpscale".into(), Value::String(val.to_string()));
                }
                "hires upscaler" => {
                    extras.insert("hiresUpscaler".into(), Value::String(val.to_string()));
                }
                "hires steps" => {
                    extras.insert("hiresSteps".into(), Value::String(val.to_string()));
                }
                "version" => {
                    extras.insert("version".into(), Value::String(val.to_string()));
                }
                _ => {}
            }
        }
        if meta.cfg_scale.is_none() {
            meta.cfg_scale = distilled_cfg;
        }
        if !extras.is_empty() {
            meta.extra_params_json = Value::Object(extras).to_string();
        }
    }
}

/// 引号 / `{...}` / `[...]` 感知切分 A1111 参数行（修复 `Lora hashes` / `Hashes` / `Civitai resources` 含逗号截断）。
fn split_a1111_kv_pairs(line: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut start = 0usize;
    let mut in_quote = false;
    let mut escaped = false;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;

    for (i, &b) in bytes.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match b {
            b'\\' if in_quote => escaped = true,
            b'"' => in_quote = !in_quote,
            b'{' if !in_quote => brace_depth += 1,
            b'}' if !in_quote => brace_depth = brace_depth.saturating_sub(1),
            b'[' if !in_quote => bracket_depth += 1,
            b']' if !in_quote => bracket_depth = bracket_depth.saturating_sub(1),
            b',' if !in_quote && brace_depth == 0 && bracket_depth == 0 => {
                if let Some((k, v)) = line[start..i].split_once(':') {
                    let kt = k.trim();
                    if !kt.is_empty() {
                        out.push((kt, v.trim()));
                    }
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < line.len() {
        if let Some((k, v)) = line[start..].split_once(':') {
            let kt = k.trim();
            if !kt.is_empty() {
                out.push((kt, v.trim()));
            }
        }
    }
    out
}

fn extract_angle_loras(prompt: &str, out: &mut Vec<LoraRef>) {
    for prefix in ["<lora:", "<lyco:"] {
        let mut rest = prompt;
        while let Some(start) = rest.find(prefix) {
            let after = &rest[start + prefix.len()..];
            let Some(end) = after.find('>') else {
                break;
            };
            let body = &after[..end];
            let mut parts = body.split(':');
            if let Some(name) = parts.next().map(str::trim).filter(|s| !s.is_empty()) {
                let weight = parts
                    .next()
                    .and_then(|w| w.trim().parse::<f64>().ok())
                    .filter(|w| w.is_finite())
                    .unwrap_or(1.0);
                push_unique_lora(out, name, weight);
            }
            rest = &after[end + 1..];
        }
    }
}

pub(crate) fn push_unique_lora(out: &mut Vec<LoraRef>, raw_name: &str, weight: f64) {
    let clean = raw_name
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(raw_name)
        .trim();
    if clean.is_empty() {
        return;
    }
    if !out.iter().any(|l| l.name.eq_ignore_ascii_case(clean)) {
        out.push(LoraRef { name: clean.to_string(), weight });
    }
}

fn looks_like_a1111(text: &str) -> bool {
    text.contains("Steps:")
        && (text.contains("Sampler:") || text.contains("CFG scale:") || text.contains("Seed:"))
}

fn is_ai_software_name(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.contains("comfy")
        || l.contains("midjourney")
        || l.contains("stable diffusion")
        || l.contains("automatic1111")
        || l.contains("novelai")
        || l.contains("swarmui")
        || l.contains("fooocus")
        || l.contains("invokeai")
        || l.contains("jimeng")
        || l.contains("keling")
}

fn detect_generator_from_software(sw: &str, meta: &mut AssetAiMetadata) {
    if !meta.generator.is_empty() {
        return;
    }
    let l = sw.to_ascii_lowercase();
    if l.contains("comfyui") {
        meta.generator = "comfyui".into();
    } else if l.contains("automatic1111") || l.contains("sd-webui") || l.contains("forge") || l.contains("sd.next") {
        meta.generator = "a1111".into();
    } else if l.contains("midjourney") {
        meta.generator = "midjourney".into();
    } else if l.contains("novelai") {
        meta.generator = "novelai".into();
    } else if l.contains("swarmui") {
        meta.generator = "swarmui".into();
    } else if l.contains("fooocus") {
        meta.generator = "fooocus".into();
    } else if l.contains("invokeai") {
        meta.generator = "invokeai".into();
    } else if l.contains("draw things") {
        meta.generator = "draw_things".into();
    } else if l.contains("jimeng") || sw.contains("即梦") || l.contains("dreamina") {
        meta.generator = "jimeng".into();
    } else if l.contains("keling") || l.contains("kling") || sw.contains("可灵") {
        meta.generator = "keling".into();
    } else if l.contains("firefly") {
        meta.generator = "firefly".into();
    } else if l.contains("dall-e") || l.contains("chatgpt") || l.contains("openai") {
        meta.generator = "openai".into();
    } else if l.contains("imagen") || l.contains("gemini") {
        meta.generator = "imagen".into();
    } else if l.contains("ideogram") {
        meta.generator = "ideogram".into();
    }
}

fn extract_mj_flag(prompt: &str, flag: &str) -> Option<String> {
    let bytes = prompt.as_bytes();
    let needle = flag.as_bytes();
    let mut off = 0usize;
    while let Some(pos) = prompt[off..].find(flag) {
        let abs = off + pos;
        let left_ok = abs == 0 || bytes[abs - 1].is_ascii_whitespace();
        let after = abs + needle.len();
        let right_ok = after < bytes.len() && bytes[after].is_ascii_whitespace();
        if left_ok && right_ok {
            let val = prompt[after..].trim_start().split_whitespace().next()?;
            return (!val.is_empty() && !val.starts_with("--")).then(|| val.to_string());
        }
        off = after;
    }
    None
}

fn extract_c2pa_summary(raw: &[u8]) -> (Value, bool, bool, Option<&'static str>) {
    let text = String::from_utf8_lossy(raw);
    let lower = text.to_ascii_lowercase();

    let digital_source = if lower.contains("trainedalgorithmicmedia") {
        "trainedAlgorithmicMedia"
    } else if lower.contains("compositewithtrainedalgorithmicmedia") {
        "compositeWithTrainedAlgorithmicMedia"
    } else if lower.contains("digitalcapture") {
        "digitalCapture"
    } else if lower.contains("algorithmicmedia") {
        "algorithmicMedia"
    } else {
        ""
    };

    let mut actions = Vec::new();
    for act in [
        "c2pa.created",
        "c2pa.edited",
        "c2pa.converted",
        "c2pa.cropped",
        "c2pa.color_adjustments",
        "c2pa.inpainted",
    ] {
        if lower.contains(act) {
            actions.push(act);
        }
    }

    let claim_generator = extract_c2pa_printable_after(raw, b"claim_generator")
        .or_else(|| extract_c2pa_printable_after(raw, b"softwareAgent"))
        .unwrap_or_default();
    let cg_lower = claim_generator.to_ascii_lowercase();

    let gen_hint = if cg_lower.contains("firefly") {
        Some("firefly")
    } else if cg_lower.contains("openai") || cg_lower.contains("chatgpt") || cg_lower.contains("dall") {
        Some("openai")
    } else if cg_lower.contains("imagen") || cg_lower.contains("gemini") {
        Some("imagen")
    } else if cg_lower.contains("midjourney") {
        Some("midjourney")
    } else if cg_lower.contains("ideogram") {
        Some("ideogram")
    } else {
        None
    };

    let is_ai = matches!(
        digital_source,
        "trainedAlgorithmicMedia" | "compositeWithTrainedAlgorithmicMedia" | "algorithmicMedia"
    ) || gen_hint.is_some();

    let is_camera = digital_source == "digitalCapture"
        || cg_lower.contains("leica")
        || cg_lower.contains("sony")
        || cg_lower.contains("nikon");

    let summary = json!({
        "present": true,
        "claimGenerator": claim_generator,
        "digitalSourceType": digital_source,
        "actions": actions,
        "manifestBytes": raw.len(),
    });
    (summary, is_ai, is_camera && !is_ai, gen_hint)
}

fn extract_c2pa_printable_after(raw: &[u8], key: &[u8]) -> Option<String> {
    let pos = raw.windows(key.len()).position(|w| w == key)?;
    let tail = &raw[pos + key.len()..raw.len().min(pos + key.len() + 128)];
    let start = tail.iter().position(|&b| b.is_ascii_alphanumeric())?;
    let mut end = start;
    while end < tail.len() && (tail[end].is_ascii_graphic() || tail[end] == b' ') {
        if matches!(tail[end], b'"' | b'{' | b'}' | b'[' | b']') {
            break;
        }
        end += 1;
    }
    let s = String::from_utf8_lossy(&tail[start..end]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn extract_xml_attr_or_tag(xml: &str, name: &str) -> Option<String> {
    let attr_pat = format!("{name}=\"");
    if let Some(i) = xml.find(&attr_pat) {
        let rest = &xml[i + attr_pat.len()..];
        if let Some(end) = rest.find('"') {
            let v = rest[..end].trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    let tag_pat = format!("{name}>");
    if let Some(i) = xml.find(&tag_pat) {
        let rest = &xml[i + tag_pat.len()..];
        if let Some(end) = rest.find('<') {
            let v = rest[..end].trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn extract_xml_tag_body(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let start = xml.find(&open)?;
    let after_open = &xml[start + open.len()..];
    let gt = after_open.find('>')?;
    let body = &after_open[gt + 1..];
    let close = format!("</{tag}>");
    let end = body.find(&close)?;
    let inner = body[..end].trim();
    if inner.contains("<rdf:li") {
        return extract_xml_tag_body(inner, "rdf:li");
    }
    (!inner.is_empty()).then(|| xml_unescape(inner))
}

fn xml_unescape(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn val_i64(v: Option<&Value>) -> Option<i64> {
    let v = v?;
    v.as_i64()
        .or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f.round() as i64))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

fn val_f64(v: Option<&Value>) -> Option<f64> {
    let v = v?;
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        .filter(|f| f.is_finite())
}

fn val_seed(v: Option<&Value>) -> String {
    let Some(v) = v else { return String::new() };
    if let Some(u) = v.as_u64() {
        return u.to_string();
    }
    if let Some(i) = v.as_i64() {
        return i.to_string();
    }
    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return s.to_string();
    }
    v.as_f64()
        .filter(|f| f.is_finite())
        .map(|f| format!("{}", f as i64))
        .unwrap_or_default()
}

pub(crate) fn truncate_str(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}
