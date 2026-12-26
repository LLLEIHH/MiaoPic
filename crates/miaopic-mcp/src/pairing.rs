//! 浏览器扩展首次一键自动配对状态机（方案 B：自动发现 + 桌面弹窗一键授权）。
//!
//! 安全护栏：
//! 1. 仅接受严格浏览器扩展 `Origin`（`chrome-extension://`、`edge-extension://`、`moz-extension://`），拒绝空 Origin 与普通网页；
//! 2. 每次配对申请生成一次性随机 `requestId` 与 `pollSecret`，轮询时须同源且常量时间校验 `pollSecret`；
//! 3. 用户在桌面端点击「允许连接」后，`ingestToken` 仅可由发起方凭 `pollSecret` 领取一次（阅后即焚）；
//! 4. 并发防刷：全局同时仅允许 1 个活跃待审请求，同源短时防重发、60 秒限频、被拒绝后冷却 15 秒。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use miaopic_ai::generate_secure_token;

use crate::http_server::constant_time_eq;

const PAIR_TTL: Duration = Duration::from_secs(60);
const RESOLVED_RETENTION: Duration = Duration::from_secs(30);
const DENY_COOLDOWN: Duration = Duration::from_secs(15);
const RATE_WINDOW: Duration = Duration::from_secs(60);
const MAX_REQUESTS_PER_WINDOW: usize = 5;
const SAME_ORIGIN_DEDUP_WINDOW: Duration = Duration::from_secs(3);

/// 浏览器扩展发起配对申请时的可选元数据（仅作桌面端展示参考，均会严格净化截断）。
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairRequestPayload {
    #[serde(default)]
    pub client_name: String,
    #[serde(default)]
    pub browser: String,
    #[serde(default)]
    pub extension_version: String,
}

/// 扩展轮询或取消配对申请时的凭据载荷。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairPollPayload {
    #[serde(default)]
    pub request_id: String,
    #[serde(default)]
    pub poll_secret: String,
}

/// 推送给桌面端 UI 展示的配对授权请求详情。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserPairApprovalEvent {
    pub request_id: String,
    pub origin: String,
    pub client_name: String,
    pub browser: String,
    pub extension_version: String,
    pub expires_in_sec: u64,
}

/// 当浏览器扩展发起新配对申请时触发的桌面端通知回调。
pub type BrowserPairCallback = Arc<dyn Fn(&BrowserPairApprovalEvent) + Send + Sync>;

