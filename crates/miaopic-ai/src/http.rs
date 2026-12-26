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

/// 脱敏 URL 中的查询参数（防止 API Key 或令牌泄露到日志/弹窗错误文本）。
pub fn redact_url_for_log(raw: &str) -> String {
    match raw.find('?') {
        Some(idx) => format!("{}?<redacted>", &raw[..idx]),
        None => raw.to_string(),
    }
}

pub(crate) fn parse_url(raw: &str) -> MiaoResult<ParsedUrl> {
    let trimmed = raw.trim();
    let (https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(MiaoError::InvalidArgs(format!(
            "URL 必须以 http:// 或 https:// 开头: {}",
            redact_url_for_log(trimmed)
        )));
    };

    let (authority, path_and_query) = match rest.find(['/', '?', '#']) {
        Some(idx) => {
            let tail = &rest[idx..];
            let no_frag = tail.split('#').next().unwrap_or("");
            let pq = if no_frag.is_empty() {
                "/".to_string()
            } else if no_frag.starts_with('/') {
                no_frag.to_string()
            } else {
                format!("/{no_frag}")
            };
            (&rest[..idx], pq)
        }
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() {
        return Err(MiaoError::InvalidArgs(format!(
            "URL 缺少主机名: {}",
            redact_url_for_log(trimmed)
        )));
    }

    let (host, port) = if authority.starts_with('[') {
        if let Some(end_bracket) = authority.find(']') {
            let h = &authority[1..end_bracket];
            let tail = &authority[end_bracket + 1..];
            if let Some(p_str) = tail.strip_prefix(':') {
                let p: u16 = p_str.parse().map_err(|_| {
                    MiaoError::InvalidArgs(format!("URL 端口非法: {}", redact_url_for_log(trimmed)))
                })?;
                (h.to_string(), p)
            } else if tail.is_empty() {
                (h.to_string(), if https { 443 } else { 80 })
            } else {
                return Err(MiaoError::InvalidArgs(format!(
                    "URL IPv6 主机格式非法: {}",
                    redact_url_for_log(trimmed)
                )));
            }
        } else {
            return Err(MiaoError::InvalidArgs(format!(
                "URL IPv6 主机缺少闭合括号: {}",
                redact_url_for_log(trimmed)
            )));
        }
    } else if let Some(colon) = authority.rfind(':') {
        let h = &authority[..colon];
        let p_str = &authority[colon + 1..];
        let p: u16 = p_str.parse().map_err(|_| {
            MiaoError::InvalidArgs(format!("URL 端口非法: {}", redact_url_for_log(trimmed)))
        })?;
        (h.to_string(), p)
    } else {
        (authority.to_string(), if https { 443 } else { 80 })
    };

    Ok(ParsedUrl { https, host, port, path_and_query })
}

fn validate_header(k: &str, v: &str) -> MiaoResult<()> {
    if k.is_empty()
        || k.bytes()
            .any(|b| b <= 0x20 || b == 0x7f || b == b':' || b == b'\r' || b == b'\n')
    {
        return Err(MiaoError::InvalidArgs("HTTP 请求头名称包含非法字符".into()));
    }
    if v.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        return Err(MiaoError::InvalidArgs(format!(
            "HTTP 请求头 {k} 的值包含非法换行或 NUL 字符"
        )));
    }
    Ok(())
}

fn is_sensitive_auth_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("authorization")
        || name.eq_ignore_ascii_case("proxy-authorization")
        || name.eq_ignore_ascii_case("cookie")
        || name.eq_ignore_ascii_case("x-api-key")
        || name.eq_ignore_ascii_case("x-goog-api-key")
        || name.eq_ignore_ascii_case("api-key")
}

/// 跨源或 HTTPS→HTTP 降级重定向时剥离敏感认证头，防止 API Key / Token / Cookie 泄露至第三方源。
fn strip_sensitive_headers_if_cross_origin(cur: &mut HttpRequest, prev_url: &str, next_url: &str) {
    let same_origin = match (parse_url(prev_url), parse_url(next_url)) {
        (Ok(a), Ok(b)) => a.https == b.https && a.host.eq_ignore_ascii_case(&b.host) && a.port == b.port,
        _ => false,
    };
    if !same_origin {
        cur.headers.retain(|(k, _)| !is_sensitive_auth_header(k));
    }
}

#[cfg(windows)]
pub fn send_request(req: &HttpRequest) -> MiaoResult<HttpResponse> {
    send_request_windows_inner(req, true, 16 * 1024 * 1024, None).map(|(resp, _)| resp)
}

