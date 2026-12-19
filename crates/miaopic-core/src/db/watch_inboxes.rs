//! 外部输出目录监听规则（`watch_inboxes`，Schema v15）。
//!
//! 挂载外部生图/渲染输出目录（如 ComfyUI/A1111/Blender 输出文件夹），
//! 支持拷贝入库、移动入库、索引就地挂接三种模式，以及默认目标目录/标签/AI 解析/批次成叠。

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::{MiaoError, MiaoResult};

use super::ids::new_id;
use super::migrate::now_ms;

/// Watch Inbox 规则记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchInboxRule {
    pub id: String,
    pub name: String,
    pub watch_path: String,
    /// `"copy" | "move" | "index_in_place"`
    pub import_mode: String,
    pub target_folder_id: Option<String>,
    pub auto_tags: Vec<String>,
    pub auto_parse_ai: bool,
    pub auto_stack_batch: bool,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 新增或更新 Watch Inbox 规则入参。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchInboxUpsert {
    pub name: String,
    pub watch_path: String,
    #[serde(default = "default_import_mode")]
    pub import_mode: String,
    #[serde(default)]
    pub target_folder_id: Option<String>,
    #[serde(default)]
    pub auto_tags: Vec<String>,
    #[serde(default = "default_true")]
    pub auto_parse_ai: bool,
    #[serde(default = "default_true")]
    pub auto_stack_batch: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_import_mode() -> String {
    "copy".into()
}

fn default_true() -> bool {
    true
}

fn normalize_import_mode(raw: &str) -> MiaoResult<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "copy" | "" => Ok("copy"),
        "move" => Ok("move"),
        "index_in_place" | "index" => Ok("index_in_place"),
        other => Err(MiaoError::InvalidArgs(format!(
            "未知入库模式 {other:?}（支持 copy / move / index_in_place）"
        ))),
    }
}

fn clean_tags(tags: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for t in tags {
        let s = t.trim();
        if !s.is_empty() && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(s)) {
            out.push(s.to_string());
        }
    }
    out
}

