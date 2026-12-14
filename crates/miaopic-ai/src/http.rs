//! 轻量级原生 HTTP/HTTPS 客户端（Windows 走系统 WinHTTP，零外部 TLS 库依赖；支持系统代理与 TLS 1.3）。

use miaopic_core::error::{MiaoError, MiaoResult};

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout_ms: u32,
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedUrl {
    pub https: bool,
    pub host: String,
    pub port: u16,
    pub path_and_query: String,
}

pub(crate) fn parse_url(raw: &str) -> MiaoResult<ParsedUrl> {
    let trimmed = raw.trim();
    let (https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(MiaoError::InvalidArgs(format!("URL 必须以 http:// 或 https:// 开头: {trimmed}")));
    };

    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() {
        return Err(MiaoError::InvalidArgs(format!("URL 缺少主机名: {trimmed}")));
    }

    let (host, port) = if let Some(colon) = authority.rfind(':') {
        let h = &authority[..colon];
        let p_str = &authority[colon + 1..];
        let p: u16 = p_str
            .parse()
            .map_err(|_| MiaoError::InvalidArgs(format!("URL 端口非法: {trimmed}")))?;
        (h.to_string(), p)
    } else {
        (authority.to_string(), if https { 443 } else { 80 })
    };

    Ok(ParsedUrl { https, host, port, path_and_query })
}

#[cfg(windows)]
pub fn send_request(req: &HttpRequest) -> MiaoResult<HttpResponse> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::Networking::WinHttp::{
        WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE,
        WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    };

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    struct WinHttpHandle(*mut std::ffi::c_void);
    impl Drop for WinHttpHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    let parsed = parse_url(&req.url)?;
    let ua = to_wide("MiaoPic/3.0");
    let session = WinHttpHandle(unsafe {
        WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        )
    });
    if session.0.is_null() {
        return Err(MiaoError::IoPermission("WinHTTP 初始化会话失败".into()));
    }

    let t = req.timeout_ms.clamp(1000, 120_000) as i32;
    unsafe {
        WinHttpSetTimeouts(session.0, t, t, t, t);
    }

    let host_w = to_wide(&parsed.host);
    let conn = WinHttpHandle(unsafe { WinHttpConnect(session.0, host_w.as_ptr(), parsed.port, 0) });
    if conn.0.is_null() {
        return Err(MiaoError::IoPermission(format!(
            "连接主机 {}:{} 失败",
            parsed.host, parsed.port
        )));
    }

    let method_w = to_wide(&req.method);
    let path_w = to_wide(&parsed.path_and_query);
    let flags = if parsed.https { WINHTTP_FLAG_SECURE } else { 0 };
    let hreq = WinHttpHandle(unsafe {
        WinHttpOpenRequest(
            conn.0,
            method_w.as_ptr(),
            path_w.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            flags,
        )
    });
    if hreq.0.is_null() {
        return Err(MiaoError::IoPermission("WinHTTP 创建请求失败".into()));
    }

    for (k, v) in &req.headers {
        let line = to_wide(&format!("{k}: {v}\r\n"));
        unsafe {
            WinHttpAddRequestHeaders(
                hreq.0,
                line.as_ptr(),
                (line.len() - 1) as u32,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            );
        }
    }

    let body_bytes = req.body.as_deref().unwrap_or(&[]);
    let body_ptr = if body_bytes.is_empty() {
        ptr::null_mut()
    } else {
        body_bytes.as_ptr() as *mut std::ffi::c_void
    };
    let body_len = body_bytes.len() as u32;

    let sent = unsafe {
        WinHttpSendRequest(hreq.0, ptr::null(), 0, body_ptr, body_len, body_len, 0)
    };
    if sent == 0 {
        return Err(MiaoError::IoPermission(format!(
            "HTTP 请求发送失败（请检查端点可达性与网络设置）: {}",
            req.url
        )));
    }

    let received = unsafe { WinHttpReceiveResponse(hreq.0, ptr::null_mut()) };
    if received == 0 {
        return Err(MiaoError::IoPermission(format!(
            "等待 HTTP 响应超时或连接中断: {}",
            req.url
        )));
    }

    let mut status_code: u32 = 0;
    let mut status_size: u32 = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            hreq.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            (&mut status_code as *mut u32).cast(),
            &mut status_size,
            ptr::null_mut(),
        );
    }

    const MAX_RESP_BYTES: usize = 16 * 1024 * 1024;
    let mut resp_body = Vec::new();
    loop {
        let mut avail: u32 = 0;
        let qok = unsafe { WinHttpQueryDataAvailable(hreq.0, &mut avail) };
        if qok == 0 || avail == 0 {
            break;
        }
        let chunk_len = (avail as usize).min(65536);
        let start = resp_body.len();
        if start + chunk_len > MAX_RESP_BYTES {
            return Err(MiaoError::IoPermission("HTTP 响应体积超过 16MB 安全上限".into()));
        }
        resp_body.resize(start + chunk_len, 0);
        let mut read: u32 = 0;
        let rok = unsafe {
            WinHttpReadData(hreq.0, resp_body[start..].as_mut_ptr().cast(), chunk_len as u32, &mut read)
        };
        resp_body.truncate(start + read as usize);
        if rok == 0 || read == 0 {
            break;
        }
    }

    Ok(HttpResponse { status: status_code as u16, body: resp_body })
}

#[cfg(not(windows))]
pub fn send_request(req: &HttpRequest) -> MiaoResult<HttpResponse> {
    // 非 Windows 平台先支持纯明文 HTTP（本地 Ollama / ComfyUI / MCP），后续可按需接入平台 TLS
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    let parsed = parse_url(&req.url)?;
    if parsed.https {
        return Err(MiaoError::InvalidArgs("当前非 Windows 平台构建暂未启用 HTTPS 适配器".into()));
    }
    let mut stream = TcpStream::connect((parsed.host.as_str(), parsed.port))
        .map_err(|e| MiaoError::IoPermission(format!("连接 {}:{} 失败: {e}", parsed.host, parsed.port)))?;
    let timeout = Duration::from_millis(u64::from(req.timeout_ms.clamp(1000, 120_000)));
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let body = req.body.as_deref().unwrap_or(&[]);
    let mut head = format!(
        "{} {} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\nContent-Length: {}\r\n",
        req.method,
        parsed.path_and_query,
        parsed.host,
        parsed.port,
        body.len()
    );
    for (k, v) in &req.headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).map_err(|e| MiaoError::IoPermission(e.to_string()))?;
    if !body.is_empty() {
        stream.write_all(body).map_err(|e| MiaoError::IoPermission(e.to_string()))?;
    }
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| MiaoError::IoPermission(e.to_string()))?;
    let sep = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(raw.len());
    let header_str = String::from_utf8_lossy(&raw[..sep]);
    let status = header_str
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let resp_body = if sep + 4 <= raw.len() { raw[sep + 4..].to_vec() } else { Vec::new() };
    Ok(HttpResponse { status, body: resp_body })
}
