//! Pinterest 视觉相似图搜索本机回环托管服务与官方扩展 API 客户端。
//!
//! 架构与安全设计：
//! 1. 仅绑定 `127.0.0.1:0` 临时回环端口，不与 MCP 端口冲突，即便 MCP 关闭也可独立运行；
//! 2. 所有会话路径使用 128-bit 随机不可预测令牌，校验 `Host`（防 DNS Rebinding）与 `Origin`（防 CSRF）；
//! 3. 将任意 MiaoPic 支持格式（JPG/PNG/WebP/PSD/RAW/HEIC/HDR/EXR 等）经由 Rust 色彩管理预览管线
//!    转码为 <=1024px sRGB JPEG，直接上传至 Pinterest 视觉搜索扩展接口
//!    (`PUT https://api.pinterest.com/v3/visual_search/extension/image/`)，零登录、零浏览器插件、自动走系统代理；
//! 4. 结果页在用户默认浏览器中打开，支持点击直达 `pinterest.com/pin/<id>/`、拖动原图框选局部区域重搜、
//!    翻页加载更多，以及一键保存结果图回当前 MiaoPic 素材库（严格限制仅允许 `*.pinimg.com` HTTPS 图片并复用 SSRF/只读校验）。

use std::collections::VecDeque;
use std::io::{BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use miaopic_ai::http::{send_request, HttpRequest};
use miaopic_ai::generate_secure_token;
use miaopic_core::db::asset_detail;
use miaopic_core::db::migrate::now_ms;
use miaopic_core::db::pool;
use miaopic_core::error::{MiaoError, MiaoResult};
use miaopic_core::media::hdr_export::{encode_clean_jpeg, ExportColorSpace};
use miaopic_core::media::router::Router;

use crate::http_server::{
    constant_time_eq, is_loopback_host_header, read_bounded_line, read_http_body,
};
use crate::protocol::McpRuntimeState;
use crate::web_capture::{handle_web_capture, validate_public_image_url, WebCapturePayload};

pub const PINTEREST_VISUAL_SEARCH_ENDPOINT: &str =
    "https://api.pinterest.com/v3/visual_search/extension/image/";

const PINTEREST_PAGE_TEMPLATE: &str = include_str!("pinterest_search_page.html");
const MAX_SESSIONS: usize = 16;
const MAX_CONCURRENT_CONNS: usize = 24;
const MAX_HEADER_LINE_BYTES: usize = 16 * 1024;
const MAX_HEADER_COUNT: usize = 64;
const MAX_API_BODY_BYTES: usize = 64 * 1024;
const UPLOAD_MAX_EDGE: u32 = 1024;
const UPLOAD_JPEG_QUALITY: u8 = 88;
const PINTEREST_HTTP_TIMEOUT_MS: u32 = 25_000;

struct ConnSlotGuard(Arc<AtomicUsize>);
impl Drop for ConnSlotGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Clone)]
struct PinterestSearchSession {
    token: String,
    file_name: String,
    natural_width: u32,
    natural_height: u32,
    jpeg_width: u32,
    jpeg_height: u32,
    jpeg_bytes: Arc<Vec<u8>>,
    created_at_ms: i64,
}

/// 新建 Pinterest 相似图搜索会话后返回给桌面端打开浏览器的元数据。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedPinterestSession {
    pub url: String,
    pub token: String,
    pub file_name: String,
    pub width: u32,
    pub height: u32,
}

/// 标准化后的单条 Pinterest 相似图结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PinterestPinItem {
    pub id: String,
    pub pin_url: String,
    pub visual_search_url: String,
    pub image_medium_url: String,
    pub image_large_url: String,
    pub width: u32,
    pub height: u32,
    pub large_width: u32,
    pub large_height: u32,
    pub title: String,
    pub description: String,
    pub domain: String,
    pub link: String,
    pub repin_count: i64,
    pub is_video: bool,
}

