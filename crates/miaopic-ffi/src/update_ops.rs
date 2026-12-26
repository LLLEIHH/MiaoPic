//! GitHub Releases 版本更新检查与流式安装包下载实现（复用原生 WinHTTP，零外部 TLS 依赖）。

use std::cmp::Ordering;
use std::ffi::{c_void, CString};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::RwLock;
use std::time::Instant;

use miaopic_ai::http::{download_to_file, send_request, HttpRequest};
use miaopic_core::error::{MiaoError, MiaoResult};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::MiaoFfiResult;
use crate::ffi_util::json_ok;
use crate::runtime::MiaoFfiEventCallback;

pub const DEFAULT_GITHUB_REPO: &str = "LLLEIHH/MiaoPic";

#[derive(Clone, Copy)]
struct ProgressTarget {
    func: extern "C" fn(
        event_type: *const std::ffi::c_char,
        payload_json: *const std::ffi::c_char,
        user_data: *mut c_void,
    ),
    user_data: usize,
}

static PROGRESS_TARGET: RwLock<Option<ProgressTarget>> = RwLock::new(None);
static DOWNLOAD_CANCEL: AtomicBool = AtomicBool::new(false);
static DOWNLOAD_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_progress_listener(event_cb: MiaoFfiEventCallback, event_ud: usize) {
    let mut guard = PROGRESS_TARGET.write().unwrap_or_else(|p| p.into_inner());
    *guard = event_cb.map(|func| ProgressTarget { func, user_data: event_ud });
}

fn emit_progress_event(downloaded_bytes: u64, total_bytes: u64) {
    let target = {
        let guard = PROGRESS_TARGET.read().unwrap_or_else(|p| p.into_inner());
        guard.as_ref().map(|t| (t.func, t.user_data))
    };
    let Some((func, ud)) = target else {
        return;
    };
    let Ok(ev_c) = CString::new("update.download_progress") else {
        return;
    };
    let Ok(pay_str) = serde_json::to_string(&json!({
        "downloadedBytes": downloaded_bytes,
        "totalBytes": total_bytes,
    })) else {
        return;
    };
    let Ok(pay_c) = CString::new(pay_str) else {
        return;
    };
    func(ev_c.as_ptr(), pay_c.as_ptr(), ud as *mut c_void);
}

pub(crate) fn cancel_download() -> bool {
    DOWNLOAD_CANCEL.store(true, AtomicOrdering::SeqCst);
    DOWNLOAD_ACTIVE.load(AtomicOrdering::SeqCst)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Option<String>,
}

impl SemVer {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().trim_start_matches(['v', 'V']);
        if trimmed.is_empty() {
            return None;
        }
        let no_build = trimmed.split('+').next()?.trim();
        let (core, pre) = match no_build.split_once('-') {
            Some((c, p)) => {
                let p = p.trim();
                (c.trim(), (!p.is_empty()).then(|| p.to_string()))
            }
            None => (no_build, None),
        };
        let parts: Vec<&str> = core.split('.').collect();
        if !(2..=3).contains(&parts.len()) {
            return None;
        }
        let parse_num = |s: &str| -> Option<u64> {
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            s.parse().ok()
        };
        let major = parse_num(parts[0])?;
        let minor = parse_num(parts[1])?;
        let patch = if parts.len() == 3 { parse_num(parts[2])? } else { 0 };
        Some(Self { major, minor, patch, prerelease: pre })
    }

    pub(crate) fn normalized_string(&self) -> String {
        match &self.prerelease {
            Some(pre) => format!("{}.{}.{}-{pre}", self.major, self.minor, self.patch),
            None => format!("{}.{}.{}", self.major, self.minor, self.patch),
        }
    }
}

