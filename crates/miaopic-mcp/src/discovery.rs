//! 桌面端 MCP 运行态发现文件（`mcp-runtime.json`），供 `miaopic-mcp` stdio 桥接器自动探测并代理。

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use miaopic_core::db::util::write_part_atomic;
use miaopic_core::error::{MiaoError, MiaoResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpRuntimeDiscovery {
    pub pid: u32,
    pub endpoint: String,
    pub health_url: String,
    pub token: String,
    pub active_library_path: Option<String>,
    pub started_at: i64,
}

/// 解析默认发现文件路径（支持 `MIAOPIC_MCP_RUNTIME_FILE` 环境变量覆盖以便测试隔离）。
pub fn default_discovery_path() -> PathBuf {
    if let Ok(custom) = std::env::var("MIAOPIC_MCP_RUNTIME_FILE") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        if !local_app.trim().is_empty() {
            return PathBuf::from(local_app).join("MiaoPic").join("mcp-runtime.json");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join(".miaopic").join("mcp-runtime.json");
        }
    }
    std::env::temp_dir().join("miaopic-mcp-runtime.json")
}

pub fn write_discovery(path: &Path, info: &McpRuntimeDiscovery) -> MiaoResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| MiaoError::IoPermission(format!("创建 MCP 发现目录失败: {e}")))?;
    }
    let bytes = serde_json::to_vec_pretty(info)
        .map_err(|e| MiaoError::InvalidArgs(format!("序列化 MCP 发现信息失败: {e}")))?;
    write_part_atomic(path, &bytes)
}

pub fn read_discovery(path: &Path) -> Option<McpRuntimeDiscovery> {
    let raw = fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

pub fn remove_discovery(path: &Path) {
    let _ = fs::remove_file(path);
}