/// 一次 Pinterest 视觉搜索查询响应。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PinterestQueryResponse {
    pub ok: bool,
    pub items: Vec<PinterestPinItem>,
    pub bookmark: String,
    pub has_more: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct QueryRequestPayload {
    x: Option<f64>,
    y: Option<f64>,
    w: Option<f64>,
    h: Option<f64>,
    bookmark: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SavePinRequestPayload {
    image_url: String,
    pin_id: String,
    title: String,
}

/// 惰性启动的本机 `127.0.0.1` Pinterest 相似图搜索托管服务器（退出时自动停服清理会话内存）。
pub struct PinterestSearchServerHandle {
    addr: SocketAddr,
    stop_flag: Arc<AtomicBool>,
    active_conns: Arc<AtomicUsize>,
    worker: Mutex<Option<JoinHandle<()>>>,
    sessions: Arc<RwLock<VecDeque<PinterestSearchSession>>>,
}

impl PinterestSearchServerHandle {
    /// 启动默认指向 Pinterest 官方视觉搜索接口的本机回环服务器。
    pub fn start(state: Arc<McpRuntimeState>) -> MiaoResult<Self> {
        Self::start_with_endpoint(state, PINTEREST_VISUAL_SEARCH_ENDPOINT.to_string())
    }

    /// 启动并允许注入自定义上游端点（供单元测试对接本地 Mock HTTP Server）。
    pub fn start_with_endpoint(
        state: Arc<McpRuntimeState>,
        api_endpoint: String,
    ) -> MiaoResult<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| MiaoError::IoPermission(format!("绑定 Pinterest 搜索本地端口失败: {e}")))?;
        let addr = listener
            .local_addr()
            .map_err(|e| MiaoError::IoPermission(format!("获取本地监听地址失败: {e}")))?;
        let port = addr.port();

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);
        let sessions = Arc::new(RwLock::new(VecDeque::<PinterestSearchSession>::new()));
        let sessions_bg = Arc::clone(&sessions);
        let endpoint_arc = Arc::new(api_endpoint);
        let active_conns = Arc::new(AtomicUsize::new(0));
        let active_conns_handle = Arc::clone(&active_conns);

        let worker = thread::Builder::new()
            .name("miaopic-pinterest-http".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if stop_bg.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(mut stream) = stream else {
                        continue;
                    };
                    let prev = active_conns.fetch_add(1, Ordering::AcqRel);
                    if prev >= MAX_CONCURRENT_CONNS {
                        active_conns.fetch_sub(1, Ordering::AcqRel);
                        let _ = write_json_resp(
                            &mut stream,
                            503,
                            "Service Unavailable",
                            &json!({ "ok": false, "error": "本地请求过于频繁，请稍后重试" }),
                        );
                        continue;
                    }
                    let guard = ConnSlotGuard(Arc::clone(&active_conns));
                    let state_c = Arc::clone(&state);
                    let sessions_c = Arc::clone(&sessions_bg);
                    let ep_c = Arc::clone(&endpoint_arc);
                    let _ = thread::Builder::new()
                        .name("miaopic-pinterest-conn".into())
                        .spawn(move || {
                            let _slot = guard;
                            let _ = handle_connection(stream, port, &state_c, &sessions_c, &ep_c);
                        });
                }
            })
            .map_err(|e| MiaoError::IoPermission(format!("启动 Pinterest 搜索服务线程失败: {e}")))?;

        Ok(Self {
            addr,
            stop_flag,
            active_conns: active_conns_handle,
            worker: Mutex::new(Some(worker)),
            sessions,
        })
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// 为指定素材解码生成上传用 JPEG 并注册一次性搜索会话，返回可供系统浏览器直接打开的 URL。
    pub fn create_session_for_asset(
        &self,
        db_path: &Path,
        cache_root: &Path,
        asset_id: &str,
    ) -> MiaoResult<CreatedPinterestSession> {
        let aid = asset_id.trim();
        if aid.is_empty() {
            return Err(MiaoError::InvalidArgs("素材 ID 不能为空".into()));
        }
        let meta = pool::with_ro(db_path, |db| {
            let mut list = asset_detail::resolve_assets_meta(db.conn(), &[aid.to_string()])?;
            list.pop().ok_or_else(|| MiaoError::InvalidArgs("未找到指定素材记录".into()))
        })?;
        if meta.is_offline || meta.abs_path.is_empty() || !Path::new(&meta.abs_path).is_file() {
            return Err(MiaoError::VolumeOffline(
                "原图不可访问或所在卷已离线，无法上传至 Pinterest 搜索".into(),
            ));
        }

        let hash_opt = (!meta.file_hash.trim().is_empty()).then_some(meta.file_hash.as_str());
        let (jpeg_bytes, jpeg_w, jpeg_h, nat_w, nat_h) =
            prepare_upload_jpeg(Path::new(&meta.abs_path), cache_root, hash_opt)?;

        let natural_width = if meta.natural_width > 0 {
            meta.natural_width as u32
        } else {
            nat_w
        };
        let natural_height = if meta.natural_height > 0 {
            meta.natural_height as u32
        } else {
            nat_h
        };
        let file_name = if meta.file_name.trim().is_empty() {
            Path::new(&meta.abs_path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("image.jpg")
                .to_string()
        } else {
            meta.file_name.trim().to_string()
        };

        let token = generate_secure_token("ps_");
        let session = PinterestSearchSession {
            token: token.clone(),
            file_name: file_name.clone(),
            natural_width,
            natural_height,
            jpeg_width: jpeg_w,
            jpeg_height: jpeg_h,
            jpeg_bytes: Arc::new(jpeg_bytes),
            created_at_ms: now_ms(),
        };

        {
            let mut guard = self.sessions.write();
            while guard.len() >= MAX_SESSIONS {
                guard.pop_front();
            }
            guard.push_back(session);
        }

        Ok(CreatedPinterestSession {
            url: format!("http://127.0.0.1:{}/pinterest-search/{token}", self.addr.port()),
            token,
            file_name,
            width: natural_width,
            height: natural_height,
        })
    }

    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(120));
        if let Some(h) = self.worker.lock().take() {
            let _ = h.join();
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while self.active_conns.load(Ordering::Acquire) > 0 && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        self.sessions.write().clear();
    }
}

