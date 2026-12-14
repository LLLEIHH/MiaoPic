//! 内置 AI 对话侧边栏会话与消息持久化（Schema v10）。

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{MiaoError, MiaoResult};

use super::ids::new_id;
use super::migrate::now_ms;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiChatSession {
    pub id: String,
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiChatMessage {
    pub id: String,
    pub session_id: String,
    pub role: String,
    pub content: String,
    pub attachments: Value,
    pub tool_calls: Value,
    pub batch_id: Option<String>,
    pub created_at: i64,
}

pub fn list_sessions(conn: &Connection, limit: usize) -> MiaoResult<Vec<AiChatSession>> {
    let cap = limit.clamp(1, 100) as i64;
    let mut stmt = conn.prepare(
        "SELECT id, title, created_at, updated_at
         FROM ai_chat_sessions
         ORDER BY updated_at DESC, id DESC
         LIMIT ?1",
    )?;
    let rows = stmt.query_map([cap], |r| {
        Ok(AiChatSession {
            id: r.get(0)?,
            title: r.get(1)?,
            created_at: r.get(2)?,
            updated_at: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

pub fn create_session(conn: &Connection, title: &str) -> MiaoResult<AiChatSession> {
    let id = new_id();
    let now = now_ms();
    let t = title.trim();
    let eff_title = if t.is_empty() { "新对话" } else { t };
    conn.execute(
        "INSERT INTO ai_chat_sessions (id, title, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
        params![id, eff_title, now],
    )?;
    Ok(AiChatSession { id, title: eff_title.to_string(), created_at: now, updated_at: now })
}

pub fn rename_session(conn: &Connection, session_id: &str, title: &str) -> MiaoResult<()> {
    let t = title.trim();
    if t.is_empty() {
        return Ok(());
    }
    conn.execute(
        "UPDATE ai_chat_sessions SET title = ?1, updated_at = ?2 WHERE id = ?3",
        params![t, now_ms(), session_id],
    )?;
    Ok(())
}

pub fn delete_session(conn: &Connection, session_id: &str) -> MiaoResult<()> {
    conn.execute("DELETE FROM ai_chat_sessions WHERE id = ?1", [session_id])?;
    Ok(())
}

pub fn list_messages(conn: &Connection, session_id: &str, limit: usize) -> MiaoResult<Vec<AiChatMessage>> {
    let cap = limit.clamp(1, 500) as i64;
    let mut stmt = conn.prepare(
        "SELECT id, session_id, role, content, attachments_json, tool_calls_json, batch_id, created_at
         FROM ai_chat_messages
         WHERE session_id = ?1
         ORDER BY created_at ASC, rowid ASC
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![session_id, cap], |r| {
        let att_raw: String = r.get(4)?;
        let tc_raw: String = r.get(5)?;
        Ok(AiChatMessage {
            id: r.get(0)?,
            session_id: r.get(1)?,
            role: r.get(2)?,
            content: r.get(3)?,
            attachments: serde_json::from_str(&att_raw).unwrap_or_else(|_| Value::Array(vec![])),
            tool_calls: serde_json::from_str(&tc_raw).unwrap_or_else(|_| Value::Array(vec![])),
            batch_id: r.get(6)?,
            created_at: r.get(7)?,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

pub fn append_message(
    conn: &Connection,
    session_id: &str,
    role: &str,
    content: &str,
    attachments: &Value,
    tool_calls: &Value,
    batch_id: Option<&str>,
) -> MiaoResult<AiChatMessage> {
    if !matches!(role, "user" | "assistant" | "tool") {
        return Err(MiaoError::InvalidArgs(format!("非法消息角色: {role}")));
    }
    let id = new_id();
    let now = now_ms();
    let att_str = serde_json::to_string(attachments).unwrap_or_else(|_| "[]".into());
    let tc_str = serde_json::to_string(tool_calls).unwrap_or_else(|_| "[]".into());
    conn.execute(
        "INSERT INTO ai_chat_messages
            (id, session_id, role, content, attachments_json, tool_calls_json, batch_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![id, session_id, role, content, att_str, tc_str, batch_id, now],
    )?;
    conn.execute(
        "UPDATE ai_chat_sessions SET updated_at = ?1 WHERE id = ?2",
        params![now, session_id],
    )?;
    Ok(AiChatMessage {
        id,
        session_id: session_id.to_string(),
        role: role.to_string(),
        content: content.to_string(),
        attachments: attachments.clone(),
        tool_calls: tool_calls.clone(),
        batch_id: batch_id.map(str::to_string),
        created_at: now,
    })
}
