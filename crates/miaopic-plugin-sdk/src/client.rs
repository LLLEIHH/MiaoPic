//! 强类型 stdio NDJSON JSON-RPC 2.0 宿主通信客户端。

use std::io::{self, BufRead, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::types::{
    ActionOutcome, AssetDetail, AssetMetaItem, AssetMetaPatch, AssetQueryParams, AssetQueryResult,
    AssignMode, FolderCreated, FolderNode, HostInfo, KvEntry, MagickStatus, MediaExportParams,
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
        Self {
            reader,
            writer,
            next_call_id: 100,
        }
    }

    pub fn into_writer(self) -> W {
        self.writer
    }

    pub(crate) fn read_initial_request(&mut self) -> Result<InboundRequest, SdkError> {
        let mut line = String::new();
        let n = self
            .reader
            .read_line(&mut line)
            .map_err(|e| SdkError::new(RPC_ERR_INTERNAL, format!("读取宿主请求失败: {e}")))?;
        if n == 0 {
            return Err(SdkError::new(RPC_ERR_INTERNAL, "宿主管道已关闭"));
        }
        serde_json::from_str::<InboundRequest>(line.trim())
            .map_err(|e| SdkError::new(RPC_ERR_PARSE, format!("解析宿主 JSON-RPC 请求失败: {e}")))
    }

    pub(crate) fn send_action_ok(
        &mut self,
        req_id: u64,
        outcome: &ActionOutcome,
    ) -> Result<(), SdkError> {
        self.write_frame(&json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": req_id,
            "result": outcome,
        }))
    }

    pub(crate) fn send_error(
        &mut self,
        req_id: u64,
        code: i32,
        message: &str,
    ) -> Result<(), SdkError> {
        self.write_frame(&json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": req_id,
            "error": { "code": code, "message": message },
        }))
    }

    /// 发起原始 JSON-RPC 2.0 宿主回调。
    pub fn call_raw(&mut self, method: &str, params: Value) -> Result<Value, SdkError> {
        let id = self.next_call_id;
        self.next_call_id += 1;
        self.write_frame(&json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": id,
            "method": method,
            "params": params,
        }))?;

        let mut line = String::new();
        let n = self
            .reader
            .read_line(&mut line)
            .map_err(|e| SdkError::new(RPC_ERR_INTERNAL, format!("读取宿主回调响应失败: {e}")))?;
        if n == 0 {
            return Err(SdkError::new(RPC_ERR_INTERNAL, "等待宿主回调响应时管道关闭"));
        }
        let resp: HostRpcResponse = serde_json::from_str(line.trim())
            .map_err(|e| SdkError::new(RPC_ERR_PARSE, format!("解析宿主响应失败: {e}")))?;
        if resp.id != id {
            return Err(SdkError::new(
                RPC_ERR_INTERNAL,
                format!("宿主响应 id 不匹配: expected {id}, got {}", resp.id),
            ));
        }
        if let Some(err) = resp.error {
            return Err(SdkError::new(err.code, err.message));
        }
        Ok(resp.result.unwrap_or(Value::Null))
    }

    /// 发送单向 JSON-RPC 通知帧（不等待宿主回复）。
    pub fn notify(&mut self, method: &str, params: Value) {
        let _ = self.write_frame(&json!({
            "jsonrpc": JSONRPC_VERSION,
            "method": method,
            "params": params,
        }));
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
        let v = self.call_raw("host.info", json!({}))?;
        Ok(serde_json::from_value(v)?)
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
        let v = self.call_raw("library.getAssetDetails", json!({ "assetIds": asset_ids }))?;
        Ok(serde_json::from_value(v)?)
    }

    pub fn query_assets(
        &mut self,
        params: &AssetQueryParams,
    ) -> Result<AssetQueryResult, SdkError> {
        let v = self.call_raw("library.queryAssets", serde_json::to_value(params)?)?;
        Ok(serde_json::from_value(v)?)
    }

    pub fn list_folders(&mut self) -> Result<Vec<FolderNode>, SdkError> {
        let v = self.call_raw("library.listFolders", json!({}))?;
        Ok(serde_json::from_value(v)?)
    }

    pub fn list_tags(&mut self) -> Result<Vec<TagInfo>, SdkError> {
        let v = self.call_raw("library.listTags", json!({}))?;
        Ok(serde_json::from_value(v)?)
    }

    // ---- 素材库受控写入（`library:write`） ----

    pub fn update_asset_meta(
        &mut self,
        asset_ids: &[String],
        patch: &AssetMetaPatch,
    ) -> Result<usize, SdkError> {
        let mut obj = match serde_json::to_value(patch)? {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        obj.insert("assetIds".into(), json!(asset_ids));
        let v = self.call_raw("library.updateAssetMeta", Value::Object(obj))?;
        Ok(v.get("updated").and_then(Value::as_u64).unwrap_or(0) as usize)
    }

    pub fn assign_folders(
        &mut self,
        asset_ids: &[String],
        folder_ids: &[String],
        mode: AssignMode,
    ) -> Result<usize, SdkError> {
        let v = self.call_raw(
            "library.assignFolders",
            json!({
                "assetIds": asset_ids,
                "folderIds": folder_ids,
                "mode": mode.as_str(),
            }),
        )?;
        Ok(v.get("affected").and_then(Value::as_u64).unwrap_or(0) as usize)
    }

    pub fn create_folder(
        &mut self,
        parent_id: Option<&str>,
        name: &str,
    ) -> Result<FolderCreated, SdkError> {
        let v = self.call_raw(
            "library.createFolder",
            json!({ "parentId": parent_id, "name": name }),
        )?;
        Ok(serde_json::from_value(v)?)
    }

    // ---- 插件扩展元数据（`meta:write` / `library:read`） ----

    pub fn set_asset_meta(
        &mut self,
        asset_id: &str,
        entries: &[MetaEntry],
    ) -> Result<u32, SdkError> {
        let v = self.call_raw(
            "meta.setAssetMeta",
            json!({ "assetId": asset_id, "entries": entries }),
        )?;
        Ok(v.get("written").and_then(Value::as_u64).unwrap_or(0) as u32)
    }

    pub fn list_asset_meta(&mut self, asset_id: &str) -> Result<Vec<AssetMetaItem>, SdkError> {
        let v = self.call_raw("meta.listAssetMeta", json!({ "assetId": asset_id }))?;
        Ok(serde_json::from_value(v)?)
    }

    pub fn delete_asset_meta(
        &mut self,
        asset_id: &str,
        meta_keys: Option<&[String]>,
    ) -> Result<u32, SdkError> {
        let mut params = json!({ "assetId": asset_id });
        if let Some(keys) = meta_keys {
            params["metaKeys"] = json!(keys);
        }
        let v = self.call_raw("meta.deleteAssetMeta", params)?;
        Ok(v.get("deleted").and_then(Value::as_u64).unwrap_or(0) as u32)
    }

    // ---- 隔离 KV 存储（`kv:write` / `library:read`） ----

    pub fn kv_get<T: DeserializeOwned>(&mut self, key: &str) -> Result<Option<T>, SdkError> {
        let v = self.call_raw("kv.get", json!({ "key": key }))?;
        if v.is_null() {
            return Ok(None);
        }
        Ok(Some(serde_json::from_value(v)?))
    }

    pub fn kv_set<T: Serialize>(&mut self, key: &str, value: &T) -> Result<(), SdkError> {
        let _ = self.call_raw("kv.set", json!({ "key": key, "value": value }))?;
        Ok(())
    }

    pub fn kv_delete(&mut self, key: &str) -> Result<bool, SdkError> {
        let v = self.call_raw("kv.delete", json!({ "key": key }))?;
        Ok(v.get("deleted").and_then(Value::as_bool).unwrap_or(false))
    }

    pub fn kv_list(&mut self) -> Result<Vec<KvEntry>, SdkError> {
        let v = self.call_raw("kv.list", json!({}))?;
        Ok(serde_json::from_value(v)?)
    }

    // ---- Rust 宿主媒体管线（`media:process`） ----

    pub fn magick_status(&mut self) -> Result<MagickStatus, SdkError> {
        let v = self.call_raw("media.magickStatus", json!({}))?;
        Ok(serde_json::from_value(v)?)
    }

    pub fn configure_magick(
        &mut self,
        user_path: Option<&str>,
        max_concurrency: Option<usize>,
    ) -> Result<MagickStatus, SdkError> {
        let v = self.call_raw(
            "media.configureMagick",
            json!({ "userPath": user_path, "maxConcurrency": max_concurrency }),
        )?;
        Ok(serde_json::from_value(v)?)
    }

    pub fn media_probe_asset(&mut self, asset_id: &str) -> Result<MediaProbeInfo, SdkError> {
        let v = self.call_raw("media.probe", json!({ "assetId": asset_id }))?;
        Ok(serde_json::from_value(v)?)
    }

    pub fn media_probe_path(&mut self, source_path: &str) -> Result<MediaProbeInfo, SdkError> {
        let v = self.call_raw("media.probe", json!({ "sourcePath": source_path }))?;
        Ok(serde_json::from_value(v)?)
    }

    pub fn media_extract_colors_asset(
        &mut self,
        asset_id: &str,
    ) -> Result<Vec<PaletteSwatch>, SdkError> {
        let v = self.call_raw("media.extractColors", json!({ "assetId": asset_id }))?;
        Ok(serde_json::from_value(v)?)
    }

    pub fn media_export_image(
        &mut self,
        params: &MediaExportParams,
    ) -> Result<MediaExportResult, SdkError> {
        let v = self.call_raw("media.exportImage", serde_json::to_value(params)?)?;
        Ok(serde_json::from_value(v)?)
    }
}
