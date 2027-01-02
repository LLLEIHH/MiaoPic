//! MiaoPic 内置插件商店后端（严格锁定 `LLLEIHH/MiaoPic-Plugins`）。
//!
//! 职责与安全边界：
//! 1. 拉取并校验静态索引 `registry.json`（复用 WinHTTP、系统代理与国内 GitHub 镜像自动回退），
//!    并原子写入本地缓存以支持弱网/离线降级；
//! 2. 严格锁定下载源：仅允许从 `https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/<tag>/*.mplugin`
//!    下载 Sidecar 插件包，彻底拦截其他仓库、非 HTTPS、路径穿越与任意后缀文件；
//! 3. 强校验门禁：所有商店插件包必须携带 64 位 SHA-256，下载后依次校验字节数、ZIP 魔数、SHA-256，
//!    并调用 `inspect_plugin_source` 核对包内真实 `manifest.json` 的 ID/版本/权限与商店目录完全一致，
//!    最终委托现有 `install_plugin` 完成 `.staging` 原子安装与回滚保护。

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::{c_void, CString};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::RwLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use miaopic_ai::http::{download_to_file, send_request, HttpRequest};
use miaopic_core::error::{MiaoError, MiaoResult};
use miaopic_core::plugin::rpc_dispatch::HOST_APP_VERSION;
#[cfg(test)]
use miaopic_core::plugin::PluginInstallReport;
use miaopic_core::plugin::{
    discover_plugins, inspect_plugin_source, install_plugin, is_valid_plugin_id,
    PluginPackagePreview, KNOWN_PERMISSIONS,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{json_ok, parse_req};
use crate::runtime::MiaoFfiEventCallback;
use crate::update_ops::{
    build_download_candidates, normalize_sha256_hex, SemVer, UpdateSourceMode,
};

pub const PLUGIN_STORE_OWNER: &str = "LLLEIHH";
pub const PLUGIN_STORE_REPO_NAME: &str = "MiaoPic-Plugins";
pub const PLUGIN_STORE_REPO: &str = "LLLEIHH/MiaoPic-Plugins";
pub const PLUGIN_STORE_REPO_URL: &str = "https://github.com/LLLEIHH/MiaoPic-Plugins";
pub const PLUGIN_STORE_REGISTRY_URL: &str =
    "https://raw.githubusercontent.com/LLLEIHH/MiaoPic-Plugins/main/registry.json";

/// 静态索引 `registry.json` 最大允许体积（4 MiB），防止异常镜像返回大文件撑爆内存。
const MAX_REGISTRY_BYTES: usize = 4 * 1024 * 1024;
/// 单个 Sidecar `.mplugin` 下载体积上限（128 MiB，与安全 ZIP 解压上限对齐）。
const MAX_PLUGIN_PACKAGE_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone, Copy)]
struct StoreProgressTarget {
    func: extern "C" fn(
        event_type: *const std::ffi::c_char,
        payload_json: *const std::ffi::c_char,
        user_data: *mut c_void,
    ),
    user_data: usize,
}

static STORE_PROGRESS_TARGET: RwLock<Option<StoreProgressTarget>> = RwLock::new(None);
static STORE_DOWNLOAD_CANCEL: AtomicBool = AtomicBool::new(false);
static STORE_DOWNLOAD_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_progress_listener(event_cb: MiaoFfiEventCallback, event_user_data: usize) {
    let mut guard = STORE_PROGRESS_TARGET.write().unwrap_or_else(|p| p.into_inner());
    *guard = event_cb.map(|func| StoreProgressTarget { func, user_data: event_user_data });
}

fn emit_store_progress(
    plugin_id: &str,
    stage: &str,
    downloaded_bytes: u64,
    total_bytes: u64,
    source: &str,
) {
    let target = {
        let guard = STORE_PROGRESS_TARGET.read().unwrap_or_else(|p| p.into_inner());
        guard.as_ref().map(|t| (t.func, t.user_data))
    };
    let Some((func, ud)) = target else {
        return;
    };
    let Ok(ev_c) = CString::new("plugin_store.download_progress") else {
        return;
    };
    let Ok(pay_str) = serde_json::to_string(&json!({
        "pluginId": plugin_id,
        "stage": stage,
        "downloadedBytes": downloaded_bytes,
        "totalBytes": total_bytes,
        "source": source,
    })) else {
        return;
    };
    let Ok(pay_c) = CString::new(pay_str) else {
        return;
    };
    func(ev_c.as_ptr(), pay_c.as_ptr(), ud as *mut c_void);
}

pub(crate) fn cancel_download() -> bool {
    STORE_DOWNLOAD_CANCEL.store(true, AtomicOrdering::SeqCst);
    STORE_DOWNLOAD_ACTIVE.load(AtomicOrdering::SeqCst)
}

struct ActiveStoreDownloadGuard;
impl Drop for ActiveStoreDownloadGuard {
    fn drop(&mut self) {
        STORE_DOWNLOAD_ACTIVE.store(false, AtomicOrdering::SeqCst);
    }
}

struct TempFileGuard(Option<PathBuf>);
impl TempFileGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = fs::remove_file(p);
        }
    }
}

pub(crate) fn current_platform_key() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "win-x64"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "win-arm64"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "macos-arm64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "macos-x64"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x64"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "linux-arm64"
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
    )))]
    {
        "unknown"
    }
}

