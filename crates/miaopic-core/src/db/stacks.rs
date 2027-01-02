//! 素材叠放（`asset_stacks` / `asset_stack_items`，Schema v12）与衍生血缘自动入叠。

use std::collections::{HashMap, HashSet};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::{MiaoError, MiaoResult};

use super::fractional;
use super::ids::new_id;
use super::lineage::{self, AssetLineageEdge};
use super::migrate::now_ms;
use super::query::{self, AssetCard};
use super::util::{in_placeholders, with_savepoint, SQL_IN_CHUNK};

/// 叠放类型。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StackKind {
    Lineage,
    Batch,
    #[default]
    Manual,
}

impl StackKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lineage => "lineage",
            Self::Batch => "batch",
            Self::Manual => "manual",
        }
    }

    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "lineage" => Ok(Self::Lineage),
            "batch" => Ok(Self::Batch),
            "manual" | "" => Ok(Self::Manual),
            other => Err(MiaoError::InvalidArgs(format!(
                "未知叠放类型 {other:?}（支持 lineage / batch / manual）"
            ))),
        }
    }
}

/// 叠放元信息摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StackInfo {
    pub id: String,
    pub kind: StackKind,
    pub title: String,
    pub cover_asset_id: Option<String>,
    pub item_count: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 展开栈抽屉所需的完整数据（元信息 + 有序成员卡片 + 栈内衍生血缘 DAG 边）。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StackDetail {
    pub stack: StackInfo,
    pub items: Vec<AssetCard>,
    pub lineage_edges: Vec<AssetLineageEdge>,
}

/// 创建新素材叠（自动将已在其他叠中的素材移出并清理空叠/单图废叠）。
pub fn create_stack(
    conn: &Connection,
    kind: StackKind,
    title: &str,
    asset_ids: &[String],
    cover_asset_id: Option<&str>,
) -> MiaoResult<StackInfo> {
    let mut seen = HashSet::new();
    let unique: Vec<String> = asset_ids
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && seen.insert(s.clone()))
        .collect();
    if unique.len() < 2 {
        return Err(MiaoError::InvalidArgs("创建素材叠至少需要 2 项不重复素材".into()));
    }

    let chosen_cover = cover_asset_id
        .map(str::trim)
        .filter(|c| !c.is_empty() && unique.iter().any(|id| id == c))
        .unwrap_or(&unique[0])
        .to_string();

    with_savepoint(conn, "create_stack", || {
        // 先把已属于其它栈的素材剥离
        detach_assets_inner(conn, &unique)?;

        let id = new_id();
        let now = now_ms();
        conn.execute(
            "INSERT INTO asset_stacks (id, kind, title, cover_asset_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![id, kind.as_str(), title.trim(), chosen_cover, now],
        )?;

        let mut prev_order: Option<String> = None;
        let mut ins = conn.prepare_cached(
            "INSERT INTO asset_stack_items (stack_id, asset_id, sort_order, added_at)
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        for aid in &unique {
            let ord = fractional::between(prev_order.as_deref(), None)?;
            ins.execute(params![id, aid, ord, now])?;
            prev_order = Some(ord);
        }

        get_stack_info(conn, &id)?
            .ok_or_else(|| MiaoError::Unknown("创建素材叠后读取失败".into()))
    })
}

