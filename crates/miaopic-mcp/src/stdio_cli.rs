//! `miaopic-mcp` stdio 桥接 + headless SQLite WAL 回退核心循环。
//!
//! 由 `miaopic_ffi.dll` 导出并供轻量化 `miaopic-mcp.exe` 启动器动态加载，
//! 避免在安装包中重复静态链接整套 `miaopic-core` 编解码与全文索引引擎（节省 ~25 MB）。

use std::fs;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::time::SystemTime;

use serde_json::Value;

use miaopic_ai::http::{send_request, HttpRequest};
use miaopic_core::agent_tools::{PermissionConfig, UiContextSnapshot};
use miaopic_core::db::ai_audit::ActionSource;

use crate::discovery::{default_discovery_path, read_discovery, McpRuntimeDiscovery};
use crate::protocol::{handle_jsonrpc_frame, jsonrpc_error, McpRuntimeState};

struct CliArgs {
    library_path: Option<PathBuf>,
    read_only: bool,
}

fn parse_args() -> CliArgs {
    let mut args = std::env::args().skip(1);
    let mut library_path = None;
    let mut read_only = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--library" | "-l" => {
                if let Some(p) = args.next() {
                    let pb = PathBuf::from(p);
                    library_path = Some(if pb.is_dir() { pb.join("library.db") } else { pb });
                }
            }
            "--readonly" | "--read-only" => read_only = true,
            _ => {}
        }
    }
    CliArgs { library_path, read_only }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ForwardOutcome {
    /// 桌面端返回 202 Accepted（通知帧无需输出）
    Accepted,
    /// 桌面端返回 2xx JSON-RPC 响应体
    Response(String),
    /// 桌面端在线但返回非 2xx HTTP 状态（如 401/403 鉴权拒绝、400/413/5xx），严禁静默降级至离线 SQLite
    HttpError { status: u16, body: String },
    /// 网络传输失败（连接拒绝/超时等），说明桌面端不可达，允许回退离线 headless SQLite WAL
    TransportUnavailable,
}

struct CachedDiscovery {
    mtime: Option<SystemTime>,
    len: u64,
    discovery: McpRuntimeDiscovery,
}

/// 缓存 `mcp-runtime.json` 读取结果，仅在文件 mtime/长度变化或遭遇传输错误/401 令牌轮换时重读磁盘。
struct DiscoveryCache {
    path: PathBuf,
    cached: Option<CachedDiscovery>,
    #[cfg(test)]
    disk_reads: usize,
}

impl DiscoveryCache {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            cached: None,
            #[cfg(test)]
            disk_reads: 0,
        }
    }

    fn get(&mut self) -> Option<McpRuntimeDiscovery> {
        let Ok(meta) = fs::metadata(&self.path) else {
            self.cached = None;
            return None;
        };
        let mtime = meta.modified().ok();
        let len = meta.len();
        if let Some(entry) = self
            .cached
            .as_ref()
            .filter(|e| e.mtime == mtime && e.len == len)
        {
            return Some(entry.discovery.clone());
        }
        self.reload_with_meta(mtime, len)
    }

    fn force_reload(&mut self) -> Option<McpRuntimeDiscovery> {
        self.cached = None;
        let Ok(meta) = fs::metadata(&self.path) else {
            return None;
        };
        self.reload_with_meta(meta.modified().ok(), meta.len())
    }

    fn reload_with_meta(
        &mut self,
        mtime: Option<SystemTime>,
        len: u64,
    ) -> Option<McpRuntimeDiscovery> {
        #[cfg(test)]
        {
            self.disk_reads += 1;
        }
        let disc = read_discovery(&self.path)?;
        self.cached = Some(CachedDiscovery { mtime, len, discovery: disc.clone() });
        Some(disc)
    }
}

fn try_forward_to_desktop(discovery: &McpRuntimeDiscovery, raw_body: &[u8]) -> ForwardOutcome {
    let resp = match send_request(&HttpRequest {
        method: "POST".into(),
        url: discovery.endpoint.clone(),
        headers: vec![
            ("Content-Type".into(), "application/json".into()),
            ("Authorization".into(), format!("Bearer {}", discovery.token)),
            ("User-Agent".into(), "MiaoPic-MCP-Stdio-Bridge".into()),
        ],
        body: Some(raw_body.to_vec()),
        timeout_ms: 60_000,
    }) {
        Ok(r) => r,
        Err(_) => return ForwardOutcome::TransportUnavailable,
    };

    if resp.status == 202 {
        return ForwardOutcome::Accepted;
    }
    if (200..300).contains(&resp.status) {
        return ForwardOutcome::Response(resp.body_text());
    }
    ForwardOutcome::HttpError { status: resp.status, body: resp.body_text() }
}

