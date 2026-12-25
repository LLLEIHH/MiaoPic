//! ComfyUI Workflow API JSON 模板注册表 CRUD（Schema v11）。

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::{MiaoError, MiaoResult};

use super::ids::new_id;
use super::migrate::now_ms;

/// 模板参数槽位绑定定义：将表单/Agent 入参映射到 ComfyUI API JSON 的指定节点字段。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComfyParamBinding {
    pub param_key: String,
    pub label: String,
    /// `"string" | "number" | "integer" | "seed" | "asset_image"`
    #[serde(rename = "type")]
    pub param_type: String,
    pub node_id: String,
    pub input_key: String,
    #[serde(default)]
    pub default_value: Value,
}

/// ComfyUI 工作流模板记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComfyWorkflowTemplate {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub workflow_json: Value,
    pub bindings: Vec<ComfyParamBinding>,
    pub output_nodes: Vec<String>,
    pub is_builtin: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 列出所有工作流模板（包含两个内置起始模板，用户导入模板优先靠前）。
pub fn list_templates(conn: &Connection) -> MiaoResult<Vec<ComfyWorkflowTemplate>> {
    let mut stmt = conn.prepare(
        "SELECT id, name, category, description, workflow_json, bindings_json, output_nodes_json, is_builtin, created_at, updated_at
         FROM comfy_workflow_templates
         ORDER BY is_builtin ASC, updated_at DESC, id ASC",
    )?;
    let rows = stmt.query_map([], row_to_template)?;
    let mut list: Vec<ComfyWorkflowTemplate> = rows.collect::<Result<Vec<_>, _>>()?;
    let builtins = builtin_starter_templates();
    for b in builtins {
        if !list.iter().any(|t| t.id == b.id) {
            list.push(b);
        }
    }
    Ok(list)
}

/// 按 ID 读取单个工作流模板（查不到时回退查找内置起始模板）。
pub fn get_template(conn: &Connection, id: &str) -> MiaoResult<Option<ComfyWorkflowTemplate>> {
    let found = conn
        .query_row(
            "SELECT id, name, category, description, workflow_json, bindings_json, output_nodes_json, is_builtin, created_at, updated_at
             FROM comfy_workflow_templates WHERE id = ?1",
            [id],
            row_to_template,
        )
        .optional()?;
    if found.is_some() {
        return Ok(found);
    }
    Ok(builtin_starter_templates().into_iter().find(|t| t.id == id))
}

/// 新增或更新 ComfyUI 工作流模板。
#[allow(clippy::too_many_arguments)]
pub fn upsert_template(
    conn: &Connection,
    id: Option<&str>,
    name: &str,
    category: &str,
    description: &str,
    workflow_json: &Value,
    bindings: &[ComfyParamBinding],
    output_nodes: &[String],
) -> MiaoResult<ComfyWorkflowTemplate> {
    let clean_name = name.trim();
    if clean_name.is_empty() {
        return Err(MiaoError::InvalidArgs("工作流模板名称不能为空".into()));
    }
    if !workflow_json.is_object() {
        return Err(MiaoError::InvalidArgs(
            "ComfyUI 工作流必须为 API Format JSON 对象（节点 ID → 节点定义）".into(),
        ));
    }

    let eff_id = id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(new_id);
    let now = now_ms();
    let wf_str = serde_json::to_string(workflow_json)
        .map_err(|e| MiaoError::InvalidArgs(format!("序列化 workflow_json 失败: {e}")))?;
    let bind_str = serde_json::to_string(bindings)
        .map_err(|e| MiaoError::InvalidArgs(format!("序列化 bindings 失败: {e}")))?;
    let out_str = serde_json::to_string(output_nodes)
        .map_err(|e| MiaoError::InvalidArgs(format!("序列化 output_nodes 失败: {e}")))?;
    let cat = if category.trim().is_empty() { "general" } else { category.trim() };

    conn.execute(
        "INSERT INTO comfy_workflow_templates
            (id, name, category, description, workflow_json, bindings_json, output_nodes_json, is_builtin, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, ?8)
         ON CONFLICT(id) DO UPDATE SET
            name              = excluded.name,
            category          = excluded.category,
            description       = excluded.description,
            workflow_json     = excluded.workflow_json,
            bindings_json     = excluded.bindings_json,
            output_nodes_json = excluded.output_nodes_json,
            updated_at        = excluded.updated_at",
        params![eff_id, clean_name, cat, description.trim(), wf_str, bind_str, out_str, now],
    )?;

    get_template(conn, &eff_id)?
        .ok_or_else(|| MiaoError::Unknown("保存 ComfyUI 模板后读取失败".into()))
}

/// 删除用户自定义工作流模板（内置模板不可删除）。
pub fn delete_template(conn: &Connection, id: &str) -> MiaoResult<bool> {
    let n = conn.execute(
        "DELETE FROM comfy_workflow_templates WHERE id = ?1 AND is_builtin = 0",
        [id],
    )?;
    Ok(n > 0)
}

fn row_to_template(r: &rusqlite::Row<'_>) -> rusqlite::Result<ComfyWorkflowTemplate> {
    let wf_raw: String = r.get(4)?;
    let bind_raw: String = r.get(5)?;
    let out_raw: String = r.get(6)?;
    Ok(ComfyWorkflowTemplate {
        id: r.get(0)?,
        name: r.get(1)?,
        category: r.get(2)?,
        description: r.get(3)?,
        workflow_json: serde_json::from_str(&wf_raw).unwrap_or_else(|_| json!({})),
        bindings: serde_json::from_str(&bind_raw).unwrap_or_default(),
        output_nodes: serde_json::from_str(&out_raw).unwrap_or_default(),
        is_builtin: r.get::<_, i64>(7)? != 0,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
    })
}

