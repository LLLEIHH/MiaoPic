//! `library_roots`（素材库根目录 / 卷）CRUD 与离线卷探测。
//!
//! 离线卷不可达时只写 `is_offline = 1`，绝不删除元数据。

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{MiaoError, MiaoResult};

use super::migrate::now_ms;

/// 存储模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootMode {
    /// 托管库：文件被导入接管，库存相对路径，支持跨端同步
    Managed,
    /// 本地索引：监听原目录，不移动文件
    Indexed,
}

impl RootMode {
    pub fn as_str(self) -> &'static str {
        match self {
            RootMode::Managed => "managed",
            RootMode::Indexed => "indexed",
        }
    }

    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s {
            "managed" => Ok(RootMode::Managed),
            "indexed" => Ok(RootMode::Indexed),
            other => Err(MiaoError::InvalidArgs(format!(
                "未知存储模式 {other:?}，只允许 managed / indexed"
            ))),
        }
    }
}

/// 一条根目录记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryRoot {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub volume_id: Option<String>,
    pub mode: RootMode,
    pub is_offline: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 新建根目录的参数。
#[derive(Debug, Clone)]
pub struct NewLibraryRoot<'a> {
    pub name: &'a str,
    pub root_path: &'a str,
    pub volume_id: Option<&'a str>,
    pub mode: RootMode,
}

/// 一次可达性探测的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OfflineScan {
    pub online: usize,
    pub offline: usize,
    pub newly_offline: usize,
    pub recovered: usize,
    pub offline_roots: Vec<LibraryRoot>,
}

const SELECT_COLS: &str = "id,name,root_path,volume_id,mode,is_offline,created_at,updated_at";

fn row_to_root(r: &rusqlite::Row<'_>) -> rusqlite::Result<LibraryRoot> {
    let mode_str: String = r.get("mode")?;
    Ok(LibraryRoot {
        id: r.get("id")?,
        name: r.get("name")?,
        root_path: r.get("root_path")?,
        volume_id: r.get("volume_id")?,
        mode: if mode_str == "indexed" { RootMode::Indexed } else { RootMode::Managed },
        is_offline: r.get::<_, i64>("is_offline")? == 1,
        created_at: r.get("created_at")?,
        updated_at: r.get("updated_at")?,
    })
}

fn ensure_found(n: usize, id: &str) -> MiaoResult<()> {
    if n == 0 {
        return Err(MiaoError::AssetNotFound(format!("根目录 {id} 不存在")));
    }
    Ok(())
}

fn pre_offline_kv_key(root_id: &str) -> String {
    format!("pre_offline_assets:{root_id}")
}

