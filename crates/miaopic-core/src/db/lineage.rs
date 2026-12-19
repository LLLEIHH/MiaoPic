//! AI 衍生血缘关系表（`asset_lineage`，Schema v9）CRUD。

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{MiaoError, MiaoResult};

use super::migrate::now_ms;

/// 单条素材父子衍生血缘记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetLineageEdge {
    pub child_asset_id: String,
    pub parent_asset_id: String,
    pub relation_type: String,
    pub provider: String,
    pub model: String,
    pub workflow_id: String,
    pub prompt: String,
    pub params_json: Value,
    pub created_at: i64,
}

/// 写入或更新一条衍生血缘边（支持多参考图 N:M）。
#[allow(clippy::too_many_arguments)]
pub fn upsert_lineage(
    conn: &Connection,
    child_asset_id: &str,
    parent_asset_id: &str,
    relation_type: &str,
    provider: &str,
    model: &str,
    workflow_id: &str,
    prompt: &str,
    params_val: &Value,
) -> MiaoResult<()> {
    if child_asset_id == parent_asset_id {
        return Err(MiaoError::InvalidArgs("衍生血缘父子素材 ID 不能相同".into()));
    }
    let params_str = serde_json::to_string(params_val)
        .map_err(|e| MiaoError::InvalidArgs(format!("序列化血缘参数失败: {e}")))?;
    conn.execute(
        "INSERT INTO asset_lineage
            (child_asset_id, parent_asset_id, relation_type, provider, model, workflow_id, prompt, params_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(child_asset_id, parent_asset_id) DO UPDATE SET
            relation_type = excluded.relation_type,
            provider      = excluded.provider,
            model         = excluded.model,
            workflow_id   = excluded.workflow_id,
            prompt        = excluded.prompt,
            params_json   = excluded.params_json",
        params![
            child_asset_id,
            parent_asset_id,
            relation_type,
            provider,
            model,
            workflow_id,
            prompt,
            params_str,
            now_ms()
        ],
    )?;
    // 明确衍生血缘关系自动归入同一 lineage 素材叠
    let _ = super::stacks::ensure_lineage_stack(conn, parent_asset_id, child_asset_id);
    Ok(())
}

/// 查询某素材的所有父参考图血缘。
pub fn list_parents(conn: &Connection, child_asset_id: &str) -> MiaoResult<Vec<AssetLineageEdge>> {
    let mut stmt = conn.prepare(
        "SELECT child_asset_id, parent_asset_id, relation_type, provider, model, workflow_id, prompt, params_json, created_at
         FROM asset_lineage WHERE child_asset_id = ?1 ORDER BY created_at DESC",
    )?;
    let rows = stmt.query_map([child_asset_id], row_to_edge)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// 查询某素材派生的所有子素材血缘。
pub fn list_children(conn: &Connection, parent_asset_id: &str) -> MiaoResult<Vec<AssetLineageEdge>> {
    let mut stmt = conn.prepare(
        "SELECT child_asset_id, parent_asset_id, relation_type, provider, model, workflow_id, prompt, params_json, created_at
         FROM asset_lineage WHERE parent_asset_id = ?1 ORDER BY created_at DESC",
    )?;
    let rows = stmt.query_map([parent_asset_id], row_to_edge)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn row_to_edge(r: &rusqlite::Row<'_>) -> rusqlite::Result<AssetLineageEdge> {
    let params_raw: String = r.get(7)?;
    Ok(AssetLineageEdge {
        child_asset_id: r.get(0)?,
        parent_asset_id: r.get(1)?,
        relation_type: r.get(2)?,
        provider: r.get(3)?,
        model: r.get(4)?,
        workflow_id: r.get(5)?,
        prompt: r.get(6)?,
        params_json: serde_json::from_str(&params_raw).unwrap_or_else(|_| Value::Object(Default::default())),
        created_at: r.get(8)?,
    })
}
