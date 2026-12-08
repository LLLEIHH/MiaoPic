//! 插件清单（`manifest.json`）解析、权限矩阵校验与目录发现（v3 完整版）。
//!
//! 延续 API v1.0 声明式契约，支持 Native / Python / Node.js 多运行时 Sidecar 入口、
//! 声明式插件配置（`settings`）、Omni-Bar 扩展检索字段（`searchFields`）与自定义元数据标签（`metaLabels`）。

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{MiaoError, MiaoResult};

use super::rpc_dispatch::HOST_APP_VERSION;
use super::runtime::{resolve_plugin_entry, PluginRuntime};
use super::zip_reader::is_windows_reserved_name;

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

/// 已知动作挂载位置。
pub const KNOWN_PLACEMENTS: &[&str] = &[
    "inspector",
    "contextMenu",
    "multiSelectBar",
    "commandPalette",
    "previewBar",
];

/// 保留的内置 Omni-Bar 字段前缀，插件 `searchFields` 不得覆盖。
const RESERVED_SEARCH_FIELDS: &[&str] = &[
    "W", "H", "R", "S", "F", "T", "C", "D", "HDR", "META",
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

/// 动作执行前声明式交互表单输入项（宿主自动渲染 Monolith Glass 参数弹窗并注入 `options`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginActionInputContrib {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// 支持 `"select" | "number" | "boolean" | "string" | "folder" | "saveFile"`
    #[serde(rename = "type")]
    pub value_type: String,
    #[serde(default)]
    pub default: Value,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub option_labels: BTreeMap<String, String>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub step: Option<f64>,
    /// 条件可见：当所列字段当前值命中数组内任一项时才显示该输入项
    #[serde(default)]
    pub visible_when: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub required: bool,
}

/// 高危选项二次确认规则：当某输入项等于指定值时，宿主强制弹出二次确认并在确认后注入 `confirmKey: true`。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginActionConfirmRule {
    pub field: String,
    pub equals: String,
    pub title: String,
    #[serde(default)]
    pub message: String,
    #[serde(default = "default_confirm_button")]
    pub confirm_button: String,
    #[serde(default = "default_confirm_key")]
    pub confirm_key: String,
}

fn default_confirm_button() -> String {
    "确认继续".to_string()
}

fn default_confirm_key() -> String {
    "confirmed".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginActionContrib {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    pub placements: Vec<String>,
    #[serde(default)]
    pub when_extensions: Vec<String>,
    #[serde(default)]
    pub selection: Option<String>,
    #[serde(default)]
    pub shortcut: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub inputs: Vec<PluginActionInputContrib>,
    #[serde(default)]
    pub confirm_when: Option<PluginActionConfirmRule>,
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

/// 声明式插件设置项定义（在「插件管理」卡片内自动渲染并持久化到 `plugin_kv`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSettingContrib {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// 支持 `"string" | "secret" | "number" | "boolean" | "select"`
    #[serde(rename = "type")]
    pub value_type: String,
    #[serde(default)]
    pub default: Value,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
}

/// Omni-Bar 自定义检索字段定义（映射至 `plugin_asset_meta.meta_key`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSearchFieldContrib {
    pub field_key: String,
    pub label: String,
    pub meta_key: String,
    /// `"string"` 或 `"number"`
    pub value_type: String,
    pub supported_ops: Vec<String>,
    #[serde(default)]
    pub hint: Option<String>,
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
    #[serde(default)]
    pub settings: Vec<PluginSettingContrib>,
    #[serde(default)]
    pub search_fields: Vec<PluginSearchFieldContrib>,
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
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub repository: Option<String>,
    pub api_version: String,
    pub min_app_version: String,
    pub main: String,
    /// 可选显式运行时类型（省略时根据 `main` 后缀自动推断）
    #[serde(default)]
    pub runtime: Option<PluginRuntime>,
    /// 可选附加启动参数（在 `--plugin <id>` 之前传入）
    #[serde(default)]
    pub args: Vec<String>,
    /// 默认动作超时上限（毫秒，范围 1000..=120000）
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// 检查器扩展元数据键名 → 中文/可读显示标题映射表
    #[serde(default)]
    pub meta_labels: BTreeMap<String, String>,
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
    pub runtime: PluginRuntime,
    /// 主入口文件路径（原生二进制或脚本路径）
    pub entry_file: Option<PathBuf>,
    /// 可实际拉起的执行程序路径（若入口与运行时均就绪则为 `Some`）
    pub entry_exe: Option<PathBuf>,
    /// 解释器前置参数（如 Python `-u`）
    pub launch_prefix_args: Vec<String>,
    /// 未就绪时的诊断错误（例如缺少 Python 解释器或缺失入口文件）
    pub entry_error: Option<String>,
    pub official: bool,
}