/// 当浏览器扩展主动取消待审批配对申请时触发的桌面端回调（用于自动关闭确认弹窗）。
pub type BrowserPairCancelCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// 创建配对请求成功后的返回结果（仅返回给发起该请求的浏览器扩展）。
#[derive(Debug, Clone)]
pub struct PairRequestCreated {
    pub request_id: String,
    pub poll_secret: String,
    pub expires_in_sec: u64,
    pub event: BrowserPairApprovalEvent,
    pub replaced_request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairCreateError {
    Busy,
    Cooldown { retry_after_sec: u64 },
    RateLimited { retry_after_sec: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairPollOutcome {
    Pending { expires_in_sec: u64 },
    Approved { ingest_token: String, endpoint_base: String },
    Denied,
    Expired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PairStatus {
    Pending,
    Approved,
    Denied,
}

#[derive(Debug, Clone)]
struct PairEntry {
    request_id: String,
    poll_secret: String,
    origin: String,
    status: PairStatus,
    created_at: Instant,
    expires_at: Instant,
}

#[derive(Default)]
struct PairingInner {
    entries: HashMap<String, PairEntry>,
    denied_cooldowns: HashMap<String, Instant>,
    rate_hits: HashMap<String, Vec<Instant>>,
}

impl PairingInner {
    fn prune(&mut self, now: Instant) {
        self.entries.retain(|_, e| e.expires_at > now);
        self.denied_cooldowns.retain(|_, until| *until > now);
        self.rate_hits.retain(|_, hits| {
            hits.retain(|t| now.saturating_duration_since(*t) < RATE_WINDOW);
            !hits.is_empty()
        });
    }
}

/// 严格校验扩展自动配对 `Origin`：仅放行浏览器扩展协议，拒绝空值和普通回环网页。
pub fn is_browser_extension_origin(origin: &str) -> bool {
    let o = origin.trim();
    if o.is_empty()
        || o.len() > 160
        || o.eq_ignore_ascii_case("null")
        || o.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    let lower = o.to_ascii_lowercase();
    for prefix in ["chrome-extension://", "edge-extension://", "moz-extension://"] {
        if let Some(ext_id) = lower.strip_prefix(prefix) {
            return !ext_id.is_empty()
                && ext_id.len() <= 128
                && !ext_id.contains('/')
                && !ext_id.contains('@')
                && !ext_id.contains('?')
                && !ext_id.contains('#');
        }
    }
    false
}

fn sanitize_label(raw: &str, max_chars: usize, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(max_chars)
        .collect();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned
    }
}

fn default_browser_from_origin(origin: &str) -> &'static str {
    let lower = origin.to_ascii_lowercase();
    if lower.starts_with("moz-extension://") {
        "Firefox"
    } else if lower.starts_with("edge-extension://") {
        "Microsoft Edge"
    } else {
        "Chrome / Chromium 浏览器"
    }
}

/// 线程安全的浏览器扩展一键配对状态管理器。
#[derive(Default)]
pub struct PairingManager {
    inner: Mutex<PairingInner>,
}

impl PairingManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create_request(
        &self,
        origin: &str,
        payload: &PairRequestPayload,
    ) -> Result<PairRequestCreated, PairCreateError> {
        let now = Instant::now();
        let origin_norm = origin.trim().to_string();
        let mut g = self.inner.lock();
        g.prune(now);

        if let Some(until) = g.denied_cooldowns.get(&origin_norm) {
            if *until > now {
                let wait = until.saturating_duration_since(now).as_secs().max(1);
                return Err(PairCreateError::Cooldown { retry_after_sec: wait });
            }
        }

        let mut replaced_request_id = None;
        if let Some((existing_id, existing_origin, existing_created)) = g
            .entries
            .values()
            .find(|e| e.status == PairStatus::Pending)
            .map(|e| (e.request_id.clone(), e.origin.clone(), e.created_at))
        {
            if existing_origin != origin_norm {
                return Err(PairCreateError::Busy);
            }
            let elapsed = now.saturating_duration_since(existing_created);
            if elapsed < SAME_ORIGIN_DEDUP_WINDOW {
                let wait = SAME_ORIGIN_DEDUP_WINDOW
                    .saturating_sub(elapsed)
                    .as_secs()
                    .max(1);
                return Err(PairCreateError::RateLimited { retry_after_sec: wait });
            }
            g.entries.remove(&existing_id);
            replaced_request_id = Some(existing_id);
        }

        let hits = g.rate_hits.entry(origin_norm.clone()).or_default();
        if hits.len() >= MAX_REQUESTS_PER_WINDOW {
            let oldest = hits[0];
            let wait = RATE_WINDOW
                .saturating_sub(now.saturating_duration_since(oldest))
                .as_secs()
                .max(1);
            return Err(PairCreateError::RateLimited { retry_after_sec: wait });
        }
        hits.push(now);

        let request_id = generate_secure_token("pair_");
        let poll_secret = generate_secure_token("ps_");
        let client_name = sanitize_label(&payload.client_name, 64, "MiaoPic 灵感捕获助手");
        let browser = sanitize_label(
            &payload.browser,
            48,
            default_browser_from_origin(&origin_norm),
        );
        let extension_version = sanitize_label(&payload.extension_version, 24, "");
        let expires_in_sec = PAIR_TTL.as_secs();

        g.entries.insert(
            request_id.clone(),
            PairEntry {
                request_id: request_id.clone(),
                poll_secret: poll_secret.clone(),
                origin: origin_norm.clone(),
                status: PairStatus::Pending,
                created_at: now,
                expires_at: now + PAIR_TTL,
            },
        );

        let event = BrowserPairApprovalEvent {
            request_id: request_id.clone(),
            origin: origin_norm,
            client_name,
            browser,
            extension_version,
            expires_in_sec,
        };

        Ok(PairRequestCreated {
            request_id,
            poll_secret,
            expires_in_sec,
            event,
            replaced_request_id,
        })
    }

    /// 桌面端用户点击「允许连接」或「拒绝」时调用。
    pub fn resolve(&self, request_id: &str, approved: bool) -> bool {
        let now = Instant::now();
        let mut g = self.inner.lock();
        g.prune(now);
        let Some(entry) = g.entries.get_mut(request_id) else {
            return false;
        };
        if entry.status != PairStatus::Pending {
            return false;
        }
        entry.status = if approved { PairStatus::Approved } else { PairStatus::Denied };
        entry.expires_at = now + RESOLVED_RETENTION;
        let origin = entry.origin.clone();
        if !approved {
            g.denied_cooldowns.insert(origin, now + DENY_COOLDOWN);
        } else {
            g.denied_cooldowns.remove(&origin);
        }
        true
    }

    /// 扩展端轮询审批结果；`Approved` 状态下返回密钥并立即销毁记录（阅后即焚）。
    pub fn poll(
        &self,
        request_id: &str,
        poll_secret: &str,
        origin: &str,
        live_ingest_token: Option<&str>,
        endpoint_base: &str,
    ) -> PairPollOutcome {
        if request_id.is_empty() || poll_secret.is_empty() {
            return PairPollOutcome::Expired;
        }
        let now = Instant::now();
        let origin_norm = origin.trim();
        let mut g = self.inner.lock();
        g.prune(now);

        let Some(entry) = g.entries.get(request_id) else {
            return PairPollOutcome::Expired;
        };
        if entry.origin != origin_norm
            || !constant_time_eq(entry.poll_secret.as_bytes(), poll_secret.as_bytes())
        {
            return PairPollOutcome::Expired;
        }

        match entry.status {
            PairStatus::Pending => {
                let left = entry.expires_at.saturating_duration_since(now).as_secs();
                PairPollOutcome::Pending { expires_in_sec: left }
            }
            PairStatus::Approved => {
                g.entries.remove(request_id);
                match live_ingest_token.map(str::trim).filter(|t| !t.is_empty()) {
                    Some(tok) => PairPollOutcome::Approved {
                        ingest_token: tok.to_string(),
                        endpoint_base: endpoint_base.to_string(),
                    },
                    None => PairPollOutcome::Expired,
                }
            }
            PairStatus::Denied => {
                g.entries.remove(request_id);
                PairPollOutcome::Denied
            }
        }
    }

    /// 扩展端主动取消待审批请求（不触发拒绝冷却，便于用户随时再次发起）。
    pub fn cancel(&self, request_id: &str, poll_secret: &str, origin: &str) -> bool {
        if request_id.is_empty() || poll_secret.is_empty() {
            return false;
        }
        let now = Instant::now();
        let origin_norm = origin.trim();
        let mut g = self.inner.lock();
        g.prune(now);
        let matched = g.entries.get(request_id).is_some_and(|e| {
            e.status == PairStatus::Pending
                && e.origin == origin_norm
                && constant_time_eq(e.poll_secret.as_bytes(), poll_secret.as_bytes())
        });
        if matched {
            g.entries.remove(request_id);
            true
        } else {
            false
        }
    }

    /// 停服或应用退出时中止所有待审批请求。
    pub fn cancel_all(&self) {
        let mut g = self.inner.lock();
        g.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    use serde_json::{json, Value};

    use miaopic_core::db::ai_audit::ActionSource;

    use crate::{McpHttpServerHandle, McpRuntimeState};

    fn send_raw_http(port: u16, req: &str) -> (u16, Value, String) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        let mut raw = String::new();
        s.read_to_string(&mut raw).unwrap();
        let status = raw
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse::<u16>().ok())
            .unwrap_or(0);
        let body = raw.split("\r\n\r\n").nth(1).unwrap_or("");
        let val = serde_json::from_str(body).unwrap_or(Value::Null);
        (status, val, raw)
    }