/// 已通过公网安全校验并锁定连接目标 IP 的请求绑定信息（防 DNS Rebinding TOCTOU）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedPublicTarget {
    pub connect_ip: std::net::IpAddr,
    pub host_header: String,
}

pub fn is_blocked_ipv4(ip: std::net::Ipv4Addr) -> bool {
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

pub fn is_blocked_ipv6(ip: std::net::Ipv6Addr) -> bool {
    use std::net::Ipv4Addr;
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_blocked_ipv4(v4);
    }
    let segs = ip.segments();
    let seg0 = segs[0];
    // ::/96（含 ::、::1 及已废弃 IPv4-compatible ::a.b.c.d）
    if segs[..6] == [0, 0, 0, 0, 0, 0] {
        return true;
    }
    // ::ffff:0:0/96（RFC 2765 SIIT IPv4-translated ::ffff:0:a.b.c.d）
    if segs[..6] == [0, 0, 0, 0, 0xffff, 0] {
        return true;
    }
    // 64:ff9b::/96 与 64:ff9b:1::/48（RFC 6052 / RFC 8215 NAT64）
    if (segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2..6] == [0, 0, 0, 0])
        || (segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0x0001)
    {
        return true;
    }
    // 2001::/32（RFC 4380 Teredo 隧道）与 2001:db8::/32（文档网段）
    if seg0 == 0x2001 && (segs[1] == 0x0000 || segs[1] == 0x0db8) {
        return true;
    }
    // 100::/64（RFC 6666 丢弃前缀）
    if seg0 == 0x0100 && segs[1..4] == [0, 0, 0] {
        return true;
    }
    // 2002::/16（RFC 3056 6to4，高 16..48 位内嵌 IPv4 地址）
    if seg0 == 0x2002 {
        let embedded = Ipv4Addr::new(
            (segs[1] >> 8) as u8,
            segs[1] as u8,
            (segs[2] >> 8) as u8,
            segs[2] as u8,
        );
        if is_blocked_ipv4(embedded) {
            return true;
        }
    }
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (seg0 & 0xfe00) == 0xfc00 // fc00::/7 ULA 私网
        || (seg0 & 0xffc0) == 0xfe80 // fe80::/10 链路本地
        || (seg0 & 0xffc0) == 0xfec0 // fec0::/10 已废弃站点本地
}

pub fn is_blocked_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => is_blocked_ipv4(v4),
        std::net::IpAddr::V6(v6) => is_blocked_ipv6(v6),
    }
}

/// 带每跳重定向校验的安全 HTTP 请求（禁用 WinHTTP 自动跳转，逐跳执行 `validate_url` 防 SSRF 302 绕过）。
#[cfg(windows)]
pub fn send_request_checked_redirects<F>(
    req: &HttpRequest,
    max_redirects: usize,
    max_resp_bytes: usize,
    mut validate_url: F,
) -> MiaoResult<HttpResponse>
where
    F: FnMut(&str) -> MiaoResult<()>,
{
    let mut cur = req.clone();
    for _hop in 0..=max_redirects {
        validate_url(&cur.url)?;
        let (resp, location) = send_request_windows_inner(&cur, false, max_resp_bytes, None)?;
        if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
            let Some(loc) = location.filter(|s| !s.trim().is_empty()) else {
                return Err(MiaoError::IoPermission(format!(
                    "HTTP {} 重定向缺少 Location 头",
                    resp.status
                )));
            };
            let next_url = resolve_redirect_url(&cur.url, &loc)?;
            let prev_url = cur.url.clone();
            strip_sensitive_headers_if_cross_origin(&mut cur, &prev_url, &next_url);
            cur.url = next_url;
            if resp.status == 303 {
                cur.method = "GET".into();
                cur.body = None;
            }
            continue;
        }
        return Ok(resp);
    }
    Err(MiaoError::IoPermission("HTTP 请求重定向次数超过上限".into()))
}