/// 向已有素材叠追加素材。
pub fn add_assets_to_stack(
    conn: &Connection,
    stack_id: &str,
    asset_ids: &[String],
) -> MiaoResult<StackInfo> {
    let mut seen = HashSet::new();
    let unique: Vec<String> = asset_ids
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && seen.insert(s.clone()))
        .collect();
    if unique.is_empty() {
        return get_stack_info(conn, stack_id)?
            .ok_or_else(|| MiaoError::AssetNotFound(format!("素材叠 {stack_id} 不存在")));
    }

    with_savepoint(conn, "add_to_stack", || {
        if get_stack_info(conn, stack_id)?.is_none() {
            return Err(MiaoError::AssetNotFound(format!("素材叠 {stack_id} 不存在")));
        }

        // 仅剥离当前不在目标栈中的素材
        let already: HashSet<String> = conn
            .prepare("SELECT asset_id FROM asset_stack_items WHERE stack_id = ?1")?
            .query_map([stack_id], |r| r.get::<_, String>(0))?
            .collect::<Result<HashSet<_>, _>>()?;
        let to_add: Vec<String> = unique.into_iter().filter(|id| !already.contains(id)).collect();
        if !to_add.is_empty() {
            detach_assets_inner(conn, &to_add)?;
            let mut prev_order: Option<String> = conn
                .query_row(
                    "SELECT MAX(sort_order) FROM asset_stack_items WHERE stack_id = ?1",
                    [stack_id],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            let now = now_ms();
            let mut ins = conn.prepare_cached(
                "INSERT INTO asset_stack_items (stack_id, asset_id, sort_order, added_at)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            for aid in &to_add {
                let ord = fractional::between(prev_order.as_deref(), None)?;
                ins.execute(params![stack_id, aid, ord, now])?;
                prev_order = Some(ord);
            }
            conn.execute(
                "UPDATE asset_stacks SET updated_at = ?2 WHERE id = ?1",
                params![stack_id, now],
            )?;
        }

        get_stack_info(conn, stack_id)?
            .ok_or_else(|| MiaoError::AssetNotFound(format!("素材叠 {stack_id} 不存在")))
    })
}

/// 将指定素材从各自所属叠中移出（若某叠剩余成员 <= 1 自动解散）。
pub fn remove_assets_from_stacks(conn: &Connection, asset_ids: &[String]) -> MiaoResult<usize> {
    if asset_ids.is_empty() {
        return Ok(0);
    }
    with_savepoint(conn, "remove_from_stacks", || detach_assets_inner(conn, asset_ids))
}

fn detach_assets_inner(conn: &Connection, asset_ids: &[String]) -> MiaoResult<usize> {
    if asset_ids.is_empty() {
        return Ok(0);
    }
    let mut affected_stacks = HashSet::new();
    let mut removed = 0usize;
    for chunk in asset_ids.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(1, chunk.len());
        let binds: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        {
            let mut stmt = conn.prepare(&format!(
                "SELECT DISTINCT stack_id FROM asset_stack_items WHERE asset_id IN ({ph})"
            ))?;
            for row in stmt.query_map(binds.as_slice(), |r| r.get::<_, String>(0))? {
                affected_stacks.insert(row?);
            }
        }
        removed += conn.execute(
            &format!("DELETE FROM asset_stack_items WHERE asset_id IN ({ph})"),
            binds.as_slice(),
        )?;
    }

    let now = now_ms();
    for sid in affected_stacks {
        repair_or_dissolve_stack(conn, &sid, now)?;
    }
    Ok(removed)
}

/// 批量收集指定素材列表所属的全部去重 `stack_id`（空表 O(1) 快速返回）。
///
/// 在执行 `DELETE FROM assets` 之前必须先调用本函数，避免外键 `ON DELETE CASCADE`
/// 清空 `asset_stack_items` 后无法定位受影响的素材叠。
pub(crate) fn collect_stack_ids_for_assets(
    conn: &Connection,
    asset_ids: &[String],
) -> MiaoResult<Vec<String>> {
    if asset_ids.is_empty() {
        return Ok(Vec::new());
    }
    let has_stacks = conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM asset_stack_items LIMIT 1)")
        .and_then(|mut s| s.query_row([], |r| r.get::<_, i64>(0)))
        .unwrap_or(0)
        != 0;
    if !has_stacks {
        return Ok(Vec::new());
    }

    let mut stack_ids = HashSet::new();
    for chunk in asset_ids.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(1, chunk.len());
        let binds: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        let mut stmt = conn.prepare(&format!(
            "SELECT DISTINCT stack_id FROM asset_stack_items WHERE asset_id IN ({ph})"
        ))?;
        for row in stmt.query_map(binds.as_slice(), |r| r.get::<_, String>(0))? {
            stack_ids.insert(row?);
        }
    }
    let mut out: Vec<String> = stack_ids.into_iter().collect();
    out.sort();
    Ok(out)
}

/// 批量检查并修复/解散受影响的素材叠（成员 <= 1 自动解散；封面缺失或已入回收站则顺延首个活跃成员）。
pub(crate) fn repair_stacks(conn: &Connection, stack_ids: &[String], now: i64) -> MiaoResult<()> {
    for sid in stack_ids {
        repair_or_dissolve_stack(conn, sid, now)?;
    }
    Ok(())
}

