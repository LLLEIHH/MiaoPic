//! 浏览器扩展本机 HTTP 采集处理器（`GET /ingest/ping` + `POST /ingest/web-capture`，E4）。
//!
//! 安全边界：
//! 1. 仅使用独立签发的 `ingest_token`（与高权 MCP Token 严格隔离，仅限入库写权限）；
//! 2. 若携带 `Origin`，仅放行 `chrome-extension://`、`edge-extension://`、`moz-extension://` 或回环地址；
//! 3. 只读素材库硬拦截返回 403，绝不覆盖任何已有原图。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, ToSocketAddrs};
use std::path::PathBuf;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};

use miaopic_ai::http::{send_request_checked_redirects, HttpRequest};
use miaopic_core::agent_tools::MutationNotice;
use miaopic_core::db::ai_meta::{self, AssetAiMetadata, LoraRef, ProvenanceType};
use miaopic_core::db::asset_detail::{self, AssetMetaPatch};
use miaopic_core::db::migrate::now_ms;
use miaopic_core::db::pool;
use miaopic_core::db::roots::{self, RootMode};
use miaopic_core::db::taxonomy::TaxonomyGuard;
use miaopic_core::error::{MiaoError, MiaoResult};
use miaopic_core::import::clipboard::import_clipboard_bytes_with_mode;
use miaopic_core::ingest_meta;

use crate::protocol::{McpRuntimeState, MCP_SERVER_VERSION};

