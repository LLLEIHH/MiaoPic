//! 桌面端内嵌本地 `127.0.0.1` Streamable HTTP MCP Server（纯标准库 `TcpListener`，零外部网络依赖）。
//!
//! 安全护栏：
//! 1. 仅绑定 `127.0.0.1` 回环地址；
//! 2. 校验 `Origin` 头防范浏览器 DNS Rebinding；
//! 3. `/mcp` 强制校验 `Authorization: Bearer <token>`；
//! 4. 启停自动维护 `mcp-runtime.json` 发现文件供 `miaopic-mcp` stdio 桥接器透明转发。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{json, Value};

use miaopic_core::db::migrate::now_ms;
use miaopic_core::error::{MiaoError, MiaoResult};

use crate::discovery::{remove_discovery, write_discovery, McpRuntimeDiscovery};
use crate::pairing::{
    is_browser_extension_origin, PairCreateError, PairPollOutcome, PairPollPayload,
    PairRequestPayload,
};
use crate::protocol::{handle_jsonrpc_frame, jsonrpc_error, McpRuntimeState, MCP_SERVER_VERSION};
use crate::web_capture::{
    build_ping_response, handle_create_folder, handle_list_folders, handle_web_capture,
    is_allowed_ingest_origin, CreateFolderPayload, WebCapturePayload,
};

const MAX_HTTP_BODY_BYTES: usize = 8 * 1024 * 1024;
const MAX_INGEST_BODY_BYTES: usize = 32 * 1024 * 1024;
const MAX_INGEST_FOLDER_BODY_BYTES: usize = 64 * 1024;
const MAX_INGEST_PAIR_BODY_BYTES: usize = 8 * 1024;
const MAX_CONCURRENT_CONNS: usize = 32;
const MAX_HEADER_LINE_BYTES: usize = 16 * 1024;
const MAX_HEADER_COUNT: usize = 64;
const CHUNK_READ_STEP_BYTES: usize = 16 * 1024;
pub(crate) const MAX_JSONRPC_BATCH_LEN: usize = 64;

struct ConnSlotGuard(Arc<AtomicUsize>);
impl Drop for ConnSlotGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// 已启动的本地 HTTP MCP Server 句柄（`Drop` 或 `stop()` 自动停服并清理发现文件）。
pub struct McpHttpServerHandle {
    addr: SocketAddr,
    token: String,
    discovery_path: Option<PathBuf>,
    stop_flag: Arc<AtomicBool>,
    active_conns: Arc<AtomicUsize>,
    worker: Option<JoinHandle<()>>,
}

impl McpHttpServerHandle {
    /// 启动本地 `127.0.0.1` Streamable HTTP MCP 服务；若首选端口被占用且 `preferred_port != 0`，自动顺延尝试后续端口。
    pub fn start(
        preferred_port: u16,
        token: String,
        state: Arc<McpRuntimeState>,
        discovery_path: Option<PathBuf>,
    ) -> MiaoResult<Self> {
        let listener = bind_loopback(preferred_port)?;
        let addr = listener
            .local_addr()
            .map_err(|e| MiaoError::IoPermission(format!("获取 MCP 监听地址失败: {e}")))?;

        let active_lib = state.snapshot().db_path.map(|p| p.to_string_lossy().into_owned());
        if let Some(dpath) = &discovery_path {
            let _ = write_discovery(
                dpath,
                &McpRuntimeDiscovery {
                    pid: std::process::id(),
                    endpoint: format!("http://127.0.0.1:{}/mcp", addr.port()),
                    health_url: format!("http://127.0.0.1:{}/health", addr.port()),
                    token: token.clone(),
                    active_library_path: active_lib,
                    started_at: now_ms(),
                },
            );
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);
        let tok_bg = token.clone();
        let active_conns = Arc::new(AtomicUsize::new(0));
        let active_conns_handle = Arc::clone(&active_conns);

        let worker = thread::Builder::new()
            .name("miaopic-mcp-http".into())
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
                        let _ = write_http_json(
                            &mut stream,
                            503,
                            "Service Unavailable",
                            &json!({ "error": "Too many concurrent MCP connections" }),
                        );
                        continue;
                    }
                    let guard = ConnSlotGuard(Arc::clone(&active_conns));
                    let state_c = Arc::clone(&state);
                    let tok_c = tok_bg.clone();
                    let _ = thread::Builder::new()
                        .name("miaopic-mcp-conn".into())
                        .spawn(move || {
                            let _slot = guard;
                            let _ = handle_connection(stream, &state_c, &tok_c);
                        });
                }
            })
            .map_err(|e| MiaoError::IoPermission(format!("启动 MCP 监听线程失败: {e}")))?;

        Ok(Self {
            addr,
            token,
            discovery_path,
            stop_flag,
            active_conns: active_conns_handle,
            worker: Some(worker),
        })
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn endpoint(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.addr.port())
    }

    pub fn health_url(&self) -> String {
        format!("http://127.0.0.1:{}/health", self.addr.port())
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    /// 刷新发现文件中的当前库路径。
    pub fn refresh_discovery(&self, active_library_path: Option<String>) {
        if let Some(dpath) = &self.discovery_path {
            let _ = write_discovery(
                dpath,
                &McpRuntimeDiscovery {
                    pid: std::process::id(),
                    endpoint: self.endpoint(),
                    health_url: self.health_url(),
                    token: self.token.clone(),
                    active_library_path,
                    started_at: now_ms(),
                },
            );
        }
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(120));
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while self.active_conns.load(Ordering::Acquire) > 0 && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        if let Some(dpath) = &self.discovery_path {
            remove_discovery(dpath);
        }
    }
}