/// 恢复素材后按需修复所属素材叠：仅当叠封面为 `NULL`、已不在叠内或处于回收站状态时修复/解散。
pub(crate) fn repair_stacks_if_cover_invalid(
    conn: &Connection,
    stack_ids: &[String],
    now: i64,
) -> MiaoResult<()> {
    for sid in stack_ids {
        let cover_valid = conn
            .prepare_cached(
                "SELECT EXISTS(
                     SELECT 1
                     FROM asset_stacks s
                     JOIN asset_stack_items si
                       ON si.stack_id = s.id AND si.asset_id = s.cover_asset_id
                     JOIN assets a ON a.id = s.cover_asset_id
                     WHERE s.id = ?1 AND a.is_trashed = 0
                 )",
            )?
            .query_row([sid], |r| r.get::<_, i64>(0))?
            != 0;
        if !cover_valid {
            repair_or_dissolve_stack(conn, sid, now)?;
        }
    }
    Ok(())
}

/// 同步合并 `StackUpsert` / `StackItemSet(present=true)` 后的安全封面自愈：
/// 仅当叠存在至少 1 个活跃成员且 `cover_asset_id` 缺失或不在活跃成员内时顺延首个活跃成员，绝不解散分片传输中的单成员叠。
pub(crate) fn repair_stack_cover_without_dissolve(
    conn: &Connection,
    stack_id: &str,
    now: i64,
) -> MiaoResult<()> {
    let members: Vec<String> = conn
        .prepare(
            "SELECT si.asset_id
             FROM asset_stack_items si
             JOIN assets a ON a.id = si.asset_id
             WHERE si.stack_id = ?1 AND a.is_trashed = 0
             ORDER BY si.sort_order ASC",
        )?
        .query_map([stack_id], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    if members.is_empty() {
        return Ok(());
    }
    let current_cover: Option<String> = conn
        .query_row("SELECT cover_asset_id FROM asset_stacks WHERE id = ?1", [stack_id], |r| r.get(0))
        .optional()?
        .flatten();
    let cover_valid = current_cover.as_ref().is_some_and(|c| members.iter().any(|m| m == c));
    if !cover_valid {
        conn.execute(
            "UPDATE asset_stacks SET cover_asset_id = ?2, updated_at = ?3 WHERE id = ?1",
            params![stack_id, members[0], now],
        )?;
    }
    Ok(())
}

/// 检查指定叠的活跃成员数与封面有效性：成员 <= 1 自动解散；封面已离栈则顺延首个成员。
pub(crate) fn repair_or_dissolve_stack(conn: &Connection, stack_id: &str, now: i64) -> MiaoResult<()> {
    let members: Vec<String> = conn
        .prepare(
            "SELECT si.asset_id
             FROM asset_stack_items si
             JOIN assets a ON a.id = si.asset_id
             WHERE si.stack_id = ?1 AND a.is_trashed = 0
             ORDER BY si.sort_order ASC",
        )?
        .query_map([stack_id], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;

    if members.len() <= 1 {
        conn.execute("DELETE FROM asset_stacks WHERE id = ?1", [stack_id])?;
        return Ok(());
    }

    let current_cover: Option<String> = conn
        .query_row("SELECT cover_asset_id FROM asset_stacks WHERE id = ?1", [stack_id], |r| r.get(0))
        .optional()?
        .flatten();
    let cover_valid = current_cover.as_ref().is_some_and(|c| members.iter().any(|m| m == c));
    if !cover_valid {
        conn.execute(
            "UPDATE asset_stacks SET cover_asset_id = ?2, updated_at = ?3 WHERE id = ?1",
            params![stack_id, members[0], now],
        )?;
    } else {
        conn.execute(
            "UPDATE asset_stacks SET updated_at = ?2 WHERE id = ?1",
            params![stack_id, now],
        )?;
    }
    Ok(())
}

/// 解散指定素材叠（不删除任何素材，仅恢复平铺）。
pub fn dissolve_stack(conn: &Connection, stack_id: &str) -> MiaoResult<bool> {
    let n = conn.execute("DELETE FROM asset_stacks WHERE id = ?1", [stack_id])?;
    Ok(n > 0)
}

/// 设置素材叠的精选封面。
pub fn set_stack_cover(
    conn: &Connection,
    stack_id: &str,
    cover_asset_id: &str,
) -> MiaoResult<StackInfo> {
    let belongs: i64 = conn.query_row(
        "SELECT COUNT(*) FROM asset_stack_items WHERE stack_id = ?1 AND asset_id = ?2",
        params![stack_id, cover_asset_id],
        |r| r.get(0),
    )?;
    if belongs == 0 {
        return Err(MiaoError::InvalidArgs("封面素材必须属于该素材叠".into()));
    }
    conn.execute(
        "UPDATE asset_stacks SET cover_asset_id = ?2, updated_at = ?3 WHERE id = ?1",
        params![stack_id, cover_asset_id, now_ms()],
    )?;
    get_stack_info(conn, stack_id)?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("素材叠 {stack_id} 不存在")))
}