fn set_root_and_assets_offline(
    conn: &Connection,
    id: &str,
    offline: bool,
    now: i64,
) -> MiaoResult<()> {
    let flag = i64::from(offline);
    let prev_root_offline = conn
        .query_row("SELECT is_offline FROM library_roots WHERE id = ?1", [id], |r| r.get::<_, i64>(0))
        .optional()?
        .is_some_and(|v| v != 0);

    if offline && !prev_root_offline {
        // 卷刚转为离线前，记录原本已单独缺失的素材 ID，避免卷恢复在线时误清已删单文件的离线标记
        let mut stmt = conn.prepare(
            "SELECT id FROM assets WHERE root_id = ?1 AND is_offline = 1",
        )?;
        let already_offline: Vec<String> = stmt
            .query_map([id], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        if !already_offline.is_empty() {
            if let Ok(json_str) = serde_json::to_string(&already_offline) {
                let _ = super::plugin_store::kv_set(
                    conn,
                    super::indexed_fs::LIB_KV_PLUGIN_ID,
                    &pre_offline_kv_key(id),
                    &json_str,
                );
            }
        }
    }

    conn.execute(
        "UPDATE library_roots SET is_offline = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, flag, now],
    )?;

    if offline {
        conn.execute(
            "UPDATE assets SET is_offline = 1, updated_at = ?2 WHERE root_id = ?1 AND is_offline = 0",
            params![id, now],
        )?;
    } else {
        let kv_key = pre_offline_kv_key(id);
        let preserved_ids: Vec<String> = super::plugin_store::kv_get(
            conn,
            super::indexed_fs::LIB_KV_PLUGIN_ID,
            &kv_key,
        )
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
        .unwrap_or_default();

        conn.execute(
            "UPDATE assets SET is_offline = 0, updated_at = ?2 WHERE root_id = ?1 AND is_offline != 0",
            params![id, now],
        )?;
        if !preserved_ids.is_empty() {
            for chunk in preserved_ids.chunks(super::util::SQL_IN_CHUNK) {
                let ph = super::util::in_placeholders(1, chunk.len());
                let ts_idx = chunk.len() + 1;
                let mut binds: Vec<&dyn rusqlite::ToSql> =
                    chunk.iter().map(|s| s as &dyn rusqlite::ToSql).collect();
                binds.push(&now);
                conn.execute(
                    &format!("UPDATE assets SET is_offline = 1, updated_at = ?{ts_idx} WHERE id IN ({ph})"),
                    binds.as_slice(),
                )?;
            }
        }
        let _ = super::plugin_store::kv_delete(conn, super::indexed_fs::LIB_KV_PLUGIN_ID, &kv_key);
    }
    Ok(())
}

/// 新建根目录，返回完整记录。
pub fn create(conn: &Connection, new: NewLibraryRoot<'_>) -> MiaoResult<LibraryRoot> {
    if new.name.trim().is_empty() {
        return Err(MiaoError::InvalidArgs("根目录名称不得为空".into()));
    }
    if new.root_path.trim().is_empty() {
        return Err(MiaoError::InvalidArgs("根目录路径不得为空".into()));
    }
    let id = super::ids::new_id();
    let now = now_ms();
    conn.execute(
        "INSERT INTO library_roots
         (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?6)",
        params![id, new.name, new.root_path, new.volume_id, new.mode.as_str(), now],
    )?;
    get(conn, &id)?.ok_or_else(|| MiaoError::Unknown("新建根目录后读取失败".into()))
}

/// 按 ID 读取。
pub fn get(conn: &Connection, id: &str) -> MiaoResult<Option<LibraryRoot>> {
    Ok(conn
        .query_row(
            &format!("SELECT {SELECT_COLS} FROM library_roots WHERE id = ?1"),
            [id],
            row_to_root,
        )
        .optional()?)
}

/// 列出全部根目录（按创建时间升序）。
pub fn list(conn: &Connection) -> MiaoResult<Vec<LibraryRoot>> {
    let mut stmt =
        conn.prepare(&format!("SELECT {SELECT_COLS} FROM library_roots ORDER BY created_at ASC"))?;
    let rows = stmt.query_map([], row_to_root)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// 列出指定离线状态的根目录。
pub fn list_by_offline(conn: &Connection, offline: bool) -> MiaoResult<Vec<LibraryRoot>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {SELECT_COLS} FROM library_roots WHERE is_offline = ?1 ORDER BY created_at ASC"
    ))?;
    let rows = stmt.query_map([i64::from(offline)], row_to_root)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// 重命名。
pub fn rename(conn: &Connection, id: &str, new_name: &str) -> MiaoResult<()> {
    if new_name.trim().is_empty() {
        return Err(MiaoError::InvalidArgs("根目录名称不得为空".into()));
    }
    let n = conn.execute(
        "UPDATE library_roots SET name = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, new_name, now_ms()],
    )?;
    ensure_found(n, id)
}

/// 标记离线状态（绝不删除数据）。
pub fn set_offline(conn: &Connection, id: &str, offline: bool) -> MiaoResult<()> {
    let n = conn.execute(
        "UPDATE library_roots SET is_offline = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, i64::from(offline), now_ms()],
    )?;
    ensure_found(n, id)
}

