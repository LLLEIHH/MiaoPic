//! AI / MCP 批次审计撤销日志与单库 AI 偏好持久化（Schema v9）。

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{MiaoError, MiaoResult};

use super::ids::new_id;
use super::migrate::now_ms;

/// 触发 AI/MCP 操作的来源通道。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionSource {
    McpHttp,
    McpStdio,
    Sidebar,
    BuiltinAction,
}

impl ActionSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::McpHttp => "mcp_http",
            Self::McpStdio => "mcp_stdio",
            Self::Sidebar => "sidebar",
            Self::BuiltinAction => "builtin_action",
        }
    }

    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s {
            "mcp_http" => Ok(Self::McpHttp),
            "mcp_stdio" => Ok(Self::McpStdio),
            "sidebar" => Ok(Self::Sidebar),
            "builtin_action" => Ok(Self::BuiltinAction),
            other => Err(MiaoError::InvalidArgs(format!("未知操作来源: {other}"))),
        }
    }
}

/// 单个操作批次摘要。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionBatch {
    pub id: String,
    pub source: ActionSource,
    pub client_name: String,
    pub summary: String,
    pub status: String,
    pub affected_count: usize,
    pub created_at: i64,
    pub undone_at: Option<i64>,
}

/// 单条可撤销子操作记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionOp {
    pub id: String,
    pub batch_id: String,
    pub seq: i64,
    pub op_type: String,
    pub target_id: String,
    pub before_json: Value,
    pub after_json: Value,
    pub created_at: i64,
}

/// 新建操作条目入参。
#[derive(Debug, Clone)]
pub struct NewActionOp {
    pub op_type: String,
    pub target_id: String,
    pub before_json: Value,
    pub after_json: Value,
}

/// 记录一个完整的 AI/MCP 写操作批次及其子操作，返回 `batch_id`。
pub fn record_batch(
    conn: &Connection,
    source: ActionSource,
    client_name: &str,
    summary: &str,
    affected_count: usize,
    ops: &[NewActionOp],
) -> MiaoResult<String> {
    let batch_id = new_id();
    let now = now_ms();
    super::util::with_savepoint(conn, "ai_audit_record_batch", || {
        conn.execute(
            "INSERT INTO ai_action_batches (id, source, client_name, summary, status, affected_count, created_at)
             VALUES (?1, ?2, ?3, ?4, 'applied', ?5, ?6)",
            params![batch_id, source.as_str(), client_name, summary, affected_count as i64, now],
        )?;

        let mut stmt = conn.prepare(
            "INSERT INTO ai_action_ops (id, batch_id, seq, op_type, target_id, before_json, after_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        for (idx, op) in ops.iter().enumerate() {
            let before_str = serde_json::to_string(&op.before_json)
                .map_err(|e| MiaoError::InvalidArgs(format!("序列化 before_json 失败: {e}")))?;
            let after_str = serde_json::to_string(&op.after_json)
                .map_err(|e| MiaoError::InvalidArgs(format!("序列化 after_json 失败: {e}")))?;
            stmt.execute(params![
                new_id(),
                batch_id,
                idx as i64,
                op.op_type,
                op.target_id,
                before_str,
                after_str,
                now
            ])?;
        }
        Ok(())
    })?;

    Ok(batch_id)
}

