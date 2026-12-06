//! 插件隔离存储（`plugin_kv` 与 `plugin_asset_meta`）—— 遵守 AGENTS.md 红线 7。
//!
//! 第三方与官方插件均运行在独立的 Electron `utilityProcess` 中，**严禁直连 SQLite**；
//! 一切配置与自定义素材元数据均由宿主经 JSON-RPC 校验权限后委托本模块落库。
//!
//! 卸载/清理插件时，调用 [`cleanup_plugin_data`] 一次性清除该插件在两张表中的
//! 全部残留记录，防止孤儿数据。

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{MiaoError, MiaoResult};

/// 单个插件的键值条目（`plugin_kv`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginKvEntry {
    pub plugin_id: String,
    pub key: String,
    pub value_json: String,
    pub updated_at: i64,
}

/// 插件写入单张素材的扩展元数据（`plugin_asset_meta`）。
#[derive(Debug, Clone, PartialEq)]
pub struct PluginAssetMetaEntry {
    pub asset_id: String,
    pub plugin_id: String,
    pub meta_key: String,
    pub meta_value: String,
    pub num_value: Option<f64>,
    pub updated_at: i64,
}

/// 批量写入单张素材元数据的输入项。
#[derive(Debug, Clone)]
pub struct PluginMetaUpsert {
    pub meta_key: String,
    pub meta_value: String,
    pub num_value: Option<f64>,
}

/// 清理插件数据后的统计报告。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginCleanupReport {
    pub kv_deleted: u32,
    pub meta_deleted: u32,
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::Unknown(format!("插件存储 SQLite 错误: {e}"))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn validate_plugin_id(plugin_id: &str) -> MiaoResult<&str> {
    let trimmed = plugin_id.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(MiaoError::InvalidArgs(
            "plugin_id 必须为 1~128 字符的非空标识".into(),
        ));
    }
    Ok(trimmed)
}

fn validate_key<'a>(key: &'a str, field: &str) -> MiaoResult<&'a str> {
    let trimmed = key.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(MiaoError::InvalidArgs(format!(
            "{field} 必须为 1~128 字符的非空字符串"
        )));
    }
    Ok(trimmed)
}

/// 读取插件单个配置项的 JSON 原文（不存在返回 `None`）。
pub fn kv_get(conn: &Connection, plugin_id: &str, key: &str) -> MiaoResult<Option<String>> {
    let pid = validate_plugin_id(plugin_id)?;
    let k = validate_key(key, "key")?;
    let val = conn
        .query_row(
            "SELECT value_json FROM plugin_kv WHERE plugin_id = ?1 AND key = ?2",
            params![pid, k],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(db_err)?;
    Ok(val)
}

/// 写入或覆盖插件配置项（`value_json` 必须为合法 JSON）。
pub fn kv_set(conn: &Connection, plugin_id: &str, key: &str, value_json: &str) -> MiaoResult<()> {
    let pid = validate_plugin_id(plugin_id)?;
    let k = validate_key(key, "key")?;
    serde_json::from_str::<serde_json::Value>(value_json)
        .map_err(|e| MiaoError::InvalidArgs(format!("value_json 不是合法 JSON: {e}")))?;

    conn.execute(
        "INSERT INTO plugin_kv (plugin_id, key, value_json, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(plugin_id, key) DO UPDATE
           SET value_json = excluded.value_json,
               updated_at = excluded.updated_at",
        params![pid, k, value_json, now_ms()],
    )
    .map_err(db_err)?;
    Ok(())
}

/// 删除插件的单个配置项，返回是否实际删除了记录。
pub fn kv_delete(conn: &Connection, plugin_id: &str, key: &str) -> MiaoResult<bool> {
    let pid = validate_plugin_id(plugin_id)?;
    let k = validate_key(key, "key")?;
    let affected = conn
        .execute(
            "DELETE FROM plugin_kv WHERE plugin_id = ?1 AND key = ?2",
            params![pid, k],
        )
        .map_err(db_err)?;
    Ok(affected > 0)
}

/// 列出指定插件的全部配置项（按键名升序）。
pub fn kv_list(conn: &Connection, plugin_id: &str) -> MiaoResult<Vec<PluginKvEntry>> {
    let pid = validate_plugin_id(plugin_id)?;
    let mut stmt = conn
        .prepare(
            "SELECT plugin_id, key, value_json, updated_at
             FROM plugin_kv
             WHERE plugin_id = ?1
             ORDER BY key ASC",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![pid], |row| {
            Ok(PluginKvEntry {
                plugin_id: row.get(0)?,
                key: row.get(1)?,
                value_json: row.get(2)?,
                updated_at: row.get(3)?,
            })
        })
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    Ok(rows)
}