    #[test]
    fn browser_extension_origin_validator_rejects_web_and_empty_origins() {
        assert!(is_browser_extension_origin("chrome-extension://abcdefghijklmnop"));
        assert!(is_browser_extension_origin("edge-extension://1234567890"));
        assert!(is_browser_extension_origin("moz-extension://1111-2222-3333"));

        for bad in [
            "",
            "null",
            "http://127.0.0.1:47821",
            "http://localhost:3000",
            "https://evil.example.com",
            "chrome-extension://",
            "chrome-extension://abc/path",
            "chrome-extension://abc@evil",
            "chrome-extension://abc\r\nX-Injected: 1",
        ] {
            assert!(!is_browser_extension_origin(bad), "should reject origin: {bad:?}");
        }
    }

    #[test]
    fn pairing_manager_approve_burn_after_read_deny_cooldown_and_cancel() {
        let mgr = PairingManager::new();
        let origin = "chrome-extension://ext-alpha";
        let payload = PairRequestPayload {
            client_name: "MiaoPic 灵感捕获助手".into(),
            browser: "Microsoft Edge".into(),
            extension_version: "3.1.0".into(),
        };

        let c1 = mgr.create_request(origin, &payload).unwrap();
        assert!(c1.request_id.starts_with("pair_"));
        assert!(c1.poll_secret.starts_with("ps_"));
        assert_eq!(c1.event.browser, "Microsoft Edge");

        // 不同扩展并发申请被拒绝（409 Busy）
        assert_eq!(
            mgr.create_request("moz-extension://ext-beta", &payload).unwrap_err(),
            PairCreateError::Busy
        );

        // 错误的 poll_secret 或跨 Origin 轮询一律视为 Expired（不泄露存在性）
        assert_eq!(
            mgr.poll(&c1.request_id, "wrong_secret", origin, Some("mp_ing_1"), "http://127.0.0.1:47821"),
            PairPollOutcome::Expired
        );
        assert_eq!(
            mgr.poll(&c1.request_id, &c1.poll_secret, "moz-extension://ext-beta", Some("mp_ing_1"), "http://127.0.0.1:47821"),
            PairPollOutcome::Expired
        );

        // 审批前轮询为 Pending
        assert!(matches!(
            mgr.poll(&c1.request_id, &c1.poll_secret, origin, Some("mp_ing_1"), "http://127.0.0.1:47821"),
            PairPollOutcome::Pending { .. }
        ));

        // 桌面端允许连接
        assert!(mgr.resolve(&c1.request_id, true));
        assert!(!mgr.resolve(&c1.request_id, true), "duplicate resolve must return false");

        // 首次轮询领到密钥，第二次立即失效（阅后即焚）
        assert_eq!(
            mgr.poll(&c1.request_id, &c1.poll_secret, origin, Some("mp_ing_1"), "http://127.0.0.1:47821"),
            PairPollOutcome::Approved {
                ingest_token: "mp_ing_1".into(),
                endpoint_base: "http://127.0.0.1:47821".into(),
            }
        );
        assert_eq!(
            mgr.poll(&c1.request_id, &c1.poll_secret, origin, Some("mp_ing_1"), "http://127.0.0.1:47821"),
            PairPollOutcome::Expired
        );

        // 主动取消不触发拒绝冷却
        let c2 = mgr.create_request(origin, &payload).unwrap();
        assert!(mgr.cancel(&c2.request_id, &c2.poll_secret, origin));
        let c3 = mgr.create_request(origin, &payload).unwrap();

        // 桌面端拒绝后进入 15 秒冷却
        assert!(mgr.resolve(&c3.request_id, false));
        assert_eq!(
            mgr.poll(&c3.request_id, &c3.poll_secret, origin, Some("mp_ing_1"), "http://127.0.0.1:47821"),
            PairPollOutcome::Denied
        );
        assert!(matches!(
            mgr.create_request(origin, &payload),
            Err(PairCreateError::Cooldown { .. })
        ));
    }