/// 带每跳公网 IP 解析绑定与防 DNS Rebinding 复核的安全 HTTP 请求（供 `web_capture` 等不可信外部 URL 抓取使用）。
#[cfg(windows)]
pub fn send_request_public_pinned<F>(
    req: &HttpRequest,
    max_redirects: usize,
    max_resp_bytes: usize,
    mut validate_and_resolve: F,
) -> MiaoResult<HttpResponse>
where
    F: FnMut(&str) -> MiaoResult<PinnedPublicTarget>,
{
    let mut cur = req.clone();
    for _hop in 0..=max_redirects {
        let pinned = validate_and_resolve(&cur.url)?;
        let (resp, location) =
            send_request_windows_inner(&cur, false, max_resp_bytes, Some(&pinned))?;
        if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
            let Some(loc) = location.filter(|s| !s.trim().is_empty()) else {
                return Err(MiaoError::IoPermission(format!(
                    "HTTP {} 重定向缺少 Location 头",
                    resp.status
                )));
            };
            let next_url = resolve_redirect_url(&cur.url, &loc)?;
            let prev_url = cur.url.clone();
            strip_sensitive_headers_if_cross_origin(&mut cur, &prev_url, &next_url);
            cur.url = next_url;
            if resp.status == 303 {
                cur.method = "GET".into();
                cur.body = None;
            }
            continue;
        }
        return Ok(resp);
    }
    Err(MiaoError::IoPermission("HTTP 请求重定向次数超过上限".into()))
}

