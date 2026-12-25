//! 内置 AI 对话侧边栏的外部 MCP Client 管理器（支持 Streamable HTTP 与 Stdio 子进程）。
//!
//! 外部工具按 `ext__<server_id>__<tool_name>` 命名空间自动注入内置 AI 侧边栏的 Function Calling 工具池。

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{mpsc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use miaopic_core::error::{MiaoError, MiaoResult};

use crate::config::{external_mcp_secret_key, AiConfigStore, ExternalMcpServerConfig};
use crate::http::{send_request, HttpRequest};

const EXTERNAL_TOOLS_CACHE_TTL: Duration = Duration::from_secs(60);

struct CachedExternalTools {
    fingerprint: String,
    fetched_at: Instant,
    tools: Vec<ExternalToolDef>,
}

static EXTERNAL_TOOLS_CACHE: LazyLock<Mutex<HashMap<PathBuf, CachedExternalTools>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn enabled_servers_fingerprint(servers: &[ExternalMcpServerConfig]) -> String {
    let mut parts: Vec<String> = servers
        .iter()
        .filter(|s| s.enabled)
        .map(|s| {
            format!(
                "{}|{}|{}|{}|{}|{:?}|{}",
                s.id, s.name, s.transport, s.endpoint, s.command, s.args, s.has_auth_token
            )
        })
        .collect();
    parts.sort();
    parts.join("\n")
}

/// 清除指定配置目录对应的外部 MCP 工具发现缓存（配置变更或手动测试连通后调用）。
pub fn invalidate_external_tools_cache(store: &AiConfigStore) {
    let mut cache = EXTERNAL_TOOLS_CACHE.lock().unwrap_or_else(|p| p.into_inner());
    cache.remove(&store.config_path());
}

/// 发现到的外部 MCP 工具定义。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalToolDef {
    pub server_id: String,
    pub server_name: String,
    pub original_name: String,
    pub namespaced_name: String,
    pub description: String,
    pub input_schema: Value,
}

/// 测试外部 MCP Server 连通性与工具发现结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalMcpTestResult {
    pub ok: bool,
    pub server_id: String,
    pub tool_count: usize,
    pub tools: Vec<String>,
    pub message: String,
}

/// 列出单个外部 MCP Server 暴露的工具清单。
pub fn list_external_server_tools(
    store: &AiConfigStore,
    srv: &ExternalMcpServerConfig,
) -> MiaoResult<Vec<ExternalToolDef>> {
    let token = store.secrets().get(&external_mcp_secret_key(&srv.id))?;
    let resp = send_mcp_rpc(
        srv,
        token.as_deref(),
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
    )?;
    let arr = resp
        .pointer("/result/tools")
        .and_then(Value::as_array)
        .ok_or_else(|| MiaoError::InvalidArgs("外部 MCP Server 未返回合法的 tools 数组".into()))?;

    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(orig) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        let safe_sid = sanitize_ident(&srv.id);
        let safe_name = sanitize_ident(orig);
        let ns = format!("ext__{safe_sid}__{safe_name}");
        out.push(ExternalToolDef {
            server_id: srv.id.clone(),
            server_name: srv.name.clone(),
            original_name: orig.to_string(),
            namespaced_name: ns,
            description: format!(
                "[外部 MCP: {}] {}",
                srv.name,
                item.get("description").and_then(Value::as_str).unwrap_or("")
            ),
            input_schema: item
                .get("inputSchema")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
        });
    }
    Ok(out)
}