const MAX_REMOTE_IMAGE_BYTES: usize = 20 * 1024 * 1024;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebCaptureAiMeta {
    #[serde(default)]
    pub generator: String,
    #[serde(default)]
    pub positive_prompt: String,
    #[serde(default)]
    pub negative_prompt: String,
    #[serde(default)]
    pub seed: String,
    #[serde(default)]
    pub sampler: String,
    #[serde(default)]
    pub steps: Option<i64>,
    #[serde(default)]
    pub cfg_scale: Option<f64>,
    #[serde(default)]
    pub base_model: String,
    #[serde(default)]
    pub loras: Vec<LoraRef>,
    #[serde(default)]
    pub provenance_type: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebCapturePayload {
    #[serde(default)]
    pub image_base64: Option<String>,
    #[serde(default)]
    pub image_url: Option<String>,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub target_folder_id: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub ai_metadata: Option<WebCaptureAiMeta>,
}

/// 校验 `/ingest/*` 的 `Origin` 头（仅允许合法浏览器扩展或严格本机回环源；拒绝 `null` 与前缀绕过）。
pub fn is_allowed_ingest_origin(origin: &str) -> bool {
    let o = origin.trim();
    if o.is_empty() || o.eq_ignore_ascii_case("null") || o.contains('\r') || o.contains('\n') {
        return false;
    }
    let lower = o.to_ascii_lowercase();
    for prefix in ["chrome-extension://", "edge-extension://", "moz-extension://"] {
        if let Some(ext_id) = lower.strip_prefix(prefix) {
            return !ext_id.is_empty()
                && !ext_id.contains('/')
                && !ext_id.contains('@')
                && !ext_id.contains(char::is_whitespace);
        }
    }
    crate::http_server::is_loopback_origin(o)
}

/// 构造 `GET /ingest/ping` 响应（不暴露敏感路径或令牌）。
pub fn build_ping_response(state: &McpRuntimeState) -> Value {
    let snap = state.snapshot();
    let ui = state.ui_context.read().clone();
    json!({
        "ok": true,
        "service": "miaopic-ingest",
        "version": MCP_SERVER_VERSION,
        "desktopOnline": ui.desktop_online,
        "libraryOpen": snap.db_path.is_some(),
        "libraryName": ui.library_name.unwrap_or_default(),
        "readOnly": snap.read_only,
    })
}

/// 执行 `POST /ingest/web-capture`：解码/拉取图片 → 安全入库 → 合并 AI 元数据与来源 → 触发 UI 刷新。
pub fn handle_web_capture(state: &McpRuntimeState, payload: WebCapturePayload) -> MiaoResult<Value> {
    let snap = state.snapshot();
    if snap.read_only {
        return Err(MiaoError::InvalidArgs("只读素材库禁止浏览器扩展写入".into()));
    }
    let Some(db_path) = snap.db_path else {
        return Err(MiaoError::InvalidArgs("桌面端当前未打开任何素材库".into()));
    };

    let bytes = resolve_image_bytes(&payload)?;
    let primary_root = pool::with_ro(&db_path, |db| {
        let all = roots::list(db.conn())?;
        all.into_iter()
            .find(|r| !r.is_offline)
            .ok_or_else(|| MiaoError::VolumeOffline("当前素材库没有可用的在线根目录".into()))
    })?;

    let root_path = PathBuf::from(&primary_root.root_path);
    let is_indexed = primary_root.mode == RootMode::Indexed;
    let file_name = payload
        .file_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| derive_file_name(&payload, &bytes));

    let outcome = pool::with_rw(&db_path, |db| {
        import_clipboard_bytes_with_mode(
            db.conn(),
            &primary_root.id,
            &root_path,
            &bytes,
            Some(&file_name),
            payload.target_folder_id.as_deref(),
            is_indexed,
        )
    })?;

    // 合并嵌入式图像元数据 + 浏览器站点适配器提取的 Prompt/模型/来源信息
    let mut merged_ai = pool::with_ro(&db_path, |db| {
        let det = asset_detail::asset_detail(db.conn(), &outcome.asset_id)?;
        Ok(det.and_then(|d| {
            ingest_meta::inspect_bytes_ai_metadata(&d.id, &bytes, &d.ext, &d.file_hash)
        }))
    })?
    .unwrap_or_else(|| AssetAiMetadata {
        asset_id: outcome.asset_id.clone(),
        ..Default::default()
    });
    merged_ai.asset_id = outcome.asset_id.clone();

    if let Some(ext_ai) = &payload.ai_metadata {
        if !ext_ai.generator.trim().is_empty() {
            merged_ai.generator = ext_ai.generator.trim().to_string();
        }
        if !ext_ai.positive_prompt.trim().is_empty() {
            merged_ai.positive_prompt = ext_ai.positive_prompt.trim().to_string();
        }
        if !ext_ai.negative_prompt.trim().is_empty() {
            merged_ai.negative_prompt = ext_ai.negative_prompt.trim().to_string();
        }
        if !ext_ai.seed.trim().is_empty() {
            merged_ai.seed = ext_ai.seed.trim().to_string();
        }
        if !ext_ai.sampler.trim().is_empty() {
            merged_ai.sampler = ext_ai.sampler.trim().to_string();
        }
        if ext_ai.steps.is_some() {
            merged_ai.steps = ext_ai.steps;
        }
        if ext_ai.cfg_scale.is_some() {
            merged_ai.cfg_scale = ext_ai.cfg_scale;
        }
        if !ext_ai.base_model.trim().is_empty() {
            merged_ai.base_model = ext_ai.base_model.trim().to_string();
        }
        if !ext_ai.loras.is_empty() {
            merged_ai.loras = ext_ai.loras.clone();
        }
        if let Some(pt) = ext_ai.provenance_type.as_deref() {
            if let Ok(parsed) = ProvenanceType::parse(pt) {
                merged_ai.provenance_type = parsed;
            }
        }
    }

    let has_ai_hint = !merged_ai.generator.is_empty()
        || !merged_ai.positive_prompt.is_empty()
        || !merged_ai.base_model.is_empty();
    if merged_ai.provenance_type == ProvenanceType::Unknown {
        merged_ai.provenance_type = if has_ai_hint {
            ProvenanceType::AiGenerated
        } else {
            ProvenanceType::ReferenceOnly
        };
    }
    merged_ai.updated_at = now_ms();

    let source_url = payload
        .source_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let note = payload
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let (applied_tags, queued_suggested) = pool::with_rw(&db_path, |db| {
        // 浏览器扩展用户手选/规则标签尊重词表规范（别名自动归一；若开启受控词表且不认识则入建议池）
        let mut add_tags = Vec::new();
        let mut suggested = Vec::new();
        if !payload.tags.is_empty() {
            let guard = TaxonomyGuard::load(db.conn())?;
            let eval = guard.filter_tags(&payload.tags);
            add_tags = eval.allowed;
            if !eval.blocked.is_empty() {
                suggested = eval.blocked.iter().map(|b| b.name.clone()).collect();
                let _ = miaopic_core::db::proposals::record_suggested_tags(
                    db.conn(),
                    &outcome.asset_id,
                    &eval.blocked,
                );
            }
        }

        if source_url.is_some() || note.is_some() || !add_tags.is_empty() {
            let patch = AssetMetaPatch {
                source_url: source_url.clone(),
                note: note.clone(),
                add_tags: add_tags.clone(),
                ..Default::default()
            };
            asset_detail::update_meta(db.conn_mut(), std::slice::from_ref(&outcome.asset_id), &patch)?;
        }

        ai_meta::upsert_ai_metadata(db.conn(), &merged_ai, true)?;
        Ok((add_tags, suggested))
    })?;

    if let Some(hook) = state.mutation_hook.read().as_ref() {
        hook(&MutationNotice {
            batch_id: String::new(),
            scopes: vec!["assets".into(), "tags".into(), "web_capture".into()],
            board_id: None,
            asset_ids: vec![outcome.asset_id.clone()],
        });
    }

    Ok(json!({
        "ok": true,
        "assetId": outcome.asset_id,
        "fileName": outcome.file_name,
        "width": outcome.width,
        "height": outcome.height,
        "duplicate": outcome.duplicate,
        "provenanceType": merged_ai.provenance_type.as_str(),
        "generator": merged_ai.generator,
        "appliedTags": applied_tags,
        "suggestedTagsQueued": queued_suggested,
    }))
}

