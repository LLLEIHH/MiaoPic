//! ComfyUI API `prompt` JSON 与 UI-only `workflow` JSON 解析器。
//!
//! 覆盖：
//! - 采样器：`KSampler` / `KSamplerAdvanced` / `KSampler (Efficient)` / `SamplerCustom` /
//!   `SamplerCustomAdvanced` / `FaceDetailer` / `ClownsharKSampler` / `SharkSampler`
//! - Flux / SD3 链路：`RandomNoise` / `BasicGuider` / `CFGGuider` / `DualCFGGuider` /
//!   `KSamplerSelect` / `BasicScheduler` / `KarrasScheduler` / `Flux2Scheduler` /
//!   `AlignYourStepsScheduler` / `FluxGuidance` / `CLIPTextEncodeFlux` / `CLIPTextEncodeSDXL`
//! - 文本辅助节点：`ImpactWildcardProcessor` (`populated_text`) / `ShowText` /
//!   `StringConcatenate` / `PrimitiveString`
//! - 模型与 VAE：`CheckpointLoader*` / `UNETLoader` / `DiffusionModelLoader` /
//!   `Load Diffusion Model` / `UnetLoaderGGUF` / `CheckpointLoaderNF4` /
//!   `NunchakuFluxDiTLoader` / `VAELoader`
//! - LoRA：`LoraLoader*` / `Power Lora Loader (rgthree)` / `LoraLoaderStack` /
//!   `CR LoRA Stack` / `LoraTagLoader` / `FluxLoraLoader`
//! - 当仅存在 UI `workflow`（含 `nodes` 数组）时，自动回退提取关键参数。

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use crate::db::ai_meta::{AssetAiMetadata, LoraRef};

use super::parsers::{push_unique_lora, truncate_str};

const MAX_COMFY_GRAPH_DEPTH: usize = 16;
const MAX_RAW_WORKFLOW_BYTES: usize = 512 * 1024;