fn extract_http_error_detail(body: &str) -> String {
    let trimmed = body.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if let Some(msg) = v.pointer("/error/message").and_then(Value::as_str) {
            return msg.to_string();
        }
        if let Some(msg) = v.get("error").and_then(Value::as_str) {
            return msg.to_string();
        }
    }
    if trimmed.is_empty() {
        "empty response body".to_string()
    } else {
        trimmed.chars().take(240).collect()
    }
}

fn build_http_forward_error_reply(raw_frame: &str, status: u16, body: &str) -> Option<String> {
    let parsed = serde_json::from_str::<Value>(raw_frame).ok();
    let is_notification = parsed.as_ref().is_some_and(|v| {
        v.is_object() && v.get("id").is_none() && v.get("method").is_some()
    });
    let detail = extract_http_error_detail(body);
    if is_notification {
        eprintln!("[miaopic-mcp] desktop HTTP {status} on notification: {detail}");
        return None;
    }
    let req_id = parsed
        .as_ref()
        .and_then(|v| v.get("id"))
        .cloned()
        .unwrap_or(Value::Null);
    let (code, message) = if matches!(status, 401 | 403) {
        (
            -32001,
            format!(
                "MiaoPic desktop MCP authentication/authorization failed (HTTP {status}): {detail}"
            ),
        )
    } else {
        (-32000, format!("MiaoPic desktop MCP HTTP {status}: {detail}"))
    };
    Some(jsonrpc_error(req_id, code, &message).to_string())
}

fn dispatch_stdio_line<F>(
    discovery_cache: &mut DiscoveryCache,
    fallback_state: &McpRuntimeState,
    trimmed: &str,
    mut forward: F,
) -> Option<String>
where
    F: FnMut(&McpRuntimeDiscovery, &[u8]) -> ForwardOutcome,
{
    // 1) 优先尝试代理到运行中的 MiaoPic 桌面端（仅传输层不可达时才允许回退离线 SQLite）
    if let Some(disc) = discovery_cache.get() {
        let mut outcome = forward(&disc, trimmed.as_bytes());

        // 遇到传输层不可达或 401 时强制刷新一次发现文件（应对桌面端重启换端口或轮换 Bearer Token）
        let refreshed = matches!(
            outcome,
            ForwardOutcome::TransportUnavailable | ForwardOutcome::HttpError { status: 401, .. }
        )
        .then(|| discovery_cache.force_reload())
        .flatten()
        .filter(|f| f.endpoint != disc.endpoint || f.token != disc.token);
        if let Some(fresh) = refreshed {
            outcome = forward(&fresh, trimmed.as_bytes());
        }

        match outcome {
            ForwardOutcome::Accepted => return None,
            ForwardOutcome::Response(reply) => return Some(reply.trim().to_string()),
            ForwardOutcome::HttpError { status, body } => {
                return build_http_forward_error_reply(trimmed, status, &body);
            }
            ForwardOutcome::TransportUnavailable => {}
        }
    }

    // 2) 仅在桌面端未运行/不可达时回退为本地 headless SQLite WAL 执行
    let frame: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(e) => {
            return Some(jsonrpc_error(Value::Null, -32700, &format!("Parse error: {e}")).to_string());
        }
    };
    handle_jsonrpc_frame(fallback_state, "MCP-Stdio-Offline", &frame).map(|r| r.to_string())
}

fn default_ai_config_dir() -> Option<PathBuf> {
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        let trimmed = local_app.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed).join("MiaoPic").join("ai"));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed).join(".miaopic").join("ai"));
        }
    }
    None
}

