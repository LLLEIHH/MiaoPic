//! 全局 AI 模型与 MCP 配置持久化（`ai-providers.json`，绝不含明文 API Key）。

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use miaopic_core::agent_tools::PermissionConfig;
use miaopic_core::db::util::write_part_atomic;
use miaopic_core::error::{MiaoError, MiaoResult};

use crate::secrets::{generate_secure_token, SecretStore};

pub const AI_CONFIG_FILE_NAME: &str = "ai-providers.json";
pub const MCP_TOKEN_SECRET_KEY: &str = "mcp:bearer_token";
/// 浏览器扩展专用采集令牌（与 MCP 高权令牌严格隔离，仅限 `/ingest/web-capture` 入库）。
pub const INGEST_TOKEN_SECRET_KEY: &str = "ingest:bearer_token";

/// 支持的 AI 协议适配器类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AiProtocol {
    OpenaiCompatible,
    Gemini,
    Comfyui,
}

/// 单个 AI Provider 定义（不含明文密钥）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiProviderConfig {
    pub id: String,
    pub name: String,
    pub protocol: AiProtocol,
    pub base_url: String,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 展示用标记：后端读取 `SecretStore` 填充，前端不可靠此字段写入密钥
    #[serde(default)]
    pub has_api_key: bool,
}

fn default_true() -> bool {
    true
}

/// 单个任务槽位的模型绑定。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSlotBinding {
    pub provider_id: String,
    pub model: String,
    #[serde(default = "default_max_edge")]
    pub max_image_edge: u32,
}

fn default_max_edge() -> u32 {
    1024
}

/// 按能力角色划分的模型槽位路由表。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSlotsConfig {
    pub vlm: Option<AiSlotBinding>,
    pub llm: Option<AiSlotBinding>,
    pub embedding: Option<AiSlotBinding>,
    pub image_gen: Option<AiSlotBinding>,
    pub comfyui: Option<AiSlotBinding>,
}

/// 并发与成本限流配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiLimitsConfig {
    pub max_concurrency: usize,
    pub max_batch_items_without_confirm: usize,
    pub daily_token_budget: u64,
}

impl Default for AiLimitsConfig {
    fn default() -> Self {
        Self {
            max_concurrency: 3,
            max_batch_items_without_confirm: 20,
            daily_token_budget: 0,
        }
    }
}

/// 本地 MCP Server 运行与权限配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_mcp_port")]
    pub port: u16,
    #[serde(default = "default_true")]
    pub auto_start: bool,
    #[serde(default)]
    pub permissions: PermissionConfig,
}

fn default_mcp_port() -> u16 {
    47821
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: default_mcp_port(),
            auto_start: true,
            permissions: PermissionConfig::default(),
        }
    }
}

/// 全局 AI + MCP 配置根对象。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalMcpServerConfig {
    pub id: String,
    pub name: String,
    /// `"http" | "stdio"`
    pub transport: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub has_auth_token: bool,
}

/// 用户自定义本地离线模型配置（支持直链 URL、`repo_id:path` 或本机 `.onnx` 文件路径）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomLocalModelConfig {
    /// 显示名称（默认「自定义模型」）
    #[serde(default = "default_custom_model_name")]
    pub name: String,
    /// 搜图视觉模型（`vision.onnx`）：可填下载链接、`repo_id:path` 或本机文件路径
    #[serde(default)]
    pub vision_source: String,
    /// 文本编码模型（`text.onnx`，可选，用于离线以文搜图）
    #[serde(default)]
    pub text_source: String,
    /// 分词器文件（`tokenizer.model` 或 `tokenizer.json`，可选）
    #[serde(default)]
    pub tokenizer_source: String,
    /// 识字检测模型（`ocr_det.onnx`，可选）
    #[serde(default)]
    pub ocr_det_source: String,
    /// 识字识别模型（`ocr_rec.onnx`，可选）
    #[serde(default)]
    pub ocr_rec_source: String,
    /// 识字字典文件（`dict.txt` 或 `inference.yml`，可选）
    #[serde(default)]
    pub ocr_dict_source: String,
    /// 视觉模型输入尺寸（224 / 256 / 384 / 512，默认 224）
    #[serde(default = "default_custom_image_size")]
    pub image_size: u32,
    /// 图像归一化标准：`"siglip"`（mean=0.5, std=0.5）或 `"clip"`（OpenAI CLIP）
    #[serde(default = "default_normalize_mode")]
    pub normalize_mode: String,
}