    #[test]
    fn http_auto_pairing_end_to_end_and_ping_paired_flag() {
        let state = Arc::new(McpRuntimeState::new(ActionSource::McpHttp));
        state.set_ingest_token(Some("mp_ing_auto_pair_secret_99".into()));

        let captured = Arc::new(Mutex::new(Vec::<BrowserPairApprovalEvent>::new()));
        let cap_c = Arc::clone(&captured);
        state.set_pair_hook(Some(Arc::new(move |ev| {
            cap_c.lock().push(ev.clone());
        })));

        let mut srv = McpHttpServerHandle::start(0, "mp_mcp_unused".into(), Arc::clone(&state), None).unwrap();
        let port = srv.port();

        // 1. /ingest/ping 无 token -> paired=false, autoPairSupported=true
        let (st, ping1, _) = send_raw_http(
            port,
            "GET /ingest/ping HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: chrome-extension://ext1\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(st, 200);
        assert_eq!(ping1["paired"], false);
        assert_eq!(ping1["autoPairSupported"], true);

        // 2. 非扩展来源（无 Origin、普通网页、loopback 网页）调用配对必须被 403 拦截
        for origin_line in [
            "",
            "Origin: https://evil.example.com\r\n",
            "Origin: http://127.0.0.1:3000\r\n",
            "Origin: null\r\n",
        ] {
            let body = "{}";
            let req = format!(
                "POST /ingest/pair/request HTTP/1.1\r\nHost: 127.0.0.1\r\n{origin_line}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let (code, _, _) = send_raw_http(port, &req);
            assert_eq!(code, 403, "origin_line={origin_line:?} must be 403");
        }

        // 3. 合法浏览器扩展发起配对请求
        let req_body = serde_json::to_string(&json!({
            "clientName": "MiaoPic 灵感捕获助手",
            "browser": "Google Chrome",
            "extensionVersion": "3.1.0"
        }))
        .unwrap();
        let (st_req, j_req, raw_req) = send_raw_http(
            port,
            &format!(
                "POST /ingest/pair/request HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: chrome-extension://ext1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{req_body}",
                req_body.len()
            ),
        );
        assert_eq!(st_req, 200, "{raw_req}");
        assert!(raw_req.contains("Access-Control-Allow-Origin: chrome-extension://ext1"));
        let req_id = j_req["requestId"].as_str().unwrap().to_string();
        let poll_secret = j_req["pollSecret"].as_str().unwrap().to_string();
        assert_eq!(captured.lock().len(), 1);
        assert_eq!(captured.lock()[0].request_id, req_id);

        // 4. 模拟桌面端点击「允许连接」后轮询拿到密钥
        assert!(state.pairing.resolve(&req_id, true));
        let poll_body = serde_json::to_string(&json!({
            "requestId": req_id,
            "pollSecret": poll_secret
        }))
        .unwrap();
        let (st_poll, j_poll, _) = send_raw_http(
            port,
            &format!(
                "POST /ingest/pair/poll HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: chrome-extension://ext1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{poll_body}",
                poll_body.len()
            ),
        );
        assert_eq!(st_poll, 200);
        assert_eq!(j_poll["status"], "approved");
        let issued_token = j_poll["ingestToken"].as_str().unwrap().to_string();
        assert_eq!(issued_token, "mp_ing_auto_pair_secret_99");
        assert_eq!(j_poll["endpointBase"], format!("http://127.0.0.1:{port}"));

        // 5. 携带刚获得的密钥再次 ping -> paired=true
        let (st_ping2, ping2, _) = send_raw_http(
            port,
            &format!(
                "GET /ingest/ping HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: chrome-extension://ext1\r\nAuthorization: Bearer {issued_token}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(st_ping2, 200);
        assert_eq!(ping2["paired"], true);

        srv.stop();
    }
}