impl Drop for PinterestSearchServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 统一走 MiaoPic Rust 色彩管理预览解码管线将任意支持格式转码为 <=1024px 的洁净 sRGB JPEG。
fn prepare_upload_jpeg(
    source_path: &Path,
    cache_root: &Path,
    known_hash: Option<&str>,
) -> MiaoResult<(Vec<u8>, u32, u32, u32, u32)> {
    let router = Router::new(cache_root);
    let outcome = router.decode_preview_direct(source_path, known_hash, UPLOAD_MAX_EDGE, None)?;
    let mut rgba = outcome.decoded.rgba;
    let w = outcome.decoded.width;
    let h = outcome.decoded.height;
    if w == 0 || h == 0 {
        return Err(MiaoError::DecodeFailed("解码后的图像尺寸为空".into()));
    }
    // 若像素为预乘 Alpha，先按 Porter-Duff source-over 精确混合到白底并置 Alpha=255，
    // 防止 `encode_clean_jpeg` 按直通 Alpha 公式二次乘以 Alpha 造成半透明边缘发暗。
    if outcome.premultiplied && outcome.decoded.has_alpha {
        for px in rgba.chunks_exact_mut(4) {
            let inv = 255u8.saturating_sub(px[3]);
            px[0] = px[0].saturating_add(inv);
            px[1] = px[1].saturating_add(inv);
            px[2] = px[2].saturating_add(inv);
            px[3] = 255;
        }
    }
    let jpeg = encode_clean_jpeg(
        &rgba,
        w,
        h,
        UPLOAD_JPEG_QUALITY,
        [255, 255, 255],
        ExportColorSpace::Srgb,
    )?;
    Ok((jpeg, w, h, outcome.natural_width, outcome.natural_height))
}

fn clamp_crop_rect(x: Option<f64>, y: Option<f64>, w: Option<f64>, h: Option<f64>) -> (f64, f64, f64, f64) {
    let mut cx = x.filter(|v| v.is_finite()).unwrap_or(0.0).clamp(0.0, 0.98);
    let mut cy = y.filter(|v| v.is_finite()).unwrap_or(0.0).clamp(0.0, 0.98);
    let mut cw = w.filter(|v| v.is_finite()).unwrap_or(1.0).clamp(0.02, 1.0);
    let mut ch = h.filter(|v| v.is_finite()).unwrap_or(1.0).clamp(0.02, 1.0);
    if cx + cw > 1.0 {
        cw = (1.0 - cx).max(0.02);
        if cx + cw > 1.0 {
            cx = (1.0 - cw).max(0.0);
        }
    }
    if cy + ch > 1.0 {
        ch = (1.0 - cy).max(0.02);
        if cy + ch > 1.0 {
            cy = (1.0 - ch).max(0.0);
        }
    }
    (cx, cy, cw, ch)
}

fn format_coord(v: f64) -> String {
    if v.abs() < 1e-6 {
        "0".to_string()
    } else if (v - 1.0).abs() < 1e-6 {
        "1".to_string()
    } else {
        format!("{v:.6}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

/// 构造 `multipart/form-data` 请求体（与 Pinterest 官方浏览器扩展视觉搜索协议一致）。
pub(crate) fn build_pinterest_multipart_body(
    jpeg_bytes: &[u8],
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    bookmark: Option<&str>,
) -> (String, Vec<u8>) {
    let boundary = format!("----MiaoPicPin{}", &generate_secure_token("")[..24]);
    let mut body = Vec::with_capacity(jpeg_bytes.len() + 1024);

    let push_text_field = |buf: &mut Vec<u8>, name: &str, value: &str| {
        buf.extend_from_slice(b"--");
        buf.extend_from_slice(boundary.as_bytes());
        buf.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
        buf.extend_from_slice(name.as_bytes());
        buf.extend_from_slice(b"\"\r\n\r\n");
        buf.extend_from_slice(value.as_bytes());
        buf.extend_from_slice(b"\r\n");
    };

    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(
        b"\r\nContent-Disposition: form-data; name=\"image\"; filename=\"image.jpg\"\r\n\
          Content-Type: image/jpeg\r\n\r\n",
    );
    body.extend_from_slice(jpeg_bytes);
    body.extend_from_slice(b"\r\n");

    push_text_field(&mut body, "x", &format_coord(x));
    push_text_field(&mut body, "y", &format_coord(y));
    push_text_field(&mut body, "w", &format_coord(w));
    push_text_field(&mut body, "h", &format_coord(h));
    push_text_field(&mut body, "base_scheme", "https");
    if let Some(bm) = bookmark.map(str::trim).filter(|s| !s.is_empty()) {
        if !bm.contains('\r') && !bm.contains('\n') {
            push_text_field(&mut body, "bookmark", bm);
        }
    }

    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"--\r\n");

    (format!("multipart/form-data; boundary={boundary}"), body)
}

fn is_safe_pin_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn sanitize_http_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        trimmed.to_string()
    } else {
        String::new()
    }
}