fn default_custom_model_name() -> String {
    "自定义模型".into()
}

fn default_custom_image_size() -> u32 {
    224
}

fn default_normalize_mode() -> String {
    "siglip".into()
}

impl Default for CustomLocalModelConfig {
    fn default() -> Self {
        Self {
            name: default_custom_model_name(),
            vision_source: String::new(),
            text_source: String::new(),
            tokenizer_source: String::new(),
            ocr_det_source: String::new(),
            ocr_rec_source: String::new(),
            ocr_dict_source: String::new(),
            image_size: default_custom_image_size(),
            normalize_mode: default_normalize_mode(),
        }
    }
}

/// 本地推理 Sidecar、模型包、自定义下载源与显存保护配置（E2）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalAiConfig {
    /// 是否启用本地多模态视觉检索与本地 OCR Sidecar
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 活动模型档位：`"auto"`（跟随硬件自动推荐）| `"lite"` | `"pro"` | `"custom"`
    #[serde(default = "default_auto_str")]
    pub active_tier: String,
    /// 推理后端：`"auto"` | `"directml"` | `"cpu"`
    #[serde(default = "default_auto_str")]
    pub execution_backend: String,
    /// 推理子进程空闲自动退出秒数（默认 30 秒，退出后 OS 100% 归还 VRAM）
    #[serde(default = "default_idle_unload_secs")]
    pub idle_unload_secs: u32,
    /// 显存占用上限阈值（百分比，默认 75%，超过则后台让步）
    #[serde(default = "default_vram_limit_percent")]
    pub vram_limit_percent: u8,
    /// 前台运行 PS / Blender / AE / ComfyUI 等图形软件时自动让步
    #[serde(default = "default_true")]
    pub yield_on_foreground_apps: bool,
    /// 触发让步时是否自动降级到低优先级 CPU 续跑（关闭则暂停等待资源空闲）
    #[serde(default = "default_true")]
    pub fallback_to_cpu_on_yield: bool,
    /// 前台让步进程白名单（不区分大小写）
    #[serde(default = "default_yield_whitelist")]
    pub yield_process_whitelist: Vec<String>,
    /// 自定义模型存放目录（留空默认 `%LOCALAPPDATA%/MiaoPic/models`）
    #[serde(default)]
    pub models_dir: String,
    /// 模型下载源地址或模板（默认魔搭 `https://modelscope.cn/models`，支持 `https://hf-mirror.com` / `https://huggingface.co` 或 `{repo}`/`{path}` 模板）
    #[serde(default = "default_mirror_base_url")]
    pub mirror_base_url: String,
    /// ONNX Runtime（DirectML）运行环境下载地址（留空使用官方 NuGet 包，支持自定义 `.nupkg`/`.zip`/`.dll` 链接）
    #[serde(default = "default_runtime_download_url")]
    pub runtime_download_url: String,
    /// 用户自定义离线模型配置
    #[serde(default)]
    pub custom_model: CustomLocalModelConfig,
}

fn default_auto_str() -> String {
    "auto".into()
}

fn default_idle_unload_secs() -> u32 {
    30
}

fn default_vram_limit_percent() -> u8 {
    75
}

fn default_mirror_base_url() -> String {
    "https://modelscope.cn/models".into()
}

pub fn default_runtime_download_url() -> String {
    "https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime.directml/1.24.4/microsoft.ml.onnxruntime.directml.1.24.4.nupkg".into()
}