/// 查询最近的操作批次列表（按时间倒序）。
pub fn list_batches(conn: &Connection, limit: usize) -> MiaoResult<Vec<ActionBatch>> {
    let cap = limit.clamp(1, 200) as i64;
    let mut stmt = conn.prepare(
        "SELECT id, source, client_name, summary, status, affected_count, created_at, undone_at
         FROM ai_action_batches
         ORDER BY created_at DESC, id DESC
         LIMIT ?1",
    )?;
    let rows = stmt.query_map([cap], row_to_batch)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// 读取单个批次及其按 `seq DESC` 排列的子操作（便于逆序回滚）。
pub fn load_batch_with_ops(
    conn: &Connection,
    batch_id: &str,
) -> MiaoResult<Option<(ActionBatch, Vec<ActionOp>)>> {
    let batch = conn
        .query_row(
            "SELECT id, source, client_name, summary, status, affected_count, created_at, undone_at
             FROM ai_action_batches WHERE id = ?1",
            [batch_id],
            row_to_batch,
        )
        .optional()?;
    let Some(batch) = batch else {
        return Ok(None);
    };

    let mut stmt = conn.prepare(
        "SELECT id, batch_id, seq, op_type, target_id, before_json, after_json, created_at
         FROM ai_action_ops
         WHERE batch_id = ?1
         ORDER BY seq DESC",
    )?;
    let rows = stmt.query_map([batch_id], |r| {
        let before_raw: String = r.get(5)?;
        let after_raw: String = r.get(6)?;
        Ok(ActionOp {
            id: r.get(0)?,
            batch_id: r.get(1)?,
            seq: r.get(2)?,
            op_type: r.get(3)?,
            target_id: r.get(4)?,
            before_json: serde_json::from_str(&before_raw).unwrap_or(Value::Null),
            after_json: serde_json::from_str(&after_raw).unwrap_or(Value::Null),
            created_at: r.get(7)?,
        })
    })?;
    let mut ops = Vec::new();
    for r in rows {
        ops.push(r?);
    }
    Ok(Some((batch, ops)))
}

/// 标记批次已撤销。
pub fn mark_batch_undone(conn: &Connection, batch_id: &str) -> MiaoResult<()> {
    conn.execute(
        "UPDATE ai_action_batches SET status = 'undone', undone_at = ?1 WHERE id = ?2",
        params![now_ms(), batch_id],
    )?;
    Ok(())
}

/// 读取单库级 AI 偏好项。
pub fn get_library_pref(conn: &Connection, key: &str) -> MiaoResult<Option<Value>> {
    let raw: Option<String> = conn
        .query_row("SELECT value_json FROM ai_library_prefs WHERE key = ?1", [key], |r| r.get(0))
        .optional()?;
    Ok(raw.map(|s| serde_json::from_str(&s).unwrap_or(Value::String(s))))
}

/// 写入单库级 AI 偏好项。
pub fn set_library_pref(conn: &Connection, key: &str, value: &Value) -> MiaoResult<()> {
    let k = key.trim();
    if k.is_empty() {
        return Err(MiaoError::InvalidArgs("偏好键名不能为空".into()));
    }
    let raw = serde_json::to_string(value)
        .map_err(|e| MiaoError::InvalidArgs(format!("序列化偏好值失败: {e}")))?;
    conn.execute(
        "INSERT INTO ai_library_prefs (key, value_json, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
        params![k, raw, now_ms()],
    )?;
    Ok(())
}

fn row_to_batch(r: &rusqlite::Row<'_>) -> rusqlite::Result<ActionBatch> {
    let src_raw: String = r.get(1)?;
    let source = ActionSource::parse(&src_raw).unwrap_or(ActionSource::BuiltinAction);
    Ok(ActionBatch {
        id: r.get(0)?,
        source,
        client_name: r.get(2)?,
        summary: r.get(3)?,
        status: r.get(4)?,
        affected_count: r.get::<_, i64>(5).unwrap_or(0).max(0) as usize,
        created_at: r.get(6)?,
        undone_at: r.get(7)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{migrate, Db, OpenMode};
    use serde_json::json;
    use tempfile::TempDir;

    #[test]
    fn batch_record_load_and_pref_roundtrip() {
        let tmp = TempDir::new().unwrap();
        let mut db = Db::open(tmp.path().join("audit.db"), OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();

        let id = record_batch(
            db.conn(),
            ActionSource::McpHttp,
            "Cursor",
            "批量打标 2 项",
            2,
            &[NewActionOp {
                op_type: "asset_meta_patch".into(),
                target_id: "a1".into(),
                before_json: json!({ "rating": 0 }),
                after_json: json!({ "rating": 5 }),
            }],
        )
        .unwrap();

        let batches = list_batches(db.conn(), 10).unwrap();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].id, id);
        assert_eq!(batches[0].status, "applied");

        let (batch, ops) = load_batch_with_ops(db.conn(), &id).unwrap().unwrap();
        assert_eq!(batch.client_name, "Cursor");
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].target_id, "a1");

        mark_batch_undone(db.conn(), &id).unwrap();
        let (batch2, _) = load_batch_with_ops(db.conn(), &id).unwrap().unwrap();
        assert_eq!(batch2.status, "undone");
        assert!(batch2.undone_at.is_some());

        set_library_pref(db.conn(), "tagTaxonomy", &json!(["风格", "构图"])).unwrap();
        assert_eq!(
            get_library_pref(db.conn(), "tagTaxonomy").unwrap(),
            Some(json!(["风格", "构图"]))
        );
    }
}