/// 修改素材叠名称（允许传入空串以清除自定义名称）。
pub fn rename_stack(conn: &Connection, stack_id: &str, title: &str) -> MiaoResult<StackInfo> {
    let sid = stack_id.trim();
    if sid.is_empty() {
        return Err(MiaoError::InvalidArgs("缺少 stack_id".into()));
    }
    let clean_title = title.trim();
    let updated = conn.execute(
        "UPDATE asset_stacks SET title = ?2, updated_at = ?3 WHERE id = ?1",
        params![sid, clean_title, now_ms()],
    )?;
    if updated == 0 {
        return Err(MiaoError::AssetNotFound(format!("素材叠 {sid} 不存在")));
    }
    get_stack_info(conn, sid)?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("素材叠 {sid} 不存在")))
}

/// 衍生血缘自动入叠钩子：当 `parent -> child` 血缘边写入时，确保二者自动处于同一 `lineage` 叠中。
pub fn ensure_lineage_stack(
    conn: &Connection,
    parent_asset_id: &str,
    child_asset_id: &str,
) -> MiaoResult<String> {
    if parent_asset_id == child_asset_id {
        return Err(MiaoError::InvalidArgs("血缘父子 ID 不能相同".into()));
    }
    let parent_stack: Option<String> = conn
        .prepare_cached("SELECT stack_id FROM asset_stack_items WHERE asset_id = ?1")?
        .query_row([parent_asset_id], |r| r.get(0))
        .optional()?;
    let child_stack: Option<String> = conn
        .prepare_cached("SELECT stack_id FROM asset_stack_items WHERE asset_id = ?1")?
        .query_row([child_asset_id], |r| r.get(0))
        .optional()?;

    match (parent_stack, child_stack) {
        (Some(ps), Some(cs)) if ps == cs => Ok(ps),
        (Some(ps), _) => {
            add_assets_to_stack(conn, &ps, &[child_asset_id.to_string()])?;
            Ok(ps)
        }
        (None, Some(cs)) => {
            add_assets_to_stack(conn, &cs, &[parent_asset_id.to_string()])?;
            Ok(cs)
        }
        (None, None) => {
            let info = create_stack(
                conn,
                StackKind::Lineage,
                "",
                &[parent_asset_id.to_string(), child_asset_id.to_string()],
                Some(child_asset_id),
            )?;
            Ok(info.id)
        }
    }
}

/// 查询单个素材叠元信息。
pub fn get_stack_info(conn: &Connection, stack_id: &str) -> MiaoResult<Option<StackInfo>> {
    conn.prepare_cached(
        "SELECT s.id, s.kind, s.title, s.cover_asset_id, s.created_at, s.updated_at,
                (SELECT COUNT(*) FROM asset_stack_items si
                 JOIN assets a ON a.id = si.asset_id
                 WHERE si.stack_id = s.id AND a.is_trashed = 0) AS item_count
         FROM asset_stacks s
         WHERE s.id = ?1",
    )?
    .query_row([stack_id], map_stack_info)
    .optional()
    .map_err(Into::into)
}

/// 根据素材 ID 反查其所属素材叠摘要。
pub fn get_stack_info_for_asset(conn: &Connection, asset_id: &str) -> MiaoResult<Option<StackInfo>> {
    let sid: Option<String> = conn
        .prepare_cached("SELECT stack_id FROM asset_stack_items WHERE asset_id = ?1")?
        .query_row([asset_id], |r| r.get(0))
        .optional()?;
    match sid {
        Some(id) => get_stack_info(conn, &id),
        None => Ok(None),
    }
}