/// 批量写入单张素材的插件扩展元数据（单事务原子提交）。
pub fn meta_set_batch(
    conn: &mut Connection,
    plugin_id: &str,
    asset_id: &str,
    entries: &[PluginMetaUpsert],
) -> MiaoResult<u32> {
    let pid = validate_plugin_id(plugin_id)?;
    let aid = validate_key(asset_id, "asset_id")?;
    if entries.is_empty() {
        return Ok(0);
    }

    let exists: Option<i64> = conn
        .query_row("SELECT 1 FROM assets WHERE id = ?1", params![aid], |r| {
            r.get(0)
        })
        .optional()
        .map_err(db_err)?;
    if exists.is_none() {
        return Err(MiaoError::AssetNotFound(aid.to_string()));
    }

    let ts = now_ms();
    let tx = conn.transaction().map_err(db_err)?;
    let mut count = 0u32;
    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO plugin_asset_meta
                   (asset_id, plugin_id, meta_key, meta_value, num_value, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(asset_id, plugin_id, meta_key) DO UPDATE
                   SET meta_value = excluded.meta_value,
                       num_value  = excluded.num_value,
                       updated_at = excluded.updated_at",
            )
            .map_err(db_err)?;
        for item in entries {
            let mk = validate_key(&item.meta_key, "meta_key")?;
            let num = item.num_value.filter(|v| v.is_finite());
            stmt.execute(params![aid, pid, mk, item.meta_value, num, ts])
                .map_err(db_err)?;
            count += 1;
        }
    }
    tx.commit().map_err(db_err)?;
    Ok(count)
}

/// 读取单张素材的全部插件扩展元数据（可按 `plugin_id` 过滤）。
pub fn meta_list_for_asset(
    conn: &Connection,
    asset_id: &str,
    plugin_id: Option<&str>,
) -> MiaoResult<Vec<PluginAssetMetaEntry>> {
    let aid = validate_key(asset_id, "asset_id")?;
    let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<PluginAssetMetaEntry> {
        Ok(PluginAssetMetaEntry {
            asset_id: row.get(0)?,
            plugin_id: row.get(1)?,
            meta_key: row.get(2)?,
            meta_value: row.get(3)?,
            num_value: row.get(4)?,
            updated_at: row.get(5)?,
        })
    };

    if let Some(pid_raw) = plugin_id {
        let pid = validate_plugin_id(pid_raw)?;
        let mut stmt = conn
            .prepare(
                "SELECT asset_id, plugin_id, meta_key, meta_value, num_value, updated_at
                 FROM plugin_asset_meta
                 WHERE asset_id = ?1 AND plugin_id = ?2
                 ORDER BY meta_key ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![aid, pid], map_row)
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        Ok(rows)
    } else {
        let mut stmt = conn
            .prepare(
                "SELECT asset_id, plugin_id, meta_key, meta_value, num_value, updated_at
                 FROM plugin_asset_meta
                 WHERE asset_id = ?1
                 ORDER BY plugin_id ASC, meta_key ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![aid], map_row)
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        Ok(rows)
    }
}

/// 删除单张素材上指定插件的扩展元数据（`meta_keys` 为空切片或 `None` 时删除该插件在该素材上的全部元数据）。
pub fn meta_delete_for_asset(
    conn: &mut Connection,
    plugin_id: &str,
    asset_id: &str,
    meta_keys: Option<&[String]>,
) -> MiaoResult<u32> {
    let pid = validate_plugin_id(plugin_id)?;
    let aid = validate_key(asset_id, "asset_id")?;
    let tx = conn.transaction().map_err(db_err)?;
    let deleted = match meta_keys {
        Some(keys) if !keys.is_empty() => {
            let mut total = 0u32;
            let mut stmt = tx
                .prepare(
                    "DELETE FROM plugin_asset_meta
                     WHERE asset_id = ?1 AND plugin_id = ?2 AND meta_key = ?3",
                )
                .map_err(db_err)?;
            for raw_key in keys {
                let mk = validate_key(raw_key, "meta_key")?;
                total += stmt.execute(params![aid, pid, mk]).map_err(db_err)? as u32;
            }
            total
        }
        _ => tx
            .execute(
                "DELETE FROM plugin_asset_meta
                 WHERE asset_id = ?1 AND plugin_id = ?2",
                params![aid, pid],
            )
            .map_err(db_err)? as u32,
    };
    tx.commit().map_err(db_err)?;
    Ok(deleted)
}

/// 插件卸载清理钩子：单事务清除指定插件的全部 KV 与素材扩展元数据。
pub fn cleanup_plugin_data(conn: &mut Connection, plugin_id: &str) -> MiaoResult<PluginCleanupReport> {
    let pid = validate_plugin_id(plugin_id)?;
    let tx = conn.transaction().map_err(db_err)?;
    let kv_deleted = tx
        .execute("DELETE FROM plugin_kv WHERE plugin_id = ?1", params![pid])
        .map_err(db_err)? as u32;
    let meta_deleted = tx
        .execute(
            "DELETE FROM plugin_asset_meta WHERE plugin_id = ?1",
            params![pid],
        )
        .map_err(db_err)? as u32;
    tx.commit().map_err(db_err)?;
    Ok(PluginCleanupReport {
        kv_deleted,
        meta_deleted,
    })
}

#[cfg(test)]
#[path = "plugin_store_tests.rs"]
mod tests;