impl Drop for McpHttpServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn bind_loopback(preferred_port: u16) -> MiaoResult<TcpListener> {
    if preferred_port == 0 {
        return TcpListener::bind("127.0.0.1:0")
            .map_err(|e| MiaoError::IoPermission(format!("绑定本地临时端口失败: {e}")));
    }
    for offset in 0..16u16 {
        let port = preferred_port.saturating_add(offset);
        if let Ok(l) = TcpListener::bind(("127.0.0.1", port)) {
            return Ok(l);
        }
    }
    TcpListener::bind("127.0.0.1:0")
        .map_err(|e| MiaoError::IoPermission(format!("绑定 MCP 本地端口失败: {e}")))
}

pub(crate) fn read_bounded_line<R: BufRead>(reader: &mut R, max_bytes: usize) -> std::io::Result<Option<String>> {
    let mut buf = Vec::with_capacity(128);
    let mut limited = reader.take((max_bytes + 1) as u64);
    let n = limited.read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "HTTP header line exceeds size limit",
        ));
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

pub(crate) fn read_http_body<R: BufRead>(
    reader: &mut R,
    chunked: bool,
    content_length: usize,
    max_bytes: usize,
) -> std::io::Result<Result<Vec<u8>, &'static str>> {
    if !chunked {
        if content_length > max_bytes {
            return Ok(Err("Payload exceeds limit"));
        }
        // 增量读取避免攻击者伪造大 Content-Length 触发一次性预分配
        let mut body = Vec::with_capacity(content_length.min(64 * 1024));
        if content_length > 0 {
            let mut limited = reader.take(content_length as u64);
            limited.read_to_end(&mut body)?;
            if body.len() < content_length {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "Incomplete HTTP request body",
                ));
            }
        }
        return Ok(Ok(body));
    }

    let mut body = Vec::new();
    loop {
        let Some(size_line) = read_bounded_line(reader, 128)? else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "Unexpected EOF in chunked body",
            ));
        };
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let Ok(chunk_len) = usize::from_str_radix(hex_part, 16) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Invalid chunk size",
            ));
        };
        if chunk_len == 0 {
            // 读取尾部 trailer 直到空行
            while let Some(trailer) = read_bounded_line(reader, MAX_HEADER_LINE_BYTES)? {
                if trailer == "\r\n" || trailer == "\n" {
                    break;
                }
            }
            break;
        }
        if body.len().saturating_add(chunk_len) > max_bytes {
            return Ok(Err("Chunked payload exceeds limit"));
        }
        // 分步增量读取 chunk 数据（单步 <=16 KiB），避免伪造超大 chunk-size 提前 resize 触发内存 DoS
        let mut remaining = chunk_len;
        let mut scratch = [0u8; CHUNK_READ_STEP_BYTES];
        while remaining > 0 {
            let want = remaining.min(scratch.len());
            match reader.read(&mut scratch[..want]) {
                Ok(0) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "Unexpected EOF in chunked body",
                    ));
                }
                Ok(n) => {
                    body.extend_from_slice(&scratch[..n]);
                    remaining -= n;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        let mut crlf = [0u8; 2];
        reader.read_exact(&mut crlf)?;
    }
    Ok(Ok(body))
}

