//! `miaopic-mcp` stdio 桥接 + headless SQLite WAL 回退核心循环。
//!
//! 由 `miaopic_ffi.dll` 导出并供轻量化 `miaopic-mcp.exe` 启动器动态加载，
//! 避免在安装包中重复静态链接整套 `miaopic-core` 编解码与全文索引引擎（节省 ~25 MB）。

use std::io::{self, BufRead, Write};
use std::path::PathBuf;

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

fn try_forward_to_desktop(
    discovery: &McpRuntimeDiscovery,
    raw_body: &[u8],
) -> Option<Option<String>> {
    let resp = send_request(&HttpRequest {
        method: "POST".into(),
        url: discovery.endpoint.clone(),
        headers: vec![
            ("Content-Type".into(), "application/json".into()),
            ("Authorization".into(), format!("Bearer {}", discovery.token)),
            ("User-Agent".into(), "MiaoPic-MCP-Stdio-Bridge".into()),
        ],
        body: Some(raw_body.to_vec()),
        timeout_ms: 60_000,
    })
    .ok()?;

    if resp.status == 202 {
        return Some(None);
    }
    if (200..300).contains(&resp.status) {
        return Some(Some(resp.body_text()));
    }
    None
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
    let discovery_path = default_discovery_path();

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

        // 1) 优先尝试代理到运行中的 MiaoPic 桌面端
        if let Some(disc) = read_discovery(&discovery_path) {
            if let Some(maybe_reply) = try_forward_to_desktop(&disc, trimmed.as_bytes()) {
                if let Some(reply) = maybe_reply {
                    let _ = writeln!(out, "{}", reply.trim());
                    let _ = out.flush();
                }
                continue;
            }
        }

        // 2) 桌面端未运行时回退为本地 headless SQLite WAL 执行
        let frame: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = jsonrpc_error(Value::Null, -32700, &format!("Parse error: {e}"));
                let _ = writeln!(out, "{err}");
                let _ = out.flush();
                continue;
            }
        };
        if let Some(resp) = handle_jsonrpc_frame(&fallback_state, "MCP-Stdio-Offline", &frame) {
            let _ = writeln!(out, "{resp}");
            let _ = out.flush();
        }
    }

    0
}