impl PluginManifest {
    /// 校验清单合法性（ID、版本、API 版本、权限、入口路径、动作/设置/搜索字段）。
    pub fn validate(&self) -> MiaoResult<()> {
        if !is_valid_plugin_id(&self.id) {
            return Err(MiaoError::InvalidArgs(format!(
                "非法插件 id {:?}（需为 3~64 位小写字母/数字/._-，且以字母或数字开头）",
                self.id
            )));
        }
        if self.name.trim().is_empty() || self.name.chars().count() > 64 {
            return Err(MiaoError::InvalidArgs("插件 name 需为 1~64 字符".into()));
        }
        if !is_valid_semver(&self.version) {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {} 的 version {:?} 不符合 SemVer 格式（如 1.0.0）",
                self.id, self.version
            )));
        }
        if self.api_version != "1.0" {
            return Err(MiaoError::InvalidArgs(format!(
                "不支持的插件 apiVersion: {:?}（当前宿主支持 \"1.0\"）",
                self.api_version
            )));
        }
        validate_min_app_version(&self.id, &self.min_app_version)?;
        if self.activation_events.is_empty() {
            return Err(MiaoError::InvalidArgs("activationEvents 至少包含一项".into()));
        }
        validate_safe_rel_path(&self.main)?;
        validate_permissions(&self.id, &self.permissions)?;
        validate_actions(&self.id, &self.contributes.actions)?;
        validate_settings(&self.id, &self.contributes.settings)?;
        if !self.contributes.search_fields.is_empty() && !self.has_permission("search:extend") {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {} 声明了 contributes.searchFields，但缺少必需权限 \"search:extend\"",
                self.id
            )));
        }
        validate_search_fields(&self.id, &self.contributes.search_fields)?;
        for panel in &self.contributes.inspector_panels {
            if let Some(entry) = panel.entry.as_deref() {
                validate_safe_rel_path_field("inspectorPanels[].entry", entry)?;
            }
        }
        for fmt in &self.contributes.formats {
            if let Some(entry) = fmt.preview_entry.as_deref() {
                validate_safe_rel_path_field("formats[].previewEntry", entry)?;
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

    /// 构造带默认值的插件设置对象。
    pub fn default_settings_map(&self) -> serde_json::Map<String, Value> {
        let mut map = serde_json::Map::new();
        for s in &self.contributes.settings {
            map.insert(s.key.clone(), s.default.clone());
        }
        map
    }
}

pub fn is_valid_plugin_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() < 3 || bytes.len() > 64 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    if id.ends_with('.') || id.contains("..") || is_windows_reserved_name(id) {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

fn parse_semver_tuple(v: &str) -> Option<(u64, u64, u64)> {
    let core = v.split('-').next()?.split('+').next()?;
    let mut it = core.split('.');
    let major = it.next()?;
    let minor = it.next()?;
    let patch = it.next()?;
    if it.next().is_some() {
        return None;
    }
    let parse_num = |s: &str| -> Option<u64> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse::<u64>().ok()
    };
    Some((parse_num(major)?, parse_num(minor)?, parse_num(patch)?))
}

fn is_valid_semver(v: &str) -> bool {
    parse_semver_tuple(v).is_some()
}

fn validate_min_app_version(plugin_id: &str, raw: &str) -> MiaoResult<()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(MiaoError::InvalidArgs("minAppVersion 不能为空".into()));
    }
    let ver_str = trimmed
        .strip_prefix(">=")
        .or_else(|| trimmed.strip_prefix('^'))
        .or_else(|| trimmed.strip_prefix('~'))
        .unwrap_or(trimmed)
        .trim();
    let req = parse_semver_tuple(ver_str).ok_or_else(|| {
        MiaoError::InvalidArgs(format!(
            "插件 {plugin_id} 的 minAppVersion {raw:?} 格式非法（需为 SemVer，如 >=3.0.0）"
        ))
    })?;
    let host = parse_semver_tuple(HOST_APP_VERSION).unwrap_or((3, 0, 0));
    if req > host {
        return Err(MiaoError::InvalidArgs(format!(
            "插件 {plugin_id} 要求应用版本 {raw}，当前宿主版本为 {HOST_APP_VERSION}"
        )));
    }
    Ok(())
}

