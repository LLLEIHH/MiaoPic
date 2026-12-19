//! AI 生成参数、LoRA、XMP 与 C2PA 内容凭证解析器。

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

use crate::db::ai_meta::{AssetAiMetadata, LoraRef, ProvenanceType};

use super::containers::{contains_ascii, RawContainerMeta};

const MAX_COMFY_GRAPH_DEPTH: usize = 16;
const MAX_RAW_WORKFLOW_BYTES: usize = 512 * 1024;

type JsonObj = Map<String, Value>;

/// 从容器原始元数据综合解析结构化 `AssetAiMetadata`。
pub fn parse_raw_container_meta(
    asset_id: &str,
    file_hash: &str,
    raw: &RawContainerMeta,
) -> AssetAiMetadata {
    let mut meta = AssetAiMetadata {
        asset_id: asset_id.to_string(),
        parsed_hash: file_hash.to_string(),
        ..Default::default()
    };

    // 1) 优先尝试 PNG / WebP / JPEG 中的 ComfyUI 或 A1111 参数
    let mut parsed_ai = false;
    if let Some(params_text) = raw.text_chunks.get("parameters") {
        parse_a1111_into(params_text, &mut meta);
        parsed_ai = true;
    } else if let Some(prompt_json) = raw.text_chunks.get("prompt") {
        if parse_comfy_into(prompt_json, raw.text_chunks.get("workflow").map(String::as_str), &mut meta) {
            parsed_ai = true;
        }
    }

    // 检查 EXIF 文本块中是否内嵌 A1111 / ComfyUI JSON（WebP / JPEG 常见形式）
    let mut has_camera_make = false;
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
            if trimmed.starts_with('{') && parse_comfy_into(trimmed, None, &mut meta) {
                parsed_ai = true;
            } else if looks_like_a1111(trimmed) {
                parse_a1111_into(trimmed, &mut meta);
                parsed_ai = true;
            }
        }
    }

    // 检查 PNG 其它文本块（Midjourney / NovelAI / 即梦 / 可灵 / Software）
    if !parsed_ai {
        if let Some(desc) = raw.text_chunks.get("Description").or_else(|| raw.text_chunks.get("Comment")) {
            let trimmed = desc.trim();
            if trimmed.starts_with('{') && trimmed.contains("\"prompt\"") {
                if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                    if let Some(p) = v.get("prompt").and_then(Value::as_str) {
                        meta.positive_prompt = truncate_str(p.trim(), 4000);
                        meta.generator = "other".into();
                        if let Some(uc) = v.get("uc").and_then(Value::as_str) {
                            meta.negative_prompt = truncate_str(uc.trim(), 2000);
                        }
                        if let Some(s) = v.get("steps").and_then(Value::as_i64) {
                            meta.steps = Some(s);
                        }
                        if let Some(seed) = v.get("seed").and_then(Value::as_u64) {
                            meta.seed = seed.to_string();
                        }
                        parsed_ai = true;
                    }
                }
            } else if !trimmed.is_empty()
                && (raw.text_chunks.contains_key("Author")
                    || raw.text_chunks.contains_key("Job ID")
                    || trimmed.contains(" --v ")
                    || trimmed.contains(" --ar "))
            {
                meta.generator = "midjourney".into();
                meta.positive_prompt = truncate_str(trimmed, 4000);
                if let Some(v_ver) = extract_mj_flag(trimmed, "--v") {
                    meta.base_model = format!("Midjourney v{v_ver}");
                }
                if let Some(seed) = extract_mj_flag(trimmed, "--seed") {
                    meta.seed = seed;
                }
                parsed_ai = true;
            }
        }
    }

    if let Some(sw) = raw.text_chunks.get("Software").or_else(|| raw.text_chunks.get("Source")) {
        detect_generator_from_software(sw, &mut meta);
    }

    // 2) 解析 XMP XML（支持 IPTC DigitalSourceType、CreatorTool、dc:description、WebP/JPEG XMP AI 描述）
    let mut xmp_digital_source: Option<String> = None;
    for xml in &raw.xmp_xml {
        if let Some(dst) = extract_xml_attr_or_tag(xml, "DigitalSourceType") {
            xmp_digital_source = Some(dst);
        }
        if let Some(tool) = extract_xml_attr_or_tag(xml, "CreatorTool") {
            detect_generator_from_software(&tool, &mut meta);
        }
        if !parsed_ai {
            if let Some(desc) = extract_xml_tag_body(xml, "dc:description")
                .or_else(|| extract_xml_tag_body(xml, "rdf:li"))
            {
                let trimmed = desc.trim();
                if looks_like_a1111(trimmed) {
                    parse_a1111_into(trimmed, &mut meta);
                    parsed_ai = true;
                } else if trimmed.starts_with('{') && parse_comfy_into(trimmed, None, &mut meta) {
                    parsed_ai = true;
                }
            }
        }
    }

    // 3) 解析 C2PA（JUMBF / caBX / APP11 载荷）
    let mut c2pa_ai_claim = false;
    let mut c2pa_camera_claim = false;
    if !raw.c2pa_raw.is_empty() && (contains_ascii(&raw.c2pa_raw, b"c2pa") || contains_ascii(&raw.c2pa_raw, b"jumb")) {
        let (c2pa_val, is_ai, is_cam) = extract_c2pa_summary(&raw.c2pa_raw);
        c2pa_ai_claim = is_ai;
        c2pa_camera_claim = is_cam;
        meta.c2pa_json = c2pa_val.to_string();
    }

    // 4) 综合推断版权溯源类型（provenance_type）
    let xmp_ai = xmp_digital_source
        .as_deref()
        .is_some_and(|s| s.to_ascii_lowercase().contains("algorithmic") || s.to_ascii_lowercase().contains("trained"));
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