/// 严格校验允许从结果页导入 MiaoPic 的 Pinterest 图片链接（仅放行 `https://*.pinimg.com/`）。
pub(crate) fn is_allowed_pinterest_image_url(raw_url: &str) -> bool {
    let trimmed = raw_url.trim();
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains(char::is_whitespace) {
        return false;
    }
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .trim_end_matches('.')
        .to_ascii_lowercase();
    host == "pinimg.com" || host.ends_with(".pinimg.com")
}

/// 调用 Pinterest 视觉搜索接口并解析为安全洁净的结果集合。
pub fn query_pinterest_visual_search_at(
    endpoint: &str,
    jpeg_bytes: &[u8],
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    bookmark: Option<&str>,
) -> MiaoResult<PinterestQueryResponse> {
    let (content_type, body) = build_pinterest_multipart_body(jpeg_bytes, x, y, w, h, bookmark);
    let resp = send_request(&HttpRequest {
        method: "PUT".into(),
        url: endpoint.to_string(),
        headers: vec![
            ("Content-Type".into(), content_type),
            ("Accept".into(), "application/json".into()),
        ],
        body: Some(body),
        timeout_ms: PINTEREST_HTTP_TIMEOUT_MS,
    })
    .map_err(|e| {
        MiaoError::IoPermission(format!(
            "无法连接到 Pinterest 视觉搜索服务：{e}"
        ))
    })?;

    if resp.status != 200 {
        return Err(MiaoError::IoPermission(format!(
            "Pinterest 视觉搜索接口返回 HTTP {}，请稍后重试",
            resp.status
        )));
    }

    let parsed: Value = serde_json::from_slice(&resp.body)
        .map_err(|e| MiaoError::IoPermission(format!("解析 Pinterest 响应失败: {e}")))?;
    if parsed.get("status").and_then(Value::as_str) != Some("success") {
        let msg = parsed
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Pinterest 返回非成功状态");
        return Err(MiaoError::IoPermission(format!("Pinterest 搜索失败：{msg}")));
    }

    let mut items = Vec::new();
    if let Some(arr) = parsed.get("data").and_then(Value::as_array) {
        items.reserve(arr.len());
        for entry in arr {
            let Some(id_raw) = entry.get("id").and_then(Value::as_str) else {
                continue;
            };
            let id = id_raw.trim();
            if !is_safe_pin_id(id) {
                continue;
            }
            let med_url = sanitize_http_url(
                entry
                    .get("image_medium_url")
                    .and_then(Value::as_str)
                    .or_else(|| entry.get("image_large_url").and_then(Value::as_str))
                    .or_else(|| entry.get("image_square_url").and_then(Value::as_str))
                    .unwrap_or(""),
            );
            let large_url = sanitize_http_url(
                entry
                    .get("image_large_url")
                    .and_then(Value::as_str)
                    .unwrap_or(&med_url),
            );
            if med_url.is_empty() && large_url.is_empty() {
                continue;
            }
            let med_w = entry
                .pointer("/image_medium_size_pixels/width")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            let med_h = entry
                .pointer("/image_medium_size_pixels/height")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            let large_w = entry
                .pointer("/image_large_size_pixels/width")
                .and_then(Value::as_u64)
                .unwrap_or(u64::from(med_w)) as u32;
            let large_h = entry
                .pointer("/image_large_size_pixels/height")
                .and_then(Value::as_u64)
                .unwrap_or(u64::from(med_h)) as u32;

            let width = if med_w > 0 { med_w } else if large_w > 0 { large_w } else { 474 };
            let height = if med_h > 0 { med_h } else if large_h > 0 { large_h } else { 600 };

            items.push(PinterestPinItem {
                id: id.to_string(),
                pin_url: format!("https://www.pinterest.com/pin/{id}/"),
                visual_search_url: format!("https://www.pinterest.com/pin/{id}/visual-search/"),
                image_medium_url: med_url,
                image_large_url: large_url,
                width,
                height,
                large_width: if large_w > 0 { large_w } else { width },
                large_height: if large_h > 0 { large_h } else { height },
                title: entry
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                description: entry
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                domain: entry
                    .get("domain")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                link: sanitize_http_url(entry.get("link").and_then(Value::as_str).unwrap_or("")),
                repin_count: entry.get("repin_count").and_then(Value::as_i64).unwrap_or(0),
                is_video: entry.get("is_video").and_then(Value::as_bool).unwrap_or(false),
            });
        }
    }

    let next_bookmark = parsed
        .get("bookmark")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "-end-")
        .unwrap_or("")
        .to_string();

    Ok(PinterestQueryResponse {
        ok: true,
        has_more: !next_bookmark.is_empty() && !items.is_empty(),
        bookmark: next_bookmark,
        items,
    })
}