fn cmp_prerelease(a: &str, b: &str) -> Ordering {
    let mut ai = a.split('.');
    let mut bi = b.split('.');
    loop {
        match (ai.next(), bi.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(sa), Some(sb)) => {
                let ord = match (sa.parse::<u64>(), sb.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => sa.cmp(sb),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => cmp_prerelease(a, b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub(crate) fn is_newer_version(latest: &str, current: &str) -> bool {
    match (SemVer::parse(latest), SemVer::parse(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

fn validate_repo_slug(raw: &str) -> MiaoResult<String> {
    let trimmed = raw.trim().trim_matches('/');
    let repo = if trimmed.is_empty() { DEFAULT_GITHUB_REPO } else { trimmed };
    let mut parts = repo.split('/');
    let (Some(owner), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(MiaoError::InvalidArgs(format!("GitHub 仓库格式非法: {repo}")));
    };
    let valid_seg = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if !valid_seg(owner) || !valid_seg(name) {
        return Err(MiaoError::InvalidArgs(format!("GitHub 仓库名称包含非法字符: {repo}")));
    }
    Ok(format!("{owner}/{name}"))
}

pub(crate) fn validate_github_download_url(raw: &str) -> MiaoResult<String> {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return Err(MiaoError::InvalidArgs("仅允许通过 HTTPS 从 GitHub 下载更新包".into()));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.split(':').next().unwrap_or("").to_ascii_lowercase();
    let allowed = host == "github.com"
        || host == "api.github.com"
        || host.ends_with(".githubusercontent.com");
    if !allowed {
        return Err(MiaoError::InvalidArgs(format!(
            "更新下载地址不在受信任的 GitHub 域名白名单内: {host}"
        )));
    }
    Ok(trimmed.to_string())
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    published_at: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhTag {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdateCheckPayload {
    pub current_version: String,
    pub latest_version: String,
    pub tag_name: String,
    pub release_name: String,
    pub release_notes: String,
    pub release_url: String,
    pub published_at: String,
    pub prerelease: bool,
    pub update_available: bool,
    pub has_release: bool,
    pub asset_name: String,
    pub asset_download_url: String,
    pub asset_size: u64,
    pub asset_is_installer: bool,
}

fn score_windows_asset(name: &str) -> Option<(u32, bool)> {
    let lower = name.to_ascii_lowercase();
    let is_win_x64 = lower.contains("x64") || lower.contains("win64") || lower.contains("win-x64") || lower.contains("windows");
    let is_setup = lower.contains("setup") || lower.contains("installer");
    if lower.ends_with(".exe") {
        if is_setup && is_win_x64 {
            return Some((100, true));
        }
        if is_setup {
            return Some((90, true));
        }
        if is_win_x64 {
            return Some((80, true));
        }
        return Some((70, true));
    }
    if lower.ends_with(".msi") {
        return Some((if is_win_x64 { 85 } else { 75 }, true));
    }
    if lower.ends_with(".zip") {
        return Some((if is_win_x64 { 50 } else { 30 }, false));
    }
    None
}

fn pick_best_asset(assets: &[GhAsset]) -> Option<(&GhAsset, bool)> {
    assets
        .iter()
        .filter(|a| validate_github_download_url(&a.browser_download_url).is_ok())
        .filter_map(|a| score_windows_asset(&a.name).map(|(score, is_inst)| (score, a, is_inst)))
        .max_by_key(|(score, _, _)| *score)
        .map(|(_, a, is_inst)| (a, is_inst))
}

fn build_payload_from_release(
    current_version: &str,
    repo: &str,
    rel: &GhRelease,
) -> UpdateCheckPayload {
    let parsed_latest = SemVer::parse(&rel.tag_name)
        .or_else(|| SemVer::parse(&rel.name))
        .map(|v| v.normalized_string());
    let latest_version = parsed_latest
        .clone()
        .unwrap_or_else(|| rel.tag_name.trim().trim_start_matches(['v', 'V']).to_string());
    let update_available = parsed_latest
        .as_deref()
        .is_some_and(|v| is_newer_version(v, current_version));
    let release_url = if rel.html_url.trim().is_empty() {
        format!("https://github.com/{repo}/releases")
    } else {
        rel.html_url.trim().to_string()
    };
    let (asset_name, asset_download_url, asset_size, asset_is_installer) =
        match pick_best_asset(&rel.assets) {
            Some((a, is_inst)) => {
                (a.name.clone(), a.browser_download_url.clone(), a.size, is_inst)
            }
            None => (String::new(), String::new(), 0, false),
        };
    UpdateCheckPayload {
        current_version: current_version.to_string(),
        latest_version,
        tag_name: rel.tag_name.clone(),
        release_name: if rel.name.trim().is_empty() {
            rel.tag_name.clone()
        } else {
            rel.name.clone()
        },
        release_notes: rel.body.trim().to_string(),
        release_url,
        published_at: rel.published_at.clone(),
        prerelease: rel.prerelease,
        update_available,
        has_release: true,
        asset_name,
        asset_download_url,
        asset_size,
        asset_is_installer,
    }
}

fn github_get(url: &str) -> MiaoResult<miaopic_ai::http::HttpResponse> {
    send_request(&HttpRequest {
        method: "GET".into(),
        url: url.into(),
        headers: vec![
            (
                "User-Agent".into(),
                concat!("MiaoPic/", env!("CARGO_PKG_VERSION")).into(),
            ),
            ("Accept".into(), "application/vnd.github+json".into()),
            ("X-GitHub-Api-Version".into(), "2022-11-28".into()),
        ],
        body: None,
        timeout_ms: 15_000,
    })
}

fn map_github_http_error(status: u16) -> MiaoError {
    if status == 403 || status == 429 {
        return MiaoError::IoPermission(
            "GitHub API 请求频率受限，请稍后重试或直接前往 Releases 页面查看".into(),
        );
    }
    MiaoError::IoPermission(format!("GitHub 版本检查失败（HTTP {status}）"))
}

pub(crate) fn check_github_release_inner(
    current_version: &str,
    repo_raw: &str,
) -> MiaoResult<UpdateCheckPayload> {
    let cur = {
        let t = current_version.trim();
        if t.is_empty() {
            env!("CARGO_PKG_VERSION")
        } else {
            t
        }
    };
    let repo = validate_repo_slug(repo_raw)?;

    // 1. 优先查询最新正式发行版 `/releases/latest`
    let latest_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let resp = github_get(&latest_url).map_err(|_| {
        MiaoError::IoPermission("无法连接 GitHub，请检查网络连接或系统代理设置".into())
    })?;

    if resp.status == 200 {
        let rel: GhRelease = serde_json::from_slice(&resp.body)
            .map_err(|e| MiaoError::Unknown(format!("解析 GitHub Release 响应失败: {e}")))?;
        return Ok(build_payload_from_release(cur, &repo, &rel));
    }

    if resp.status != 404 {
        return Err(map_github_http_error(resp.status));
    }

    // 2. 尚无正式 Release（404）时回退查询最近 Release 列表（兼容预发布版）
    let list_url = format!("https://api.github.com/repos/{repo}/releases?per_page=5");
    if let Ok(list_resp) = github_get(&list_url) {
        if list_resp.status == 200 {
            if let Ok(releases) = serde_json::from_slice::<Vec<GhRelease>>(&list_resp.body) {
                let candidate = releases
                    .iter()
                    .find(|r| !r.draft && !r.prerelease)
                    .or_else(|| releases.iter().find(|r| !r.draft));
                if let Some(rel) = candidate {
                    return Ok(build_payload_from_release(cur, &repo, rel));
                }
            }
        } else if list_resp.status != 404 {
            return Err(map_github_http_error(list_resp.status));
        }
    }

    // 3. 若也无 Release，回退查询 Git Tags（兼容仅打 Tag 未建 Release 的发版方式）
    let tags_url = format!("https://api.github.com/repos/{repo}/tags?per_page=10");
    if let Ok(tags_resp) = github_get(&tags_url) {
        if tags_resp.status == 200 {
            if let Ok(tags) = serde_json::from_slice::<Vec<GhTag>>(&tags_resp.body) {
                if let Some((best_ver, best_tag)) = tags
                    .iter()
                    .filter_map(|t| SemVer::parse(&t.name).map(|v| (v, t.name.clone())))
                    .max_by(|(a, _), (b, _)| a.cmp(b))
                {
                    let latest_str = best_ver.normalized_string();
                    let newer = is_newer_version(&latest_str, cur);
                    return Ok(UpdateCheckPayload {
                        current_version: cur.to_string(),
                        latest_version: latest_str,
                        tag_name: best_tag.clone(),
                        release_name: best_tag,
                        release_notes: String::new(),
                        release_url: format!("https://github.com/{repo}/releases"),
                        published_at: String::new(),
                        prerelease: best_ver.prerelease.is_some(),
                        update_available: newer,
                        has_release: true,
                        asset_name: String::new(),
                        asset_download_url: String::new(),
                        asset_size: 0,
                        asset_is_installer: false,
                    });
                }
            }
        } else if tags_resp.status != 404 {
            return Err(map_github_http_error(tags_resp.status));
        }
    }

    // 4. 仓库尚未创建任何 Release / Tag
    Ok(UpdateCheckPayload {
        current_version: cur.to_string(),
        latest_version: cur.to_string(),
        tag_name: String::new(),
        release_name: String::new(),
        release_notes: String::new(),
        release_url: format!("https://github.com/{repo}/releases"),
        published_at: String::new(),
        prerelease: false,
        update_available: false,
        has_release: false,
        asset_name: String::new(),
        asset_download_url: String::new(),
        asset_size: 0,
        asset_is_installer: false,
    })
}

pub(crate) fn check_github_release_sync(current_version: &str, repo: &str) -> MiaoFfiResult {
    match check_github_release_inner(current_version, repo) {
        Ok(payload) => json_ok(&payload),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

struct ActiveDownloadGuard;
impl Drop for ActiveDownloadGuard {
    fn drop(&mut self) {
        DOWNLOAD_ACTIVE.store(false, AtomicOrdering::SeqCst);
    }
}

pub(crate) fn download_update_sync(download_url: &str, dest_path: &Path) -> MiaoFfiResult {
    let url = match validate_github_download_url(download_url) {
        Ok(u) => u,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    if DOWNLOAD_ACTIVE
        .compare_exchange(false, true, AtomicOrdering::SeqCst, AtomicOrdering::SeqCst)
        .is_err()
    {
        return MiaoFfiResult::from_core_error(&MiaoError::InvalidArgs(
            "已有更新包正在下载中，请等待当前下载完成或取消后再试".into(),
        ));
    }
    let _guard = ActiveDownloadGuard;
    DOWNLOAD_CANCEL.store(false, AtomicOrdering::SeqCst);

    let mut last_emit = Instant::now();
    let mut last_bytes: u64 = 0;
    let res = download_to_file(&url, dest_path, 300_000, &DOWNLOAD_CANCEL, |written, total| {
        let now = Instant::now();
        if written == total
            || last_bytes == 0
            || now.duration_since(last_emit).as_millis() >= 80
            || written.saturating_sub(last_bytes) >= 256 * 1024
        {
            last_emit = now;
            last_bytes = written;
            emit_progress_event(written, total);
        }
    });

    match res {
        Ok(bytes) => json_ok(&json!({
            "savedPath": dest_path.to_string_lossy(),
            "bytes": bytes,
        })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison() {
        assert!(is_newer_version("1.0.1", "1.0.0"));
        assert!(is_newer_version("v1.2.0", "1.0.9"));
        assert!(is_newer_version("2.0.0", "1.9.9"));
        assert!(is_newer_version("v1.1", "1.0.9"));
        assert!(is_newer_version("1.0.0", "1.0.0-beta.1"));
        assert!(is_newer_version("1.0.1-alpha.1", "1.0.0"));
        assert!(is_newer_version("1.0.0-beta.10", "1.0.0-beta.2"));
        assert!(!is_newer_version("1.0.0", "1.0.0"));
        assert!(!is_newer_version("v1.0.0", "1.0.0"));
        assert!(!is_newer_version("0.9.9", "1.0.0"));
        assert!(!is_newer_version("1.0.0-rc.1", "1.0.0"));
        assert!(!is_newer_version("invalid", "1.0.0"));
    }

    #[test]
    fn repo_and_download_url_validation() {
        assert_eq!(validate_repo_slug("").unwrap(), DEFAULT_GITHUB_REPO);
        assert_eq!(validate_repo_slug("LLLEIHH/MiaoPic").unwrap(), "LLLEIHH/MiaoPic");
        assert!(validate_repo_slug("../evil/repo").is_err());
        assert!(validate_repo_slug("owner/repo?x=1").is_err());

        assert!(validate_github_download_url(
            "https://github.com/LLLEIHH/MiaoPic/releases/download/v1.0.1/MiaoPic-Setup-win-x64.exe"
        )
        .is_ok());
        assert!(validate_github_download_url(
            "https://objects.githubusercontent.com/github-production-release-asset/123"
        )
        .is_ok());
        assert!(validate_github_download_url("http://github.com/LLLEIHH/MiaoPic/a.exe").is_err());
        assert!(validate_github_download_url("https://github.com.evil.com/a.exe").is_err());
        assert!(validate_github_download_url("https://example.com/setup.exe").is_err());
    }

    #[test]
    fn release_payload_picks_windows_setup_installer_first() {
        let rel: GhRelease = serde_json::from_value(json!({
            "tag_name": "v1.1.0",
            "name": "MiaoPic v1.1.0",
            "body": "- 新增关于页与自动更新\n- 修复若干问题",
            "html_url": "https://github.com/LLLEIHH/MiaoPic/releases/tag/v1.1.0",
            "published_at": "2026-12-26T10:00:00Z",
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": "MiaoPic-win-x64-portable.zip",
                    "browser_download_url": "https://github.com/LLLEIHH/MiaoPic/releases/download/v1.1.0/MiaoPic-win-x64-portable.zip",
                    "size": 25000000
                },
                {
                    "name": "MiaoPic-Setup-win-x64.exe",
                    "browser_download_url": "https://github.com/LLLEIHH/MiaoPic/releases/download/v1.1.0/MiaoPic-Setup-win-x64.exe",
                    "size": 31000000
                }
            ]
        }))
        .unwrap();

        let payload = build_payload_from_release("1.0.0", "LLLEIHH/MiaoPic", &rel);
        assert!(payload.update_available);
        assert!(payload.has_release);
        assert_eq!(payload.latest_version, "1.1.0");
        assert_eq!(payload.asset_name, "MiaoPic-Setup-win-x64.exe");
        assert!(payload.asset_is_installer);
        assert_eq!(payload.asset_size, 31000000);

        let same = build_payload_from_release("1.1.0", "LLLEIHH/MiaoPic", &rel);
        assert!(!same.update_available);
    }
}
