//! Sidecar stdio NDJSON JSON-RPC 2.0 通信协议类型定义（Step 2.1）。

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

/// JSON-RPC 请求帧（Host → Plugin 或 Plugin → Host 回调）。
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
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id,
            method: method.into(),
            params,
        }
    }
}

/// JSON-RPC 错误载荷。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
}

/// JSON-RPC 响应帧。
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
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: u64, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id,
            result: None,
            error: Some(RpcError {
                code,
                message: message.into(),
            }),
        }
    }
}

/// 双向单行 JSON-RPC 帧解包枚举（插件 stdout 既可能发起 Host 回调请求，也可能返回最终动作响应）。
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum InboundRpcMessage {
    Request(RpcRequest),
    Response(RpcResponse),
}

/// 插件动作执行请求参数（`action.run`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionRunParams {
    pub plugin_id: String,
    pub action_id: String,
    #[serde(default)]
    pub asset_ids: Vec<String>,
    #[serde(default)]
    pub options: Value,
}

/// 插件动作执行标准返回结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionRunResult {
    pub ok: bool,
    pub summary: String,
    #[serde(default)]
    pub details: Value,
    #[serde(default)]
    pub refresh_inspector: bool,
}
