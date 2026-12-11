//! 强类型 stdio NDJSON JSON-RPC 2.0 宿主通信客户端。

use std::io::{self, BufRead, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::types::{
    ActionOutcome, AssetDetail, AssetMetaItem, AssetMetaPatch, AssetQueryParams, AssetQueryResult,
    AssignMode, FolderCreated, FolderNode, HostInfo, KvEntry, MediaExportParams,
    MediaExportResult, MediaProbeInfo, MetaEntry, PaletteSwatch, SdkError, TagInfo,
    JSONRPC_VERSION, RPC_ERR_INTERNAL, RPC_ERR_PARSE,
};

#[derive(Debug, Deserialize)]
pub(crate) struct InboundRequest {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Deserialize)]
struct RpcErrPayload {
    code: i32,
    message: String,
}

#[derive(Debug, Deserialize)]
struct HostRpcResponse {
    id: u64,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<RpcErrPayload>,
}

/// 双向 stdio JSON-RPC 2.0 宿主客户端（泛型 I/O，便于本地单测注入内存管道）。
pub struct HostClient<R: BufRead = io::BufReader<io::Stdin>, W: Write = io::Stdout> {
    reader: R,
    writer: W,
    next_call_id: u64,
}

impl HostClient<io::BufReader<io::Stdin>, io::Stdout> {
    pub fn stdio() -> Self {
        Self::new(io::BufReader::new(io::stdin()), io::stdout())
    }
}

impl<R: BufRead, W: Write> HostClient<R, W> {
    pub fn new(reader: R, writer: W) -> Self {
        Self { reader, writer, next_call_id: 100 }
    }

    pub fn into_writer(self) -> W {
        self.writer
    }

    fn read_json_line<T: DeserializeOwned>(&mut self, eof_msg: &str, parse_msg: &str) -> Result<T, SdkError> {
        let mut line = String::new();
        let n = self
            .reader
            .read_line(&mut line)
            .map_err(|e| SdkError::new(RPC_ERR_INTERNAL, format!("读取宿主管道失败: {e}")))?;
        if n == 0 {
            return Err(SdkError::new(RPC_ERR_INTERNAL, eof_msg));
        }
        serde_json::from_str(line.trim()).map_err(|e| SdkError::new(RPC_ERR_PARSE, format!("{parse_msg}: {e}")))
    }

    pub(crate) fn read_initial_request(&mut self) -> Result<InboundRequest, SdkError> {
        self.read_json_line("宿主管道已关闭", "解析宿主 JSON-RPC 请求失败")
    }

    pub(crate) fn send_action_ok(&mut self, req_id: u64, outcome: &ActionOutcome) -> Result<(), SdkError> {
        self.write_frame(&json!({ "jsonrpc": JSONRPC_VERSION, "id": req_id, "result": outcome }))
    }

    pub(crate) fn send_error(&mut self, req_id: u64, code: i32, message: &str) -> Result<(), SdkError> {
        self.write_frame(&json!({ "jsonrpc": JSONRPC_VERSION, "id": req_id, "error": { "code": code, "message": message } }))
    }

    /// 发起原始 JSON-RPC 2.0 宿主回调。
    pub fn call_raw(&mut self, method: &str, params: Value) -> Result<Value, SdkError> {
        let id = self.next_call_id;
        self.next_call_id += 1;
        self.write_frame(&json!({ "jsonrpc": JSONRPC_VERSION, "id": id, "method": method, "params": params }))?;

        let resp: HostRpcResponse = self.read_json_line("等待宿主回调响应时管道关闭", "解析宿主响应失败")?;
        if resp.id != id {
            return Err(SdkError::new(RPC_ERR_INTERNAL, format!("宿主响应 id 不匹配: expected {id}, got {}", resp.id)));
        }
        if let Some(err) = resp.error {
            return Err(SdkError::new(err.code, err.message));
        }
        Ok(resp.result.unwrap_or(Value::Null))
    }

    /// 发起强类型 JSON-RPC 2.0 宿主回调并反序列化结果。
    pub fn call_typed<T: DeserializeOwned>(&mut self, method: &str, params: Value) -> Result<T, SdkError> {
        Ok(serde_json::from_value(self.call_raw(method, params)?)?)
    }

    fn call_count(&mut self, method: &str, params: Value, field: &str) -> Result<u64, SdkError> {
        Ok(self.call_raw(method, params)?.get(field).and_then(Value::as_u64).unwrap_or(0))
    }

    /// 发送单向 JSON-RPC 通知帧（不等待宿主回复）。
    pub fn notify(&mut self, method: &str, params: Value) {
        let _ = self.write_frame(&json!({ "jsonrpc": JSONRPC_VERSION, "method": method, "params": params }));
    }

    fn write_frame(&mut self, val: &Value) -> Result<(), SdkError> {
        let mut s = serde_json::to_string(val)?;
        s.push('\n');
        self.writer
            .write_all(s.as_bytes())
            .and_then(|_| self.writer.flush())
            .map_err(|e| SdkError::new(RPC_ERR_INTERNAL, format!("写出 stdout 失败: {e}")))
    }

    // ---- Host & 通知 ----

    pub fn host_info(&mut self) -> Result<HostInfo, SdkError> {
        self.call_typed("host.info", json!({}))
    }