/// 查询素材叠完整详情（有序成员卡片 + 栈内全部衍生血缘 DAG 边）。
pub fn get_stack_detail(conn: &Connection, stack_id: &str) -> MiaoResult<Option<StackDetail>> {
    let Some(stack) = get_stack_info(conn, stack_id)? else {
        return Ok(None);
    };
    let member_ids: Vec<String> = conn
        .prepare(
            "SELECT si.asset_id
             FROM asset_stack_items si
             JOIN assets a ON a.id = si.asset_id
             WHERE si.stack_id = ?1 AND a.is_trashed = 0
             ORDER BY si.sort_order ASC",
        )?
        .query_map([stack_id], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;

    let items = query::query_assets_by_ids(conn, &member_ids)?;
    let lineage_edges = collect_edges_among(conn, &member_ids)?;
    Ok(Some(StackDetail { stack, items, lineage_edges }))
}

/// 根据任一素材 ID 获取其所在叠的完整详情；若该素材不在任何叠中，返回 `None`。
pub fn get_stack_detail_for_asset(
    conn: &Connection,
    asset_id: &str,
) -> MiaoResult<Option<StackDetail>> {
    let Some(info) = get_stack_info_for_asset(conn, asset_id)? else {
        return Ok(None);
    };
    get_stack_detail(conn, &info.id)
}

/// 列出库内所有有效素材叠（按更新时间倒序）。
pub fn list_stacks(conn: &Connection, limit: usize) -> MiaoResult<Vec<StackInfo>> {
    let cap = limit.clamp(1, 500) as i64;
    let mut stmt = conn.prepare(
        "SELECT s.id, s.kind, s.title, s.cover_asset_id, s.created_at, s.updated_at,
                (SELECT COUNT(*) FROM asset_stack_items si
                 JOIN assets a ON a.id = si.asset_id
                 WHERE si.stack_id = s.id AND a.is_trashed = 0) AS item_count
         FROM asset_stacks s
         ORDER BY s.updated_at DESC
         LIMIT ?1",
    )?;
    let rows = stmt.query_map([cap], map_stack_info)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// 批量为卡片页填充 `stack_id`、`stack_count` 与 `provenance_type`（零 N+1 查询，空表 O(1) 跳过）。
pub(crate) fn enrich_cards_meta(conn: &Connection, cards: &mut [AssetCard]) -> MiaoResult<()> {
    if cards.is_empty() {
        return Ok(());
    }
    let has_stacks = conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM asset_stack_items LIMIT 1)")?
        .query_row([], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
        != 0;
    let has_ai_meta = conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM asset_ai_metadata LIMIT 1)")?
        .query_row([], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
        != 0;
    if !has_stacks && !has_ai_meta {
        return Ok(());
    }

    let ids: Vec<&str> = cards.iter().map(|c| c.id.as_str()).collect();
    let mut asset_to_stack: HashMap<String, String> = HashMap::new();
    let mut stack_meta: HashMap<String, (String, i64)> = HashMap::new();
    let mut prov_map: HashMap<String, String> = HashMap::new();

    for chunk in ids.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(1, chunk.len());
        let binds: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();

        if has_stacks {
            let mut st_stmt = conn.prepare(&format!(
                "SELECT asset_id, stack_id FROM asset_stack_items WHERE asset_id IN ({ph})"
            ))?;
            for row in st_stmt.query_map(binds.as_slice(), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })? {
                let (aid, sid) = row?;
                asset_to_stack.insert(aid, sid);
            }
        }

        if has_ai_meta {
            let mut pr_stmt = conn.prepare(&format!(
                "SELECT asset_id, provenance_type FROM asset_ai_metadata WHERE asset_id IN ({ph})"
            ))?;
            for row in pr_stmt.query_map(binds.as_slice(), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })? {
                let (aid, prov) = row?;
                prov_map.insert(aid, prov);
            }
        }
    }

    if !asset_to_stack.is_empty() {
        let unique_stacks: Vec<&str> = asset_to_stack
            .values()
            .map(String::as_str)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        for chunk in unique_stacks.chunks(SQL_IN_CHUNK) {
            let ph = in_placeholders(1, chunk.len());
            let binds: Vec<&dyn rusqlite::ToSql> =
                chunk.iter().map(|sid| sid as &dyn rusqlite::ToSql).collect();
            let mut cnt_stmt = conn.prepare(&format!(
                "SELECT s.id, COALESCE(s.title, ''), COUNT(a.id)
                 FROM asset_stacks s
                 JOIN asset_stack_items si ON si.stack_id = s.id
                 JOIN assets a ON a.id = si.asset_id AND a.is_trashed = 0
                 WHERE s.id IN ({ph})
                 GROUP BY s.id"
            ))?;
            for row in cnt_stmt.query_map(binds.as_slice(), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
            })? {
                let (sid, title, cnt) = row?;
                stack_meta.insert(sid, (title.trim().to_string(), cnt));
            }
        }
    }

    for card in cards.iter_mut() {
        if let Some(sid) = asset_to_stack.get(&card.id) {
            card.stack_id = Some(sid.clone());
            if let Some((title, cnt)) = stack_meta.get(sid) {
                card.stack_count = *cnt;
                card.stack_title = title.clone();
            }
        }
        if let Some(prov) = prov_map.get(&card.id) {
            card.provenance_type = prov.clone();
        }
    }
    Ok(())
}

