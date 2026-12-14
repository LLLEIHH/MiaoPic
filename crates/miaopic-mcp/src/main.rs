//! `miaopic-mcp` 独立 stdio 桥接可执行文件。
//!
//! 行为规范：
//! 1. 优先探测桌面端写入的 `mcp-runtime.json` 并验证 `/health` 在线；
//! 2. 桌面端在线时，将 stdio JSON-RPC 请求透明代理到桌面端 `127.0.0.1` Streamable HTTP MCP Server（享受当前桌面选区感知与 Qt 实时刷新）；
//! 3. 桌面端未运行时，回退为本地 headless 模式直连 `--library` 指定的 SQLite WAL 素材库。

use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use serde_json::Value;

use miaopic_ai::http::{send_request, HttpRequest};
use miaopic_core::agent_tools::{PermissionConfig, UiContextSnapshot};
use miaopic_core::db::ai_audit::ActionSource;
use miaopic_mcp::discovery::{default_discovery_path, read_discovery, McpRuntimeDiscovery};
use miaopic_mcp::protocol::{handle_jsonrpc_frame, jsonrpc_error, McpRuntimeState};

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
                    library_path = Some(if pb.is_dir() { pb.join("miaopic.db") } else { pb });
                }
            }
            "--readonly" | "--read-only" => read_only = true,
            _ => {}
        }
    }
    CliArgs { library_path, read_only }
}

fn try_forward_to_desktop(discovery: &McpRuntimeDiscovery, raw_body: &[u8]) -> Option<Option<String>> {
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

fn main() {
    let cli = parse_args();
    let discovery_path = default_discovery_path();

    let fallback_state = McpRuntimeState::new(ActionSource::McpStdio);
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
}