fn handle_connection(mut stream: TcpStream, state: &McpRuntimeState, expected_token: &str) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

    let mut reader = BufReader::new(stream.try_clone()?);
    let request_line = match read_bounded_line(&mut reader, MAX_HEADER_LINE_BYTES) {
        Ok(Some(l)) => l,
        Ok(None) => return Ok(()),
        Err(_) => {
            return write_http_json(
                &mut stream,
                431,
                "Request Header Fields Too Large",
                &json!({ "error": "Request line too long" }),
            );
        }
    };
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return write_http_json(&mut stream, 400, "Bad Request", &json!({ "error": "Bad request line" }));
    }
    let method = parts[0];
    let path = parts[1].split('?').next().unwrap_or("/");

    let mut content_length: usize = 0;
    let mut is_chunked = false;
    let mut auth_header = String::new();
    let mut origin_header = String::new();
    let mut host_header = String::new();
    let mut client_name = String::from("MCP-HTTP");

    let mut header_count = 0usize;
    loop {
        let line = match read_bounded_line(&mut reader, MAX_HEADER_LINE_BYTES) {
            Ok(Some(l)) => l,
            Ok(None) => break,
            Err(_) => {
                return write_http_json(
                    &mut stream,
                    431,
                    "Request Header Fields Too Large",
                    &json!({ "error": "Header line too long" }),
                );
            }
        };
        if line == "\r\n" || line == "\n" {
            break;
        }
        header_count += 1;
        if header_count > MAX_HEADER_COUNT {
            return write_http_json(
                &mut stream,
                431,
                "Request Header Fields Too Large",
                &json!({ "error": "Too many headers" }),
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
                "authorization" => auth_header = val.to_string(),
                "origin" => origin_header = val.to_string(),
                "host" => host_header = val.to_string(),
                "user-agent" if !val.is_empty() => client_name = val.chars().take(48).collect(),
                _ => {}
            }
        }
    }

    // DNS Rebinding 防护：校验 Host 头必须指向本机回环地址（严禁外部域名解析到 127.0.0.1 穿透）
    if !host_header.is_empty() && !is_loopback_host_header(&host_header) {
        return write_http_json(
            &mut stream,
            403,
            "Forbidden",
            &json!({ "error": "Forbidden Host" }),
        );
    }

    let is_ingest_pair_path = matches!(
        path,
        "/ingest/pair/request" | "/ingest/pair/poll" | "/ingest/pair/cancel"
    );
    let is_ingest_path = matches!(
        path,
        "/ingest/ping" | "/ingest/web-capture" | "/ingest/folders"
    ) || is_ingest_pair_path;

    // DNS Rebinding / CSRF 防护：
    // - `/ingest/pair/*` 强制要求存在且仅允许浏览器扩展 Origin (`chrome-extension://` / `edge-extension://` / `moz-extension://`)
    // - `/ingest/*` 允许浏览器扩展 Origin 与严格回环地址
    // - `/mcp` 与其他路径仅放行严格回环地址（拒绝 `Origin: null` 与 `http://localhost.evil.com` 等前缀绕过）
    if is_ingest_pair_path {
        if !is_browser_extension_origin(&origin_header) {
            return write_http_json(
                &mut stream,
                403,
                "Forbidden",
                &json!({ "error": "Forbidden Origin: pairing is restricted to browser extensions" }),
            );
        }
    } else if !origin_header.is_empty() {
        let origin_ok = if is_ingest_path {
            is_allowed_ingest_origin(&origin_header)
        } else {
            is_loopback_origin(&origin_header)
        };
        if !origin_ok {
            return write_http_json(
                &mut stream,
                403,
                "Forbidden",
                &json!({ "error": "Forbidden Origin" }),
            );
        }
    }

    let cors_origin = if is_ingest_path && !origin_header.is_empty() {
        Some(origin_header.as_str())
    } else {
        None
    };

    if method == "OPTIONS" {
        let cors_line = match cors_origin {
            Some(o) => format!("Access-Control-Allow-Origin: {o}\r\nVary: Origin\r\n"),
            None => String::new(),
        };
        let resp = format!(
            "HTTP/1.1 204 No Content\r\n\
             {cors_line}\
             Access-Control-Allow-Headers: Authorization, Content-Type, Mcp-Session-Id\r\n\
             Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
             Connection: close\r\n\r\n"
        );
        return stream.write_all(resp.as_bytes());
    }

    if method == "GET" && path == "/health" {
        return write_http_json(
            &mut stream,
            200,
            "OK",
            &json!({
                "ok": true,
                "service": "miaopic-mcp",
                "version": MCP_SERVER_VERSION,
                "pid": std::process::id(),
            }),
        );
    }

    if method == "GET" && path == "/ingest/ping" {
        let paired = !auth_header.is_empty() && verify_ingest_bearer(state, &auth_header);
        return write_http_json_cors(
            &mut stream,
            200,
            "OK",
            &build_ping_response(state, paired),
            cors_origin,
        );
    }

    if path == "/ingest/pair/request" {
        if method != "POST" {
            return write_http_json_cors(
                &mut stream,
                405,
                "Method Not Allowed",
                &json!({ "error": "Use POST /ingest/pair/request" }),
                cors_origin,
            );
        }
        let pair_hook = state.pair_hook.read().clone();
        let Some(hook) = pair_hook else {
            return write_http_json_cors(
                &mut stream,
                503,
                "Service Unavailable",
                &json!({ "error": "桌面端未就绪，请打开 MiaoPic 主窗口或使用手动配对码" }),
                cors_origin,
            );
        };
        let body = match read_http_body(&mut reader, is_chunked, content_length, MAX_INGEST_PAIR_BODY_BYTES)? {
            Ok(b) => b,
            Err(_) => {
                return write_http_json_cors(
                    &mut stream,
                    413,
                    "Payload Too Large",
                    &json!({ "error": "Pairing request payload exceeds 8KB limit" }),
                    cors_origin,
                );
            }
        };
        let payload: PairRequestPayload = if body.is_empty() {
            PairRequestPayload::default()
        } else {
            match serde_json::from_slice(&body) {
                Ok(p) => p,
                Err(e) => {
                    return write_http_json_cors(
                        &mut stream,
                        400,
                        "Bad Request",
                        &json!({ "error": format!("Invalid pairing JSON: {e}") }),
                        cors_origin,
                    );
                }
            }
        };
        return match state.pairing.create_request(&origin_header, &payload) {
            Ok(created) => {
                if let Some(old_id) = created.replaced_request_id.as_deref() {
                    if let Some(cancel_hook) = state.pair_cancel_hook.read().clone() {
                        cancel_hook(old_id);
                    }
                }
                hook(&created.event);
                write_http_json_cors(
                    &mut stream,
                    200,
                    "OK",
                    &json!({
                        "ok": true,
                        "requestId": created.request_id,
                        "pollSecret": created.poll_secret,
                        "expiresInSec": created.expires_in_sec,
                    }),
                    cors_origin,
                )
            }
            Err(PairCreateError::Busy) => write_http_json_cors(
                &mut stream,
                409,
                "Conflict",
                &json!({ "error": "桌面端已有待确认的连接请求，请先完成或取消当前弹窗" }),
                cors_origin,
            ),
            Err(PairCreateError::Cooldown { retry_after_sec }) => write_http_json_cors(
                &mut stream,
                429,
                "Too Many Requests",
                &json!({
                    "error": format!("连接请求刚被拒绝，请 {retry_after_sec} 秒后重试"),
                    "retryAfterSec": retry_after_sec,
                }),
                cors_origin,
            ),
            Err(PairCreateError::RateLimited { retry_after_sec }) => write_http_json_cors(
                &mut stream,
                429,
                "Too Many Requests",
                &json!({
                    "error": format!("请求过于频繁，请 {retry_after_sec} 秒后重试"),
                    "retryAfterSec": retry_after_sec,
                }),
                cors_origin,
            ),
        };
    }

    if path == "/ingest/pair/poll" {
        if method != "POST" {
            return write_http_json_cors(
                &mut stream,
                405,
                "Method Not Allowed",
                &json!({ "error": "Use POST /ingest/pair/poll" }),
                cors_origin,
            );
        }
        let body = match read_http_body(&mut reader, is_chunked, content_length, MAX_INGEST_PAIR_BODY_BYTES)? {
            Ok(b) => b,
            Err(_) => {
                return write_http_json_cors(
                    &mut stream,
                    413,
                    "Payload Too Large",
                    &json!({ "error": "Pairing poll payload exceeds 8KB limit" }),
                    cors_origin,
                );
            }
        };
        let payload: PairPollPayload = match serde_json::from_slice(&body) {
            Ok(p) => p,
            Err(e) => {
                return write_http_json_cors(
                    &mut stream,
                    400,
                    "Bad Request",
                    &json!({ "error": format!("Invalid pairing poll JSON: {e}") }),
                    cors_origin,
                );
            }
        };
        let local_port = stream.local_addr().map(|a| a.port()).unwrap_or(47821);
        let endpoint_base = format!("http://127.0.0.1:{local_port}");
        let live_token = state.ingest_token.read().clone();
        let outcome = state.pairing.poll(
            &payload.request_id,
            &payload.poll_secret,
            &origin_header,
            live_token.as_deref(),
            &endpoint_base,
        );
        return match outcome {
            PairPollOutcome::Pending { expires_in_sec } => write_http_json_cors(
                &mut stream,
                200,
                "OK",
                &json!({ "ok": true, "status": "pending", "expiresInSec": expires_in_sec }),
                cors_origin,
            ),
            PairPollOutcome::Approved { ingest_token, endpoint_base } => write_http_json_cors(
                &mut stream,
                200,
                "OK",
                &json!({
                    "ok": true,
                    "status": "approved",
                    "ingestToken": ingest_token,
                    "endpointBase": endpoint_base,
                }),
                cors_origin,
            ),
            PairPollOutcome::Denied => write_http_json_cors(
                &mut stream,
                200,
                "OK",
                &json!({ "ok": true, "status": "denied" }),
                cors_origin,
            ),
            PairPollOutcome::Expired => write_http_json_cors(
                &mut stream,
                200,
                "OK",
                &json!({ "ok": true, "status": "expired" }),
                cors_origin,
            ),
        };
    }

    if path == "/ingest/pair/cancel" {
        if method != "POST" {
            return write_http_json_cors(
                &mut stream,
                405,
                "Method Not Allowed",
                &json!({ "error": "Use POST /ingest/pair/cancel" }),
                cors_origin,
            );
        }
        let body = match read_http_body(&mut reader, is_chunked, content_length, MAX_INGEST_PAIR_BODY_BYTES)? {
            Ok(b) => b,
            Err(_) => {
                return write_http_json_cors(
                    &mut stream,
                    413,
                    "Payload Too Large",
                    &json!({ "error": "Pairing cancel payload exceeds 8KB limit" }),
                    cors_origin,
                );
            }
        };
        let payload: PairPollPayload = match serde_json::from_slice(&body) {
            Ok(p) => p,
            Err(e) => {
                return write_http_json_cors(
                    &mut stream,
                    400,
                    "Bad Request",
                    &json!({ "error": format!("Invalid pairing cancel JSON: {e}") }),
                    cors_origin,
                );
            }
        };
        let cancelled = state
            .pairing
            .cancel(&payload.request_id, &payload.poll_secret, &origin_header);
        if cancelled {
            if let Some(cancel_hook) = state.pair_cancel_hook.read().clone() {
                cancel_hook(&payload.request_id);
            }
        }
        return write_http_json_cors(
            &mut stream,
            200,
            "OK",
            &json!({ "ok": true, "cancelled": cancelled }),
            cors_origin,
        );
    }

    if path == "/ingest/folders" {
        if !verify_ingest_bearer(state, &auth_header) {
            return write_http_json_cors(
                &mut stream,
                401,
                "Unauthorized",
                &json!({ "error": "Unauthorized: invalid or missing Ingest Bearer token" }),
                cors_origin,
            );
        }
        return match method {
            "GET" => match handle_list_folders(state) {
                Ok(res) => write_http_json_cors(&mut stream, 200, "OK", &res, cors_origin),
                Err(e) => {
                    let (code, reason, msg) = map_ingest_error(&e);
                    write_http_json_cors(&mut stream, code, reason, &json!({ "error": msg }), cors_origin)
                }
            },
            "POST" => {
                let body = match read_http_body(&mut reader, is_chunked, content_length, MAX_INGEST_FOLDER_BODY_BYTES)? {
                    Ok(b) => b,
                    Err(_) => {
                        return write_http_json_cors(
                            &mut stream,
                            413,
                            "Payload Too Large",
                            &json!({ "error": "Folder request payload exceeds 64KB limit" }),
                            cors_origin,
                        );
                    }
                };
                let payload: CreateFolderPayload = match serde_json::from_slice(&body) {
                    Ok(p) => p,
                    Err(e) => {
                        return write_http_json_cors(
                            &mut stream,
                            400,
                            "Bad Request",
                            &json!({ "error": format!("Invalid folder JSON: {e}") }),
                            cors_origin,
                        );
                    }
                };
                match handle_create_folder(state, payload) {
                    Ok(res) => write_http_json_cors(&mut stream, 200, "OK", &res, cors_origin),
                    Err(e) => {
                        let (code, reason, msg) = map_ingest_error(&e);
                        write_http_json_cors(&mut stream, code, reason, &json!({ "error": msg }), cors_origin)
                    }
                }
            }
            _ => write_http_json_cors(
                &mut stream,
                405,
                "Method Not Allowed",
                &json!({ "error": "Use GET or POST /ingest/folders" }),
                cors_origin,
            ),
        };
    }

    if path == "/ingest/web-capture" {
        if method != "POST" {
            return write_http_json_cors(
                &mut stream,
                405,
                "Method Not Allowed",
                &json!({ "error": "Use POST /ingest/web-capture" }),
                cors_origin,
            );
        }
        if !verify_ingest_bearer(state, &auth_header) {
            return write_http_json_cors(
                &mut stream,
                401,
                "Unauthorized",
                &json!({ "error": "Unauthorized: invalid or missing Ingest Bearer token" }),
                cors_origin,
            );
        }
        let body = match read_http_body(&mut reader, is_chunked, content_length, MAX_INGEST_BODY_BYTES)? {
            Ok(b) => b,
            Err(_) => {
                return write_http_json_cors(
                    &mut stream,
                    413,
                    "Payload Too Large",
                    &json!({ "error": "Web capture payload exceeds 32MB limit" }),
                    cors_origin,
                );
            }
        };
        let payload: WebCapturePayload = match serde_json::from_slice(&body) {
            Ok(p) => p,
            Err(e) => {
                return write_http_json_cors(
                    &mut stream,
                    400,
                    "Bad Request",
                    &json!({ "error": format!("Invalid web-capture JSON: {e}") }),
                    cors_origin,
                );
            }
        };
        return match handle_web_capture(state, payload) {
            Ok(res) => write_http_json_cors(&mut stream, 200, "OK", &res, cors_origin),
            Err(e) => {
                let (code, reason, msg) = map_ingest_error(&e);
                write_http_json_cors(&mut stream, code, reason, &json!({ "error": msg }), cors_origin)
            }
        };
    }

    if path != "/mcp" {
        return write_http_json(&mut stream, 404, "Not Found", &json!({ "error": "Not Found" }));
    }

    // 鉴权：严格校验 Bearer Token
    let supplied = auth_header.strip_prefix("Bearer ").unwrap_or("");
    if !constant_time_eq(supplied.as_bytes(), expected_token.as_bytes()) {
        return write_http_json(
            &mut stream,
            401,
            "Unauthorized",
            &json!({ "error": "Unauthorized: invalid or missing Bearer token" }),
        );
    }

    if method != "POST" {
        return write_http_json(
            &mut stream,
            405,
            "Method Not Allowed",
            &json!({ "error": "Use POST /mcp with JSON-RPC 2.0 payload" }),
        );
    }

    let body = match read_http_body(&mut reader, is_chunked, content_length, MAX_HTTP_BODY_BYTES)? {
        Ok(b) => b,
        Err(_) => {
            return write_http_json(
                &mut stream,
                413,
                "Payload Too Large",
                &json!({ "error": "Payload exceeds 8MB limit" }),
            );
        }
    };

    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return write_http_json(
                &mut stream,
                400,
                "Bad Request",
                &jsonrpc_error(Value::Null, -32700, &format!("Parse error: {e}")),
            );
        }
    };

    // 兼容单帧或批量 JSON-RPC 数组（限制批量上限防止单请求 CPU/工具调用放大）
    if let Some(arr) = parsed.as_array() {
        if arr.len() > MAX_JSONRPC_BATCH_LEN {
            return write_http_json(
                &mut stream,
                400,
                "Bad Request",
                &jsonrpc_error(
                    Value::Null,
                    -32600,
                    &format!(
                        "JSON-RPC batch length {} exceeds limit {MAX_JSONRPC_BATCH_LEN}",
                        arr.len()
                    ),
                ),
            );
        }
        let mut responses = Vec::with_capacity(arr.len());
        for item in arr {
            if let Some(resp) = handle_jsonrpc_frame(state, &client_name, item) {
                responses.push(resp);
            }
        }
        if responses.is_empty() {
            let resp = "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            return stream.write_all(resp.as_bytes());
        }
        return write_http_json(&mut stream, 200, "OK", &Value::Array(responses));
    }

    match handle_jsonrpc_frame(state, &client_name, &parsed) {
        Some(resp_json) => write_http_json(&mut stream, 200, "OK", &resp_json),
        None => {
            let resp = "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            stream.write_all(resp.as_bytes())
        }
    }
}