pub fn run_from_env() -> i32 {
    let cli = parse_args();
    let mut discovery_cache = DiscoveryCache::new(default_discovery_path());

    let fallback_state = McpRuntimeState::new(ActionSource::McpStdio);
    fallback_state.set_config_dir(default_ai_config_dir());
    fallback_state.set_library(cli.library_path.clone(), cli.read_only);
    fallback_state.set_permissions(PermissionConfig {
        read: true,
        organize: !cli.read_only,
        board: !cli.read_only,
        generate_export: false,
        ..Default::default()
    });
    fallback_state.set_ui_context(UiContextSnapshot {
        desktop_online: false,
        library_path: cli.library_path.as_ref().map(|p| p.to_string_lossy().into_owned()),
        read_only: cli.read_only,
        ..Default::default()
    });

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    for line_res in stdin.lock().lines() {
        let Ok(line) = line_res else { break };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(reply) =
            dispatch_stdio_line(&mut discovery_cache, &fallback_state, trimmed, try_forward_to_desktop)
        {
            let _ = writeln!(out, "{reply}");
            let _ = out.flush();
        }
    }

    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::write_discovery;
    use tempfile::TempDir;

    fn sample_discovery(port: u16, token: &str) -> McpRuntimeDiscovery {
        McpRuntimeDiscovery {
            pid: 1234,
            endpoint: format!("http://127.0.0.1:{port}/mcp"),
            health_url: format!("http://127.0.0.1:{port}/health"),
            token: token.to_string(),
            active_library_path: None,
            started_at: 1,
        }
    }

    #[test]
    fn discovery_cache_reuses_entry_until_file_changes_or_removed() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("mcp-runtime.json");
        write_discovery(&path, &sample_discovery(47821, "tok_a")).unwrap();

        let mut cache = DiscoveryCache::new(path.clone());
        let first = cache.get().unwrap();
        assert_eq!(first.token, "tok_a");
        assert_eq!(cache.disk_reads, 1);

        // 文件未变更时连续读取命中缓存，不再重读磁盘
        let second = cache.get().unwrap();
        assert_eq!(second.token, "tok_a");
        assert_eq!(cache.disk_reads, 1);

        // 写入新发现文件（不同长度触发刷新）
        write_discovery(&path, &sample_discovery(47822, "tok_rotated_longer")).unwrap();
        let third = cache.get().unwrap();
        assert_eq!(third.token, "tok_rotated_longer");
        assert_eq!(cache.disk_reads, 2);

        // 删除发现文件后缓存失效并返回 None
        fs::remove_file(&path).unwrap();
        assert!(cache.get().is_none());
    }

    #[test]
    fn http_401_and_403_surface_explicit_error_without_offline_fallback() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("mcp-runtime.json");
        write_discovery(&path, &sample_discovery(47821, "bad_tok")).unwrap();
        let mut cache = DiscoveryCache::new(path);
        let fallback_state = McpRuntimeState::new(ActionSource::McpStdio);
        let req = r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#;

        for (status, body) in [
            (401, r#"{"error":"Unauthorized: invalid Bearer token"}"#),
            (403, r#"{"error":"Forbidden Origin"}"#),
        ] {
            let reply = dispatch_stdio_line(&mut cache, &fallback_state, req, |_, _| {
                ForwardOutcome::HttpError { status, body: body.to_string() }
            })
            .expect("HTTP 401/403 必须显式返回 JSON-RPC 错误而非静默离线回退");
            let v: Value = serde_json::from_str(&reply).unwrap();
            assert_eq!(v["id"], 7);
            assert_eq!(v["error"]["code"], -32001);
            assert!(
                v["error"]["message"].as_str().unwrap().contains(&format!("HTTP {status}")),
                "错误信息应明确暴露 HTTP {status}: {v}"
            );
            assert!(v.get("result").is_none(), "严禁静默降级返回离线 ping result");
        }
    }

    #[test]
    fn http_401_retries_once_when_discovery_token_rotated_on_disk() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("mcp-runtime.json");
        write_discovery(&path, &sample_discovery(47821, "old_tok")).unwrap();
        let mut cache = DiscoveryCache::new(path.clone());
        let _ = cache.get().unwrap(); // 预热旧令牌缓存
        let fallback_state = McpRuntimeState::new(ActionSource::McpStdio);
        let req = r#"{"jsonrpc":"2.0","id":8,"method":"ping"}"#;

        let mut calls = 0usize;
        let reply = dispatch_stdio_line(&mut cache, &fallback_state, req, |disc, _| {
            calls += 1;
            if disc.token == "old_tok" {
                // 模拟桌面端已轮换令牌并更新 mcp-runtime.json
                write_discovery(&path, &sample_discovery(47821, "new_tok_rotated")).unwrap();
                ForwardOutcome::HttpError {
                    status: 401,
                    body: r#"{"error":"Unauthorized"}"#.into(),
                }
            } else {
                ForwardOutcome::Response(r#"{"jsonrpc":"2.0","id":8,"result":{}}"#.into())
            }
        })
        .unwrap();
        assert_eq!(calls, 2);
        let v: Value = serde_json::from_str(&reply).unwrap();
        assert!(v.get("result").is_some());
    }

    #[test]
    fn transport_error_falls_back_to_offline_sqlite_handler() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("mcp-runtime.json");
        write_discovery(&path, &sample_discovery(47821, "tok_a")).unwrap();
        let mut cache = DiscoveryCache::new(path);
        let fallback_state = McpRuntimeState::new(ActionSource::McpStdio);
        let req = r#"{"jsonrpc":"2.0","id":9,"method":"ping"}"#;

        let reply = dispatch_stdio_line(&mut cache, &fallback_state, req, |_, _| {
            ForwardOutcome::TransportUnavailable
        })
        .expect("传输层不可达时应回退离线处理并返回 ping 响应");
        let v: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(v["id"], 9);
        assert!(v.get("result").is_some());
    }
}
