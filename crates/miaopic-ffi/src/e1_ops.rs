//! E1 FFI 业务逻辑实现：AI/C2PA 后台补扫、版权来源设置、素材叠放查询与变更。

use std::path::Path;

use serde::Deserialize;
use serde_json::{json, Value};

use miaopic_core::db::ai_meta::{self, ProvenanceType};
use miaopic_core::db::pool;
use miaopic_core::db::stacks::{self, StackKind};
use miaopic_core::ingest_meta;

use crate::ai_mcp_ops::emit_qt_event;
use crate::clipboard_import::effective_read_only;
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::json_ok;

/// 触发全库或指定素材列表的 AI 元数据与 C2PA 增量补扫。
pub fn rescan_ai_metadata_sync(
    db_path: &Path,
    read_only: bool,
    asset_ids_json: Option<&str>,
    limit: usize,
) -> MiaoFfiResult {
    if effective_read_only(db_path, read_only) {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "只读素材库禁止写入 AI 元数据");
    }
    let ids: Option<Vec<String>> = match asset_ids_json.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => match serde_json::from_str::<Vec<String>>(raw) {
            Ok(v) if !v.is_empty() => Some(v),
            Ok(_) => None,
            Err(e) => {
                return MiaoFfiResult::err(
                    MiaoFfiErrorCode::InvalidArgs,
                    format!("assetIds JSON 无效: {e}"),
                );
            }
        },
        None => None,
    };

    match ingest_meta::rescan_library_ai_metadata(db_path, ids.as_deref(), limit.clamp(1, 50_000)) {
        Ok(report) => {
            if report.with_ai_data > 0 || report.with_c2pa > 0 {
                emit_qt_event(
                    "mcp.library_mutated",
                    &json!({ "scopes": ["assets"], "reason": "ai_meta_rescan" }),
                );
            }
            json_ok(&report)
        }
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

/// 手动覆盖或设置单素材版权来源标识（`original_commercial` / `ai_generated` / `reference_only` / `unknown`）。
pub fn set_provenance_sync(
    db_path: &Path,
    read_only: bool,
    asset_id: &str,
    provenance_type: &str,
) -> MiaoFfiResult {
    if effective_read_only(db_path, read_only) {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "只读素材库禁止修改版权来源");
    }
    let prov = match ProvenanceType::parse(provenance_type) {
        Ok(p) => p,
        Err(e) => return MiaoFfiResult::from_core_error(&e),
    };
    match pool::with_rw(db_path, |db| ai_meta::set_provenance_type(db.conn(), asset_id, prov)) {
        Ok(()) => json_ok(&json!({ "assetId": asset_id, "provenanceType": prov.as_str() })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

/// 查询素材叠详情（支持传 `stack_id` 或 `asset_id` 任一参数），含成员卡片与栈内衍生 DAG 边。
pub fn stack_get_detail_sync(
    db_path: &Path,
    stack_id: Option<&str>,
    asset_id: Option<&str>,
) -> MiaoFfiResult {
    let sid = stack_id.map(str::trim).filter(|s| !s.is_empty());
    let aid = asset_id.map(str::trim).filter(|s| !s.is_empty());
    if sid.is_none() && aid.is_none() {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "需要提供 stack_id 或 asset_id");
    }
    match pool::with_ro(db_path, |db| {
        if let Some(id) = sid {
            stacks::get_stack_detail(db.conn(), id)
        } else {
            stacks::get_stack_detail_for_asset(db.conn(), aid.unwrap())
        }
    }) {
        Ok(detail) => json_ok(&json!({ "stackDetail": detail })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StackMutatePayload {
    action: String,
    #[serde(default)]
    stack_id: Option<String>,
    #[serde(default)]
    asset_ids: Vec<String>,
    #[serde(default)]
    cover_asset_id: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    title: Option<String>,
}

/// 执行素材叠变更（`create` / `add` / `remove` / `dissolve` / `set_cover` / `rename`）。
pub fn stack_mutate_sync(db_path: &Path, read_only: bool, payload_json: &str) -> MiaoFfiResult {
    if effective_read_only(db_path, read_only) {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "只读素材库禁止修改素材叠");
    }
    let p: StackMutatePayload = match serde_json::from_str(payload_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("stack payload JSON 无效: {e}"),
            );
        }
    };

    let res: miaopic_core::MiaoResult<Value> = pool::with_rw(db_path, |db| {
        let conn = db.conn();
        match p.action.trim().to_ascii_lowercase().as_str() {
            "create" => {
                let kind = StackKind::parse(p.kind.as_deref().unwrap_or("manual"))?;
                let info = stacks::create_stack(
                    conn,
                    kind,
                    p.title.as_deref().unwrap_or(""),
                    &p.asset_ids,
                    p.cover_asset_id.as_deref(),
                )?;
                Ok(json!({ "stack": info }))
            }
            "add" => {
                let sid = p.stack_id.as_deref().filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| miaopic_core::MiaoError::InvalidArgs("缺少 stackId".into()))?;
                let info = stacks::add_assets_to_stack(conn, sid, &p.asset_ids)?;
                Ok(json!({ "stack": info }))
            }
            "remove" => {
                let removed = stacks::remove_assets_from_stacks(conn, &p.asset_ids)?;
                Ok(json!({ "removed": removed }))
            }
            "dissolve" => {
                let sid = p.stack_id.as_deref().filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| miaopic_core::MiaoError::InvalidArgs("缺少 stackId".into()))?;
                let dissolved = stacks::dissolve_stack(conn, sid)?;
                Ok(json!({ "dissolved": dissolved }))
            }
            "set_cover" | "setcover" => {
                let sid = p.stack_id.as_deref().filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| miaopic_core::MiaoError::InvalidArgs("缺少 stackId".into()))?;
                let cid = p.cover_asset_id.as_deref().filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| miaopic_core::MiaoError::InvalidArgs("缺少 coverAssetId".into()))?;
                let info = stacks::set_stack_cover(conn, sid, cid)?;
                Ok(json!({ "stack": info }))
            }
            "rename" | "set_title" | "settitle" => {
                let sid = p.stack_id.as_deref().filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| miaopic_core::MiaoError::InvalidArgs("缺少 stackId".into()))?;
                let info = stacks::rename_stack(conn, sid, p.title.as_deref().unwrap_or(""))?;
                Ok(json!({ "stack": info }))
            }
            other => Err(miaopic_core::MiaoError::InvalidArgs(format!("未知叠放操作: {other}"))),
        }
    });

    match res {
        Ok(val) => json_ok(&val),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}