fn find_session(
    sessions: &RwLock<VecDeque<PinterestSearchSession>>,
    token: &str,
) -> Option<PinterestSearchSession> {
    if token.is_empty() || token.len() > 128 {
        return None;
    }
    let guard = sessions.read();
    guard
        .iter()
        .find(|s| constant_time_eq(s.token.as_bytes(), token.as_bytes()))
        .cloned()
}

fn is_same_port_loopback_origin(origin: &str, port: u16) -> bool {
    let o = origin.trim().to_ascii_lowercase();
    o == format!("http://127.0.0.1:{port}") || o == format!("http://localhost:{port}")
}

fn escape_json_for_script_tag(json_text: &str) -> String {
    json_text
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn render_search_page_html(
    session: &PinterestSearchSession,
    state: &McpRuntimeState,
) -> String {
    let snap = state.snapshot();
    let ui = state.ui_context.read().clone();
    let is_dark = match ui.theme_mode.trim().to_ascii_lowercase().as_str() {
        "dark" => true,
        "light" => false,
        _ => ui.is_dark_theme,
    };
    let bootstrap = json!({
        "token": session.token,
        "fileName": session.file_name,
        "naturalWidth": session.natural_width,
        "naturalHeight": session.natural_height,
        "jpegWidth": session.jpeg_width,
        "jpegHeight": session.jpeg_height,
        "sourceUrl": format!("/pinterest-search/{}/source.jpg", session.token),
        "queryUrl": format!("/pinterest-search/{}/query", session.token),
        "saveUrl": format!("/pinterest-search/{}/save", session.token),
        "canSave": snap.db_path.is_some() && !snap.read_only,
        "readOnly": snap.read_only,
        "libraryName": ui.library_name.unwrap_or_default(),
        "isDark": is_dark,
        "createdAtMs": session.created_at_ms,
    });
    let safe_json = escape_json_for_script_tag(&bootstrap.to_string());
    PINTEREST_PAGE_TEMPLATE.replace("__BOOTSTRAP_JSON__", &safe_json)
}

fn derive_pin_file_name(pin_id: &str, title: &str) -> String {
    let cleaned: String = title
        .trim()
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .take(48)
        .collect::<String>()
        .trim()
        .trim_matches('.')
        .to_string();
    if cleaned.is_empty() {
        format!("pinterest_{pin_id}.jpg")
    } else {
        format!("{cleaned}_pin_{pin_id}.jpg")
    }
}

fn handle_connection(
    mut stream: TcpStream,
    port: u16,
    state: &McpRuntimeState,
    sessions: &RwLock<VecDeque<PinterestSearchSession>>,
    api_endpoint: &str,
) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

    let mut reader = BufReader::new(stream.try_clone()?);
    let request_line = match read_bounded_line(&mut reader, MAX_HEADER_LINE_BYTES) {
        Ok(Some(l)) => l,
        Ok(None) => return Ok(()),
        Err(_) => {
            return write_json_resp(
                &mut stream,
                431,
                "Request Header Fields Too Large",
                &json!({ "ok": false, "error": "Request line too long" }),
            );
        }
    };
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return write_json_resp(
            &mut stream,
            400,
            "Bad Request",
            &json!({ "ok": false, "error": "Bad request line" }),
        );
    }
    let method = parts[0];
    let path = parts[1].split('?').next().unwrap_or("/");

    let mut content_length: usize = 0;
    let mut is_chunked = false;
    let mut origin_header = String::new();
    let mut host_header = String::new();
    let mut header_count = 0usize;

    loop {
        let line = match read_bounded_line(&mut reader, MAX_HEADER_LINE_BYTES) {
            Ok(Some(l)) => l,
            Ok(None) => break,
            Err(_) => {
                return write_json_resp(
                    &mut stream,
                    431,
                    "Request Header Fields Too Large",
                    &json!({ "ok": false, "error": "Header line too long" }),
                );
            }
        };
        if line == "\r\n" || line == "\n" {
            break;
        }
        header_count += 1;
        if header_count > MAX_HEADER_COUNT {
            return write_json_resp(
                &mut stream,
                431,
                "Request Header Fields Too Large",
                &json!({ "ok": false, "error": "Too many headers" }),
            );
        }
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match kl.as_str() {
                "content-length" => content_length = val.parse::<usize>().unwrap_or(0),
                "transfer-encoding" if val.to_ascii_lowercase().contains("chunked") => {
                    is_chunked = true;
                }
                "origin" => origin_header = val.to_string(),
                "host" => host_header = val.to_string(),
                _ => {}
            }
        }
    }

    if !host_header.is_empty() && !is_loopback_host_header(&host_header) {
        return write_json_resp(
            &mut stream,
            403,
            "Forbidden",
            &json!({ "ok": false, "error": "Forbidden Host" }),
        );
    }

    let Some(rest) = path.strip_prefix("/pinterest-search/") else {
        return write_json_resp(
            &mut stream,
            404,
            "Not Found",
            &json!({ "ok": false, "error": "Not Found" }),
        );
    };
    let (token, subroute) = match rest.split_once('/') {
        Some((t, sub)) => (t, sub),
        None => (rest, ""),
    };

    let Some(session) = find_session(sessions, token) else {
        return write_json_resp(
            &mut stream,
            404,
            "Not Found",
            &json!({ "ok": false, "error": "搜索会话不存在或已过期，请重新从缩略图右键发起搜索" }),
        );
    };

    match (method, subroute) {
        ("GET", "") => {
            let html = render_search_page_html(&session, state);
            write_html_resp(&mut stream, &html)
        }
        ("GET", "source.jpg") => write_binary_resp(&mut stream, "image/jpeg", &session.jpeg_bytes),
        ("POST", "query") => {
            if !origin_header.is_empty() && !is_same_port_loopback_origin(&origin_header, port) {
                return write_json_resp(
                    &mut stream,
                    403,
                    "Forbidden",
                    &json!({ "ok": false, "error": "Forbidden Origin" }),
                );
            }
            let body = match read_http_body(&mut reader, is_chunked, content_length, MAX_API_BODY_BYTES)? {
                Ok(b) => b,
                Err(_) => {
                    return write_json_resp(
                        &mut stream,
                        413,
                        "Payload Too Large",
                        &json!({ "ok": false, "error": "请求体积超过上限" }),
                    );
                }
            };
            let req: QueryRequestPayload = if body.is_empty() {
                QueryRequestPayload::default()
            } else {
                match serde_json::from_slice(&body) {
                    Ok(v) => v,
                    Err(e) => {
                        return write_json_resp(
                            &mut stream,
                            400,
                            "Bad Request",
                            &json!({ "ok": false, "error": format!("查询参数无效: {e}") }),
                        );
                    }
                }
            };
            let (x, y, w, h) = clamp_crop_rect(req.x, req.y, req.w, req.h);
            match query_pinterest_visual_search_at(
                api_endpoint,
                &session.jpeg_bytes,
                x,
                y,
                w,
                h,
                req.bookmark.as_deref(),
            ) {
                Ok(res) => write_json_resp(&mut stream, 200, "OK", &res),
                Err(e) => write_json_resp(
                    &mut stream,
                    502,
                    "Bad Gateway",
                    &json!({ "ok": false, "error": e.to_string() }),
                ),
            }
        }
        ("POST", "save") => {
            if !origin_header.is_empty() && !is_same_port_loopback_origin(&origin_header, port) {
                return write_json_resp(
                    &mut stream,
                    403,
                    "Forbidden",
                    &json!({ "ok": false, "error": "Forbidden Origin" }),
                );
            }
            let body = match read_http_body(&mut reader, is_chunked, content_length, MAX_API_BODY_BYTES)? {
                Ok(b) => b,
                Err(_) => {
                    return write_json_resp(
                        &mut stream,
                        413,
                        "Payload Too Large",
                        &json!({ "ok": false, "error": "请求体积超过上限" }),
                    );
                }
            };
            let req: SavePinRequestPayload = match serde_json::from_slice(&body) {
                Ok(v) => v,
                Err(e) => {
                    return write_json_resp(
                        &mut stream,
                        400,
                        "Bad Request",
                        &json!({ "ok": false, "error": format!("保存参数无效: {e}") }),
                    );
                }
            };
            let pin_id = req.pin_id.trim();
            if !is_safe_pin_id(pin_id) {
                return write_json_resp(
                    &mut stream,
                    400,
                    "Bad Request",
                    &json!({ "ok": false, "error": "无效的 Pinterest Pin ID" }),
                );
            }
            let img_url = req.image_url.trim();
            if !is_allowed_pinterest_image_url(img_url) || validate_public_image_url(img_url).is_err() {
                return write_json_resp(
                    &mut stream,
                    400,
                    "Bad Request",
                    &json!({ "ok": false, "error": "仅允许保存来自 Pinterest 官方图床（pinimg.com）的图片" }),
                );
            }
            let payload = WebCapturePayload {
                image_base64: None,
                image_url: Some(img_url.to_string()),
                file_name: Some(derive_pin_file_name(pin_id, &req.title)),
                source_url: Some(format!("https://www.pinterest.com/pin/{pin_id}/")),
                target_folder_id: None,
                target_folder_ids: Vec::new(),
                quiet: true,
                tags: Vec::new(),
                note: None,
                ai_metadata: None,
            };
            match handle_web_capture(state, payload) {
                Ok(val) => write_json_resp(&mut stream, 200, "OK", &val),
                Err(e) => {
                    let msg = e.to_string();
                    let (code, reason) = if msg.contains("只读") {
                        (403, "Forbidden")
                    } else if msg.contains("未打开") {
                        (409, "Conflict")
                    } else {
                        (400, "Bad Request")
                    };
                    write_json_resp(&mut stream, code, reason, &json!({ "ok": false, "error": msg }))
                }
            }
        }
        _ => write_json_resp(
            &mut stream,
            405,
            "Method Not Allowed",
            &json!({ "ok": false, "error": "Method Not Allowed" }),
        ),
    }
}