    pub fn report_progress(&mut self, percent: Option<f64>, message: impl Into<String>) {
        let mut map = serde_json::Map::new();
        map.insert("message".into(), Value::String(message.into()));
        if let Some(p) = percent.filter(|x| x.is_finite()) {
            map.insert("percent".into(), json!(p.clamp(0.0, 100.0)));
        }
        self.notify("host.progress", Value::Object(map));
    }

    pub fn log(&mut self, level: &str, message: impl Into<String>) {
        self.notify("host.log", json!({ "level": level, "message": message.into() }));
    }

    // ---- 素材库只读（`library:read`） ----

    pub fn get_asset_details(&mut self, asset_ids: &[String]) -> Result<Vec<AssetDetail>, SdkError> {
        if asset_ids.is_empty() {
            return Ok(Vec::new());
        }
        self.call_typed("library.getAssetDetails", json!({ "assetIds": asset_ids }))
    }

    pub fn query_assets(&mut self, params: &AssetQueryParams) -> Result<AssetQueryResult, SdkError> {
        self.call_typed("library.queryAssets", serde_json::to_value(params)?)
    }

    pub fn list_folders(&mut self) -> Result<Vec<FolderNode>, SdkError> {
        self.call_typed("library.listFolders", json!({}))
    }

    pub fn list_tags(&mut self) -> Result<Vec<TagInfo>, SdkError> {
        self.call_typed("library.listTags", json!({}))
    }

    // ---- 素材库受控写入（`library:write`） ----

    pub fn update_asset_meta(&mut self, asset_ids: &[String], patch: &AssetMetaPatch) -> Result<usize, SdkError> {
        let mut obj = match serde_json::to_value(patch)? {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        obj.insert("assetIds".into(), json!(asset_ids));
        Ok(self.call_count("library.updateAssetMeta", Value::Object(obj), "updated")? as usize)
    }

    pub fn assign_folders(&mut self, asset_ids: &[String], folder_ids: &[String], mode: AssignMode) -> Result<usize, SdkError> {
        let params = json!({ "assetIds": asset_ids, "folderIds": folder_ids, "mode": mode.as_str() });
        Ok(self.call_count("library.assignFolders", params, "affected")? as usize)
    }

    pub fn create_folder(&mut self, parent_id: Option<&str>, name: &str) -> Result<FolderCreated, SdkError> {
        self.call_typed("library.createFolder", json!({ "parentId": parent_id, "name": name }))
    }

    // ---- 插件扩展元数据（`meta:write` / `library:read`） ----

    pub fn set_asset_meta(&mut self, asset_id: &str, entries: &[MetaEntry]) -> Result<u32, SdkError> {
        Ok(self.call_count("meta.setAssetMeta", json!({ "assetId": asset_id, "entries": entries }), "written")? as u32)
    }

    pub fn list_asset_meta(&mut self, asset_id: &str) -> Result<Vec<AssetMetaItem>, SdkError> {
        self.call_typed("meta.listAssetMeta", json!({ "assetId": asset_id }))
    }

    pub fn delete_asset_meta(&mut self, asset_id: &str, meta_keys: Option<&[String]>) -> Result<u32, SdkError> {
        let mut params = json!({ "assetId": asset_id });
        if let Some(keys) = meta_keys {
            params["metaKeys"] = json!(keys);
        }
        Ok(self.call_count("meta.deleteAssetMeta", params, "deleted")? as u32)
    }

    // ---- 隔离 KV 存储（`kv:write` / `library:read`） ----

    pub fn kv_get<T: DeserializeOwned>(&mut self, key: &str) -> Result<Option<T>, SdkError> {
        let v = self.call_raw("kv.get", json!({ "key": key }))?;
        if v.is_null() { Ok(None) } else { Ok(Some(serde_json::from_value(v)?)) }
    }

    pub fn kv_set<T: Serialize>(&mut self, key: &str, value: &T) -> Result<(), SdkError> {
        self.call_raw("kv.set", json!({ "key": key, "value": value }))?;
        Ok(())
    }

    pub fn kv_delete(&mut self, key: &str) -> Result<bool, SdkError> {
        Ok(self.call_raw("kv.delete", json!({ "key": key }))?.get("deleted").and_then(Value::as_bool).unwrap_or(false))
    }

    pub fn kv_list(&mut self) -> Result<Vec<KvEntry>, SdkError> {
        self.call_typed("kv.list", json!({}))
    }

    // ---- Rust 宿主媒体管线（`media:process`） ----

    pub fn media_probe_asset(&mut self, asset_id: &str) -> Result<MediaProbeInfo, SdkError> {
        self.call_typed("media.probe", json!({ "assetId": asset_id }))
    }

    pub fn media_probe_path(&mut self, source_path: &str) -> Result<MediaProbeInfo, SdkError> {
        self.call_typed("media.probe", json!({ "sourcePath": source_path }))
    }

    pub fn media_extract_colors_asset(&mut self, asset_id: &str) -> Result<Vec<PaletteSwatch>, SdkError> {
        self.call_typed("media.extractColors", json!({ "assetId": asset_id }))
    }

    pub fn media_export_image(&mut self, params: &MediaExportParams) -> Result<MediaExportResult, SdkError> {
        self.call_typed("media.exportImage", serde_json::to_value(params)?)
    }
}