pub fn default_yield_whitelist() -> Vec<String> {
    [
        "Photoshop.exe",
        "blender.exe",
        "AfterFX.exe",
        "Adobe Premiere Pro.exe",
        "Premiere.exe",
        "UnrealEditor.exe",
        "Cinema 4D.exe",
        "3dsmax.exe",
        "maya.exe",
        "Lightroom.exe",
        "Resolve.exe",
        "Substance 3D Painter.exe",
        "ComfyUI.exe",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect()
}

impl Default for LocalAiConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            active_tier: default_auto_str(),
            execution_backend: default_auto_str(),
            idle_unload_secs: default_idle_unload_secs(),
            vram_limit_percent: default_vram_limit_percent(),
            yield_on_foreground_apps: true,
            fallback_to_cpu_on_yield: true,
            yield_process_whitelist: default_yield_whitelist(),
            models_dir: String::new(),
            mirror_base_url: default_mirror_base_url(),
            runtime_download_url: default_runtime_download_url(),
            custom_model: CustomLocalModelConfig::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiGlobalConfig {
    #[serde(default = "default_schema_ver")]
    pub version: u32,
    #[serde(default)]
    pub providers: Vec<AiProviderConfig>,
    #[serde(default)]
    pub slots: AiSlotsConfig,
    #[serde(default)]
    pub limits: AiLimitsConfig,
    #[serde(default)]
    pub mcp: McpServerConfig,
    #[serde(default)]
    pub external_mcp_servers: Vec<ExternalMcpServerConfig>,
    #[serde(default)]
    pub local_ai: LocalAiConfig,
}

pub const CURRENT_AI_CONFIG_VERSION: u32 = 2;

fn default_schema_ver() -> u32 {
    1
}

impl Default for AiGlobalConfig {
    fn default() -> Self {
        Self {
            version: CURRENT_AI_CONFIG_VERSION,
            providers: vec![
                AiProviderConfig {
                    id: "openai-compatible".into(),
                    name: "OpenAI 兼容接口（云端 / DeepSeek / 硅基流动）".into(),
                    protocol: AiProtocol::OpenaiCompatible,
                    base_url: "https://api.openai.com/v1".into(),
                    default_model: "gpt-5.6-luna".into(),
                    models: vec!["gpt-5.6-luna".into(), "gpt-5.6-terra".into()],
                    enabled: true,
                    has_api_key: false,
                },
                AiProviderConfig {
                    id: "ollama-local".into(),
                    name: "Ollama 本地模型".into(),
                    protocol: AiProtocol::OpenaiCompatible,
                    base_url: "http://127.0.0.1:11434/v1".into(),
                    default_model: "qwen3-vl:8b".into(),
                    models: vec!["qwen3-vl:8b".into(), "gemma4:e4b".into()],
                    enabled: true,
                    has_api_key: false,
                },
                AiProviderConfig {
                    id: "gemini-native".into(),
                    name: "Google Gemini API".into(),
                    protocol: AiProtocol::Gemini,
                    base_url: "https://generativelanguage.googleapis.com/v1beta".into(),
                    default_model: "gemini-helium".into(),
                    models: vec!["gemini-helium".into(), "gemini-4-neon".into()],
                    enabled: true,
                    has_api_key: false,
                },
                AiProviderConfig {
                    id: "comfyui-local".into(),
                    name: "ComfyUI 本地服务".into(),
                    protocol: AiProtocol::Comfyui,
                    base_url: "http://127.0.0.1:8188".into(),
                    default_model: String::new(),
                    models: Vec::new(),
                    enabled: true,
                    has_api_key: false,
                },
            ],
            slots: AiSlotsConfig {
                vlm: Some(AiSlotBinding {
                    provider_id: "gemini-native".into(),
                    model: "gemini-helium".into(),
                    max_image_edge: 1024,
                }),
                llm: Some(AiSlotBinding {
                    provider_id: "openai-compatible".into(),
                    model: "gpt-5.6-luna".into(),
                    max_image_edge: 1024,
                }),
                embedding: None,
                image_gen: None,
                comfyui: Some(AiSlotBinding {
                    provider_id: "comfyui-local".into(),
                    model: String::new(),
                    max_image_edge: 1024,
                }),
            },
            limits: AiLimitsConfig::default(),
            mcp: McpServerConfig::default(),
            external_mcp_servers: Vec::new(),
            local_ai: LocalAiConfig::default(),
        }
    }
}

/// 将 v1 配置中尚未被用户改动的旧默认模型名称平滑升级至当前推荐默认模型。
fn migrate_legacy_default_models(cfg: &mut AiGlobalConfig) -> bool {
    if cfg.version >= CURRENT_AI_CONFIG_VERSION {
        return false;
    }

    let mut openai_migrated = false;
    let mut gemini_migrated = false;

    for p in &mut cfg.providers {
        match p.id.as_str() {
            "openai-compatible"
                if !p.has_api_key
                    && p.base_url == "https://api.openai.com/v1"
                    && p.default_model == "gpt-4.1-mini" =>
            {
                p.default_model = "gpt-5.6-luna".into();
                if p.models == ["gpt-4.1-mini", "gpt-4o"] {
                    p.models = vec!["gpt-5.6-luna".into(), "gpt-5.6-terra".into()];
                }
                openai_migrated = true;
            }
            "ollama-local"
                if p.base_url == "http://127.0.0.1:11434/v1"
                    && p.default_model == "qwen2.5vl:7b" =>
            {
                p.default_model = "qwen3-vl:8b".into();
                if p.models == ["qwen2.5vl:7b", "llama3.2-vision"] {
                    p.models = vec!["qwen3-vl:8b".into(), "gemma4:e4b".into()];
                }
            }
            "gemini-native"
                if !p.has_api_key
                    && p.base_url == "https://generativelanguage.googleapis.com/v1beta"
                    && p.default_model == "gemini-2.5-flash" =>
            {
                p.default_model = "gemini-helium".into();
                if p.models == ["gemini-2.5-flash", "gemini-2.5-pro"] {
                    p.models = vec!["gemini-helium".into(), "gemini-4-neon".into()];
                }
                gemini_migrated = true;
            }
            _ => {}
        }
    }

    if gemini_migrated {
        if let Some(vlm) = cfg.slots.vlm.as_mut() {
            if vlm.provider_id == "gemini-native" && vlm.model == "gemini-2.5-flash" {
                vlm.model = "gemini-helium".into();
            }
        }
    }
    if openai_migrated {
        if let Some(llm) = cfg.slots.llm.as_mut() {
            if llm.provider_id == "openai-compatible" && llm.model == "gpt-4.1-mini" {
                llm.model = "gpt-5.6-luna".into();
            }
        }
    }

    cfg.version = CURRENT_AI_CONFIG_VERSION;
    true
}

/// 构造 Provider 凭证键名。
pub fn provider_secret_key(provider_id: &str) -> String {
    format!("provider:{}", provider_id.trim())
}

/// 构造外部 MCP Client 凭证键名。
pub fn external_mcp_secret_key(server_id: &str) -> String {
    format!("ext_mcp:{}", server_id.trim())
}

/// 配置目录读写封装。
pub struct AiConfigStore {
    config_dir: PathBuf,
}

impl AiConfigStore {
    pub fn in_dir(config_dir: &Path) -> Self {
        Self { config_dir: config_dir.to_path_buf() }
    }

    pub fn config_path(&self) -> PathBuf {
        self.config_dir.join(AI_CONFIG_FILE_NAME)
    }

    pub fn secrets(&self) -> SecretStore {
        SecretStore::in_dir(&self.config_dir)
    }

    /// 加载全局配置，并用 `SecretStore` 填充 `has_api_key` 状态标记（绝不返回明文密钥）。
    pub fn load(&self) -> MiaoResult<AiGlobalConfig> {
        let path = self.config_path();
        let existed = path.exists();
        let mut cfg = if existed {
            let raw = fs::read(&path)
                .map_err(|e| MiaoError::IoPermission(format!("读取 AI 配置文件失败: {e}")))?;
            match serde_json::from_slice::<AiGlobalConfig>(&raw) {
                Ok(cfg) => cfg,
                Err(first_err) => {
                    // 兼容旧配置中已移除的协议条目，过滤不支持协议的服务商以免阻断加载
                    let mut val: serde_json::Value = serde_json::from_slice(&raw)
                        .map_err(|_| MiaoError::InvalidArgs(format!("解析 AI 配置文件失败: {first_err}")))?;
                    if let Some(arr) =
                        val.get_mut("providers").and_then(serde_json::Value::as_array_mut)
                    {
                        arr.retain(|item| {
                            item.get("protocol")
                                .cloned()
                                .and_then(|p| serde_json::from_value::<AiProtocol>(p).ok())
                                .is_some()
                        });
                    }
                    serde_json::from_value::<AiGlobalConfig>(val)
                        .map_err(|e| MiaoError::InvalidArgs(format!("解析 AI 配置文件失败: {e}")))?
                }
            }
        } else {
            AiGlobalConfig::default()
        };

        let existing_keys = self.secrets().list_keys().unwrap_or_default();
        for p in &mut cfg.providers {
            p.has_api_key = existing_keys.contains(&provider_secret_key(&p.id));
        }
        for s in &mut cfg.external_mcp_servers {
            s.has_auth_token = existing_keys.contains(&external_mcp_secret_key(&s.id));
        }
        if existed && migrate_legacy_default_models(&mut cfg) {
            let _ = self.save(&cfg);
        }
        Ok(cfg)
    }

    /// 保存全局配置（剥离运行期派生的 `has_api_key` 标记后原子落盘）。
    pub fn save(&self, cfg: &AiGlobalConfig) -> MiaoResult<()> {
        fs::create_dir_all(&self.config_dir)
            .map_err(|e| MiaoError::IoPermission(format!("创建 AI 配置目录失败: {e}")))?;
        let mut to_write = cfg.clone();
        to_write.version = CURRENT_AI_CONFIG_VERSION;
        for p in &mut to_write.providers {
            p.has_api_key = false;
        }
        for s in &mut to_write.external_mcp_servers {
            s.has_auth_token = false;
        }
        let bytes = serde_json::to_vec_pretty(&to_write)
            .map_err(|e| MiaoError::InvalidArgs(format!("序列化 AI 配置失败: {e}")))?;
        write_part_atomic(&self.config_path(), &bytes)
    }

    /// 设置或清空指定 Provider 的 API Key（加密写入 `SecretStore`）。
    pub fn set_provider_api_key(&self, provider_id: &str, api_key: &str) -> MiaoResult<()> {
        self.secrets().set(&provider_secret_key(provider_id), api_key.trim())
    }

    /// 读取指定 Provider 的 API Key 明文（仅供 Rust 底层 HTTP 请求注入 Header）。
    pub fn get_provider_api_key(&self, provider_id: &str) -> MiaoResult<Option<String>> {
        self.secrets().get(&provider_secret_key(provider_id))
    }

    /// 确保存在 MCP Bearer Token，不存在时自动生成并加密持久化。
    pub fn ensure_mcp_token(&self) -> MiaoResult<String> {
        let sec = self.secrets();
        if let Some(tok) = sec.get(MCP_TOKEN_SECRET_KEY)? {
            if !tok.trim().is_empty() {
                return Ok(tok);
            }
        }
        let fresh = generate_secure_token("mp_mcp_");
        sec.set(MCP_TOKEN_SECRET_KEY, &fresh)?;
        Ok(fresh)
    }

    /// 重新轮换 MCP Bearer Token。
    pub fn rotate_mcp_token(&self) -> MiaoResult<String> {
        let fresh = generate_secure_token("mp_mcp_");
        self.secrets().set(MCP_TOKEN_SECRET_KEY, &fresh)?;
        Ok(fresh)
    }

    /// 确保存在浏览器采集专用 Ingest Token（独立于 MCP 令牌，仅限入库权限）。
    pub fn ensure_ingest_token(&self) -> MiaoResult<String> {
        let sec = self.secrets();
        if let Some(tok) = sec.get(INGEST_TOKEN_SECRET_KEY)? {
            if !tok.trim().is_empty() {
                return Ok(tok);
            }
        }
        let fresh = generate_secure_token("mp_ing_");
        sec.set(INGEST_TOKEN_SECRET_KEY, &fresh)?;
        Ok(fresh)
    }

    /// 重新轮换浏览器采集专用 Ingest Token。
    pub fn rotate_ingest_token(&self) -> MiaoResult<String> {
        let fresh = generate_secure_token("mp_ing_");
        self.secrets().set(INGEST_TOKEN_SECRET_KEY, &fresh)?;
        Ok(fresh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_uses_modern_models() {
        let cfg = AiGlobalConfig::default();
        assert_eq!(cfg.version, CURRENT_AI_CONFIG_VERSION);
        let openai = cfg.providers.iter().find(|p| p.id == "openai-compatible").unwrap();
        let ollama = cfg.providers.iter().find(|p| p.id == "ollama-local").unwrap();
        let gemini = cfg.providers.iter().find(|p| p.id == "gemini-native").unwrap();
        assert_eq!(openai.default_model, "gpt-5.6-luna");
        assert_eq!(ollama.default_model, "qwen3-vl:8b");
        assert_eq!(gemini.default_model, "gemini-helium");
        assert_eq!(cfg.slots.vlm.as_ref().unwrap().model, "gemini-helium");
        assert_eq!(cfg.slots.llm.as_ref().unwrap().model, "gpt-5.6-luna");
    }

    #[test]
    fn migrates_untouched_v1_defaults_without_clobbering_custom_entries() {
        let dir = tempfile::tempdir().unwrap();
        let store = AiConfigStore::in_dir(dir.path());

        let v1_json = serde_json::json!({
            "version": 1,
            "providers": [
                {
                    "id": "openai-compatible",
                    "name": "OpenAI 兼容接口",
                    "protocol": "openai-compatible",
                    "baseUrl": "https://api.openai.com/v1",
                    "defaultModel": "gpt-4.1-mini",
                    "models": ["gpt-4.1-mini", "gpt-4o"],
                    "enabled": true
                },
                {
                    "id": "ollama-local",
                    "name": "Ollama 本地模型",
                    "protocol": "openai-compatible",
                    "baseUrl": "http://127.0.0.1:11434/v1",
                    "defaultModel": "qwen2.5vl:7b",
                    "models": ["qwen2.5vl:7b", "llama3.2-vision"],
                    "enabled": true
                },
                {
                    "id": "gemini-native",
                    "name": "Google Gemini API",
                    "protocol": "gemini",
                    "baseUrl": "https://generativelanguage.googleapis.com/v1beta",
                    "defaultModel": "gemini-2.5-flash",
                    "models": ["gemini-2.5-flash", "gemini-2.5-pro"],
                    "enabled": true
                }
            ],
            "slots": {
                "vlm": { "providerId": "gemini-native", "model": "gemini-2.5-flash", "maxImageEdge": 1024 },
                "llm": { "providerId": "openai-compatible", "model": "gpt-4.1-mini", "maxImageEdge": 1024 }
            }
        });
        fs::write(store.config_path(), serde_json::to_vec_pretty(&v1_json).unwrap()).unwrap();
        // 模拟用户已为 gemini-native 配置 API Key：不应覆盖其已保存的模型名
        store.set_provider_api_key("gemini-native", "test-key").unwrap();

        let loaded = store.load().unwrap();
        assert_eq!(loaded.version, CURRENT_AI_CONFIG_VERSION);

        let openai = loaded.providers.iter().find(|p| p.id == "openai-compatible").unwrap();
        let ollama = loaded.providers.iter().find(|p| p.id == "ollama-local").unwrap();
        let gemini = loaded.providers.iter().find(|p| p.id == "gemini-native").unwrap();
        assert_eq!(openai.default_model, "gpt-5.6-luna");
        assert_eq!(openai.models, vec!["gpt-5.6-luna", "gpt-5.6-terra"]);
        assert_eq!(ollama.default_model, "qwen3-vl:8b");
        assert_eq!(ollama.models, vec!["qwen3-vl:8b", "gemma4:e4b"]);
        assert_eq!(gemini.default_model, "gemini-2.5-flash");
        assert_eq!(loaded.slots.llm.as_ref().unwrap().model, "gpt-5.6-luna");
        assert_eq!(loaded.slots.vlm.as_ref().unwrap().model, "gemini-2.5-flash");
    }

    #[test]
    fn load_filters_removed_protocol_providers_without_failing() {
        let dir = tempfile::tempdir().unwrap();
        let store = AiConfigStore::in_dir(dir.path());
        let legacy_json = serde_json::json!({
            "version": 2,
            "providers": [
                {
                    "id": "openai-compatible",
                    "name": "OpenAI 兼容接口",
                    "protocol": "openai-compatible",
                    "baseUrl": "https://api.openai.com/v1",
                    "defaultModel": "gpt-5.6-luna",
                    "enabled": true
                },
                {
                    "id": "custom-legacy",
                    "name": "Legacy",
                    "protocol": "removed-proto",
                    "baseUrl": "https://example.com/v1",
                    "defaultModel": "legacy-1",
                    "enabled": true
                }
            ]
        });
        fs::write(store.config_path(), serde_json::to_vec_pretty(&legacy_json).unwrap()).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded.providers.len(), 1);
        assert_eq!(loaded.providers[0].id, "openai-compatible");
    }
}