/// 严格校验插件包下载 URL：仅允许 `https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/<tag>/<file>.mplugin`。
pub(crate) fn validate_store_package_url(raw: &str) -> MiaoResult<String> {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return Err(MiaoError::InvalidArgs(
            "插件商店仅允许通过 HTTPS 下载插件包".into(),
        ));
    };
    if trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('\\')
        || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f)
    {
        return Err(MiaoError::InvalidArgs(
            "插件包下载地址包含非法字符、查询参数或空白".into(),
        ));
    }

    let Some((authority, path_rest)) = rest.split_once('/') else {
        return Err(MiaoError::InvalidArgs("插件包下载地址缺少路径段".into()));
    };
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains('[')
        || authority.contains(']')
    {
        return Err(MiaoError::InvalidArgs(
            "插件包下载地址主机段格式非法".into(),
        ));
    }

    let host_part = if let Some((h, port_str)) = authority.split_once(':') {
        if port_str != "443" {
            return Err(MiaoError::InvalidArgs(
                "插件包下载地址仅允许默认 HTTPS 端口 443".into(),
            ));
        }
        h
    } else {
        authority
    };
    let host = host_part.trim_end_matches('.').to_ascii_lowercase();
    if host != "github.com" {
        return Err(MiaoError::InvalidArgs(format!(
            "安全拦截：仅允许从 {PLUGIN_STORE_REPO} 的 GitHub Releases 下载插件包（已拒绝主机 {host}）"
        )));
    }

    let segments: Vec<&str> = path_rest.split('/').collect();
    if segments.len() != 6 {
        return Err(MiaoError::InvalidArgs(format!(
            "安全拦截：插件包路径必须位于 https://github.com/{PLUGIN_STORE_REPO}/releases/download/<tag>/<file>.mplugin"
        )));
    }
    if !segments[0].eq_ignore_ascii_case(PLUGIN_STORE_OWNER)
        || !segments[1].eq_ignore_ascii_case(PLUGIN_STORE_REPO_NAME)
        || segments[2] != "releases"
        || segments[3] != "download"
    {
        return Err(MiaoError::InvalidArgs(format!(
            "安全拦截：插件包下载地址必须严格指向仓库 {PLUGIN_STORE_REPO} 的 Releases"
        )));
    }

    for seg in [segments[4], segments[5]] {
        let lower = seg.to_ascii_lowercase();
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.contains("..")
            || lower.contains("%2e")
            || lower.contains("%2f")
            || lower.contains("%5c")
        {
            return Err(MiaoError::InvalidArgs(
                "插件包下载地址包含非法路径段".into(),
            ));
        }
    }

    if !segments[5].to_ascii_lowercase().ends_with(".mplugin") {
        return Err(MiaoError::InvalidArgs(
            "安全拦截：插件商店仅允许下载 .mplugin 格式的 Sidecar 插件包".into(),
        ));
    }

    Ok(trimmed.to_string())
}

fn validate_optional_http_url(raw: &str) -> String {
    let t = raw.trim();
    if t.starts_with("https://") && !t.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        t.to_string()
    } else {
        String::new()
    }
}

fn check_min_app_version_compat(raw: &str, host_ver: &str) -> (bool, String) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (true, String::new());
    }
    let ver_str = trimmed
        .strip_prefix(">=")
        .or_else(|| trimmed.strip_prefix('^'))
        .or_else(|| trimmed.strip_prefix('~'))
        .unwrap_or(trimmed)
        .trim();
    let Some(req) = SemVer::parse(ver_str) else {
        return (false, format!("插件声明的最低版本格式非法（{raw}）"));
    };
    let host = SemVer::parse(host_ver).unwrap_or(SemVer {
        major: 1,
        minor: 0,
        patch: 0,
        prerelease: None,
    });
    if req <= host {
        (true, String::new())
    } else {
        (
            false,
            format!(
                "需要 MiaoPic v{} 及以上（当前 v{}）",
                req.normalized_string(),
                host.normalized_string()
            ),
        )
    }
}

fn default_sidecar_kind() -> String {
    "sidecar".to_string()
}

fn default_api_version() -> String {
    "1.0".to_string()
}