fn write_http_json(stream: &mut TcpStream, status: u16, reason: &str, body: &Value) -> std::io::Result<()> {
    write_http_json_cors(stream, status, reason, body, None)
}

fn write_http_json_cors(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    body: &Value,
    cors_origin: Option<&str>,
) -> std::io::Result<()> {
    let payload = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let cors_line = match cors_origin {
        Some(o) => format!("Access-Control-Allow-Origin: {o}\r\nVary: Origin\r\n"),
        None => String::new(),
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: application/json; charset=utf-8\r\n\
         {cors_line}\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&payload)?;
    stream.flush()
}

pub(crate) fn is_loopback_host_header(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    if h.is_empty() || h.contains('/') || h.contains('@') || h.contains(char::is_whitespace) {
        return false;
    }
    if let Some(rest) = h.strip_prefix("[::1]") {
        return rest.is_empty()
            || rest.strip_prefix(':').is_some_and(|p| p.parse::<u16>().is_ok());
    }
    let (hostname, port_opt) = match h.split_once(':') {
        Some((hn, p)) => (hn, Some(p)),
        None => (h.as_str(), None),
    };
    if !matches!(hostname, "localhost" | "127.0.0.1") {
        return false;
    }
    port_opt.is_none_or(|p| p.parse::<u16>().is_ok())
}

pub(crate) fn is_loopback_origin(origin: &str) -> bool {
    let o = origin.trim();
    if o.is_empty() || o.eq_ignore_ascii_case("null") || o.contains('\r') || o.contains('\n') {
        return false;
    }
    let lower = o.to_ascii_lowercase();
    let authority = if let Some(r) = lower.strip_prefix("http://") {
        r
    } else if let Some(r) = lower.strip_prefix("https://") {
        r
    } else {
        return false;
    };
    is_loopback_host_header(authority)
}

fn verify_ingest_bearer(state: &McpRuntimeState, auth_header: &str) -> bool {
    let expected_ingest = state.ingest_token.read().clone().unwrap_or_default();
    let supplied = auth_header.strip_prefix("Bearer ").unwrap_or("");
    !expected_ingest.is_empty() && constant_time_eq(supplied.as_bytes(), expected_ingest.as_bytes())
}

fn map_ingest_error(e: &MiaoError) -> (u16, &'static str, String) {
    let msg = e.to_string();
    let (code, reason) = if msg.contains("只读") {
        (403, "Forbidden")
    } else if msg.contains("未打开") {
        (409, "Conflict")
    } else {
        (400, "Bad Request")
    };
    (code, reason, msg)
}

pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