fn collect_edges_among(conn: &Connection, member_ids: &[String]) -> MiaoResult<Vec<AssetLineageEdge>> {
    if member_ids.len() < 2 {
        return Ok(Vec::new());
    }
    let set: HashSet<&str> = member_ids.iter().map(String::as_str).collect();
    let mut seen = HashSet::new();
    let mut edges = Vec::new();
    for id in member_ids {
        for edge in lineage::list_parents(conn, id)? {
            if set.contains(edge.parent_asset_id.as_str())
                && seen.insert((edge.child_asset_id.clone(), edge.parent_asset_id.clone()))
            {
                edges.push(edge);
            }
        }
    }
    edges.sort_by_key(|e| e.created_at);
    Ok(edges)
}

fn map_stack_info(r: &rusqlite::Row<'_>) -> rusqlite::Result<StackInfo> {
    let kind_raw: String = r.get(1)?;
    Ok(StackInfo {
        id: r.get(0)?,
        kind: StackKind::parse(&kind_raw).unwrap_or(StackKind::Manual),
        title: r.get(2)?,
        cover_asset_id: r.get(3)?,
        created_at: r.get(4)?,
        updated_at: r.get(5)?,
        item_count: r.get(6)?,
    })
}

/// 为 AI / MCP 撤销审计抓取相关素材叠操作前的完整状态快照（含元数据、封面及有序成员列表）。
pub(crate) fn snapshot_stacks_for_mutation(
    conn: &Connection,
    explicit_stack_ids: &[&str],
    asset_ids: &[String],
) -> MiaoResult<serde_json::Value> {
    let mut stack_id_set: HashSet<String> = explicit_stack_ids
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    for sid in collect_stack_ids_for_assets(conn, asset_ids)? {
        stack_id_set.insert(sid);
    }
    let mut sids: Vec<String> = stack_id_set.into_iter().collect();
    sids.sort();

    let mut stacks_arr = Vec::with_capacity(sids.len());
    for sid in &sids {
        let row: Option<(String, String, Option<String>, i64)> = conn
            .query_row(
                "SELECT kind, title, cover_asset_id, created_at FROM asset_stacks WHERE id = ?1",
                [sid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((kind, title, cover_asset_id, created_at)) = row else {
            continue;
        };
        let items: Vec<serde_json::Value> = conn
            .prepare(
                "SELECT asset_id, sort_order, added_at
                 FROM asset_stack_items
                 WHERE stack_id = ?1
                 ORDER BY sort_order ASC",
            )?
            .query_map([sid], |r| {
                Ok(serde_json::json!({
                    "assetId": r.get::<_, String>(0)?,
                    "sortOrder": r.get::<_, String>(1)?,
                    "addedAt": r.get::<_, i64>(2)?,
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        stacks_arr.push(serde_json::json!({
            "id": sid,
            "kind": kind,
            "title": title,
            "coverAssetId": cover_asset_id,
            "createdAt": created_at,
            "items": items,
        }));
    }

    Ok(serde_json::json!({
        "stacks": stacks_arr,
        "trackedAssetIds": asset_ids,
    }))
}

/// 根据 [`snapshot_stacks_for_mutation`] 记录的 `before_json` 精确还原素材叠分组、封面与成员顺序。
pub(crate) fn restore_stacks_snapshot(
    conn: &Connection,
    before_json: &serde_json::Value,
    created_stack_id: Option<&str>,
) -> MiaoResult<()> {
    let now = now_ms();
    if let Some(cid) = created_stack_id.map(str::trim).filter(|s| !s.is_empty()) {
        conn.execute("DELETE FROM asset_stacks WHERE id = ?1", [cid])?;
    }

    let Some(stacks_arr) = before_json.get("stacks").and_then(serde_json::Value::as_array) else {
        return Ok(());
    };

    if let Some(tracked) = before_json
        .get("trackedAssetIds")
        .and_then(serde_json::Value::as_array)
    {
        let tracked_ids: Vec<String> = tracked
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_string)
            .collect();
        if !tracked_ids.is_empty() {
            let _ = remove_assets_from_stacks(conn, &tracked_ids)?;
        }
    }

    let mut displaced_stacks = HashSet::new();
    for s in stacks_arr {
        let Some(sid) = s.get("id").and_then(serde_json::Value::as_str).filter(|v| !v.is_empty())
        else {
            continue;
        };
        let kind = s.get("kind").and_then(serde_json::Value::as_str).unwrap_or("manual");
        let title = s.get("title").and_then(serde_json::Value::as_str).unwrap_or("");
        let created_at = s.get("createdAt").and_then(serde_json::Value::as_i64).unwrap_or(now);
        let raw_cover = s
            .get("coverAssetId")
            .and_then(serde_json::Value::as_str)
            .filter(|v| !v.is_empty());

        let mut valid_items: Vec<(String, String, i64)> = Vec::new();
        if let Some(items) = s.get("items").and_then(serde_json::Value::as_array) {
            for (idx, it) in items.iter().enumerate() {
                let Some(aid) = it.get("assetId").and_then(serde_json::Value::as_str) else {
                    continue;
                };
                let alive = conn
                    .query_row(
                        "SELECT 1 FROM assets WHERE id = ?1 AND is_trashed = 0 LIMIT 1",
                        [aid],
                        |_| Ok(true),
                    )
                    .optional()?
                    .is_some();
                if !alive {
                    continue;
                }
                let ord = it
                    .get("sortOrder")
                    .and_then(serde_json::Value::as_str)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("V{idx:03}"));
                let added_at = it.get("addedAt").and_then(serde_json::Value::as_i64).unwrap_or(now);
                valid_items.push((aid.to_string(), ord, added_at));
            }
        }

        if valid_items.len() < 2 {
            conn.execute("DELETE FROM asset_stacks WHERE id = ?1", [sid])?;
            continue;
        }

        let cover = raw_cover
            .filter(|c| valid_items.iter().any(|(aid, ..)| aid == c))
            .map(str::to_string)
            .unwrap_or_else(|| valid_items[0].0.clone());

        conn.execute(
            "INSERT INTO asset_stacks (id, kind, title, cover_asset_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
               kind = excluded.kind,
               title = excluded.title,
               cover_asset_id = excluded.cover_asset_id,
               updated_at = excluded.updated_at",
            params![sid, kind, title, cover, created_at, now],
        )?;
        conn.execute("DELETE FROM asset_stack_items WHERE stack_id = ?1", [sid])?;

        for (aid, ord, added_at) in &valid_items {
            if let Some(other_sid) = conn
                .query_row(
                    "SELECT stack_id FROM asset_stack_items WHERE asset_id = ?1",
                    [aid],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .filter(|o| o != sid)
            {
                displaced_stacks.insert(other_sid);
            }
            conn.execute(
                "INSERT INTO asset_stack_items (stack_id, asset_id, sort_order, added_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(asset_id) DO UPDATE SET
                   stack_id = excluded.stack_id,
                   sort_order = excluded.sort_order,
                   added_at = excluded.added_at",
                params![sid, aid, ord, added_at],
            )?;
        }
    }

    for dsid in displaced_stacks {
        repair_or_dissolve_stack(conn, &dsid, now)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "stacks_tests.rs"]
mod tests;
