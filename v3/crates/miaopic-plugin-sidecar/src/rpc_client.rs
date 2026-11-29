//! Sidecar 端 stdio NDJSON JSON-RPC 2.0 双向客户端。

use std::io::{self, BufRead, Write};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Deserialize)]
pub struct InboundRequest {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Deserialize)]
pub struct HostRpcError {
    pub code: i32,
    pub message: String,
}

#[derive(Debug, Deserialize)]
struct HostRpcResponse {
    pub id: u64,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<HostRpcError>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionOutcome {
    pub ok: bool,
    pub summary: String,
    pub details: Value,
    pub refresh_inspector: bool,
}

pub struct RpcSession<R: BufRead, W: Write> {
    reader: R,
    writer: W,
    next_call_id: u64,
}

impl<R: BufRead, W: Write> RpcSession<R, W> {
    pub fn new(reader: R, writer: W) -> Self {
        Self {
            reader,
            writer,
            next_call_id: 100,
        }
    }

    pub fn read_initial_request(&mut self) -> Result<InboundRequest, String> {
        let mut line = String::new();
        let n = self
            .reader
            .read_line(&mut line)
            .map_err(|e| format!("读取宿主请求失败: {e}"))?;
        if n == 0 {
            return Err("宿主管道已关闭".into());
        }
        serde_json::from_str::<InboundRequest>(line.trim())
            .map_err(|e| format!("解析宿主 JSON-RPC 请求失败: {e}"))
    }

    /// 发起 Plugin → Host 回调 RPC 并同步等待宿主校验权限后返回结果。
    pub fn call_host(&mut self, method: &str, params: Value) -> Result<Value, HostRpcError> {
        let id = self.next_call_id;
        self.next_call_id += 1;

        let frame = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        self.write_line(&frame).map_err(|m| HostRpcError {
            code: -32603,
            message: m,
        })?;

        let mut line = String::new();
        let n = self.reader.read_line(&mut line).map_err(|e| HostRpcError {
            code: -32603,
            message: format!("读取宿主回调响应失败: {e}"),
        })?;
        if n == 0 {
            return Err(HostRpcError {
                code: -32603,
                message: "等待宿主回调响应时管道关闭".into(),
            });
        }
        let resp: HostRpcResponse =
            serde_json::from_str(line.trim()).map_err(|e| HostRpcError {
                code: -32700,
                message: format!("解析宿主响应失败: {e}"),
            })?;
        if resp.id != id {
            return Err(HostRpcError {
                code: -32603,
                message: format!("宿主响应 id 不匹配: expected {id}, got {}", resp.id),
            });
        }
        if let Some(err) = resp.error {
            return Err(err);
        }
        Ok(resp.result.unwrap_or(Value::Null))
    }

    pub fn send_action_ok(&mut self, req_id: u64, outcome: &ActionOutcome) -> Result<(), String> {
        let frame = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": outcome,
        });
        self.write_line(&frame)
    }

    pub fn send_error(&mut self, req_id: u64, code: i32, message: &str) -> Result<(), String> {
        let frame = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "error": { "code": code, "message": message },
        });
        self.write_line(&frame)
    }

    fn write_line(&mut self, val: &Value) -> Result<(), String> {
        let mut s = serde_json::to_string(val).map_err(|e| format!("序列化 JSON 失败: {e}"))?;
        s.push('\n');
        self.writer
            .write_all(s.as_bytes())
            .and_then(|_| self.writer.flush())
            .map_err(|e| format!("写出 stdout 失败: {e}"))
    }
}

pub fn stdio_session() -> RpcSession<io::BufReader<io::Stdin>, io::Stdout> {
    RpcSession::new(io::BufReader::new(io::stdin()), io::stdout())
}