/// 汇总所有已启用的外部 MCP Server 的工具清单（按配置指纹 + 60s TTL 缓存，避免每条聊天消息重拉所有子进程/HTTP 探活）。
pub fn discover_enabled_external_tools(store: &AiConfigStore) -> Vec<ExternalToolDef> {
    let Ok(cfg) = store.load() else {
        return Vec::new();
    };
    let enabled_servers: Vec<&ExternalMcpServerConfig> = cfg
        .external_mcp_servers
        .iter()
        .filter(|s| s.enabled)
        .collect();
    let cache_key = store.config_path();
    if enabled_servers.is_empty() {
        EXTERNAL_TOOLS_CACHE
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&cache_key);
        return Vec::new();
    }

    let fingerprint = enabled_servers_fingerprint(&cfg.external_mcp_servers);
    {
        let cache = EXTERNAL_TOOLS_CACHE.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = cache
            .get(&cache_key)
            .filter(|e| e.fingerprint == fingerprint && e.fetched_at.elapsed() < EXTERNAL_TOOLS_CACHE_TTL)
        {
            return entry.tools.clone();
        }
    }

    let mut all = Vec::new();
    for srv in enabled_servers {
        if let Ok(tools) = list_external_server_tools(store, srv) {
            all.extend(tools);
        }
    }
    EXTERNAL_TOOLS_CACHE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(
            cache_key,
            CachedExternalTools {
                fingerprint,
                fetched_at: Instant::now(),
                tools: all.clone(),
            },
        );
    all
}

/// 调用一个外部 MCP 工具（通过 `ExternalToolDef` 路由到对应 HTTP 或 Stdio 服务）。
pub fn call_external_tool(
    store: &AiConfigStore,
    tool: &ExternalToolDef,
    arguments: Value,
) -> MiaoResult<Value> {
    let cfg = store.load()?;
    let srv = cfg
        .external_mcp_servers
        .iter()
        .find(|s| s.id == tool.server_id)
        .ok_or_else(|| MiaoError::AssetNotFound(format!("未找到外部 MCP 服务: {}", tool.server_id)))?;
    let token = store.secrets().get(&external_mcp_secret_key(&srv.id))?;
    let resp = send_mcp_rpc(
        srv,
        token.as_deref(),
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": tool.original_name,
                "arguments": arguments
            }
        }),
    )?;
    if let Some(err) = resp.get("error") {
        return Err(MiaoError::InvalidArgs(format!("外部 MCP 调用报错: {err}")));
    }
    Ok(resp.get("result").cloned().unwrap_or_else(|| json!({})))
}

/// 测试外部 MCP Server 并返回发现的工具列表。
pub fn test_external_mcp_server(
    store: &AiConfigStore,
    server_id: &str,
) -> MiaoResult<ExternalMcpTestResult> {
    invalidate_external_tools_cache(store);
    let cfg = store.load()?;
    let srv = cfg
        .external_mcp_servers
        .iter()
        .find(|s| s.id == server_id)
        .ok_or_else(|| MiaoError::InvalidArgs(format!("未找到外部 MCP 服务: {server_id}")))?;
    match list_external_server_tools(store, srv) {
        Ok(tools) => {
            let names: Vec<String> = tools.iter().map(|t| t.original_name.clone()).collect();
            Ok(ExternalMcpTestResult {
                ok: true,
                server_id: srv.id.clone(),
                tool_count: names.len(),
                message: format!("连接成功，发现 {} 个外部 MCP 工具", names.len()),
                tools: names,
            })
        }
        Err(e) => Ok(ExternalMcpTestResult {
            ok: false,
            server_id: srv.id.clone(),
            tool_count: 0,
            tools: Vec::new(),
            message: e.to_string(),
        }),
    }
}

fn send_mcp_rpc(
    srv: &ExternalMcpServerConfig,
    token: Option<&str>,
    req_frame: &Value,
) -> MiaoResult<Value> {
    if srv.transport.eq_ignore_ascii_case("stdio") {
        send_mcp_stdio(srv, req_frame)
    } else {
        send_mcp_http(srv, token, req_frame)
    }
}