fn looks_like_a1111(text: &str) -> bool {
    text.contains("Steps:") && (text.contains("Sampler:") || text.contains("CFG scale:") || text.contains("Seed:"))
}

fn is_ai_software_name(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.contains("comfy") || l.contains("midjourney") || l.contains("stable diffusion") || l.contains("jimeng") || l.contains("keling")
}

fn detect_generator_from_software(sw: &str, meta: &mut AssetAiMetadata) {
    if !meta.generator.is_empty() {
        return;
    }
    let l = sw.to_ascii_lowercase();
    if l.contains("comfyui") {
        meta.generator = "comfyui".into();
    } else if l.contains("automatic1111") || l.contains("sd-webui") || l.contains("forge") {
        meta.generator = "a1111".into();
    } else if l.contains("midjourney") {
        meta.generator = "midjourney".into();
    } else if l.contains("jimeng") || sw.contains("即梦") || l.contains("dreamina") {
        meta.generator = "jimeng".into();
    } else if l.contains("keling") || l.contains("kling") || sw.contains("可灵") {
        meta.generator = "keling".into();
    } else if l.contains("novelai") || l.contains("firefly") || l.contains("dall-e") || l.contains("imagen") {
        meta.generator = "other".into();
    }
}

fn extract_mj_flag(prompt: &str, flag: &str) -> Option<String> {
    let idx = prompt.find(flag)?;
    let rest = prompt[idx + flag.len()..].trim_start();
    let val = rest.split_whitespace().next()?;
    (!val.is_empty() && !val.starts_with("--")).then(|| val.to_string())
}

/// 解析 A1111 / Forge `parameters` 文本并提取 `<lora:name:weight>`。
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
        // 提取 Lora hashes: "name1: hash, name2: hash" 作为无 <lora:> 标签时的补全
        if let Some(lh) = extract_quoted_field(&param_line, "Lora hashes:") {
            for item in lh.split(',') {
                if let Some((name, _hash)) = item.split_once(':') {
                    push_unique_lora(&mut meta.loras, name.trim(), 1.0);
                }
            }
        }
        for part in param_line.split(',') {
            let Some((k, v)) = part.split_once(':') else {
                continue;
            };
            let val = v.trim().trim_matches('"');
            if val.is_empty() {
                continue;
            }
            match k.trim().to_ascii_lowercase().as_str() {
                "model" if meta.base_model.is_empty() => meta.base_model = val.to_string(),
                "sampler" if meta.sampler.is_empty() => meta.sampler = val.to_string(),
                "steps" if meta.steps.is_none() => meta.steps = val.parse::<i64>().ok(),
                "cfg scale" if meta.cfg_scale.is_none() => meta.cfg_scale = val.parse::<f64>().ok(),
                "seed" if meta.seed.is_empty() => meta.seed = val.to_string(),
                _ => {}
            }
        }
    }
}