#[cfg(windows)]
fn send_request_windows_inner(
    req: &HttpRequest,
    follow_redirects: bool,
    max_resp_bytes: usize,
    pinned_public: Option<&PinnedPublicTarget>,
) -> MiaoResult<(HttpResponse, Option<String>)> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::Networking::WinHttp::{
        WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE,
        WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
        WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE,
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

    // 进程级共享 WinHTTP Session 连接池（跨请求复用 TCP/TLS Keep-Alive 连接）
    static SHARED_SESSION: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let session_raw = *SHARED_SESSION.get_or_init(|| {
        let ua = to_wide(concat!("MiaoPic/", env!("CARGO_PKG_VERSION")));
        let h = unsafe {
            WinHttpOpen(
                ua.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            )
        };
        h as usize
    }) as *mut std::ffi::c_void;
    if session_raw.is_null() {
        return Err(MiaoError::IoPermission("WinHTTP 初始化会话失败".into()));
    }

    let parsed = parse_url(&req.url)?;
    let safe_url = redact_url_for_log(&req.url);

    // 明文 HTTP 启用公网 IP 锁定时，直接连接已校验 IP 字面量并显式注入原始 Host 头，彻底消除二次 DNS 解析；
    // HTTPS 保持主机名以完整保留 TLS SNI 与系统 CA 证书主机名核验，并通过连接前状态回调拦截任何内网/回环解析结果。
    let connect_host = match pinned_public {
        Some(pin) if !parsed.https => match pin.connect_ip {
            std::net::IpAddr::V4(v4) => v4.to_string(),
            std::net::IpAddr::V6(v6) => format!("[{v6}]"),
        },
        _ => parsed.host.clone(),
    };
    let host_w = to_wide(&connect_host);
    let conn = WinHttpHandle(unsafe { WinHttpConnect(session_raw, host_w.as_ptr(), parsed.port, 0) });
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
    let t = req.timeout_ms.clamp(1000, 120_000) as i32;
    unsafe {
        WinHttpSetTimeouts(hreq.0, t, t, t, t);
    }

    if !follow_redirects {
        let mut policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        unsafe {
            WinHttpSetOption(
                hreq.0,
                WINHTTP_OPTION_REDIRECT_POLICY,
                (&mut policy as *mut u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    }

    let mut has_host_header = false;
    for (k, v) in &req.headers {
        validate_header(k, v)?;
        if k.eq_ignore_ascii_case("host") {
            has_host_header = true;
        }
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
    if let Some(pin) = pinned_public.filter(|_| !parsed.https && !has_host_header) {
        validate_header("Host", &pin.host_header)?;
        let line = to_wide(&format!("Host: {}\r\n", pin.host_header));
        unsafe {
            WinHttpAddRequestHeaders(
                hreq.0,
                line.as_ptr(),
                (line.len() - 1) as u32,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            );
        }
    }

    type WinHttpStatusCallbackFn = unsafe extern "system" fn(
        *mut std::ffi::c_void,
        usize,
        u32,
        *mut std::ffi::c_void,
        u32,
    );

    #[link(name = "winhttp")]
    extern "system" {
        fn WinHttpSetStatusCallback(
            h_internet: *mut std::ffi::c_void,
            lpfn_internet_callback: Option<WinHttpStatusCallbackFn>,
            dw_notification_flags: u32,
            dw_reserved: usize,
        ) -> *mut std::ffi::c_void;
    }

    const WINHTTP_CALLBACK_STATUS_CONNECTING_TO_SERVER: u32 = 0x0000_0004;
    const WINHTTP_CALLBACK_FLAG_CONNECTING_TO_SERVER: u32 = 0x0000_0004;

    unsafe extern "system" fn on_winhttp_connecting(
        _h_internet: *mut std::ffi::c_void,
        dw_context: usize,
        dw_internet_status: u32,
        lpv_status_info: *mut std::ffi::c_void,
        dw_status_info_len: u32,
    ) {
        if dw_internet_status != WINHTTP_CALLBACK_STATUS_CONNECTING_TO_SERVER
            || dw_context == 0
            || lpv_status_info.is_null()
            || dw_status_info_len == 0
        {
            return;
        }
        let flag = &*(dw_context as *const std::sync::atomic::AtomicBool);
        let wide = std::slice::from_raw_parts(
            lpv_status_info as *const u16,
            dw_status_info_len as usize,
        );
        let ip_str = String::from_utf16_lossy(wide);
        let clean = ip_str
            .trim_end_matches('\0')
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']');
        if let Ok(ip) = clean.parse::<std::net::IpAddr>() {
            if is_blocked_ip(ip) {
                flag.store(true, std::sync::atomic::Ordering::Release);
            }
        }
    }

    let body_bytes = req.body.as_deref().unwrap_or(&[]);
    let body_ptr = if body_bytes.is_empty() {
        ptr::null_mut()
    } else {
        body_bytes.as_ptr() as *mut std::ffi::c_void
    };
    let body_len = body_bytes.len() as u32;

    let rebind_blocked = std::sync::atomic::AtomicBool::new(false);
    let watch_https_peer = pinned_public.is_some() && parsed.https;
    let ctx_ptr = if watch_https_peer {
        unsafe {
            WinHttpSetStatusCallback(
                hreq.0,
                Some(on_winhttp_connecting),
                WINHTTP_CALLBACK_FLAG_CONNECTING_TO_SERVER,
                0,
            );
        }
        (&rebind_blocked as *const std::sync::atomic::AtomicBool) as usize
    } else {
        0
    };

    let sent = unsafe {
        WinHttpSendRequest(hreq.0, ptr::null(), 0, body_ptr, body_len, body_len, ctx_ptr)
    };
    if watch_https_peer {
        unsafe {
            WinHttpSetStatusCallback(hreq.0, None, 0, 0);
        }
        if rebind_blocked.load(std::sync::atomic::Ordering::Acquire) {
            return Err(MiaoError::InvalidArgs(
                "SSRF 防护：检测到目标域名在建连阶段 DNS Rebinding 至内网或回环地址，已拦截".into(),
            ));
        }
    }
    if sent == 0 {
        return Err(MiaoError::IoPermission(format!(
            "HTTP 请求发送失败（请检查端点可达性与网络设置）: {safe_url}"
        )));
    }

    let received = unsafe { WinHttpReceiveResponse(hreq.0, ptr::null_mut()) };
    if received == 0 {
        return Err(MiaoError::IoPermission(format!(
            "等待 HTTP 响应超时或连接中断: {safe_url}"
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

    let location = if !follow_redirects && matches!(status_code, 301 | 302 | 303 | 307 | 308) {
        let mut loc_buf = vec![0u16; 2048];
        let mut loc_bytes = (loc_buf.len() * 2) as u32;
        let ok = unsafe {
            WinHttpQueryHeaders(
                hreq.0,
                WINHTTP_QUERY_LOCATION,
                ptr::null(),
                loc_buf.as_mut_ptr().cast(),
                &mut loc_bytes,
                ptr::null_mut(),
            )
        };
        if ok != 0 {
            let chars = (loc_bytes as usize / 2).min(loc_buf.len());
            Some(String::from_utf16_lossy(&loc_buf[..chars]).trim_end_matches('\0').to_string())
        } else {
            None
        }
    } else {
        None
    };

    let mut resp_body = Vec::new();
    loop {
        let mut avail: u32 = 0;
        let qok = unsafe { WinHttpQueryDataAvailable(hreq.0, &mut avail) };
        if qok == 0 {
            // 服务端早拒绝（4xx/5xx 如 401/403）关闭连接时在 Windows 回环可能发 RST；保留状态码给调用方，2xx/3xx 中断则显式报错防静默截断
            if status_code >= 400 {
                break;
            }
            return Err(MiaoError::IoPermission(format!(
                "读取 HTTP 响应中断（QueryDataAvailable 失败）: {safe_url}"
            )));
        }
        if avail == 0 {
            break;
        }
        let chunk_len = (avail as usize).min(65536);
        let start = resp_body.len();
        if start + chunk_len > max_resp_bytes {
            return Err(MiaoError::IoPermission(format!(
                "HTTP 响应体积超过 {}MB 安全上限",
                max_resp_bytes / (1024 * 1024)
            )));
        }
        resp_body.resize(start + chunk_len, 0);
        let mut read: u32 = 0;
        let rok = unsafe {
            WinHttpReadData(hreq.0, resp_body[start..].as_mut_ptr().cast(), chunk_len as u32, &mut read)
        };
        if rok == 0 {
            if status_code >= 400 {
                resp_body.truncate(start);
                break;
            }
            return Err(MiaoError::IoPermission(format!(
                "读取 HTTP 响应体失败（连接被截断）: {safe_url}"
            )));
        }
        resp_body.truncate(start + read as usize);
        if read == 0 {
            break;
        }
    }

    Ok((HttpResponse { status: status_code as u16, body: resp_body }, location))
}

/// 解析相对或绝对重定向地址。
pub(crate) fn resolve_redirect_url(current_url: &str, location: &str) -> MiaoResult<String> {
    let loc = location.trim();
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return Ok(loc.to_string());
    }
    let parsed = parse_url(current_url)?;
    let scheme = if parsed.https { "https" } else { "http" };
    let default_port = if parsed.https { 443 } else { 80 };
    let port_part = if parsed.port == default_port {
        String::new()
    } else {
        format!(":{}", parsed.port)
    };
    let host_part = if parsed.host.contains(':') {
        format!("[{}]", parsed.host)
    } else {
        parsed.host.clone()
    };
    if loc.starts_with("//") {
        return Ok(format!("{scheme}:{loc}"));
    }
    if loc.starts_with('/') {
        return Ok(format!("{scheme}://{host_part}{port_part}{loc}"));
    }
    let path_only = parsed.path_and_query.split('?').next().unwrap_or("/");
    let base_dir = path_only.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
    Ok(format!("{scheme}://{host_part}{port_part}{base_dir}/{loc}"))
}

/// 流式下载大文件到磁盘（支持 301/302/303/307/308 重定向、64KB 分块落盘、实时字节进度与随时取消）。
#[cfg(windows)]
pub fn download_to_file<F>(
    url: &str,
    dest_path: &std::path::Path,
    timeout_ms: u32,
    cancel: &std::sync::atomic::AtomicBool,
    mut on_progress: F,
) -> MiaoResult<u64>
where
    F: FnMut(u64, u64),
{
    use std::ffi::OsStr;
    use std::fs::{self, File};
    use std::io::{BufWriter, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use std::sync::atomic::Ordering;
    use windows_sys::Win32::Networking::WinHttp::{
        WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE,
        WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
        WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION,
        WINHTTP_QUERY_STATUS_CODE,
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

    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| MiaoError::IoPermission(format!("创建目录失败: {e}")))?;
    }

    let mut current_url = url.trim().to_string();
    let initial_https = parse_url(&current_url)?.https;
    let max_redirects = 10usize;
    let ua = to_wide(concat!("MiaoPic/", env!("CARGO_PKG_VERSION")));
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
        return Err(MiaoError::IoPermission("WinHTTP 初始化下载会话失败".into()));
    }
    let t = timeout_ms.clamp(5_000, 600_000) as i32;
    unsafe {
        WinHttpSetTimeouts(session.0, t, t, t, t);
    }

    for hop in 0..=max_redirects {
        if cancel.load(Ordering::Relaxed) {
            return Err(MiaoError::Cancelled("已取消下载".into()));
        }
        let parsed = parse_url(&current_url)?;
        let host_w = to_wide(&parsed.host);
        let conn = WinHttpHandle(unsafe {
            WinHttpConnect(session.0, host_w.as_ptr(), parsed.port, 0)
        });
        if conn.0.is_null() {
            return Err(MiaoError::IoPermission(format!(
                "连接下载服务器 {}:{} 失败",
                parsed.host, parsed.port
            )));
        }

        let method_w = to_wide("GET");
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
            return Err(MiaoError::IoPermission("创建下载请求失败".into()));
        }

        // 手动处理重定向以完整兼容 308（hf-mirror）及跨主机 CDN/LFS 跳转
        let never_redir: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        unsafe {
            WinHttpSetOption(
                hreq.0,
                WINHTTP_OPTION_REDIRECT_POLICY,
                (&never_redir as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            let hdr = to_wide("Accept: */*\r\n");
            WinHttpAddRequestHeaders(
                hreq.0,
                hdr.as_ptr(),
                (hdr.len() - 1) as u32,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            );
        }

        let sent = unsafe { WinHttpSendRequest(hreq.0, ptr::null(), 0, ptr::null_mut(), 0, 0, 0) };
        if sent == 0 {
            return Err(MiaoError::IoPermission(format!(
                "无法连接下载地址：{current_url}"
            )));
        }
        let received = unsafe { WinHttpReceiveResponse(hreq.0, ptr::null_mut()) };
        if received == 0 {
            return Err(MiaoError::IoPermission(format!(
                "下载响应超时或中断：{current_url}"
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

        if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
            if hop >= max_redirects {
                return Err(MiaoError::IoPermission("下载地址重定向次数过多".into()));
            }
            let mut loc_buf = vec![0u16; 4096];
            let mut loc_bytes = (loc_buf.len() * 2) as u32;
            let ok = unsafe {
                WinHttpQueryHeaders(
                    hreq.0,
                    WINHTTP_QUERY_LOCATION,
                    ptr::null(),
                    loc_buf.as_mut_ptr().cast(),
                    &mut loc_bytes,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(MiaoError::IoPermission(format!(
                    "服务器返回重定向 {status_code} 但缺少目标地址"
                )));
            }
            let wchar_len = (loc_bytes as usize) / 2;
            let loc = String::from_utf16_lossy(&loc_buf[..wchar_len])
                .trim_end_matches('\0')
                .to_string();
            let next_url = resolve_redirect_url(&current_url, &loc)?;
            let next_parsed = parse_url(&next_url)?;
            if initial_https && !next_parsed.https {
                return Err(MiaoError::IoPermission(
                    "安全拦截：禁止 HTTPS 下载地址重定向降级至明文 HTTP".into(),
                ));
            }
            current_url = next_url;
            continue;
        }

        if !(200..300).contains(&status_code) {
            return Err(MiaoError::IoPermission(format!(
                "下载失败（HTTP {status_code}）：{current_url}"
            )));
        }

        let mut content_len_buf = [0u16; 64];
        let mut cl_bytes = (content_len_buf.len() * 2) as u32;
        let total_bytes: u64 = unsafe {
            if WinHttpQueryHeaders(
                hreq.0,
                WINHTTP_QUERY_CONTENT_LENGTH,
                ptr::null(),
                content_len_buf.as_mut_ptr().cast(),
                &mut cl_bytes,
                ptr::null_mut(),
            ) != 0
            {
                let n = (cl_bytes as usize) / 2;
                String::from_utf16_lossy(&content_len_buf[..n])
                    .trim_end_matches('\0')
                    .trim()
                    .parse::<u64>()
                    .unwrap_or(0)
            } else {
                0
            }
        };

        let part_path = dest_path.with_extension(format!(
            "{}.part",
            dest_path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("bin")
        ));
        let file = File::create(&part_path)
            .map_err(|e| MiaoError::IoPermission(format!("创建临时文件失败: {e}")))?;
        let mut writer = BufWriter::with_capacity(256 * 1024, file);
        let mut buf = vec![0u8; 65_536];
        let mut written: u64 = 0;

        loop {
            if cancel.load(Ordering::Relaxed) {
                drop(writer);
                let _ = fs::remove_file(&part_path);
                return Err(MiaoError::Cancelled("已取消下载".into()));
            }
            let mut avail: u32 = 0;
            let qok = unsafe { WinHttpQueryDataAvailable(hreq.0, &mut avail) };
            if qok == 0 {
                drop(writer);
                let _ = fs::remove_file(&part_path);
                return Err(MiaoError::IoPermission("下载连接意外中断".into()));
            }
            if avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(buf.len()) as u32;
            let mut read: u32 = 0;
            let rok = unsafe {
                WinHttpReadData(hreq.0, buf.as_mut_ptr().cast(), to_read, &mut read)
            };
            if rok == 0 {
                drop(writer);
                let _ = fs::remove_file(&part_path);
                return Err(MiaoError::IoPermission("读取下载数据失败".into()));
            }
            if read == 0 {
                break;
            }
            writer
                .write_all(&buf[..read as usize])
                .map_err(|e| MiaoError::IoPermission(format!("写入文件失败: {e}")))?;
            written += read as u64;
            on_progress(written, total_bytes);
        }

        writer
            .flush()
            .map_err(|e| MiaoError::IoPermission(format!("落盘失败: {e}")))?;
        drop(writer);

        if written == 0 {
            let _ = fs::remove_file(&part_path);
            return Err(MiaoError::IoPermission("下载结果为空文件".into()));
        }
        if total_bytes > 0 && written != total_bytes {
            let _ = fs::remove_file(&part_path);
            return Err(MiaoError::IoPermission(format!(
                "下载文件不完整（预期 {total_bytes} 字节，实际接收 {written} 字节）"
            )));
        }
        if dest_path.exists() {
            let _ = fs::remove_file(dest_path);
        }
        fs::rename(&part_path, dest_path)
            .map_err(|e| MiaoError::IoPermission(format!("保存下载文件失败: {e}")))?;
        return Ok(written);
    }

    Err(MiaoError::IoPermission("下载失败：超过最大重定向次数".into()))
}

#[cfg(not(windows))]
pub fn download_to_file<F>(
    url: &str,
    dest_path: &std::path::Path,
    timeout_ms: u32,
    _cancel: &std::sync::atomic::AtomicBool,
    mut on_progress: F,
) -> MiaoResult<u64>
where
    F: FnMut(u64, u64),
{
    let resp = send_request(&HttpRequest {
        method: "GET".into(),
        url: url.into(),
        headers: vec![("User-Agent".into(), concat!("MiaoPic/", env!("CARGO_PKG_VERSION")).into())],
        body: None,
        timeout_ms,
    })?;
    if !(200..300).contains(&resp.status) {
        return Err(MiaoError::IoPermission(format!(
            "下载失败（HTTP {}）：{url}",
            resp.status
        )));
    }
    miaopic_core::db::util::write_part_atomic(dest_path, &resp.body)?;
    let n = resp.body.len() as u64;
    on_progress(n, n);
    Ok(n)
}

#[cfg(not(windows))]
pub fn send_request_checked_redirects<F>(
    req: &HttpRequest,
    _max_redirects: usize,
    max_resp_bytes: usize,
    mut validate_url: F,
) -> MiaoResult<HttpResponse>
where
    F: FnMut(&str) -> MiaoResult<()>,
{
    validate_url(&req.url)?;
    let resp = send_request(req)?;
    if resp.body.len() > max_resp_bytes {
        return Err(MiaoError::IoPermission("HTTP 响应体积超过安全上限".into()));
    }
    Ok(resp)
}

#[cfg(not(windows))]
pub fn send_request_public_pinned<F>(
    req: &HttpRequest,
    _max_redirects: usize,
    max_resp_bytes: usize,
    mut validate_and_resolve: F,
) -> MiaoResult<HttpResponse>
where
    F: FnMut(&str) -> MiaoResult<PinnedPublicTarget>,
{
    let pinned = validate_and_resolve(&req.url)?;
    let parsed = parse_url(&req.url)?;
    let ip_host = match pinned.connect_ip {
        std::net::IpAddr::V4(v4) => v4.to_string(),
        std::net::IpAddr::V6(v6) => format!("[{v6}]"),
    };
    let scheme = if parsed.https { "https" } else { "http" };
    let mut pinned_req = req.clone();
    pinned_req.url = format!("{scheme}://{ip_host}:{}{}", parsed.port, parsed.path_and_query);
    if !pinned_req.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        pinned_req.headers.push(("Host".into(), pinned.host_header));
    }
    let resp = send_request(&pinned_req)?;
    if resp.body.len() > max_resp_bytes {
        return Err(MiaoError::IoPermission("HTTP 响应体积超过安全上限".into()));
    }
    Ok(resp)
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
        validate_header(k, v)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_url_handles_query_without_slash_fragment_and_ipv6() {
        let p = parse_url("https://example.com?foo=bar#sec").unwrap();
        assert!(p.https);
        assert_eq!(p.host, "example.com");
        assert_eq!(p.port, 443);
        assert_eq!(p.path_and_query, "/?foo=bar");

        let p6 = parse_url("http://[::1]:8080?q=1").unwrap();
        assert!(!p6.https);
        assert_eq!(p6.host, "::1");
        assert_eq!(p6.port, 8080);
        assert_eq!(p6.path_and_query, "/?q=1");
    }

    #[test]
    fn resolve_redirect_url_preserves_ipv6_brackets_and_strips_query_base() {
        assert_eq!(
            resolve_redirect_url("https://[::1]:8443/api/v1?next=/x", "/v2/item").unwrap(),
            "https://[::1]:8443/v2/item"
        );
        assert_eq!(
            resolve_redirect_url("https://[2001:db8::1]/dir/page?a=1/2", "sub.png").unwrap(),
            "https://[2001:db8::1]/dir/sub.png"
        );
    }

    #[test]
    fn validate_header_rejects_crlf_and_nul() {
        assert!(validate_header("Authorization", "Bearer tok_123").is_ok());
        assert!(validate_header("X-Test", "ok\r\nX-Injected: evil").is_err());
        assert!(validate_header("X-Test", "bad\nval").is_err());
        assert!(validate_header("X-Test", "bad\0val").is_err());
        assert!(validate_header("Bad:Name", "val").is_err());
        assert!(validate_header("", "val").is_err());
    }

    #[test]
    fn redirect_strips_sensitive_headers_on_cross_origin_or_downgrade() {
        let base_req = HttpRequest {
            method: "GET".into(),
            url: "https://api.example.com/start".into(),
            headers: vec![
                ("Authorization".into(), "Bearer secret".into()),
                ("Cookie".into(), "sid=abc".into()),
                ("x-api-key".into(), "key123".into()),
                ("Accept".into(), "application/json".into()),
            ],
            body: None,
            timeout_ms: 5000,
        };

        // 同源重定向保留认证头
        let mut same = base_req.clone();
        strip_sensitive_headers_if_cross_origin(
            &mut same,
            "https://api.example.com/start",
            "https://api.example.com/next",
        );
        assert_eq!(same.headers.len(), 4);

        // 跨主机重定向必须剥离认证头但保留 Accept
        let mut cross = base_req.clone();
        strip_sensitive_headers_if_cross_origin(
            &mut cross,
            "https://api.example.com/start",
            "https://cdn.other.com/file",
        );
        assert_eq!(cross.headers, vec![("Accept".into(), "application/json".into())]);

        // HTTPS → HTTP 降级即使同主机也必须剥离认证头
        let mut downgrade = base_req;
        strip_sensitive_headers_if_cross_origin(
            &mut downgrade,
            "https://api.example.com/start",
            "http://api.example.com/next",
        );
        assert_eq!(downgrade.headers, vec![("Accept".into(), "application/json".into())]);
    }

    #[test]
    fn blocked_ipv6_covers_6to4_nat64_siit_teredo_and_compat() {
        use std::net::Ipv6Addr;
        for blocked in [
            "::1",
            "::",
            "::127.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:0:127.0.0.1",
            "2002:7f00:0001::1",
            "2002:a9fe:a9fe::1",
            "2002:0a00:0001::1",
            "64:ff9b::7f00:1",
            "64:ff9b::a9fe:a9fe",
            "64:ff9b:1::1",
            "2001:0000:4136:e378:8000:63bf:3fff:fdd2",
            "2001:db8::1",
            "100::1",
            "fc00::1",
            "fe80::1",
        ] {
            let addr: Ipv6Addr = blocked.parse().unwrap();
            assert!(is_blocked_ipv6(addr), "expected {blocked} to be blocked");
        }
        // 公网 IPv6 与公网 6to4 应允许通过
        assert!(!is_blocked_ipv6("2606:4700:4700::1111".parse().unwrap()));
        assert!(!is_blocked_ipv6("2002:0808:0808::1".parse().unwrap()));
    }

    #[test]
    fn download_to_file_rejects_truncated_content_length_and_cleans_part() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::AtomicBool;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf);
                let resp = b"HTTP/1.1 200 OK\r\nContent-Length: 100000\r\nConnection: close\r\n\r\nMZ_truncated_payload";
                let _ = stream.write_all(resp);
                let _ = stream.flush();
            }
        });

        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("partial.exe");
        let part = tmp.path().join("partial.exe.part");
        let url = format!("http://127.0.0.1:{port}/partial.exe");
        let res = download_to_file(&url, &dest, 5_000, &AtomicBool::new(false), |_, _| {});
        let _ = server.join();

        assert!(res.is_err(), "truncated response must fail Content-Length check");
        assert!(!dest.exists(), "truncated file must not be renamed to destination");
        assert!(!part.exists(), "temporary .part file must be cleaned up");
    }

    #[test]
    fn send_request_public_pinned_connects_to_pinned_ip_with_original_host_header() {
        use std::io::{Read, Write};
        use std::net::{IpAddr, Ipv4Addr, TcpListener};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || -> String {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap_or(0);
            let raw_req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK",
            );
            raw_req
        });

        // URL 使用不可解析的虚拟域名，证明客户端直连了已锁定的 connect_ip 而未做二次 DNS 查询，且注入了原 Host 头
        let req = HttpRequest {
            method: "GET".into(),
            url: format!("http://cdn.nonexistent-rebind-test.invalid:{port}/img.png"),
            headers: vec![],
            body: None,
            timeout_ms: 5_000,
        };
        let resp = send_request_public_pinned(&req, 1, 1024 * 1024, |_u| {
            Ok(PinnedPublicTarget {
                connect_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                host_header: format!("cdn.nonexistent-rebind-test.invalid:{port}"),
            })
        })
        .unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"OK");
        let received_req = server.join().unwrap().to_ascii_lowercase();
        assert!(received_req.contains(&format!("host: cdn.nonexistent-rebind-test.invalid:{port}")));
    }
}
