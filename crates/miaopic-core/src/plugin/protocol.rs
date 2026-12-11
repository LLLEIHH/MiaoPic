//! Sidecar stdio NDJSON JSON-RPC 2.0 通信协议类型定义（v3 完整版）。

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const JSONRPC_VERSION: &str = "2.0";

/// JSON-RPC 标准与业务错误码。
pub const RPC_ERR_PARSE: i32 = -32700;
pub const RPC_ERR_INVALID_REQUEST: i32 = -32600;
pub const RPC_ERR_METHOD_NOT_FOUND: i32 = -32601;
pub const RPC_ERR_INVALID_PARAMS: i32 = -32602;
pub const RPC_ERR_INTERNAL: i32 = -32603;
pub const RPC_ERR_PERMISSION_DENIED: i32 = -32003;
pub const RPC_ERR_READ_ONLY: i32 = -32004;
pub const RPC_ERR_CANCELLED: i32 = -32005;
pub const RPC_ERR_NOT_FOUND: i32 = -32006;
pub const RPC_ERR_IO: i32 = -32007;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcRequest {
    pub jsonrpc: String,
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl RpcRequest {
    pub fn new(id: u64, method: impl Into<String>, params: Value) -> Self {
        Self { jsonrpc: JSONRPC_VERSION.to_string(), id, method: method.into(), params }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcNotification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponse {
    pub jsonrpc: String,
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl RpcResponse {
    pub fn ok(id: u64, result: Value) -> Self {
        Self { jsonrpc: JSONRPC_VERSION.to_string(), id, result: Some(result), error: None }
    }

    pub fn err(id: u64, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id,
            result: None,
            error: Some(RpcError { code, message: message.into() }),
        }
    }
}

#[derive(Debug, Clone)]
pub enum InboundRpcMessage {
    Request(RpcRequest),
    Notification(RpcNotification),
    Response(RpcResponse),
}

/// 明确依据 `method` 与 `id` 字段解包 JSON-RPC 2.0 帧，杜绝 untagged 二义性。
pub fn parse_inbound_message(raw: &str) -> Result<InboundRpcMessage, serde_json::Error> {
    let val: Value = serde_json::from_str(raw)?;
    let has_method = val.get("method").is_some();
    let has_id = val.get("id").is_some_and(|v| !v.is_null());
    match (has_method, has_id) {
        (true, true) => Ok(InboundRpcMessage::Request(serde_json::from_value(val)?)),
        (true, false) => Ok(InboundRpcMessage::Notification(serde_json::from_value(val)?)),
        (false, _) => Ok(InboundRpcMessage::Response(serde_json::from_value(val)?)),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionRunParams {
    pub plugin_id: String,
    pub action_id: String,
    #[serde(default)]
    pub asset_ids: Vec<String>,
    #[serde(default)]
    pub placement: Option<String>,
    #[serde(default)]
    pub current_folder_id: Option<String>,
    #[serde(default)]
    pub settings: Value,
    #[serde(default)]
    pub options: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionRunResult {
    pub ok: bool,
    pub summary: String,
    #[serde(default)]
    pub details: Value,
    #[serde(default)]
    pub refresh_inspector: bool,
    #[serde(default)]
    pub refresh_library: bool,
    #[serde(default)]
    pub toast_tone: Option<String>,
}