fn is_blocked_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || a == 0
        || (a == 100 && (64..=127).contains(&b)) // RFC 6598 CGNAT
        || (a == 198 && (b == 18 || b == 19)) // 基准测试网段
}

fn is_blocked_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_blocked_ipv4(v4);
    }
    let seg0 = ip.segments()[0];
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (seg0 & 0xfe00) == 0xfc00 // fc00::/7 ULA 私网
        || (seg0 & 0xffc0) == 0xfe80 // fe80::/10 链路本地
}

/// 严格校验远程采集图片 URL：禁止访问本机回环、私网、云元数据 IP 及非法主机名（防 SSRF）。
pub(crate) fn validate_public_image_url(raw_url: &str) -> MiaoResult<()> {
    let trimmed = raw_url.trim();
    let (https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(MiaoError::InvalidArgs("imageUrl 仅允许 http:// 或 https:// 协议".into()));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(MiaoError::InvalidArgs("imageUrl 主机格式非法".into()));
    }
    let (host, port) = if authority.starts_with('[') {
        let Some(end) = authority.find(']') else {
            return Err(MiaoError::InvalidArgs("imageUrl IPv6 主机缺少闭合括号".into()));
        };
        let h = &authority[1..end];
        let tail = &authority[end + 1..];
        let p = if let Some(ps) = tail.strip_prefix(':') {
            ps.parse::<u16>().map_err(|_| MiaoError::InvalidArgs("imageUrl 端口非法".into()))?
        } else if tail.is_empty() {
            if https { 443 } else { 80 }
        } else {
            return Err(MiaoError::InvalidArgs("imageUrl 主机格式非法".into()));
        };
        (h, p)
    } else if let Some((h, ps)) = authority.rsplit_once(':') {
        let p = ps.parse::<u16>().map_err(|_| MiaoError::InvalidArgs("imageUrl 端口非法".into()))?;
        (h, p)
    } else {
        (authority, if https { 443 } else { 80 })
    };

    let host_low = host.trim_end_matches('.').to_ascii_lowercase();
    if host_low.is_empty()
        || host_low == "localhost"
        || host_low.ends_with(".localhost")
        || host_low.ends_with(".local")
        || host_low.ends_with(".internal")
    {
        return Err(MiaoError::InvalidArgs("SSRF 防护：禁止从本机或内网域名拉取图片".into()));
    }

    if let Ok(ip) = host_low.parse::<IpAddr>() {
        let blocked = match ip {
            IpAddr::V4(v4) => is_blocked_ipv4(v4),
            IpAddr::V6(v6) => is_blocked_ipv6(v6),
        };
        if blocked {
            return Err(MiaoError::InvalidArgs("SSRF 防护：禁止从回环、私网或元数据 IP 拉取图片".into()));
        }
        return Ok(());
    }

    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| MiaoError::IoPermission(format!("解析远程图片域名失败: {e}")))?
        .collect();
    if addrs.is_empty() {
        return Err(MiaoError::IoPermission("远程图片域名未解析到有效地址".into()));
    }
    for sock in addrs {
        let blocked = match sock.ip() {
            IpAddr::V4(v4) => is_blocked_ipv4(v4),
            IpAddr::V6(v6) => is_blocked_ipv6(v6),
        };
        if blocked {
            return Err(MiaoError::InvalidArgs(
                "SSRF 防护：目标域名解析到回环或内网地址，已拦截".into(),
            ));
        }
    }
    Ok(())
}