/// 一键重定位根目录：改写 `root_path` 并清除根与旗下素材的离线标记，返回受影响素材数。
///
/// 若目标为 NAS 共享根，则会强校验新目录的 `.miaopic-sync/manifest.json`（`libraryId` 必须一致），
/// 并在同一事务内同步更新 `plugin_kv('miaopic.sync', 'config').remotePath`，彻底闭合重定位链路。
pub fn relocate(conn: &mut Connection, id: &str, new_root_path: &str) -> MiaoResult<usize> {
    if new_root_path.trim().is_empty() {
        return Err(MiaoError::InvalidArgs("新根目录路径不得为空".into()));
    }
    let exists: i64 =
        conn.query_row("SELECT COUNT(*) FROM library_roots WHERE id = ?1", [id], |r| r.get(0))?;
    if exists == 0 {
        return Err(MiaoError::AssetNotFound(format!("根目录 {id} 不存在")));
    }

    let normalized_path = new_root_path.trim().replace('\\', "/");
    let nas_binding = super::indexed_fs::nas_shared_root(conn)?;
    let is_nas_root = nas_binding.as_ref().is_some_and(|(r, _)| r.id == id);
    if let Some((_, expected_lib_id)) = nas_binding.as_ref().filter(|(r, _)| r.id == id) {
        let new_dir = Path::new(&normalized_path);
        if !new_dir.is_dir()
            || !crate::sync::nas_manifest::verify_nas_manifest(new_dir, expected_lib_id)
        {
            return Err(MiaoError::InvalidArgs(
                "新目录不是同一个 NAS 共享素材库（缺少 .miaopic-sync/manifest.json 或 libraryId 不匹配）"
                    .into(),
            ));
        }
    }

    let tx = conn.transaction()?;
    let now = now_ms();
    tx.execute(
        "UPDATE library_roots SET root_path = ?2, is_offline = 0, updated_at = ?3 WHERE id = ?1",
        params![id, normalized_path, now],
    )?;
    let affected = tx.execute(
        "UPDATE assets SET is_offline = 0, updated_at = ?2 WHERE root_id = ?1",
        params![id, now],
    )?;
    let _ = super::plugin_store::kv_delete(
        &tx,
        super::indexed_fs::LIB_KV_PLUGIN_ID,
        &pre_offline_kv_key(id),
    );

    if is_nas_root {
        let new_sync_dir = Path::new(&normalized_path)
            .join(crate::sync::nas_manifest::NAS_SYNC_DIR_NAME)
            .to_string_lossy()
            .replace('\\', "/");
        let mut cfg_val = super::plugin_store::kv_get(&tx, "miaopic.sync", "config")?
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .filter(|v| v.is_object())
            .unwrap_or_else(|| {
                serde_json::json!({
                    "backendType": "fs",
                    "remotePath": new_sync_dir,
                    "deviceId": crate::sync::default_device_id(),
                    "thinClient": false,
                    "autoSync": true,
                })
            });
        if let Some(obj) = cfg_val.as_object_mut() {
            obj.insert("remotePath".to_string(), serde_json::Value::String(new_sync_dir));
        }
        super::plugin_store::kv_set(&tx, "miaopic.sync", "config", &cfg_val.to_string())?;
    }

    tx.commit()?;
    Ok(affected)
}

/// 删除根目录（旗下仍有素材时拒绝删除）。
pub fn delete(conn: &Connection, id: &str) -> MiaoResult<()> {
    let asset_count: i64 =
        conn.query_row("SELECT COUNT(*) FROM assets WHERE root_id = ?1", [id], |r| r.get(0))?;
    if asset_count > 0 {
        return Err(MiaoError::InvalidArgs(format!(
            "根目录 {id} 下仍有 {asset_count} 个素材，请先移除或迁移"
        )));
    }
    ensure_found(conn.execute("DELETE FROM library_roots WHERE id = ?1", [id])?, id)
}

fn is_reachable(root_path: &str) -> bool {
    !root_path.trim().is_empty() && Path::new(root_path).is_dir()
}

fn is_root_reachable(root: &LibraryRoot, nas_expected: Option<(&str, &str)>) -> bool {
    if !is_reachable(&root.root_path) {
        return false;
    }
    if let Some((nas_root_id, expected_lib_id)) = nas_expected {
        if root.id == nas_root_id {
            return crate::sync::nas_manifest::verify_nas_manifest(
                Path::new(&root.root_path),
                expected_lib_id,
            );
        }
    }
    true
}