pub fn create_rule(conn: &Connection, input: &WatchInboxUpsert) -> MiaoResult<WatchInboxRule> {
    let name = input.name.trim();
    let watch_path = input.watch_path.trim();
    if name.is_empty() {
        return Err(MiaoError::InvalidArgs("监听规则名称不能为空".into()));
    }
    if watch_path.is_empty() {
        return Err(MiaoError::InvalidArgs("监听目录路径不能为空".into()));
    }
    let mode = normalize_import_mode(&input.import_mode)?;
    let tags = clean_tags(&input.auto_tags);
    let tags_json = serde_json::to_string(&tags).unwrap_or_else(|_| "[]".into());
    let id = new_id();
    let now = now_ms();
    conn.execute(
        "INSERT INTO watch_inboxes
         (id, name, watch_path, import_mode, target_folder_id, auto_tags_json,
          auto_parse_ai, auto_stack_batch, enabled, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
        params![
            id,
            name,
            watch_path,
            mode,
            input.target_folder_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
            tags_json,
            i64::from(input.auto_parse_ai),
            i64::from(input.auto_stack_batch),
            i64::from(input.enabled),
            now,
        ],
    )?;
    get_rule(conn, &id)?.ok_or_else(|| MiaoError::Unknown("创建监听规则后读取失败".into()))
}

pub fn update_rule(
    conn: &Connection,
    rule_id: &str,
    input: &WatchInboxUpsert,
) -> MiaoResult<WatchInboxRule> {
    let name = input.name.trim();
    let watch_path = input.watch_path.trim();
    if name.is_empty() {
        return Err(MiaoError::InvalidArgs("监听规则名称不能为空".into()));
    }
    if watch_path.is_empty() {
        return Err(MiaoError::InvalidArgs("监听目录路径不能为空".into()));
    }
    let mode = normalize_import_mode(&input.import_mode)?;
    let tags = clean_tags(&input.auto_tags);
    let tags_json = serde_json::to_string(&tags).unwrap_or_else(|_| "[]".into());
    let now = now_ms();
    let changed = conn.execute(
        "UPDATE watch_inboxes
         SET name = ?2,
             watch_path = ?3,
             import_mode = ?4,
             target_folder_id = ?5,
             auto_tags_json = ?6,
             auto_parse_ai = ?7,
             auto_stack_batch = ?8,
             enabled = ?9,
             updated_at = ?10
         WHERE id = ?1",
        params![
            rule_id,
            name,
            watch_path,
            mode,
            input.target_folder_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
            tags_json,
            i64::from(input.auto_parse_ai),
            i64::from(input.auto_stack_batch),
            i64::from(input.enabled),
            now,
        ],
    )?;
    if changed == 0 {
        return Err(MiaoError::AssetNotFound(format!("监听规则 {rule_id} 不存在")));
    }
    get_rule(conn, rule_id)?.ok_or_else(|| MiaoError::AssetNotFound(format!("监听规则 {rule_id} 不存在")))
}

pub fn set_rule_enabled(conn: &Connection, rule_id: &str, enabled: bool) -> MiaoResult<WatchInboxRule> {
    let now = now_ms();
    let changed = conn.execute(
        "UPDATE watch_inboxes SET enabled = ?2, updated_at = ?3 WHERE id = ?1",
        params![rule_id, i64::from(enabled), now],
    )?;
    if changed == 0 {
        return Err(MiaoError::AssetNotFound(format!("监听规则 {rule_id} 不存在")));
    }
    get_rule(conn, rule_id)?.ok_or_else(|| MiaoError::AssetNotFound(format!("监听规则 {rule_id} 不存在")))
}

pub fn delete_rule(conn: &Connection, rule_id: &str) -> MiaoResult<bool> {
    let n = conn.execute("DELETE FROM watch_inboxes WHERE id = ?1", [rule_id])?;
    Ok(n > 0)
}

pub fn get_rule(conn: &Connection, rule_id: &str) -> MiaoResult<Option<WatchInboxRule>> {
    conn.query_row(
        "SELECT id, name, watch_path, import_mode, target_folder_id, auto_tags_json,
                auto_parse_ai, auto_stack_batch, enabled, created_at, updated_at
         FROM watch_inboxes WHERE id = ?1",
        [rule_id],
        row_to_rule,
    )
    .optional()
    .map_err(Into::into)
}

pub fn list_rules(conn: &Connection) -> MiaoResult<Vec<WatchInboxRule>> {
    let mut stmt = conn.prepare(
        "SELECT id, name, watch_path, import_mode, target_folder_id, auto_tags_json,
                auto_parse_ai, auto_stack_batch, enabled, created_at, updated_at
         FROM watch_inboxes
         ORDER BY enabled DESC, updated_at DESC",
    )?;
    let rows = stmt
        .query_map([], row_to_rule)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn row_to_rule(r: &rusqlite::Row<'_>) -> rusqlite::Result<WatchInboxRule> {
    let tags_json: String = r.get(5)?;
    let auto_tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
    Ok(WatchInboxRule {
        id: r.get(0)?,
        name: r.get(1)?,
        watch_path: r.get(2)?,
        import_mode: r.get(3)?,
        target_folder_id: r.get(4)?,
        auto_tags,
        auto_parse_ai: r.get::<_, i64>(6)? != 0,
        auto_stack_batch: r.get::<_, i64>(7)? != 0,
        enabled: r.get::<_, i64>(8)? != 0,
        created_at: r.get(9)?,
        updated_at: r.get(10)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{migrate, Db, OpenMode};
    use tempfile::TempDir;

    #[test]
    fn watch_inbox_rule_crud() {
        let tmp = TempDir::new().unwrap();
        let mut db = Db::open(tmp.path().join("wi.db"), OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();

        let created = create_rule(
            db.conn(),
            &WatchInboxUpsert {
                name: "ComfyUI 输出目录".into(),
                watch_path: "D:/ComfyUI/output".into(),
                import_mode: "copy".into(),
                target_folder_id: None,
                auto_tags: vec!["ComfyUI".into(), "自动入库".into(), "comfyui".into()],
                auto_parse_ai: true,
                auto_stack_batch: true,
                enabled: true,
            },
        )
        .unwrap();
        assert_eq!(created.auto_tags.len(), 2);
        assert!(created.enabled);

        let toggled = set_rule_enabled(db.conn(), &created.id, false).unwrap();
        assert!(!toggled.enabled);

        let all = list_rules(db.conn()).unwrap();
        assert_eq!(all.len(), 1);
        assert!(delete_rule(db.conn(), &created.id).unwrap());
        assert!(list_rules(db.conn()).unwrap().is_empty());
    }
}