fn resolve_image_bytes(payload: &WebCapturePayload) -> MiaoResult<Vec<u8>> {
    if let Some(b64_raw) = payload.image_base64.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        // 兼容 data:image/png;base64,... 与纯 base64
        let stripped = match b64_raw.split_once(";base64,") {
            Some((_, rest)) => rest,
            None => b64_raw,
        };
        let cleaned: String = stripped.chars().filter(|c| !c.is_whitespace()).collect();
        let bytes = BASE64
            .decode(cleaned.as_bytes())
            .map_err(|e| MiaoError::InvalidArgs(format!("imageBase64 解码失败: {e}")))?;
        if bytes.is_empty() {
            return Err(MiaoError::InvalidArgs("imageBase64 图像数据为空".into()));
        }
        return Ok(bytes);
    }

    if let Some(url) = payload.image_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let resp = send_request_checked_redirects(
            &HttpRequest {
                method: "GET".into(),
                url: url.to_string(),
                headers: vec![("Accept".into(), "image/*,*/*;q=0.8".into())],
                body: None,
                timeout_ms: 15_000,
            },
            3,
            MAX_REMOTE_IMAGE_BYTES,
            validate_public_image_url,
        )?;
        if !(200..300).contains(&resp.status) {
            return Err(MiaoError::IoPermission(format!(
                "拉取远程图片失败 HTTP {}",
                resp.status
            )));
        }
        if resp.body.is_empty() {
            return Err(MiaoError::InvalidArgs("远程图片响应为空".into()));
        }
        if resp.body.len() > MAX_REMOTE_IMAGE_BYTES {
            return Err(MiaoError::InvalidArgs("远程图片超过 20MB 采集上限".into()));
        }
        return Ok(resp.body);
    }

    Err(MiaoError::InvalidArgs(
        "必须提供 imageBase64 或 imageUrl 之一".into(),
    ))
}