/// 纯文件系统可达性探测（不持有任何数据库连接或事务），返回扫描结果与发生变化的 `(root_id, is_offline)` 列表。
pub fn probe_roots_reachability(all: Vec<LibraryRoot>) -> (OfflineScan, Vec<(String, bool)>) {
    probe_roots_reachability_with_nas(all, None)
}

/// 带 NAS 清单哨兵校验的可达性探测：防空挂载点误判为在线。
pub fn probe_roots_reachability_with_nas(
    all: Vec<LibraryRoot>,
    nas_expected: Option<(&str, &str)>,
) -> (OfflineScan, Vec<(String, bool)>) {
    let mut scan = OfflineScan::default();
    let mut changes = Vec::new();

    for mut root in all {
        let reachable = is_root_reachable(&root, nas_expected);
        if reachable {
            if root.is_offline {
                scan.recovered += 1;
                changes.push((root.id.clone(), false));
            }
            scan.online += 1;
        } else {
            if !root.is_offline {
                scan.newly_offline += 1;
                changes.push((root.id.clone(), true));
            }
            scan.offline += 1;
            root.is_offline = true;
            scan.offline_roots.push(root);
        }
    }

    (scan, changes)
}

/// 仅当存在离线状态变更时开启短写事务批量落库。
pub fn apply_offline_changes(conn: &mut Connection, changes: &[(String, bool)]) -> MiaoResult<()> {
    if changes.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction()?;
    let now = now_ms();
    for (id, offline) in changes {
        set_root_and_assets_offline(&tx, id, *offline, now)?;
    }
    tx.commit()?;
    Ok(())
}

/// 探测全部根目录的可达性，并把结果写回 `is_offline`（绝不删除元数据）。
///
/// 先读取根目录列表（无活跃写事务），再在事务外执行磁盘/SMB 可达性探测，
/// 仅当任一根目录离线状态发生变化时才开启短事务写入。
pub fn refresh_offline(conn: &mut Connection) -> MiaoResult<OfflineScan> {
    let all = list(conn)?;
    let nas_info = super::indexed_fs::nas_shared_root(conn)?.map(|(r, id)| (r.id, id));
    let nas_ref = nas_info.as_ref().map(|(rid, lid)| (rid.as_str(), lid.as_str()));
    let (scan, changes) = probe_roots_reachability_with_nas(all, nas_ref);
    apply_offline_changes(conn, &changes)?;
    Ok(scan)
}

/// 连接池版本：短 RO 读取根列表 → 释放全部 DB 锁执行磁盘/SMB 探测 → 仅状态变化时短 RW 事务落库。
pub fn refresh_offline_pooled(db_path: &Path) -> MiaoResult<OfflineScan> {
    let (all, nas_info) = super::pool::with_ro(db_path, |db| {
        let nas = super::indexed_fs::nas_shared_root(db.conn())?.map(|(r, id)| (r.id, id));
        Ok((list(db.conn())?, nas))
    })?;
    let nas_ref = nas_info.as_ref().map(|(rid, lid)| (rid.as_str(), lid.as_str()));
    let (scan, changes) = probe_roots_reachability_with_nas(all, nas_ref);
    if !changes.is_empty() {
        super::pool::with_rw(db_path, |db| apply_offline_changes(db.conn_mut(), &changes))?;
    }
    Ok(scan)
}

/// 探测单个根目录并更新其离线标记。
pub fn refresh_one(conn: &Connection, id: &str) -> MiaoResult<bool> {
    let root = get(conn, id)?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("根目录 {id} 不存在")))?;
    let nas_info = super::indexed_fs::nas_shared_root(conn)?.map(|(r, lid)| (r.id, lid));
    let nas_ref = nas_info.as_ref().map(|(rid, lid)| (rid.as_str(), lid.as_str()));
    let reachable = is_root_reachable(&root, nas_ref);
    set_root_and_assets_offline(conn, id, !reachable, now_ms())?;
    Ok(reachable)
}

/// 判断某个根目录路径是否可达（预校验用，不写库）。
pub fn path_reachable(root_path: &str) -> bool {
    is_reachable(root_path)
}

#[cfg(test)]
#[path = "roots_tests.rs"]
mod tests;