fn builtin_starter_templates() -> Vec<ComfyWorkflowTemplate> {
    vec![
        ComfyWorkflowTemplate {
            id: "builtin.comfy.txt2img".into(),
            name: "标准文生图（Checkpoint + KSampler）".into(),
            category: "txt2img".into(),
            description: "通用 ComfyUI 文生图起步模板，可按本机模型文件名替换 ckpt_name 或导入自定义 API JSON".into(),
            workflow_json: json!({
                "3": {
                    "class_type": "KSampler",
                    "inputs": {
                        "seed": 42, "steps": 24, "cfg": 7.0,
                        "sampler_name": "euler", "scheduler": "normal", "denoise": 1.0,
                        "model": ["4", 0], "positive": ["6", 0], "negative": ["7", 0], "latent_image": ["5", 0]
                    }
                },
                "4": { "class_type": "CheckpointLoaderSimple", "inputs": { "ckpt_name": "sd_xl_base_1.0.safetensors" } },
                "5": { "class_type": "EmptyLatentImage", "inputs": { "width": 1024, "height": 1024, "batch_size": 1 } },
                "6": { "class_type": "CLIPTextEncode", "inputs": { "text": "", "clip": ["4", 1] } },
                "7": { "class_type": "CLIPTextEncode", "inputs": { "text": "lowres, blurry, watermark", "clip": ["4", 1] } },
                "8": { "class_type": "VAEDecode", "inputs": { "samples": ["3", 0], "vae": ["4", 2] } },
                "9": { "class_type": "SaveImage", "inputs": { "filename_prefix": "MiaoPic", "images": ["8", 0] } }
            }),
            bindings: vec![
                ComfyParamBinding { param_key: "prompt".into(), label: "正向提示词".into(), param_type: "string".into(), node_id: "6".into(), input_key: "text".into(), default_value: json!("") },
                ComfyParamBinding { param_key: "negativePrompt".into(), label: "负向提示词".into(), param_type: "string".into(), node_id: "7".into(), input_key: "text".into(), default_value: json!("lowres, blurry, watermark") },
                ComfyParamBinding { param_key: "seed".into(), label: "随机种子".into(), param_type: "seed".into(), node_id: "3".into(), input_key: "seed".into(), default_value: json!(-1) },
                ComfyParamBinding { param_key: "width".into(), label: "宽度".into(), param_type: "integer".into(), node_id: "5".into(), input_key: "width".into(), default_value: json!(1024) },
                ComfyParamBinding { param_key: "height".into(), label: "高度".into(), param_type: "integer".into(), node_id: "5".into(), input_key: "height".into(), default_value: json!(1024) },
            ],
            output_nodes: vec!["9".into()],
            is_builtin: true,
            created_at: 0,
            updated_at: 0,
        },
        ComfyWorkflowTemplate {
            id: "builtin.comfy.img2img".into(),
            name: "图生图重绘（LoadImage + VAEEncode）".into(),
            category: "img2img".into(),
            description: "以当前选中素材或白板参考图为底图执行重绘并自动记录血缘与落位".into(),
            workflow_json: json!({
                "3": {
                    "class_type": "KSampler",
                    "inputs": {
                        "seed": 42, "steps": 24, "cfg": 7.0,
                        "sampler_name": "euler", "scheduler": "normal", "denoise": 0.65,
                        "model": ["4", 0], "positive": ["6", 0], "negative": ["7", 0], "latent_image": ["11", 0]
                    }
                },
                "4": { "class_type": "CheckpointLoaderSimple", "inputs": { "ckpt_name": "sd_xl_base_1.0.safetensors" } },
                "6": { "class_type": "CLIPTextEncode", "inputs": { "text": "", "clip": ["4", 1] } },
                "7": { "class_type": "CLIPTextEncode", "inputs": { "text": "lowres, blurry, watermark", "clip": ["4", 1] } },
                "8": { "class_type": "VAEDecode", "inputs": { "samples": ["3", 0], "vae": ["4", 2] } },
                "9": { "class_type": "SaveImage", "inputs": { "filename_prefix": "MiaoPic_i2i", "images": ["8", 0] } },
                "10": { "class_type": "LoadImage", "inputs": { "image": "" } },
                "11": { "class_type": "VAEEncode", "inputs": { "pixels": ["10", 0], "vae": ["4", 2] } }
            }),
            bindings: vec![
                ComfyParamBinding { param_key: "prompt".into(), label: "正向提示词".into(), param_type: "string".into(), node_id: "6".into(), input_key: "text".into(), default_value: json!("") },
                ComfyParamBinding { param_key: "referenceImage".into(), label: "参考图".into(), param_type: "asset_image".into(), node_id: "10".into(), input_key: "image".into(), default_value: json!("") },
                ComfyParamBinding { param_key: "denoise".into(), label: "重绘幅度".into(), param_type: "number".into(), node_id: "3".into(), input_key: "denoise".into(), default_value: json!(0.65) },
                ComfyParamBinding { param_key: "seed".into(), label: "随机种子".into(), param_type: "seed".into(), node_id: "3".into(), input_key: "seed".into(), default_value: json!(-1) },
            ],
            output_nodes: vec!["9".into()],
            is_builtin: true,
            created_at: 0,
            updated_at: 0,
        },
    ]
}