pub(crate) fn validate_safe_rel_path(rel: &str) -> MiaoResult<()> {
    validate_safe_rel_path_field("main", rel)
}

fn validate_safe_rel_path_field(field: &str, rel: &str) -> MiaoResult<()> {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        return Err(MiaoError::InvalidArgs(format!("插件 {field} 路径不能为空")));
    }
    if trimmed.contains('\0') || trimmed.contains(':') || trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(MiaoError::InvalidArgs(format!(
            "插件 {field} 不允许使用绝对路径或非法字符: {rel}"
        )));
    }
    let normalized = trimmed.replace('\\', "/");
    let mut seg_count = 0usize;
    for seg in normalized.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {field} 存在路径穿越风险: {rel}"
            )));
        }
        if seg.ends_with('.') || seg.ends_with(' ') || is_windows_reserved_name(seg) {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {field} 包含 Windows 保留设备名或非法尾随字符: {rel}"
            )));
        }
        seg_count += 1;
        if seg_count > 32 {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {field} 路径深度超限: {rel}"
            )));
        }
    }
    if seg_count == 0 {
        return Err(MiaoError::InvalidArgs(format!("插件 {field} 路径不能为空")));
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        return Err(MiaoError::InvalidArgs(format!(
            "插件 {field} 不允许使用绝对路径: {rel}"
        )));
    }
    for comp in p.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            _ => {
                return Err(MiaoError::InvalidArgs(format!(
                    "插件 {field} 存在路径穿越风险: {rel}"
                )));
            }
        }
    }
    Ok(())
}

fn validate_permissions(plugin_id: &str, perms: &[String]) -> MiaoResult<()> {
    let mut seen = HashSet::new();
    for perm in perms {
        if !KNOWN_PERMISSIONS.contains(&perm.as_str()) {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 声明了未知权限: {perm}"
            )));
        }
        if !seen.insert(perm.as_str()) {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 重复声明权限: {perm}"
            )));
        }
    }
    Ok(())
}

fn validate_actions(plugin_id: &str, actions: &[PluginActionContrib]) -> MiaoResult<()> {
    let mut seen = HashSet::new();
    for act in actions {
        if act.id.trim().is_empty() || act.title.trim().is_empty() {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 的 action 缺少 id 或 title"
            )));
        }
        if !seen.insert(act.id.as_str()) {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 重复声明动作 id: {}",
                act.id
            )));
        }
        if act.placements.is_empty() {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 的动作 {} 至少需要一个 placement",
                act.id
            )));
        }
        for pl in &act.placements {
            if !KNOWN_PLACEMENTS.contains(&pl.as_str()) {
                return Err(MiaoError::InvalidArgs(format!(
                    "插件 {plugin_id} 的动作 {} 使用了未知挂载点: {pl}",
                    act.id
                )));
            }
        }
        if let Some(sel) = act.selection.as_deref() {
            if !matches!(sel, "single" | "multiple" | "any" | "none") {
                return Err(MiaoError::InvalidArgs(format!(
                    "插件 {plugin_id} 的动作 {} 使用了无效 selection: {sel}",
                    act.id
                )));
            }
        }
        validate_action_inputs(plugin_id, &act.id, &act.inputs)?;
        if let Some(rule) = &act.confirm_when {
            if rule.field.trim().is_empty()
                || rule.equals.trim().is_empty()
                || rule.title.trim().is_empty()
                || rule.confirm_key.trim().is_empty()
            {
                return Err(MiaoError::InvalidArgs(format!(
                    "插件 {plugin_id} 的动作 {} 的 confirmWhen 缺少必填字段",
                    act.id
                )));
            }
        }
    }
    Ok(())
}