fn extract_angle_loras(prompt: &str, out: &mut Vec<LoraRef>) {
    let mut rest = prompt;
    while let Some(start) = rest.find("<lora:") {
        let after = &rest[start + 6..];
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

fn extract_quoted_field<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    let idx = s.find(key)?;
    let rest = s[idx + key.len()..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(&rest[..end])
}

fn push_unique_lora(out: &mut Vec<LoraRef>, raw_name: &str, weight: f64) {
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

    fn linked_node(
        &self,
        val: &Value,
        vis: &mut HashSet<String>,
        depth: usize,
    ) -> Option<(&'a JsonObj, &'a JsonObj)> {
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

    fn resolve_str(
        &self,
        val: &Value,
        keys: &[&str],
        vis: &mut HashSet<String>,
        depth: usize,
    ) -> Option<String> {
        if depth >= MAX_COMFY_GRAPH_DEPTH {
            return None;
        }
        if let Some(s) = val.as_str() {
            let t = s.trim();
            return (!t.is_empty()).then(|| t.to_string());
        }
        let (_, inp) = self.linked_node(val, vis, depth)?;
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

    fn resolve_seed(&self, val: &Value, keys: &[&str]) -> Option<String> {
        let mut vis = HashSet::new();
        self.resolve_linked(
            val,
            keys,
            &["value", "int", "number", "seed", "noise_seed"],
            &mut vis,
            0,
            &|v| {
                if let Some(u) = v.as_u64() {
                    return Some(u.to_string());
                }
                if let Some(i) = v.as_i64() {
                    return Some(i.to_string());
                }
                if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    return Some(s.to_string());
                }
                v.as_f64().filter(|n| n.is_finite()).map(|f| format!("{}", f as i64))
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

    fn extract_prompt_texts(
        &self,
        inp: &JsonObj,
        vis: &HashSet<String>,
        depth: usize,
        out: &mut Vec<String>,
    ) -> bool {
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
            let target = if pos {
                inp.get("positive").or_else(|| inp.get("conditioning"))
            } else {
                inp.get("negative")
            };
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

/// 解析 ComfyUI API Prompt JSON 与可选 UI Workflow JSON，提取提示词、模型、采样参数、LoRA 列表与原始工作流。
pub fn parse_comfy_into(
    prompt_json: &str,
    workflow_json: Option<&str>,
    meta: &mut AssetAiMetadata,
) -> bool {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(prompt_json) else {
        return false;
    };
    let looks_like_comfy = map
        .values()
        .any(|v| v.as_object().is_some_and(|o| o.contains_key("class_type") && o.contains_key("inputs")));
    if !looks_like_comfy {
        return false;
    }

    let g = ComfyGraph(&map);
    meta.generator = "comfyui".into();
    let raw_wf = workflow_json.filter(|s| !s.trim().is_empty()).unwrap_or(prompt_json);
    if raw_wf.len() <= MAX_RAW_WORKFLOW_BYTES {
        meta.raw_workflow_json = raw_wf.to_string();
    }

    let (mut model, mut steps, mut cfg, mut seed, mut sampler) = (None, None, None, None, None);
    let (mut positive_texts, mut negative_texts) = (Vec::new(), Vec::new());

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

    // 扫描所有节点提取兜底模型、兜底提示词以及全部 LoRA（支持 LoraLoader / Power Lora Loader / LoRA Stacker）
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
        if cls.contains("lora") {
            extract_comfy_loras_from_node(inp, &mut meta.loras);
        }
    }

    if let Some(m) = model {
        meta.base_model = m;
    }
    if let Some(v) = steps {
        meta.steps = Some(v.round() as i64);
    }
    if let Some(v) = cfg {
        meta.cfg_scale = Some(v);
    }
    if let Some(s) = seed {
        meta.seed = s;
    }
    if let Some(s) = sampler {
        meta.sampler = s;
    }
    if !positive_texts.is_empty() {
        meta.positive_prompt = truncate_str(&positive_texts.join(", "), 4000);
    } else if let Some(p) = fallback_texts.first() {
        meta.positive_prompt = truncate_str(p, 4000);
    }
    if !negative_texts.is_empty() {
        meta.negative_prompt = truncate_str(&negative_texts.join(", "), 2000);
    } else if positive_texts.is_empty() {
        if let Some(n) = fallback_texts.get(1) {
            meta.negative_prompt = truncate_str(n, 2000);
        }
    }
    true
}

fn extract_comfy_loras_from_node(inp: &JsonObj, out: &mut Vec<LoraRef>) {
    // 1) 标准 LoraLoader / LoraLoaderModelOnly
    if let Some(name) = inp.get("lora_name").and_then(Value::as_str).filter(|s| !s.is_empty() && *s != "None") {
        let wt = inp
            .get("strength_model")
            .or_else(|| inp.get("strength"))
            .and_then(Value::as_f64)
            .unwrap_or(1.0);
        push_unique_lora(out, name, wt);
    }
    // 2) Power Lora Loader (rgthree): {"lora_1": {"on": true, "lora": "foo.safetensors", "strength": 0.8}}
    let mut indexed_names: HashMap<String, String> = HashMap::new();
    let mut indexed_weights: HashMap<String, f64> = HashMap::new();
    for (k, v) in inp {
        if let Some(obj) = v.as_object() {
            let on = obj.get("on").and_then(Value::as_bool).unwrap_or(true);
            if on {
                if let Some(name) = obj.get("lora").and_then(Value::as_str).filter(|s| !s.is_empty() && *s != "None") {
                    let wt = obj.get("strength").and_then(Value::as_f64).unwrap_or(1.0);
                    push_unique_lora(out, name, wt);
                }
            }
        } else if let Some(suffix) = k.strip_prefix("lora_name_") {
            if let Some(name) = v.as_str().filter(|s| !s.is_empty() && *s != "None") {
                indexed_names.insert(suffix.to_string(), name.to_string());
            }
        } else if let Some(suffix) = k.strip_prefix("lora_wt_").or_else(|| k.strip_prefix("model_str_")) {
            if let Some(wt) = v.as_f64() {
                indexed_weights.insert(suffix.to_string(), wt);
            }
        }
    }
    let mut keys: Vec<String> = indexed_names.keys().cloned().collect();
    keys.sort();
    for k in keys {
        if let Some(name) = indexed_names.get(&k) {
            let wt = indexed_weights.get(&k).copied().unwrap_or(1.0);
            push_unique_lora(out, name, wt);
        }
    }
}

/// 从 C2PA JUMBF / CBOR 字节流中提取关键可读声明摘要（发行者、工具名、数字来源类型、编辑动作）。
fn extract_c2pa_summary(raw: &[u8]) -> (Value, bool, bool) {
    // 提取 ASCII 可打印片段用于轻量声明匹配（兼容 CBOR 编码的 c2pa.claim / c2pa.actions）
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
    for act in ["c2pa.created", "c2pa.edited", "c2pa.converted", "c2pa.cropped", "c2pa.color_adjustments", "c2pa.inpainted"] {
        if lower.contains(act) {
            actions.push(act);
        }
    }

    let claim_generator = extract_c2pa_printable_after(raw, b"claim_generator")
        .or_else(|| extract_c2pa_printable_after(raw, b"softwareAgent"))
        .unwrap_or_default();

    let is_ai = matches!(
        digital_source,
        "trainedAlgorithmicMedia" | "compositeWithTrainedAlgorithmicMedia" | "algorithmicMedia"
    ) || claim_generator.to_ascii_lowercase().contains("firefly")
        || claim_generator.to_ascii_lowercase().contains("openai")
        || claim_generator.to_ascii_lowercase().contains("chatgpt")
        || claim_generator.to_ascii_lowercase().contains("dall")
        || claim_generator.to_ascii_lowercase().contains("midjourney")
        || claim_generator.to_ascii_lowercase().contains("imagen");

    let is_camera = digital_source == "digitalCapture";

    let summary = json!({
        "present": true,
        "claimGenerator": claim_generator,
        "digitalSourceType": digital_source,
        "actions": actions,
        "manifestBytes": raw.len(),
    });
    (summary, is_ai, is_camera)
}

fn extract_c2pa_printable_after(raw: &[u8], key: &[u8]) -> Option<String> {
    let pos = raw.windows(key.len()).position(|w| w == key)?;
    let tail = &raw[pos + key.len()..raw.len().min(pos + key.len() + 128)];
    // 跳过 CBOR/JSON 分隔符找到下一个可读字符串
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
    // 1) 属性形式：DigitalSourceType="http://.../trainedAlgorithmicMedia"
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
    // 2) 标签形式：<...:DigitalSourceType>...</...:DigitalSourceType>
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
    arr[0]
        .as_str()
        .map(str::to_string)
        .or_else(|| arr[0].as_i64().map(|n| n.to_string()))
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}