fn write_html_resp(stream: &mut TcpStream, html: &str) -> std::io::Result<()> {
    let bytes = html.as_bytes();
    let head = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: default-src 'none'; img-src 'self' https://*.pinimg.com data:; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n\
         Connection: close\r\n\r\n",
        bytes.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(bytes)?;
    stream.flush()
}

fn write_binary_resp(stream: &mut TcpStream, content_type: &str, bytes: &[u8]) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: private, max-age=300\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n",
        bytes.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(bytes)?;
    stream.flush()
}

fn write_json_resp<T: Serialize + ?Sized>(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    body: &T,
) -> std::io::Result<()> {
    let payload = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: application/json; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&payload)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    use miaopic_core::db::ai_audit::ActionSource;
    use miaopic_core::db::roots::{self, NewLibraryRoot, RootMode};
    use miaopic_core::db::{migrate, Db, OpenMode};
    use miaopic_core::import::clipboard::import_clipboard_bytes_with_mode;
    use tempfile::TempDir;

    fn make_test_jpeg() -> Vec<u8> {
        let mut rgba = Vec::with_capacity(16 * 16 * 4);
        for y in 0..16u8 {
            for x in 0..16u8 {
                rgba.extend_from_slice(&[x * 15, y * 15, 180, 255]);
            }
        }
        encode_clean_jpeg(&rgba, 16, 16, 90, [255, 255, 255], ExportColorSpace::Srgb).unwrap()
    }

    fn send_raw_http(port: u16, raw: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(raw.as_bytes()).unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn pinterest_url_and_multipart_helpers_validate_strictly() {
        assert!(is_allowed_pinterest_image_url("https://i.pinimg.com/1200x/aa/bb/cc.jpg"));
        assert!(is_allowed_pinterest_image_url("https://s.pinimg.com/images/a.png"));
        assert!(!is_allowed_pinterest_image_url("http://i.pinimg.com/1200x/aa.jpg"));
        assert!(!is_allowed_pinterest_image_url("https://evil-pinimg.com/a.jpg"));
        assert!(!is_allowed_pinterest_image_url("https://127.0.0.1/a.jpg"));

        let (ct, body) = build_pinterest_multipart_body(
            b"\xff\xd8\xff\xe0test",
            0.1,
            0.2,
            0.5,
            0.6,
            Some("bm_token_123"),
        );
        assert!(ct.starts_with("multipart/form-data; boundary=----MiaoPicPin"));
        let body_str = String::from_utf8_lossy(&body);
        assert!(body_str.contains("name=\"image\"; filename=\"image.jpg\""));
        assert!(body_str.contains("name=\"base_scheme\"\r\n\r\nhttps\r\n"));
        assert!(body_str.contains("name=\"bookmark\"\r\n\r\nbm_token_123\r\n"));
        assert!(body_str.contains("name=\"x\"\r\n\r\n0.1\r\n"));
    }

    #[test]
    fn pinterest_server_serves_page_source_and_proxies_mock_visual_search() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("pin.db");
        let cache_root = tmp.path().join(".cache");
        let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        let root = roots::create(
            db.conn(),
            NewLibraryRoot {
                name: "测试库",
                root_path: &tmp.path().to_string_lossy().replace('\\', "/"),
                volume_id: None,
                mode: RootMode::Managed,
            },
        )
        .unwrap();
        let jpg_bytes = make_test_jpeg();
        let imported = import_clipboard_bytes_with_mode(
            db.conn(),
            &root.id,
            tmp.path(),
            &jpg_bytes,
            Some("sample<script>.jpg"),
            None,
            false,
        )
        .unwrap();
        drop(db);

        // 启动本地 Mock 上游 Pinterest API Server
        let mock_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mock_port = mock_listener.local_addr().unwrap().port();
        let mock_received = Arc::new(parking_lot::Mutex::new(String::new()));
        let mock_received_bg = Arc::clone(&mock_received);
        let mock_handle = thread::spawn(move || {
            if let Ok((mut s, _)) = mock_listener.accept() {
                let mut reader = BufReader::new(s.try_clone().unwrap());
                let mut req_line = String::new();
                let _ = std::io::BufRead::read_line(&mut reader, &mut req_line);
                let mut cl = 0usize;
                loop {
                    let mut h = String::new();
                    let _ = std::io::BufRead::read_line(&mut reader, &mut h);
                    if h == "\r\n" || h == "\n" || h.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            cl = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                let mut b = vec![0u8; cl];
                let _ = reader.read_exact(&mut b);
                *mock_received_bg.lock() = format!("{req_line}{}", String::from_utf8_lossy(&b));

                let body = serde_json::to_string(&json!({
                    "status": "success",
                    "code": 0,
                    "bookmark": "next_page_cursor_1",
                    "data": [
                        {
                            "id": "9988776655",
                            "title": "Blue Ceramic Vase",
                            "description": "Minimalist studio lighting",
                            "domain": "example.com",
                            "link": "https://example.com/vase",
                            "repin_count": 42,
                            "is_video": false,
                            "image_medium_url": "https://i.pinimg.com/474x/aa/bb/cc.jpg",
                            "image_large_url": "https://i.pinimg.com/1200x/aa/bb/cc.jpg",
                            "image_medium_size_pixels": { "width": 474, "height": 632 },
                            "image_large_size_pixels": { "width": 1200, "height": 1600 }
                        },
                        {
                            "id": "../evil",
                            "title": "Should be filtered",
                            "image_medium_url": "https://i.pinimg.com/474x/bad.jpg"
                        }
                    ]
                }))
                .unwrap();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });

        let state = Arc::new(McpRuntimeState::new(ActionSource::McpHttp));
        state.set_library(Some(db_path.clone()), false);

        let srv = PinterestSearchServerHandle::start_with_endpoint(
            Arc::clone(&state),
            format!("http://127.0.0.1:{mock_port}/v3/visual_search/extension/image/"),
        )
        .unwrap();
        let port = srv.port();

        let created = srv
            .create_session_for_asset(&db_path, &cache_root, &imported.asset_id)
            .unwrap();
        assert!(created.url.starts_with(&format!("http://127.0.0.1:{port}/pinterest-search/")));

        // 1. HTML 页面可访问且转义了文件名中的 `<script>` 防 XSS
        let html_resp = send_raw_http(
            port,
            &format!(
                "GET /pinterest-search/{} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n",
                created.token
            ),
        );
        assert!(html_resp.starts_with("HTTP/1.1 200 OK"), "{html_resp}");
        assert!(html_resp.contains("Content-Security-Policy:"));
        assert!(!html_resp.contains("sample<script>.jpg"));

        // 2. source.jpg 返回合法 JPEG 头
        let mut s_jpg = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s_jpg
            .write_all(
                format!(
                    "GET /pinterest-search/{}/source.jpg HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n",
                    created.token
                )
                .as_bytes(),
            )
            .unwrap();
        let mut jpg_raw = Vec::new();
        s_jpg.read_to_end(&mut jpg_raw).unwrap();
        let body_start = jpg_raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        assert_eq!(&jpg_raw[body_start..body_start + 3], &[0xFF, 0xD8, 0xFF]);

        // 3. 跨源 Origin POST 被 403 拒绝（CSRF 防护）
        let csrf_resp = send_raw_http(
            port,
            &format!(
                "POST /pinterest-search/{}/query HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
                created.token
            ),
        );
        assert!(csrf_resp.starts_with("HTTP/1.1 403"), "{csrf_resp}");

        // 4. 合法 POST /query 转发 multipart PUT 到上游并返回清洗后的相似图列表
        let q_body = r#"{"x":0.1,"y":0.1,"w":0.8,"h":0.8}"#;
        let query_resp = send_raw_http(
            port,
            &format!(
                "POST /pinterest-search/{}/query HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{q_body}",
                created.token,
                q_body.len()
            ),
        );
        assert!(query_resp.starts_with("HTTP/1.1 200 OK"), "{query_resp}");
        let json_str = query_resp.split("\r\n\r\n").nth(1).unwrap();
        let parsed: Value = serde_json::from_str(json_str).unwrap();
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["hasMore"], true);
        assert_eq!(parsed["bookmark"], "next_page_cursor_1");
        let items = parsed["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], "9988776655");
        assert_eq!(items[0]["pinUrl"], "https://www.pinterest.com/pin/9988776655/");

        mock_handle.join().unwrap();
        let recv = mock_received.lock().clone();
        assert!(recv.starts_with("PUT /v3/visual_search/extension/image/ HTTP/1.1"));
        assert!(recv.contains("name=\"x\"\r\n\r\n0.1\r\n"));

        // 5. POST /save 拒绝非 pinimg.com 域名（防开放代理 SSRF）
        let bad_save = r#"{"pinId":"9988776655","imageUrl":"https://evil.example/a.jpg"}"#;
        let bad_save_resp = send_raw_http(
            port,
            &format!(
                "POST /pinterest-search/{}/save HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{bad_save}",
                created.token,
                bad_save.len()
            ),
        );
        assert!(bad_save_resp.starts_with("HTTP/1.1 400"), "{bad_save_resp}");

        srv.stop();
    }

    #[test]
    #[ignore = "requires live internet/proxy connectivity to api.pinterest.com"]
    fn live_pinterest_api_smoke_test() {
        let jpg = make_test_jpeg();
        let res = query_pinterest_visual_search_at(
            PINTEREST_VISUAL_SEARCH_ENDPOINT,
            &jpg,
            0.0,
            0.0,
            1.0,
            1.0,
            None,
        )
        .expect("WinHTTP live Pinterest visual search should succeed");
        assert!(res.ok);
        assert!(!res.items.is_empty(), "expected at least one Pinterest match");
        println!(
            "LIVE_PINTEREST_OK count={} first_pin={} has_more={}",
            res.items.len(),
            res.items[0].pin_url,
            res.has_more
        );
    }
}