fn send_mcp_http(
    srv: &ExternalMcpServerConfig,
    token: Option<&str>,
    req_frame: &Value,
) -> MiaoResult<Value> {
    let url = srv.endpoint.trim();
    if url.is_empty() {
        return Err(MiaoError::InvalidArgs("外部 MCP HTTP 端点 URL 不能为空".into()));
    }
    let mut headers = vec![
        ("Content-Type".into(), "application/json".into()),
        ("Accept".into(), "application/json".into()),
    ];
    if let Some(t) = token.filter(|s| !s.is_empty()) {
        headers.push(("Authorization".into(), format!("Bearer {t}")));
    }
    let resp = send_request(&HttpRequest {
        method: "POST".into(),
        url: url.to_string(),
        headers,
        body: Some(serde_json::to_vec(req_frame).unwrap_or_default()),
        timeout_ms: 30_000,
    })?;
    if !(200..300).contains(&resp.status) {
        return Err(MiaoError::IoPermission(format!(
            "外部 MCP HTTP 请求失败 {}: {}",
            resp.status,
            resp.body_text()
        )));
    }
    serde_json::from_slice(&resp.body)
        .map_err(|e| MiaoError::InvalidArgs(format!("解析外部 MCP JSON 失败: {e}")))
}

fn send_mcp_stdio(srv: &ExternalMcpServerConfig, req_frame: &Value) -> MiaoResult<Value> {
    let cmd = srv.command.trim();
    if cmd.is_empty() {
        return Err(MiaoError::InvalidArgs("外部 Stdio MCP 命令不能为空".into()));
    }
    let mut command = Command::new(cmd);
    command
        .args(&srv.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|e| MiaoError::IoPermission(format!("启动外部 MCP 进程 {cmd} 失败: {e}")))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| MiaoError::IoPermission("无法获取外部 MCP stdin".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| MiaoError::IoPermission("无法获取外部 MCP stdout".into()))?;

    let init_line = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "MiaoPic-Client", "version": "3.0.0" }
        }
    });
    let initialized_notif = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    let _ = writeln!(stdin, "{init_line}");
    let _ = writeln!(stdin, "{initialized_notif}");
    let _ = writeln!(stdin, "{req_frame}");
    let _ = stdin.flush();
    drop(stdin);

    let want_id = req_frame.get("id").cloned();
    let (tx, rx) = mpsc::channel::<Option<Value>>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        let mut matched = None;
        for line in reader.lines().take(64).flatten() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(t) {
                if want_id.is_none() || v.get("id") == want_id.as_ref() {
                    matched = Some(v);
                    break;
                }
            }
        }
        let _ = tx.send(matched);
    });

    let matched = match rx.recv_timeout(Duration::from_secs(20)) {
        Ok(v) => v,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(MiaoError::PluginTimeout("外部 Stdio MCP 响应超时（20s）".into()));
        }
    };
    let _ = child.kill();
    let _ = child.wait();

    matched.ok_or_else(|| MiaoError::IoPermission("外部 Stdio MCP 未返回对应 JSON-RPC 响应".into()))
}

fn sanitize_ident(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    if cleaned.len() <= 24 {
        return cleaned;
    }
    // 超过 24 字符时附加 FNV-1a 短哈希防截断命名冲突
    let mut h: u32 = 2166136261;
    for b in s.as_bytes() {
        h ^= u32::from(*b);
        h = h.wrapping_mul(16777619);
    }
    format!("{}_{:06x}", &cleaned[..17], h & 0x00ff_ffff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_mcp_fingerprint_changes_on_config_mutation() {
        let s1 = ExternalMcpServerConfig {
            id: "srv1".into(),
            name: "Demo".into(),
            enabled: true,
            transport: "http".into(),
            endpoint: "http://127.0.0.1:9001/mcp".into(),
            command: String::new(),
            args: Vec::new(),
            has_auth_token: false,
        };
        let mut s2 = s1.clone();
        s2.endpoint = "http://127.0.0.1:9002/mcp".into();

        let fp1 = enabled_servers_fingerprint(std::slice::from_ref(&s1));
        let fp2 = enabled_servers_fingerprint(std::slice::from_ref(&s2));
        assert_ne!(fp1, fp2);

        let mut s_disabled = s1.clone();
        s_disabled.enabled = false;
        assert!(enabled_servers_fingerprint(std::slice::from_ref(&s_disabled)).is_empty());
    }
}