type JsonObj = Map<String, Value>;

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
        if let Some(arr) = val.as_array() {
            // ShowText 有时保存字符串数组
            if arr.len() == 1 {
                if let Some(s) = arr[0].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    return Some(s.to_string());
                }
            }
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
            .chain(
                [
                    "populated_text",
                    "text",
                    "value",
                    "string",
                    "string_a",
                    "prompt",
                    "text_g",
                    "text_l",
                    "t5xxl",
                    "clip_l",
                    "text_0",
                ]
                .iter(),
            )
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

    fn resolve_scheduler(&self, val: &Value, vis: &mut HashSet<String>, depth: usize) -> Option<String> {
        if let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(s.to_string());
        }
        let (node, inp) = self.linked_node(val, vis, depth)?;
        let cls = node_class_lower(node);
        if let Some(s) = inp
            .get("scheduler")
            .and_then(|v| self.resolve_str(v, &["scheduler", "value"], &mut HashSet::new(), 0))
        {
            return Some(s);
        }
        if cls.contains("karrasscheduler") {
            return Some("karras".into());
        }
        if cls.contains("alignyoursteps") {
            return Some("ays".into());
        }
        if cls.contains("flux2scheduler") {
            return Some("flux2".into());
        }
        inp.get("sigmas").and_then(|up| self.resolve_scheduler(up, vis, depth + 1))
    }

    fn resolve_model(&self, val: &Value, vis: &mut HashSet<String>, depth: usize) -> Option<String> {
        let (_, inp) = self.linked_node(val, vis, depth)?;
        ["ckpt_name", "unet_name", "model_name", "model_path", "gguf_name"]
            .iter()
            .find_map(|k| self.resolve_str(inp.get(*k)?, &[k, "value", "string"], &mut HashSet::new(), 0))
            .or_else(|| inp.get("model").and_then(|up| self.resolve_model(up, vis, depth + 1)))
    }

    fn resolve_guidance(&self, val: &Value, vis: &mut HashSet<String>, depth: usize) -> Option<f64> {
        let (_, inp) = self.linked_node(val, vis, depth)?;
        for key in ["guidance", "cfg"] {
            if let Some(v) = inp.get(key) {
                if let Some(n) = self.resolve_num(v, &[key, "value", "float"]) {
                    return Some(n);
                }
            }
        }
        for key in ["conditioning", "positive", "guider"] {
            if let Some(up) = inp.get(key).filter(|v| follow_link_id(v).is_some()) {
                if let Some(n) = self.resolve_guidance(up, vis, depth + 1) {
                    return Some(n);
                }
            }
        }
        None
    }

    fn extract_prompt_texts(
        &self,
        inp: &JsonObj,
        vis: &HashSet<String>,
        depth: usize,
        out: &mut Vec<String>,
    ) -> bool {
        let mut found = false;
        for key in ["populated_text", "text", "t5xxl", "clip_l", "text_g", "text_l", "prompt", "wildcard_text"] {
            if let Some(s) = inp.get(key).and_then(|v| {
                self.resolve_str(
                    v,
                    &[key, "populated_text", "text", "value", "string"],
                    &mut vis.clone(),
                    depth + 1,
                )
            }) {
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
            || ((cls.contains("cliptextencode") || cls.contains("prompt") || cls.contains("wildcard"))
                && self.extract_prompt_texts(inp, vis, depth, out))
        {
            return;
        }
        let mut traversed = false;
        for key in [
            "conditioning",
            "conditioning_1",
            "conditioning_2",
            "conditioning_to",
            "conditioning_from",
            "positive",
        ] {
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

fn is_sampler_class(cls: &str) -> bool {
    cls.contains("ksampler")
        || cls.contains("samplercustom")
        || cls.contains("facedetailer")
        || cls.contains("clownsharksampler")
        || cls.contains("sharksampler")
}

fn is_model_loader_class(cls: &str) -> bool {
    cls.contains("checkpointloader")
        || cls.contains("unetloader")
        || cls.contains("diffusionmodelloader")
        || cls.contains("load diffusion model")
        || cls.contains("loaderguf")
        || cls.contains("loadergguf")
        || cls.contains("nunchakufluxditloader")
}

/// 解析 ComfyUI API Prompt JSON 与可选 UI Workflow JSON。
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

    let (mut model, mut steps, mut cfg, mut seed, mut sampler, mut scheduler, mut vae) =
        (None, None, None, None, None, None, None);
    let (mut positive_texts, mut negative_texts) = (Vec::new(), Vec::new());

    for (_, node) in g.sorted_nodes(is_sampler_class) {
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
            cfg = first_inp(inp, &["cfg", "guider"])
                .and_then(|v| g.resolve_num(v, &["cfg", "guidance", "value", "float"]))
                .or_else(|| {
                    first_inp(inp, &["positive", "guider"])
                        .and_then(|v| g.resolve_guidance(v, &mut HashSet::new(), 0))
                });
        }
        if seed.is_none() {
            seed = first_inp(inp, &["seed", "noise_seed", "noise"])
                .and_then(|v| g.resolve_seed(v, &["seed", "noise_seed", "value", "int"]));
        }
        if sampler.is_none() {
            sampler = first_inp(inp, &["sampler_name", "sampler"])
                .and_then(|v| g.resolve_str(v, &["sampler_name", "value", "string"], &mut HashSet::new(), 0));
        }
        if scheduler.is_none() {
            scheduler = first_inp(inp, &["scheduler", "sigmas"])
                .and_then(|v| g.resolve_scheduler(v, &mut HashSet::new(), 0));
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

    let mut fallback_texts = Vec::new();
    for (_, node) in g.sorted_nodes(|_| true) {
        let cls = node_class_lower(node);
        let Some(inp) = node.get("inputs").and_then(Value::as_object) else {
            continue;
        };
        if model.is_none() && is_model_loader_class(&cls) {
            model = ["ckpt_name", "unet_name", "model_name", "model_path", "gguf_name"]
                .iter()
                .find_map(|k| g.resolve_str(inp.get(*k)?, &[k, "value", "string"], &mut HashSet::new(), 0));
        }
        if vae.is_none() && cls.contains("vaeloader") {
            vae = inp
                .get("vae_name")
                .and_then(|v| g.resolve_str(v, &["vae_name", "value"], &mut HashSet::new(), 0));
        }
        if scheduler.is_none() && cls.contains("scheduler") {
            scheduler = inp
                .get("scheduler")
                .and_then(|v| g.resolve_str(v, &["scheduler", "value"], &mut HashSet::new(), 0))
                .or_else(|| cls.contains("karras").then(|| "karras".into()));
            if steps.is_none() {
                steps = inp.get("steps").and_then(|v| g.resolve_num(v, &["steps", "value"]));
            }
        }
        if cfg.is_none() && cls.contains("fluxguidance") {
            cfg = inp.get("guidance").and_then(|v| g.resolve_num(v, &["guidance", "value"]));
        }
        if positive_texts.is_empty() && (cls.contains("cliptextencode") || cls.contains("wildcardprocessor")) {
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
    if let Some(s) = scheduler {
        meta.scheduler = s;
    }
    if let Some(v) = vae {
        meta.vae = v;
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

/// 当仅存在 ComfyUI UI `workflow` JSON（`nodes` 数组）而无 API `prompt` 时兜底提取核心参数。
pub fn parse_comfy_ui_workflow_fallback(workflow_json: &str, meta: &mut AssetAiMetadata) -> bool {
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(workflow_json) else {
        return false;
    };
    let Some(nodes) = root.get("nodes").and_then(Value::as_array) else {
        return false;
    };
    let looks_like_wf = nodes
        .iter()
        .any(|n| n.as_object().is_some_and(|o| o.contains_key("type") && o.contains_key("widgets_values")));
    if !looks_like_wf {
        return false;
    }

    meta.generator = "comfyui".into();
    if workflow_json.len() <= MAX_RAW_WORKFLOW_BYTES {
        meta.raw_workflow_json = workflow_json.to_string();
    }

    let mut texts = Vec::new();
    for node in nodes.iter().filter_map(Value::as_object) {
        let ty = node.get("type").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        let Some(widgets) = node.get("widgets_values").and_then(Value::as_array) else {
            continue;
        };
        if meta.base_model.is_empty() && is_model_loader_class(&ty) {
            if let Some(m) = widgets.first().and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                meta.base_model = m.to_string();
            }
        } else if meta.vae.is_empty() && ty.contains("vaeloader") {
            if let Some(v) = widgets.first().and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                meta.vae = v.to_string();
            }
        } else if ty.contains("cliptextencode") {
            if let Some(t) = widgets.first().and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                texts.push(t.to_string());
            }
        } else if ty.contains("lora") {
            if let Some(name) = widgets.first().and_then(Value::as_str).filter(|s| !s.is_empty() && *s != "None") {
                let wt = widgets.get(1).and_then(Value::as_f64).unwrap_or(1.0);
                push_unique_lora(&mut meta.loras, name, wt);
            }
        } else if ty == "ksampler" && widgets.len() >= 6 {
            if meta.seed.is_empty() {
                if let Some(u) = widgets[0].as_u64() {
                    meta.seed = u.to_string();
                } else if let Some(i) = widgets[0].as_i64() {
                    meta.seed = i.to_string();
                }
            }
            if meta.steps.is_none() {
                meta.steps = widgets[2].as_i64().or_else(|| widgets[2].as_f64().map(|f| f.round() as i64));
            }
            if meta.cfg_scale.is_none() {
                meta.cfg_scale = widgets[3].as_f64();
            }
            if meta.sampler.is_empty() {
                if let Some(s) = widgets[4].as_str() {
                    meta.sampler = s.to_string();
                }
            }
            if meta.scheduler.is_empty() {
                if let Some(s) = widgets[5].as_str() {
                    meta.scheduler = s.to_string();
                }
            }
        } else if ty == "basicscheduler" && widgets.len() >= 2 {
            if meta.scheduler.is_empty() {
                if let Some(s) = widgets[0].as_str() {
                    meta.scheduler = s.to_string();
                }
            }
            if meta.steps.is_none() {
                meta.steps = widgets[1].as_i64();
            }
        } else if ty == "ksamplerselect" && meta.sampler.is_empty() {
            if let Some(s) = widgets.first().and_then(Value::as_str) {
                meta.sampler = s.to_string();
            }
        } else if ty == "randomnoise" && meta.seed.is_empty() {
            if let Some(u) = widgets.first().and_then(Value::as_u64) {
                meta.seed = u.to_string();
            }
        }
    }
    if meta.positive_prompt.is_empty() {
        if let Some(p) = texts.first() {
            meta.positive_prompt = truncate_str(p, 4000);
        }
    }
    if meta.negative_prompt.is_empty() {
        if let Some(n) = texts.get(1) {
            meta.negative_prompt = truncate_str(n, 2000);
        }
    }
    true
}

fn extract_comfy_loras_from_node(inp: &JsonObj, out: &mut Vec<LoraRef>) {
    // 1) 标准 LoraLoader / LoraLoaderModelOnly / FluxLoraLoader
    if let Some(name) = inp
        .get("lora_name")
        .or_else(|| inp.get("lora_name_1"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && *s != "None")
    {
        let wt = inp
            .get("strength_model")
            .or_else(|| inp.get("strength"))
            .or_else(|| inp.get("lora_wt_1"))
            .and_then(Value::as_f64)
            .unwrap_or(1.0);
        push_unique_lora(out, name, wt);
    }
    // 2) Power Lora Loader (rgthree) + CR LoRA Stack + LoraLoaderStack
    let mut indexed_names: HashMap<String, String> = HashMap::new();
    let mut indexed_weights: HashMap<String, f64> = HashMap::new();
    for (k, v) in inp {
        if let Some(obj) = v.as_object() {
            let on = obj.get("on").and_then(Value::as_bool).unwrap_or(true);
            if on {
                if let Some(name) = obj
                    .get("lora")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty() && *s != "None")
                {
                    let wt = obj.get("strength").and_then(Value::as_f64).unwrap_or(1.0);
                    push_unique_lora(out, name, wt);
                }
            }
        } else if let Some(suffix) = k.strip_prefix("lora_name_") {
            if let Some(name) = v.as_str().filter(|s| !s.is_empty() && *s != "None") {
                indexed_names.insert(suffix.to_string(), name.to_string());
            }
        } else if let Some(suffix) = k
            .strip_prefix("lora_wt_")
            .or_else(|| k.strip_prefix("model_str_"))
            .or_else(|| k.strip_prefix("strength_"))
        {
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