fn validate_action_inputs(
    plugin_id: &str,
    action_id: &str,
    inputs: &[PluginActionInputContrib],
) -> MiaoResult<()> {
    let mut seen = HashSet::new();
    for inp in inputs {
        if inp.key.trim().is_empty() || inp.title.trim().is_empty() {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 的动作 {action_id} 存在缺少 key 或 title 的输入项"
            )));
        }
        if !seen.insert(inp.key.as_str()) {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 的动作 {action_id} 重复声明输入项: {}",
                inp.key
            )));
        }
        if !matches!(
            inp.value_type.as_str(),
            "select" | "number" | "boolean" | "string" | "folder" | "saveFile"
        ) {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 的动作 {action_id} 输入项 {} 类型不支持: {}",
                inp.key, inp.value_type
            )));
        }
        if inp.value_type == "select" && inp.options.is_empty() {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 的动作 {action_id} 下拉输入项 {} 必须提供 options",
                inp.key
            )));
        }
    }
    Ok(())
}

fn validate_settings(plugin_id: &str, settings: &[PluginSettingContrib]) -> MiaoResult<()> {
    let mut seen = HashSet::new();
    for s in settings {
        if s.key.trim().is_empty() || s.title.trim().is_empty() {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 的 setting 缺少 key 或 title"
            )));
        }
        if !seen.insert(s.key.as_str()) {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 重复声明设置项: {}",
                s.key
            )));
        }
        if !matches!(
            s.value_type.as_str(),
            "string" | "secret" | "number" | "boolean" | "select"
        ) {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 的设置项 {} 类型不支持: {}",
                s.key, s.value_type
            )));
        }
        if s.value_type == "select" && s.options.is_empty() {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 的下拉设置项 {} 必须提供 options",
                s.key
            )));
        }
    }
    Ok(())
}

fn validate_search_fields(plugin_id: &str, fields: &[PluginSearchFieldContrib]) -> MiaoResult<()> {
    let mut seen = HashSet::new();
    for f in fields {
        let key = f.field_key.trim();
        let valid_chars = !key.is_empty()
            && key.len() <= 16
            && key.as_bytes()[0].is_ascii_alphabetic()
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if !valid_chars {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 的 searchField {:?} 格式非法（需 1~16 位字母开头 ASCII 标识）",
                f.field_key
            )));
        }
        let upper = key.to_ascii_uppercase();
        if RESERVED_SEARCH_FIELDS.contains(&upper.as_str()) {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 的 searchField {upper} 与内置字段冲突"
            )));
        }
        if !seen.insert(upper) {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 重复声明 searchField: {}",
                f.field_key
            )));
        }
        if f.meta_key.trim().is_empty() {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 的 searchField {} 缺少 metaKey",
                f.field_key
            )));
        }
        if !matches!(f.value_type.as_str(), "string" | "number") {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 的 searchField {} 的 valueType 必须为 string 或 number",
                f.field_key
            )));
        }
        if f.supported_ops.is_empty()
            || !f
                .supported_ops
                .iter()
                .all(|op| matches!(op.as_str(), "=" | "+" | "-" | "~" | "!"))
        {
            return Err(MiaoError::InvalidArgs(format!(
                "插件 {plugin_id} 的 searchField {} 包含非法 supportedOps",
                f.field_key
            )));
        }
    }
    Ok(())
}

/// 从指定目录加载单个插件清单并解析运行时与入口路径。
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

    // 仅官方内置插件允许向宿主 extra_bin_dirs 回退复用共享 sidecar，第三方插件严禁逃逸插件目录
    let resolved = resolve_plugin_entry(
        plugin_dir,
        &manifest.main,
        manifest.runtime,
        extra_bin_dirs,
        official,
    );
    Ok(DiscoveredPlugin {
        manifest,
        plugin_dir: plugin_dir.to_path_buf(),
        runtime: resolved.runtime,
        entry_file: resolved.entry_file,
        entry_exe: resolved.launch_exe,
        launch_prefix_args: resolved.launch_prefix_args,
        entry_error: resolved.error,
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
