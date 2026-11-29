//! 插件清单（`manifest.json`）解析、权限矩阵校验与目录发现（Step 2.1）。
//!
//! 沿用 v1 `manifest.schema.json`（API v1.0）声明式契约，并在脱离 Node.js 后支持
//! 任意原生可执行 Sidecar 入口（严禁路径穿越逃逸插件根目录）。

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{MiaoError, MiaoResult};

/// 已知权限全集（与 `manifest.schema.json` 严格对齐，兼容 `meta:write` / `metadata:write`）。
pub const KNOWN_PERMISSIONS: &[&str] = &[
    "library:read",
    "library:write",
    "metadata:write",
    "meta:write",
    "kv:write",
    "media:process",
    "search:extend",
    "ui:panel",
    "ui:previewer",
    "fs:read",
    "fs:write",
    "network",
    "clipboard",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginFormatContrib {
    pub extensions: Vec<String>,
    pub display_name: String,
    pub supports_thumbnail: bool,
    pub supports_previewer: bool,
    #[serde(default)]
    pub preview_entry: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginActionContrib {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub icon: Option<String>,
    pub placements: Vec<String>,
    #[serde(default)]
    pub when_extensions: Vec<String>,
    #[serde(default)]
    pub selection: Option<String>,
    #[serde(default)]
    pub shortcut: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInspectorPanelContrib {
    pub id: String,
    pub title: String,
    pub render_mode: String,
    #[serde(default)]
    pub entry: Option<String>,
    #[serde(default)]
    pub when_extensions: Vec<String>,
    #[serde(default)]
    pub order: i32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginContributes {
    #[serde(default)]
    pub formats: Vec<PluginFormatContrib>,
    #[serde(default)]
    pub actions: Vec<PluginActionContrib>,
    #[serde(default)]
    pub inspector_panels: Vec<PluginInspectorPanelContrib>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
    pub api_version: String,
    pub min_app_version: String,
    pub main: String,
    #[serde(default)]
    pub permissions: Vec<String>,
    pub activation_events: Vec<String>,
    #[serde(default)]
    pub contributes: PluginContributes,
}

/// 经宿主演算解析后的已发现插件条目。
#[derive(Debug, Clone)]
pub struct DiscoveredPlugin {
    pub manifest: PluginManifest,
    pub plugin_dir: PathBuf,
    pub entry_exe: Option<PathBuf>,
    pub official: bool,
}

impl PluginManifest {
    /// 校验清单合法性（ID 格式、API 版本、未知权限拦截、入口路径防穿越）。
    pub fn validate(&self) -> MiaoResult<()> {
        if !is_valid_plugin_id(&self.id) {
            return Err(MiaoError::InvalidArgs(format!(
                "非法插件 id {:?}（需为 3~64 位小写字母/数字/._-）",
                self.id
            )));
        }
        if self.name.trim().is_empty() || self.name.len() > 64 {
            return Err(MiaoError::InvalidArgs("插件 name 需为 1~64 字符".into()));
        }
        if self.api_version != "1.0" {
            return Err(MiaoError::InvalidArgs(format!(
                "不支持的插件 apiVersion: {:?}",
                self.api_version
            )));
        }
        if self.activation_events.is_empty() {
            return Err(MiaoError::InvalidArgs(
                "activationEvents 至少包含一项".into(),
            ));
        }
        validate_safe_rel_path(&self.main)?;

        let mut seen = HashSet::new();
        for perm in &self.permissions {
            if !KNOWN_PERMISSIONS.contains(&perm.as_str()) {
                return Err(MiaoError::InvalidArgs(format!(
                    "插件 {} 声明了未知权限: {perm}",
                    self.id
                )));
            }
            if !seen.insert(perm.as_str()) {
                return Err(MiaoError::InvalidArgs(format!(
                    "插件 {} 重复声明权限: {perm}",
                    self.id
                )));
            }
        }
        Ok(())
    }

    /// 权限判定（自动兼容 `meta:write` 与 `metadata:write` 同义名）。
    pub fn has_permission(&self, required: &str) -> bool {
        if required == "meta:write" || required == "metadata:write" {
            return self
                .permissions
                .iter()
                .any(|p| p == "meta:write" || p == "metadata:write");
        }
        self.permissions.iter().any(|p| p == required)
    }
}

fn is_valid_plugin_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() < 3 || bytes.len() > 64 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

fn validate_safe_rel_path(rel: &str) -> MiaoResult<()> {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        return Err(MiaoError::InvalidArgs("插件 main 入口不能为空".into()));
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        return Err(MiaoError::InvalidArgs(format!(
            "插件 main 不允许使用绝对路径: {rel}"
        )));
    }
    for comp in p.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            _ => {
                return Err(MiaoError::InvalidArgs(format!(
                    "插件 main 存在路径穿越风险: {rel}"
                )));
            }
        }
    }
    Ok(())
}

/// 从指定目录加载单个插件清单并解析可执行 Sidecar 路径。
pub fn load_plugin_dir(
    plugin_dir: &Path,
    extra_bin_dirs: &[PathBuf],
    official: bool,
) -> MiaoResult<DiscoveredPlugin> {
    let manifest_path = plugin_dir.join("manifest.json");
    let raw = fs::read_to_string(&manifest_path)
        .map_err(|e| MiaoError::InvalidArgs(format!("读取 {} 失败: {e}", manifest_path.display())))?;
    let manifest: PluginManifest = serde_json::from_str(&raw)
        .map_err(|e| MiaoError::InvalidArgs(format!("解析 {} 失败: {e}", manifest_path.display())))?;
    manifest.validate()?;

    let entry_exe = resolve_entry_exe(plugin_dir, &manifest.main, extra_bin_dirs);
    Ok(DiscoveredPlugin {
        manifest,
        plugin_dir: plugin_dir.to_path_buf(),
        entry_exe,
        official,
    })
}

/// 扫描多个插件根目录（如 `plugins-official/` 与用户插件目录），按 `id` 去重返回已发现插件列表。
pub fn discover_plugins(
    roots: &[(PathBuf, bool)],
    extra_bin_dirs: &[PathBuf],
) -> Vec<DiscoveredPlugin> {
    let mut seen_ids = HashSet::new();
    let mut out = Vec::new();
    for (root, official) in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut subdirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir() && p.join("manifest.json").is_file())
            .collect();
        subdirs.sort();

        for dir in subdirs {
            if let Ok(plugin) = load_plugin_dir(&dir, extra_bin_dirs, *official) {
                if seen_ids.insert(plugin.manifest.id.clone()) {
                    out.push(plugin);
                }
            }
        }
    }
    out
}

fn resolve_entry_exe(plugin_dir: &Path, main: &str, extra_bin_dirs: &[PathBuf]) -> Option<PathBuf> {
    let direct = plugin_dir.join(main);
    if direct.is_file() {
        return Some(direct);
    }
    #[cfg(windows)]
    {
        if !main.to_ascii_lowercase().ends_with(".exe") {
            let with_exe = plugin_dir.join(format!("{main}.exe"));
            if with_exe.is_file() {
                return Some(with_exe);
            }
        }
    }
    // 仅允许单段可执行文件名回退至宿主可执行目录/开发 target 目录（如官方共享 sidecar 二进制）
    let p = Path::new(main);
    if p.components().count() == 1 {
        let file_name = p.file_name()?.to_string_lossy();
        for dir in extra_bin_dirs {
            let cand = dir.join(file_name.as_ref());
            if cand.is_file() {
                return Some(cand);
            }
            #[cfg(windows)]
            {
                if !file_name.to_ascii_lowercase().ends_with(".exe") {
                    let cand_exe = dir.join(format!("{file_name}.exe"));
                    if cand_exe.is_file() {
                        return Some(cand_exe);
                    }
                }
            }
        }
    }
    None
}