fn derive_file_name(payload: &WebCapturePayload, bytes: &[u8]) -> String {
    let ext = if bytes.starts_with(b"\x89PNG") {
        "png"
    } else if bytes.starts_with(b"RIFF") && bytes.len() > 12 && &bytes[8..12] == b"WEBP" {
        "webp"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpg"
    } else {
        "png"
    };
    let prefix = payload
        .ai_metadata
        .as_ref()
        .map(|m| m.generator.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("web_capture");
    format!("{prefix}_{}.{ext}", now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::Arc;

    use miaopic_core::db::ai_audit::ActionSource;
    use miaopic_core::db::roots::NewLibraryRoot;
    use miaopic_core::db::{migrate, Db, OpenMode};
    use tempfile::TempDir;

    use crate::http_server::McpHttpServerHandle;

    #[test]
    fn ingest_origin_allows_extensions_and_blocks_random_web() {
        assert!(is_allowed_ingest_origin("chrome-extension://abcdefghijklmnop"));
        assert!(is_allowed_ingest_origin("edge-extension://1234567890"));
        assert!(is_allowed_ingest_origin("http://127.0.0.1:47821"));
        assert!(!is_allowed_ingest_origin("https://evil.example.com"));
        assert!(!is_allowed_ingest_origin("http://midjourney.com"));
    }

    #[test]
    fn http_web_capture_enforces_ingest_token_and_imports_asset_with_ai_meta() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("cap.db");
        let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        roots::create(
            db.conn(),
            NewLibraryRoot {
                name: "采集库",
                root_path: &tmp.path().to_string_lossy().replace('\\', "/"),
                volume_id: None,
                mode: RootMode::Managed,
            },
        )
        .unwrap();
        // 允许自由标签以便验证采集打标
        miaopic_core::db::taxonomy::set_allow_ai_free_tags(db.conn(), true).unwrap();
        drop(db);

        let state = Arc::new(McpRuntimeState::new(ActionSource::McpHttp));
        state.set_library(Some(db_path.clone()), false);
        state.set_ingest_token(Some("mp_ing_test_token_123".into()));

        let mut srv = McpHttpServerHandle::start(
            0,
            "mp_mcp_high_priv_999".into(),
            Arc::clone(&state),
            None,
        )
        .unwrap();
        let port = srv.port();

        // 1. Ping should work with chrome-extension origin
        let ping_resp = send_raw_http(
            port,
            "GET /ingest/ping HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: chrome-extension://abc\r\nConnection: close\r\n\r\n",
        );
        assert!(ping_resp.starts_with("HTTP/1.1 200 OK"), "{ping_resp}");
        assert!(ping_resp.contains("Access-Control-Allow-Origin: chrome-extension://abc"));

        // 2. Using MCP token on /ingest/web-capture must be rejected with 401
        let png = tiny_png();
        let body = serde_json::to_string(&json!({
            "imageBase64": format!("data:image/png;base64,{}", BASE64.encode(&png)),
            "fileName": "mj_sample.png",
            "sourceUrl": "https://www.midjourney.com/jobs/demo-1",
            "tags": ["赛博参考"],
            "aiMetadata": {
                "generator": "midjourney",
                "positivePrompt": "neon samurai in rain --v 6.1",
                "seed": "778899",
                "baseModel": "v6.1"
            }
        }))
        .unwrap();

        let bad_req = format!(
            "POST /ingest/web-capture HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: chrome-extension://abc\r\nAuthorization: Bearer mp_mcp_high_priv_999\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let bad_resp = send_raw_http(port, &bad_req);
        assert!(bad_resp.starts_with("HTTP/1.1 401"), "{bad_resp}");

        // 3. Valid ingest token + chrome-extension origin succeeds
        let ok_req = format!(
            "POST /ingest/web-capture HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: chrome-extension://abc\r\nAuthorization: Bearer mp_ing_test_token_123\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let ok_resp = send_raw_http(port, &ok_req);
        assert!(ok_resp.starts_with("HTTP/1.1 200 OK"), "{ok_resp}");
        let json_body: Value = serde_json::from_str(ok_resp.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        let aid = json_body["assetId"].as_str().unwrap();

        let db = Db::open(&db_path, OpenMode::ReadOnly).unwrap();
        let ai = ai_meta::get_ai_metadata(db.conn(), aid).unwrap().unwrap();
        assert_eq!(ai.generator, "midjourney");
        assert_eq!(ai.base_model, "v6.1");
        assert_eq!(ai.provenance_type, ProvenanceType::AiGenerated);
        let det = asset_detail::asset_detail(db.conn(), aid).unwrap().unwrap();
        assert_eq!(det.source_url, "https://www.midjourney.com/jobs/demo-1");
        assert!(det.tags.iter().any(|t| t.name == "赛博参考"));

        srv.stop();
    }

    fn send_raw_http(port: u16, req: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    fn tiny_png() -> Vec<u8> {
        let img = miaopic_core::media::DecodedImage {
            width: 4,
            height: 4,
            rgba: vec![90, 150, 220, 255].repeat(16),
            has_alpha: false,
        };
        miaopic_core::media::resize::encode_webp(&img, 80)
    }

    #[test]
    fn validate_public_image_url_blocks_loopback_private_and_ipv4_mapped_ssrf() {
        for blocked in [
            "http://127.0.0.1:8080/secret.png",
            "http://localhost/internal.png",
            "http://169.254.169.254/latest/meta-data/",
            "http://10.0.0.1/lan.png",
            "http://192.168.1.5/nas.png",
            "http://172.16.0.9/corp.png",
            "http://[::1]:8080/a.png",
            "http://[::ffff:127.0.0.1]/a.png",
            "http://[::ffff:169.254.169.254]/a.png",
            "file:///C:/Windows/win.ini",
        ] {
            assert!(
                validate_public_image_url(blocked).is_err(),
                "SSRF URL must be blocked: {blocked}"
            );
        }
    }
}