fn default_runtime() -> String {
    "native".to_string()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStorePackage {
    url: String,
    sha256: String,
    #[serde(default)]
    size: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStoreRelease {
    version: String,
    #[serde(default)]
    published_at: String,
    #[serde(default)]
    changelog: String,
    #[serde(default)]
    packages: BTreeMap<String, RawStorePackage>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStorePlugin {
    id: String,
    name: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    official: bool,
    #[serde(default = "default_sidecar_kind")]
    kind: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    icon: String,
    #[serde(default = "default_runtime")]
    runtime: String,
    #[serde(default)]
    license: String,
    #[serde(default)]
    homepage: String,
    #[serde(default)]
    repository: String,
    #[serde(default = "default_api_version")]
    api_version: String,
    #[serde(default)]
    min_app_version: String,
    #[serde(default)]
    permissions: Vec<String>,
    latest: RawStoreRelease,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStoreRegistry {
    schema_version: u32,
    #[serde(default)]
    updated_at: String,
    #[serde(default)]
    plugins: Vec<RawStorePlugin>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResolvedStorePlugin {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub description: String,
    pub author: String,
    pub official: bool,
    pub kind: String,
    pub category: String,
    pub tags: Vec<String>,
    pub icon: String,
    pub runtime: String,
    pub license: String,
    pub homepage: String,
    pub repository: String,
    pub api_version: String,
    pub min_app_version: String,
    pub permissions: Vec<String>,
    pub version: String,
    pub published_at: String,
    pub changelog: String,
    pub package_url: String,
    pub package_sha256: String,
    pub package_size: u64,
    pub compatible: bool,
    pub incompatibility_reason: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StoreCatalogPayload {
    pub repo: String,
    pub repo_url: String,
    pub host_app_version: String,
    pub platform: String,
    pub updated_at: String,
    pub used_source: String,
    pub has_cache: bool,
    pub from_cache: bool,
    pub stale_warning: String,
    pub skipped_count: usize,
    pub plugins: Vec<ResolvedStorePlugin>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoreCacheEnvelope {
    saved_at_unix_secs: u64,
    used_source: String,
    raw_registry_json: String,
}

fn normalize_permissions(raw: &[String]) -> Option<Vec<String>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(raw.len());
    for p in raw {
        let trimmed = p.trim();
        if !KNOWN_PERMISSIONS.contains(&trimmed) {
            return None;
        }
        if seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    Some(out)
}

fn canonical_perm_set(perms: &[String]) -> BTreeSet<String> {
    perms.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// 解析并校验 `registry.json`，按当前平台与宿主版本生成商店条目；
/// 任何非法 ID、非法权限、外部非锁定仓库 URL 或缺少合法 SHA-256 的条目都会被安全跳过。
pub(crate) fn parse_and_filter_registry(
    raw_json: &str,
    platform_key: &str,
    host_app_version: &str,
) -> MiaoResult<(String, Vec<ResolvedStorePlugin>, usize)> {
    if raw_json.len() > MAX_REGISTRY_BYTES {
        return Err(MiaoError::InvalidArgs("插件商店索引文件体积超过上限".into()));
    }
    let doc: RawStoreRegistry = serde_json::from_str(raw_json)
        .map_err(|e| MiaoError::InvalidArgs(format!("插件商店索引 JSON 解析失败: {e}")))?;
    if doc.schema_version != 1 {
        return Err(MiaoError::InvalidArgs(format!(
            "不支持的插件商店索引格式版本: schemaVersion={}（当前仅支持 1）",
            doc.schema_version
        )));
    }

    let mut plugins = Vec::with_capacity(doc.plugins.len());
    let mut seen_ids = HashSet::new();
    let mut skipped_count = 0usize;

    for raw in doc.plugins {
        let kind = raw.kind.trim().to_ascii_lowercase();
        if !kind.is_empty() && kind != "sidecar" && kind != "native-library" {
            // 预留未来扩展类型（如 l3-codec），当前阶段静默跳过且不报错
            skipped_count += 1;
            continue;
        }
        let id = raw.id.trim().to_string();
        let name = raw.name.trim().to_string();
        if !is_valid_plugin_id(&id)
            || name.is_empty()
            || name.chars().count() > 64
            || !seen_ids.insert(id.clone())
        {
            skipped_count += 1;
            continue;
        }
        let Some(permissions) = normalize_permissions(&raw.permissions) else {
            skipped_count += 1;
            continue;
        };
        let Some(ver) = SemVer::parse(&raw.latest.version) else {
            skipped_count += 1;
            continue;
        };
        let version = ver.normalized_string();

        let matched_pkg = raw
            .latest
            .packages
            .get(platform_key)
            .or_else(|| raw.latest.packages.get("any"));

        let (package_url, package_sha256, package_size, pkg_reason) = match matched_pkg {
            Some(pkg) => {
                let Ok(valid_url) = validate_store_package_url(&pkg.url) else {
                    skipped_count += 1;
                    continue;
                };
                let Some(valid_sha) = normalize_sha256_hex(&pkg.sha256) else {
                    skipped_count += 1;
                    continue;
                };
                if pkg.size > MAX_PLUGIN_PACKAGE_BYTES {
                    skipped_count += 1;
                    continue;
                }
                (valid_url, valid_sha, pkg.size, String::new())
            }
            None => {
                // 没有适配当前平台的包时，仍要求该条目至少含有一个合法受信任的平台包
                let has_any_valid = raw.latest.packages.values().any(|p| {
                    validate_store_package_url(&p.url).is_ok()
                        && normalize_sha256_hex(&p.sha256).is_some()
                });
                if !has_any_valid {
                    skipped_count += 1;
                    continue;
                }
                (
                    String::new(),
                    String::new(),
                    0,
                    format!("暂未提供适配当前平台（{platform_key}）的安装包"),
                )
            }
        };

        let api_version = raw.api_version.trim().to_string();
        let (compatible, incompatibility_reason) = if !pkg_reason.is_empty() {
            (false, pkg_reason)
        } else if api_version != "1.0" {
            (false, format!("插件 API 版本 {api_version} 不兼容当前宿主（1.0）"))
        } else {
            check_min_app_version_compat(&raw.min_app_version, host_app_version)
        };

        let summary = if raw.summary.trim().is_empty() {
            raw.description.trim().to_string()
        } else {
            raw.summary.trim().to_string()
        };
        let description = if raw.description.trim().is_empty() {
            summary.clone()
        } else {
            raw.description.trim().to_string()
        };
        let runtime = match raw.runtime.trim().to_ascii_lowercase().as_str() {
            "python" => "python",
            "node" | "nodejs" => "node",
            "native-library" => "native-library",
            _ => "native",
        }
        .to_string();
        let resolved_kind = if kind == "native-library" || runtime == "native-library" {
            "native-library".to_string()
        } else {
            "sidecar".to_string()
        };

        plugins.push(ResolvedStorePlugin {
            id,
            name,
            summary,
            description,
            author: raw.author.trim().to_string(),
            official: raw.official,
            kind: resolved_kind,
            category: raw.category.trim().to_ascii_lowercase(),
            tags: raw
                .tags
                .into_iter()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .take(8)
                .collect(),
            icon: raw.icon.trim().to_string(),
            runtime,
            license: raw.license.trim().to_string(),
            homepage: validate_optional_http_url(&raw.homepage),
            repository: validate_optional_http_url(&raw.repository),
            api_version,
            min_app_version: raw.min_app_version.trim().to_string(),
            permissions,
            version,
            published_at: raw.latest.published_at.trim().to_string(),
            changelog: raw.latest.changelog.trim().to_string(),
            package_url,
            package_sha256,
            package_size,
            compatible,
            incompatibility_reason,
        });
    }

    Ok((doc.updated_at.trim().to_string(), plugins, skipped_count))
}

fn read_cache_envelope(cache_path: &Path) -> Option<StoreCacheEnvelope> {
    let text = fs::read_to_string(cache_path).ok()?;
    serde_json::from_str::<StoreCacheEnvelope>(&text).ok()
}

fn write_cache_envelope(cache_path: &Path, used_source: &str, raw_registry_json: &str) {
    if let Some(parent) = cache_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let env = StoreCacheEnvelope {
        saved_at_unix_secs: now_secs,
        used_source: used_source.to_string(),
        raw_registry_json: raw_registry_json.to_string(),
    };
    let Ok(bytes) = serde_json::to_vec(&env) else {
        return;
    };
    let tmp = cache_path.with_extension("json.tmp");
    if fs::write(&tmp, bytes).is_ok() {
        let _ = fs::remove_file(cache_path);
        let _ = fs::rename(&tmp, cache_path);
    }
}

fn fetch_registry_text_from_network(mode: UpdateSourceMode) -> MiaoResult<(String, String)> {
    let candidates = build_download_candidates(PLUGIN_STORE_REGISTRY_URL, mode);
    let mut saw_404 = false;
    let mut last_err: Option<MiaoError> = None;

    for (src_label, url) in candidates {
        let timeout_ms = if src_label == "official" { 15_000 } else { 10_000 };
        let res = send_request(&HttpRequest {
            method: "GET".into(),
            url,
            headers: vec![
                (
                    "User-Agent".into(),
                    concat!("MiaoPic/", env!("CARGO_PKG_VERSION")).into(),
                ),
                ("Accept".into(), "application/json, text/plain;q=0.9".into()),
            ],
            body: None,
            timeout_ms,
        });
        match res {
            Ok(resp) if resp.status == 200 => {
                if resp.body.len() > MAX_REGISTRY_BYTES {
                    last_err = Some(MiaoError::IoPermission(
                        "商店索引体积异常，已尝试切换其他源".into(),
                    ));
                    continue;
                }
                let text = resp.body_text();
                // 快速预检 JSON 合法性，防止镜像返回 HTTP 200 HTML 错误页
                if serde_json::from_str::<RawStoreRegistry>(&text).is_ok() {
                    return Ok((src_label, text));
                }
                last_err = Some(MiaoError::IoPermission(
                    "镜像返回了无效的商店索引内容，正在尝试其他源".into(),
                ));
            }
            Ok(resp) if resp.status == 404 => {
                saw_404 = true;
                last_err = Some(MiaoError::IoPermission(format!(
                    "尚未在 {PLUGIN_STORE_REPO} 仓库找到 main/registry.json，请先上传插件商店索引文件"
                )));
            }
            Ok(resp) => {
                last_err = Some(MiaoError::IoPermission(format!(
                    "拉取插件商店目录失败（HTTP {}）",
                    resp.status
                )));
            }
            Err(err) => {
                last_err = Some(err);
            }
        }
    }

    if saw_404 {
        return Err(MiaoError::IoPermission(format!(
            "尚未在 {PLUGIN_STORE_REPO} 仓库检测到 main/registry.json，请先初始化仓库索引后点击刷新"
        )));
    }
    Err(last_err.unwrap_or_else(|| {
        MiaoError::IoPermission("拉取插件商店目录失败，请检查网络连接或切换下载源后重试".into())
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FetchCatalogReq {
    #[serde(default)]
    source_mode: String,
    #[serde(default)]
    cache_path: String,
    #[serde(default)]
    cache_only: bool,
}

pub(crate) fn plugin_store_fetch_catalog_sync(request_json: &str) -> MiaoFfiResult {
    let req: FetchCatalogReq =
        match parse_req(request_json, "plugin_store_fetch_catalog request_json") {
            Ok(v) => v,
            Err(e) => return e,
        };
    let platform = current_platform_key();
    let cache_path = (!req.cache_path.trim().is_empty()).then(|| PathBuf::from(req.cache_path.trim()));

    if req.cache_only {
        if let Some(cp) = cache_path.as_deref() {
            if let Some(env) = read_cache_envelope(cp) {
                if let Ok((updated_at, plugins, skipped_count)) =
                    parse_and_filter_registry(&env.raw_registry_json, platform, HOST_APP_VERSION)
                {
                    return json_ok(&StoreCatalogPayload {
                        repo: PLUGIN_STORE_REPO.to_string(),
                        repo_url: PLUGIN_STORE_REPO_URL.to_string(),
                        host_app_version: HOST_APP_VERSION.to_string(),
                        platform: platform.to_string(),
                        updated_at,
                        used_source: if env.used_source.is_empty() {
                            "cache".to_string()
                        } else {
                            env.used_source
                        },
                        has_cache: true,
                        from_cache: true,
                        stale_warning: String::new(),
                        skipped_count,
                        plugins,
                    });
                }
            }
        }
        return json_ok(&StoreCatalogPayload {
            repo: PLUGIN_STORE_REPO.to_string(),
            repo_url: PLUGIN_STORE_REPO_URL.to_string(),
            host_app_version: HOST_APP_VERSION.to_string(),
            platform: platform.to_string(),
            updated_at: String::new(),
            used_source: String::new(),
            has_cache: false,
            from_cache: false,
            stale_warning: String::new(),
            skipped_count: 0,
            plugins: Vec::new(),
        });
    }

    let mode = UpdateSourceMode::parse(&req.source_mode);
    match fetch_registry_text_from_network(mode) {
        Ok((used_source, raw_text)) => {
            match parse_and_filter_registry(&raw_text, platform, HOST_APP_VERSION) {
                Ok((updated_at, plugins, skipped_count)) => {
                    if let Some(cp) = cache_path.as_deref() {
                        write_cache_envelope(cp, &used_source, &raw_text);
                    }
                    json_ok(&StoreCatalogPayload {
                        repo: PLUGIN_STORE_REPO.to_string(),
                        repo_url: PLUGIN_STORE_REPO_URL.to_string(),
                        host_app_version: HOST_APP_VERSION.to_string(),
                        platform: platform.to_string(),
                        updated_at,
                        used_source,
                        has_cache: true,
                        from_cache: false,
                        stale_warning: String::new(),
                        skipped_count,
                        plugins,
                    })
                }
                Err(err) => MiaoFfiResult::from_core_error(&err),
            }
        }
        Err(net_err) => {
            // 网络拉取失败时若存在合法缓存则优雅降级，并附带提示文案
            if let Some(cp) = cache_path.as_deref() {
                if let Some(env) = read_cache_envelope(cp) {
                    if let Ok((updated_at, plugins, skipped_count)) = parse_and_filter_registry(
                        &env.raw_registry_json,
                        platform,
                        HOST_APP_VERSION,
                    ) {
                        return json_ok(&StoreCatalogPayload {
                            repo: PLUGIN_STORE_REPO.to_string(),
                            repo_url: PLUGIN_STORE_REPO_URL.to_string(),
                            host_app_version: HOST_APP_VERSION.to_string(),
                            platform: platform.to_string(),
                            updated_at,
                            used_source: "cache".to_string(),
                            has_cache: true,
                            from_cache: true,
                            stale_warning: format!("无法刷新商店目录（{net_err}），当前显示本地缓存"),
                            skipped_count,
                            plugins,
                        });
                    }
                }
            }
            MiaoFfiResult::from_core_error(&net_err)
        }
    }
}

/// 校验已下载的 `.mplugin` ZIP 文件头魔数、精确体积与 SHA-256 摘要。
pub(crate) fn verify_downloaded_mplugin(
    path: &Path,
    expected_size: u64,
    expected_sha256_norm: &str,
) -> MiaoResult<String> {
    let mut f = fs::File::open(path)
        .map_err(|e| MiaoError::IoPermission(format!("读取已下载插件包失败: {e}")))?;
    let mut hdr = [0u8; 4];
    let n = f
        .read(&mut hdr)
        .map_err(|e| MiaoError::IoPermission(format!("读取插件包文件头失败: {e}")))?;
    let is_zip = n >= 4 && hdr[0] == b'P' && hdr[1] == b'K' && (hdr[2] == 3 || hdr[2] == 5);
    if !is_zip {
        return Err(MiaoError::IoPermission(
            "镜像返回的插件包不是有效的 ZIP/.mplugin 文件，正在尝试其他下载源".into(),
        ));
    }

    let actual_size = fs::metadata(path)
        .map_err(|e| MiaoError::IoPermission(format!("读取已下载插件包大小失败: {e}")))?
        .len();
    if actual_size == 0 || actual_size > MAX_PLUGIN_PACKAGE_BYTES {
        return Err(MiaoError::IoPermission(format!(
            "插件包大小超出合法范围（{actual_size} 字节）"
        )));
    }
    if expected_size > 0 && actual_size != expected_size {
        return Err(MiaoError::IoPermission(format!(
            "插件包大小与商店索引不匹配（预期 {expected_size} 字节，实际 {actual_size} 字节）"
        )));
    }

    let actual_sha = miaopic_ai::local_models::sha256_file_hex(path)?;
    if !actual_sha.eq_ignore_ascii_case(expected_sha256_norm) {
        return Err(MiaoError::IoPermission(
            "插件包 SHA-256 完整性校验失败（文件可能已损坏或被篡改）".into(),
        ));
    }
    Ok(actual_sha)
}

/// 核对下载解包后的真实 `manifest.json` 与商店目录声明的 ID、版本、权限完全一致，杜绝索引欺骗/调包。
pub(crate) fn cross_check_downloaded_manifest(
    preview: &PluginPackagePreview,
    expected_plugin_id: &str,
    expected_version: &str,
    expected_permissions: &[String],
) -> MiaoResult<()> {
    if preview.conflicts_official {
        return Err(MiaoError::InvalidArgs(format!(
            "安全拦截：插件 {:?} 与官方内置插件 ID 冲突，不可通过商店覆盖",
            preview.manifest.id
        )));
    }
    if preview.manifest.id != expected_plugin_id {
        return Err(MiaoError::InvalidArgs(format!(
            "安全拦截：插件包内 manifest.id（{}）与商店条目（{expected_plugin_id}）不一致",
            preview.manifest.id
        )));
    }

    let ver_matches = match (
        SemVer::parse(&preview.manifest.version),
        SemVer::parse(expected_version),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => preview.manifest.version.trim() == expected_version.trim(),
    };
    if !ver_matches {
        return Err(MiaoError::InvalidArgs(format!(
            "安全拦截：插件包内版本（{}）与商店声明版本（{expected_version}）不一致",
            preview.manifest.version
        )));
    }

    let actual_perms = canonical_perm_set(&preview.manifest.permissions);
    let declared_perms = canonical_perm_set(expected_permissions);
    if actual_perms != declared_perms {
        return Err(MiaoError::InvalidArgs(
            "安全拦截：插件包内声明的权限与商店目录不一致，已中止安装".into(),
        ));
    }
    Ok(())
}

/// 验证并原子安装已落盘的 `.mplugin` 文件（供单元测试复现完整校验与安装链路）。
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn verify_and_install_local_mplugin(
    mplugin_path: &Path,
    plugin_id: &str,
    expected_version: &str,
    expected_permissions: &[String],
    expected_size: u64,
    expected_sha256_norm: &str,
    user_plugins_dir: &Path,
    official_ids: &HashSet<String>,
    bin_dirs: &[PathBuf],
) -> MiaoResult<(PluginInstallReport, String)> {
    let actual_sha = verify_downloaded_mplugin(mplugin_path, expected_size, expected_sha256_norm)?;
    let preview =
        inspect_plugin_source(mplugin_path, Some(user_plugins_dir), official_ids, bin_dirs)?;
    cross_check_downloaded_manifest(&preview, plugin_id, expected_version, expected_permissions)?;
    let report = install_plugin(mplugin_path, user_plugins_dir, official_ids, bin_dirs, true)?;
    Ok((report, actual_sha))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoreInstallReq {
    plugin_id: String,
    expected_version: String,
    #[serde(default)]
    expected_permissions: Vec<String>,
    download_url: String,
    expected_sha256: String,
    #[serde(default)]
    expected_size: u64,
    #[serde(default)]
    source_mode: String,
    download_dir: String,
    user_plugins_dir: String,
    #[serde(default)]
    official_dirs: Vec<String>,
    #[serde(default)]
    bin_dirs: Vec<String>,
}

fn non_empty_paths(items: &[String]) -> Vec<PathBuf> {
    items.iter().filter(|s| !s.trim().is_empty()).map(PathBuf::from).collect()
}

fn collect_official_ids(official_dirs: &[String], bins: &[PathBuf]) -> HashSet<String> {
    let roots: Vec<(PathBuf, bool)> =
        non_empty_paths(official_dirs).into_iter().map(|p| (p, true)).collect();
    discover_plugins(&roots, bins).into_iter().map(|p| p.manifest.id).collect()
}

pub(crate) fn plugin_store_install_sync(request_json: &str) -> MiaoFfiResult {
    let req: StoreInstallReq = match parse_req(request_json, "plugin_store_install request_json") {
        Ok(v) => v,
        Err(e) => return e,
    };

    let plugin_id = req.plugin_id.trim();
    if !is_valid_plugin_id(plugin_id) {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "非法插件 ID");
    }
    let canonical_url = match validate_store_package_url(&req.download_url) {
        Ok(u) => u,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let Some(expected_sha_norm) = normalize_sha256_hex(&req.expected_sha256) else {
        return MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            "安全拦截：缺少合法的 64 位 SHA-256 校验摘要，已拒绝下载",
        );
    };
    if req.expected_size > MAX_PLUGIN_PACKAGE_BYTES {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "插件包声明大小超过上限");
    }
    let user_dir = PathBuf::from(req.user_plugins_dir.trim());
    let download_dir = PathBuf::from(req.download_dir.trim());
    if user_dir.as_os_str().is_empty() || download_dir.as_os_str().is_empty() {
        return MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            "userPluginsDir 与 downloadDir 不能为空",
        );
    }
    if let Err(e) = fs::create_dir_all(&download_dir) {
        return MiaoFfiResult::err(
            MiaoFfiErrorCode::IoPermission,
            format!("创建插件下载缓存目录失败: {e}"),
        );
    }

    if STORE_DOWNLOAD_ACTIVE
        .compare_exchange(false, true, AtomicOrdering::SeqCst, AtomicOrdering::SeqCst)
        .is_err()
    {
        return MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            "已有商店插件正在下载或安装，请等待当前任务完成或取消后再试",
        );
    }
    let _active_guard = ActiveStoreDownloadGuard;
    STORE_DOWNLOAD_CANCEL.store(false, AtomicOrdering::SeqCst);

    let bins = non_empty_paths(&req.bin_dirs);
    let official_ids = collect_official_ids(&req.official_dirs, &bins);
    if official_ids.contains(plugin_id) {
        return MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            format!("插件 {plugin_id} 为官方内置插件，不可通过商店覆盖安装"),
        );
    }

    let mode = UpdateSourceMode::parse(&req.source_mode);
    let candidates = build_download_candidates(&canonical_url, mode);
    let mut last_err: Option<MiaoError> = None;

    for (src_label, candidate_url) in candidates {
        if STORE_DOWNLOAD_CANCEL.load(AtomicOrdering::SeqCst) {
            return MiaoFfiResult::from_core_error(&MiaoError::Cancelled("已取消下载插件".into()));
        }

        let part_path =
            download_dir.join(format!("{plugin_id}-{}.mplugin.part", miaopic_core::db::ids::new_id()));
        let mut part_guard = TempFileGuard(Some(part_path.clone()));

        emit_store_progress(plugin_id, "downloading", 0, req.expected_size, &src_label);

        let mut last_emit = Instant::now();
        let mut last_bytes: u64 = 0;
        let per_op_timeout = if src_label == "official" { 30_000 } else { 18_000 };
        let dl_res = download_to_file(
            &candidate_url,
            &part_path,
            per_op_timeout,
            &STORE_DOWNLOAD_CANCEL,
            |written, total| {
                let eff_total = if total > 0 { total } else { req.expected_size };
                let now = Instant::now();
                if written == eff_total
                    || last_bytes == 0
                    || now.duration_since(last_emit).as_millis() >= 80
                    || written.saturating_sub(last_bytes) >= 128 * 1024
                {
                    last_emit = now;
                    last_bytes = written;
                    emit_store_progress(plugin_id, "downloading", written, eff_total, &src_label);
                }
            },
        );

        match dl_res {
            Ok(written_bytes) => {
                emit_store_progress(
                    plugin_id,
                    "verifying",
                    written_bytes,
                    if req.expected_size > 0 { req.expected_size } else { written_bytes },
                    &src_label,
                );

                // 先以 .mplugin 扩展名落盘再交给 inspect/install，确保 ZIP 解析路径与手动导入完全一致
                let staged_mplugin = download_dir.join(format!(
                    "{plugin_id}-{}.mplugin",
                    miaopic_core::db::ids::new_id()
                ));
                if let Err(e) = fs::rename(&part_path, &staged_mplugin) {
                    last_err = Some(MiaoError::IoPermission(format!("重命名下载临时文件失败: {e}")));
                    continue;
                }
                part_guard.disarm();
                let _mplugin_guard = TempFileGuard(Some(staged_mplugin.clone()));

                let actual_sha = match verify_downloaded_mplugin(
                    &staged_mplugin,
                    req.expected_size,
                    &expected_sha_norm,
                ) {
                    Ok(sha) => sha,
                    Err(err) => {
                        // 镜像损坏或返回脏内容时回退下一个候选源
                        last_err = Some(err);
                        continue;
                    }
                };

                let preview = match inspect_plugin_source(
                    &staged_mplugin,
                    Some(&user_dir),
                    &official_ids,
                    &bins,
                ) {
                    Ok(p) => p,
                    Err(err) => return MiaoFfiResult::from_core_error(&err),
                };

                if let Err(err) = cross_check_downloaded_manifest(
                    &preview,
                    plugin_id,
                    &req.expected_version,
                    &req.expected_permissions,
                ) {
                    return MiaoFfiResult::from_core_error(&err);
                }

                emit_store_progress(
                    plugin_id,
                    "installing",
                    written_bytes,
                    if req.expected_size > 0 { req.expected_size } else { written_bytes },
                    &src_label,
                );

                if plugin_id == "miaopic-video-ffmpeg" || preview.runtime == "native-library" {
                    miaopic_core::media::video::unload_video_bridge();
                }

                match install_plugin(&staged_mplugin, &user_dir, &official_ids, &bins, true) {
                    Ok(report) => {
                        return json_ok(&json!({
                            "pluginId": report.plugin_id,
                            "name": report.name,
                            "version": report.version,
                            "previousVersion": report.previous_version,
                            "replaced": report.replaced,
                            "runtime": report.runtime,
                            "installDir": report.install_dir,
                            "fileCount": report.file_count,
                            "entryResolved": report.entry_resolved,
                            "entryError": report.entry_error,
                            "usedSource": src_label,
                            "sha256": actual_sha,
                        }));
                    }
                    Err(err) => return MiaoFfiResult::from_core_error(&err),
                }
            }
            Err(err @ MiaoError::Cancelled(_)) => {
                return MiaoFfiResult::from_core_error(&err);
            }
            Err(err) => {
                last_err = Some(err);
            }
        }
    }

    let err = last_err.unwrap_or_else(|| {
        MiaoError::IoPermission("所有插件下载源均不可达，请检查网络或切换更新源后重试".into())
    });
    MiaoFfiResult::from_core_error(&err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use miaopic_core::pack::zip_io::ZipWriter;

    const SAMPLE_SHA256: &str =
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn store_package_url_strictly_locked_to_official_plugins_repo() {
        let valid = "https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/miaopic.library-converter-v1.0.0/miaopic.library-converter-v1.0.0-win-x64.mplugin";
        assert!(validate_store_package_url(valid).is_ok());

        let valid_case = "https://GITHUB.COM/llleihh/miaopic-plugins/releases/download/v1.0.0/demo.mplugin";
        assert!(validate_store_package_url(valid_case).is_ok());

        // 严禁其他仓库（即便是同一作者的主仓库也不允许混入）
        assert!(validate_store_package_url(
            "https://github.com/LLLEIHH/MiaoPic/releases/download/v1.0.2/demo.mplugin"
        )
        .is_err());
        assert!(validate_store_package_url(
            "https://github.com/other/MiaoPic-Plugins/releases/download/v1.0.0/demo.mplugin"
        )
        .is_err());
        // 严禁非 releases/download 路径、非 .mplugin 后缀、非 HTTPS、路径穿越、查询参数与 userinfo
        assert!(validate_store_package_url(
            "https://github.com/LLLEIHH/MiaoPic-Plugins/raw/main/demo.mplugin"
        )
        .is_err());
        assert!(validate_store_package_url(
            "https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/v1.0.0/demo.exe"
        )
        .is_err());
        assert!(validate_store_package_url(
            "http://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/v1.0.0/demo.mplugin"
        )
        .is_err());
        assert!(validate_store_package_url(
            "https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/v1.0.0/../evil.mplugin"
        )
        .is_err());
        assert!(validate_store_package_url(
            "https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/v1.0.0/demo.mplugin?x=1"
        )
        .is_err());
        assert!(validate_store_package_url(
            "https://github.com:443@evil.example/LLLEIHH/MiaoPic-Plugins/releases/download/v1/a.mplugin"
        )
        .is_err());
    }

    #[test]
    fn registry_parser_filters_untrusted_entries_and_checks_compatibility() {
        let raw = json!({
            "schemaVersion": 1,
            "updatedAt": "2027-01-01T08:00:00Z",
            "plugins": [
                {
                    "id": "miaopic.library-converter",
                    "name": "素材库转换器",
                    "summary": "Eagle 素材库转换",
                    "author": "MiaoPic 官方",
                    "official": true,
                    "category": "import-export",
                    "runtime": "native",
                    "apiVersion": "1.0",
                    "minAppVersion": ">=1.0.0",
                    "permissions": ["fs:read", "fs:write", "library:write"],
                    "latest": {
                        "version": "1.0.0",
                        "packages": {
                            "win-x64": {
                                "url": "https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/v1.0.0/miaopic.library-converter-v1.0.0-win-x64.mplugin",
                                "sha256": SAMPLE_SHA256,
                                "size": 4096
                            }
                        }
                    }
                },
                {
                    "id": "demo.future-app",
                    "name": "高版本插件",
                    "runtime": "python",
                    "apiVersion": "1.0",
                    "minAppVersion": ">=9.9.0",
                    "permissions": ["library:read"],
                    "latest": {
                        "version": "1.2.0",
                        "packages": {
                            "any": {
                                "url": "https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/v1.2.0/demo.future-app-v1.2.0.mplugin",
                                "sha256": SAMPLE_SHA256,
                                "size": 1024
                            }
                        }
                    }
                },
                {
                    "id": "evil.other-repo",
                    "name": "外部仓库恶意包",
                    "apiVersion": "1.0",
                    "minAppVersion": ">=1.0.0",
                    "permissions": ["library:read"],
                    "latest": {
                        "version": "1.0.0",
                        "packages": {
                            "any": {
                                "url": "https://github.com/evil/other/releases/download/v1.0.0/evil.mplugin",
                                "sha256": SAMPLE_SHA256,
                                "size": 1024
                            }
                        }
                    }
                },
                {
                    "id": "missing.sha-plugin",
                    "name": "无校验和插件",
                    "apiVersion": "1.0",
                    "minAppVersion": ">=1.0.0",
                    "permissions": ["library:read"],
                    "latest": {
                        "version": "1.0.0",
                        "packages": {
                            "any": {
                                "url": "https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/v1.0.0/missing.mplugin",
                                "sha256": "",
                                "size": 1024
                            }
                        }
                    }
                }
            ]
        })
        .to_string();

        let (updated, plugins, skipped) = parse_and_filter_registry(&raw, "win-x64", "1.0.2").unwrap();
        assert_eq!(updated, "2027-01-01T08:00:00Z");
        assert_eq!(skipped, 2, "外部仓库与缺 SHA-256 的条目必须被安全跳过");
        assert_eq!(plugins.len(), 2);

        assert_eq!(plugins[0].id, "miaopic.library-converter");
        assert!(plugins[0].compatible);
        assert_eq!(plugins[0].package_size, 4096);

        assert_eq!(plugins[1].id, "demo.future-app");
        assert!(!plugins[1].compatible);
        assert!(plugins[1].incompatibility_reason.contains("9.9.0"));
    }

    #[test]
    fn parse_registry_accepts_native_library_video_engine_plugin() {
        let raw = json!({
            "schemaVersion": 1,
            "updatedAt": "2027-01-02T12:00:00Z",
            "plugins": [
                {
                    "id": "miaopic-video-ffmpeg",
                    "name": "全格式视频播放引擎 (FFmpeg)",
                    "summary": "全格式视频硬/软解、逐帧步进与全分辨截帧引擎",
                    "author": "MiaoPic 官方",
                    "official": true,
                    "kind": "native-library",
                    "category": "media",
                    "runtime": "native-library",
                    "apiVersion": "1.0",
                    "minAppVersion": ">=1.0.3",
                    "permissions": [],
                    "latest": {
                        "version": "1.0.0",
                        "packages": {
                            "win-x64": {
                                "url": "https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/video-ffmpeg-v1.0.0/miaopic-video-ffmpeg-v1.0.0-win-x64.mplugin",
                                "sha256": SAMPLE_SHA256,
                                "size": 60_000_000
                            }
                        }
                    }
                }
            ]
        })
        .to_string();

        let (_, plugins, skipped) = parse_and_filter_registry(&raw, "win-x64", "1.0.3").unwrap();
        assert_eq!(skipped, 0);
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].id, "miaopic-video-ffmpeg");
        assert_eq!(plugins[0].kind, "native-library");
        assert_eq!(plugins[0].runtime, "native-library");
        assert_eq!(plugins[0].category, "media");
        assert!(plugins[0].compatible);
        assert!(plugins[0].permissions.is_empty());
    }

    #[test]
    fn local_mplugin_verify_cross_check_and_install_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg_path = tmp.path().join("demo.store-test-v1.0.0.mplugin");
        let user_dir = tmp.path().join("user-plugins");

        let manifest = json!({
            "id": "demo.store-test",
            "name": "商店测试插件",
            "version": "1.0.0",
            "description": "端到端校验与原子安装测试",
            "apiVersion": "1.0",
            "minAppVersion": ">=1.0.0",
            "runtime": "python",
            "main": "plugin.py",
            "permissions": ["library:read", "metadata:write"],
            "activationEvents": ["onAction:ping"],
            "contributes": {
                "actions": [{
                    "id": "ping",
                    "title": "测试动作",
                    "placements": ["commandPalette"]
                }]
            }
        });
        let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap();

        {
            let f = fs::File::create(&pkg_path).unwrap();
            let mut zw = ZipWriter::create(f);
            zw.add_deflated_bytes("manifest.json", &manifest_bytes).unwrap();
            zw.add_deflated_bytes("plugin.py", b"print('ok')\n").unwrap();
            zw.finish().unwrap();
        }

        let size = fs::metadata(&pkg_path).unwrap().len();
        let sha = miaopic_ai::local_models::sha256_file_hex(&pkg_path).unwrap();

        // 1. 权限不一致时必须被安全拦截（防目录欺骗）
        let err_perm = verify_and_install_local_mplugin(
            &pkg_path,
            "demo.store-test",
            "1.0.0",
            &["library:read".to_string()],
            size,
            &sha,
            &user_dir,
            &HashSet::new(),
            &[],
        )
        .unwrap_err();
        assert!(err_perm.to_string().contains("权限与商店目录不一致"));

        // 2. SHA-256 不匹配时必须被拦截
        let err_sha = verify_and_install_local_mplugin(
            &pkg_path,
            "demo.store-test",
            "1.0.0",
            &["library:read".to_string(), "metadata:write".to_string()],
            size,
            SAMPLE_SHA256,
            &user_dir,
            &HashSet::new(),
            &[],
        )
        .unwrap_err();
        assert!(err_sha.to_string().contains("SHA-256"));

        // 3. 全部校验通过后原子安装成功
        let (report, actual_sha) = verify_and_install_local_mplugin(
            &pkg_path,
            "demo.store-test",
            "1.0.0",
            &["metadata:write".to_string(), "library:read".to_string()],
            size,
            &sha,
            &user_dir,
            &HashSet::new(),
            &[],
        )
        .unwrap();
        assert_eq!(actual_sha, sha);
        assert_eq!(report.plugin_id, "demo.store-test");
        assert_eq!(report.version, "1.0.0");
        assert!(user_dir.join("demo.store-test").join("manifest.json").is_file());
    }
}
