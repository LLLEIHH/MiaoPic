//! 字段级 LWW 合并引擎：独立 HLC 槽位 + Delete-Wins 墓碑 + 确定性同路径 ID 决胜 + 多轮 FK 延迟收敛。

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::board::BoardNodeType;
use crate::error::MiaoResult;
use crate::sync::hlc::{system_now_ms, HlcClock, HlcTimestamp};
use crate::sync::oplog::{AssetFieldValue, OpEntry, OpKind};
use crate::sync::tracker;

const MAX_DEFERRED_RETRIES: i64 = 20;
const MAX_DEFER_FUTURE_MS: u64 = 24 * 60 * 60 * 1000;
const MAX_CONVERGENCE_PASSES: usize = 64;

/// 单条远端 OpLog 合并结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyOutcome {
    Applied,
    Skipped,
    Deferred,
}

#[derive(Clone, Copy)]
enum EntityTable {
    Assets,
    Folders,
    Boards,
    BoardNodes,
    Stacks,
    ReferencePacks,
}

/// 确保本地同步辅助表与变更跟踪触发器存在（幂等，仅存本地）。
pub fn ensure_sync_tables(conn: &Connection) -> MiaoResult<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sync_field_hlc (
            entity_type TEXT NOT NULL,
            entity_id   TEXT NOT NULL,
            field_name  TEXT NOT NULL,
            hlc_ts      TEXT NOT NULL,
            PRIMARY KEY (entity_type, entity_id, field_name)
        );
        CREATE TABLE IF NOT EXISTS sync_applied_logs (
            segment_key TEXT PRIMARY KEY,
            applied_at  INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS sync_pushed_thumbs (
            file_hash TEXT PRIMARY KEY,
            bucket    INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS sync_pushed_blobs (
            blob_key TEXT PRIMARY KEY
        );
        CREATE TABLE IF NOT EXISTS sync_tombstones (
            entity_type TEXT NOT NULL,
            entity_id   TEXT NOT NULL,
            deleted_hlc TEXT NOT NULL,
            PRIMARY KEY (entity_type, entity_id)
        );
        CREATE TABLE IF NOT EXISTS sync_id_aliases (
            entity_type  TEXT NOT NULL,
            loser_id     TEXT NOT NULL,
            canonical_id TEXT NOT NULL,
            PRIMARY KEY (entity_type, loser_id)
        );
        CREATE TABLE IF NOT EXISTS sync_device_cursors (
            device_id        TEXT PRIMARY KEY,
            last_segment_key TEXT NOT NULL
        );",
    )?;
    tracker::ensure_tracker_tables(conn)
}

/// 从 `sync_field_hlc` 最大水位初始化本地 HLC 时钟（受前向漂移钳位保护）。
pub fn seed_hlc_clock(conn: &Connection, clock: &mut HlcClock) {
    let max_hlc: Option<String> = conn
        .query_row("SELECT MAX(hlc_ts) FROM sync_field_hlc", [], |r| r.get(0))
        .optional()
        .ok()
        .flatten();
    if let Some(parsed) = max_hlc.and_then(|s| s.parse::<HlcTimestamp>().ok()) {
        clock.seed_from_watermark(&parsed, system_now_ms());
    }
}

/// 为同一毫秒内多次同步分配严格递增的段序号。
pub fn next_segment_seq(conn: &Connection, device_id: &str, now_ms: u64) -> u32 {
    let pat = format!("oplogs/{device_id}/{now_ms:013}_%");
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM sync_applied_logs WHERE segment_key LIKE ?1", params![pat], |r| r.get(0))
        .unwrap_or(0);
    (count.max(0) as u32).saturating_add(1)
}

/// 计算单调不回退的分片物理毫秒时间戳（不低于 `sync_device_cursors` 中本设备既有游标时间戳），
/// 确保即使本机 NTP 时钟回拨，新推送分片仍严格大于历史游标而不会被游标快路径漏拉。
pub(crate) fn monotonic_segment_ts_ms(conn: &Connection, device_id: &str, now_ms: u64) -> u64 {
    let prev_key: Option<String> = conn
        .query_row(
            "SELECT last_segment_key FROM sync_device_cursors WHERE device_id = ?1",
            params![device_id],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    let prev_ts = prev_key
        .as_deref()
        .and_then(|k| k.strip_prefix("oplogs/"))
        .and_then(|rest| rest.split_once('/'))
        .and_then(|(_, file)| file.split_once('_'))
        .and_then(|(ts, _)| ts.parse::<u64>().ok())
        .unwrap_or(0);
    now_ms.max(prev_ts)
}

fn asset_field_key(change: &AssetFieldValue) -> &'static str {
    match change {
        AssetFieldValue::Rating(_) => "rating",
        AssetFieldValue::Note(_) => "note",
        AssetFieldValue::SourceUrl(_) => "source_url",
        AssetFieldValue::Trashed { .. } => "is_trashed",
    }
}

/// 供检查点快照（v2）复用的字段级 HLC 映射：`(entity_type, entity_id, field_name) -> hlc_ts`。
pub(crate) type FieldHlcMap = HashMap<(String, String, String), String>;

/// 检查点快照（v2）持久化的单条字段级 HLC 水位记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CheckpointFieldHlc {
    pub entity_type: String,
    pub entity_id: String,
    pub field_name: String,
    pub hlc_ts: String,
}

/// 检查点快照（v2）持久化的因果删除墓碑记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CheckpointTombstone {
    pub entity_type: String,
    pub entity_id: String,
    pub deleted_hlc: String,
}

/// 检查点快照（v2）持久化的同路径 ID 决胜别名映射记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CheckpointIdAlias {
    pub entity_type: String,
    pub loser_id: String,
    pub canonical_id: String,
}

/// 检查点快照（v2）携带的完整同步水位集合。
#[derive(Debug, Clone, Default)]
pub(crate) struct CheckpointWatermarks {
    pub field_hlcs: Vec<CheckpointFieldHlc>,
    pub tombstones: Vec<CheckpointTombstone>,
    pub id_aliases: Vec<CheckpointIdAlias>,
}

impl CheckpointWatermarks {
    pub(crate) fn field_hlc_map(&self) -> FieldHlcMap {
        let mut map = HashMap::with_capacity(self.field_hlcs.len());
        for row in &self.field_hlcs {
            map.insert(
                (row.entity_type.clone(), row.entity_id.clone(), row.field_name.clone()),
                row.hlc_ts.clone(),
            );
        }
        map
    }
}

/// 统一计算 `OpKind` 对应的 LWW 水位槽位 `(entity_type, entity_id, field_name, is_delete)`。
pub(crate) fn op_hlc_slot(kind: &OpKind) -> Option<(&'static str, String, String, bool)> {
    Some(match kind {
        OpKind::AssetUpsert { id, .. } => ("asset", id.clone(), "__base".into(), false),
        OpKind::AssetDelete { id } => ("asset", id.clone(), "__base".into(), true),
        OpKind::AssetSetField { asset_id, change } => ("asset", asset_id.clone(), asset_field_key(change).into(), false),
        OpKind::AssetTagSet { asset_id, tag_name, .. } => {
            let norm = tag_name.trim().to_lowercase();
            if norm.is_empty() { return None; }
            ("asset", asset_id.clone(), format!("tag:{norm}"), false)
        }
        OpKind::FolderUpsert { id, .. } => ("folder", id.clone(), "__row".into(), false),
        OpKind::FolderDelete { id } => ("folder", id.clone(), "__row".into(), true),
        OpKind::AssetFolderSet { asset_id, folder_id, .. } => ("asset", asset_id.clone(), format!("folder:{folder_id}"), false),
        OpKind::BoardUpsert { id, .. } => ("board", id.clone(), "__row".into(), false),
        OpKind::BoardDelete { id } => ("board", id.clone(), "__row".into(), true),
        OpKind::BoardNodeUpsert { id, .. } => ("board_node", id.clone(), "__row".into(), false),
        OpKind::BoardNodeDelete { node_id, .. } => ("board_node", node_id.clone(), "__row".into(), true),
        OpKind::AnnotationUpsert { id, .. } => ("annotation", id.clone(), "__row".into(), false),
        OpKind::AnnotationDelete { id, .. } => ("annotation", id.clone(), "__row".into(), true),
        OpKind::PluginMetaSet { asset_id, plugin_id, meta_key, .. } => {
            ("plugin_meta", asset_id.clone(), format!("{plugin_id}\x1f{meta_key}"), false)
        }
        OpKind::TagMetaSet { tag_name, .. } => {
            let norm = tag_name.trim().to_lowercase();
            if norm.is_empty() { return None; }
            ("tag_meta", norm, "__meta".into(), false)
        }
        OpKind::AssetExifSet { asset_id, .. } => ("asset_exif", asset_id.clone(), "__row".into(), false),
        OpKind::AssetAiMetaSet { asset_id, .. } => ("asset_ai", asset_id.clone(), "__row".into(), false),
        OpKind::StackUpsert { id, .. } => ("stack", id.clone(), "__row".into(), false),
        OpKind::StackDelete { id } => ("stack", id.clone(), "__row".into(), true),
        OpKind::StackItemSet { stack_id, asset_id, .. } => ("stack_item", stack_id.clone(), asset_id.clone(), false),
        OpKind::SmartFolderUpsert { id, .. } => ("smart_folder", id.clone(), "__row".into(), false),
        OpKind::SmartFolderDelete { id } => ("smart_folder", id.clone(), "__row".into(), true),
        OpKind::ReferencePackUpsert { id, .. } => ("ref_pack", id.clone(), "__row".into(), false),
        OpKind::ReferencePackDelete { id } => ("ref_pack", id.clone(), "__row".into(), true),
        OpKind::ReferencePackItemSet { pack_id, asset_id, .. } => ("ref_pack_item", pack_id.clone(), asset_id.clone(), false),
    })
}

/// 将本机增量编辑的 HLC 水位提前写入 `sync_field_hlc`（Pull 前调用防并发编辑分叉）。
pub fn record_local_op_watermarks(conn: &Connection, ops: &[OpEntry]) -> MiaoResult<()> {
    for op in ops {
        if let Some((etype, eid, field, is_del)) = op_hlc_slot(&op.kind) {
            if is_del {
                record_tombstone(conn, etype, &eid, &op.hlc)?;
            } else if matches!(field.as_str(), "__base" | "__row")
                && !is_superseded_by_tombstone(conn, etype, &eid, &op.hlc)?
            {
                clear_tombstone(conn, etype, &eid)?;
            }
            let _ = claim_field(conn, etype, &eid, &field, &op.hlc)?;
        }
    }
    Ok(())
}

fn tombstone_hlc(conn: &Connection, entity_type: &str, entity_id: &str) -> MiaoResult<Option<String>> {
    Ok(conn
        .prepare_cached("SELECT deleted_hlc FROM sync_tombstones WHERE entity_type = ?1 AND entity_id = ?2")?
        .query_row(params![entity_type, entity_id], |r| r.get(0))
        .optional()?)
}

/// 因果墓碑判定：仅当存在墓碑且 `incoming_hlc <= deleted_hlc` 时拦截过时操作；
/// 更新 HLC 的重建（如 NAS 删除后同路径新建文件/目录）允许合法复活。
fn is_superseded_by_tombstone(
    conn: &Connection,
    entity_type: &str,
    entity_id: &str,
    incoming_hlc: &str,
) -> MiaoResult<bool> {
    Ok(tombstone_hlc(conn, entity_type, entity_id)?.is_some_and(|del_hlc| {
        HlcTimestamp::compare_canonical(incoming_hlc, &del_hlc) != Ordering::Greater
    }))
}

fn clear_tombstone(conn: &Connection, entity_type: &str, entity_id: &str) -> MiaoResult<()> {
    conn.prepare_cached("DELETE FROM sync_tombstones WHERE entity_type = ?1 AND entity_id = ?2")?
        .execute(params![entity_type, entity_id])?;
    Ok(())
}

fn record_tombstone(conn: &Connection, entity_type: &str, entity_id: &str, hlc: &str) -> MiaoResult<()> {
    conn.prepare_cached(
        "INSERT INTO sync_tombstones (entity_type, entity_id, deleted_hlc) VALUES (?1, ?2, ?3)
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
           deleted_hlc = CASE WHEN excluded.deleted_hlc > sync_tombstones.deleted_hlc
                              THEN excluded.deleted_hlc ELSE sync_tombstones.deleted_hlc END",
    )?
    .execute(params![entity_type, entity_id, hlc])?;
    Ok(())
}

fn record_id_alias(conn: &Connection, entity_type: &str, loser_id: &str, canonical_id: &str) -> MiaoResult<()> {
    if loser_id != canonical_id {
        conn.prepare_cached(
            "INSERT OR REPLACE INTO sync_id_aliases (entity_type, loser_id, canonical_id) VALUES (?1, ?2, ?3)",
        )?
        .execute(params![entity_type, loser_id, canonical_id])?;
    }
    Ok(())
}

fn resolve_canonical_id(conn: &Connection, entity_type: &str, raw_id: &str) -> MiaoResult<String> {
    let mut cur = raw_id.to_string();
    let mut stmt = conn.prepare_cached(
        "SELECT canonical_id FROM sync_id_aliases WHERE entity_type = ?1 AND loser_id = ?2",
    )?;
    for _ in 0..8 {
        match stmt.query_row(params![entity_type, &cur], |r| r.get::<_, String>(0)).optional().unwrap_or(None) {
            Some(next) if next != cur => cur = next,
            _ => break,
        }
    }
    Ok(cur)
}

/// 同路径冲突确定性决胜：本地未同步初扫行让渡给远端 ID；双方均已同步时按 `incoming_id < existing_id` 决胜。
fn should_migrate_dup(
    conn: &Connection,
    entity_type: &str,
    field_name: &str,
    existing_id: &str,
    incoming_id: &str,
) -> MiaoResult<bool> {
    if !has_entity_hlc(conn, entity_type, existing_id, field_name)? {
        return Ok(true);
    }
    Ok(incoming_id < existing_id)
}

fn current_field_hlc(
    conn: &Connection,
    entity_type: &str,
    entity_id: &str,
    field_name: &str,
) -> MiaoResult<Option<String>> {
    Ok(conn
        .prepare_cached(
            "SELECT hlc_ts FROM sync_field_hlc WHERE entity_type = ?1 AND entity_id = ?2 AND field_name = ?3",
        )?
        .query_row(params![entity_type, entity_id, field_name], |r| r.get(0))
        .optional()?)
}

fn can_claim_field(
    conn: &Connection,
    entity_type: &str,
    entity_id: &str,
    field_name: &str,
    incoming_hlc: &str,
) -> MiaoResult<bool> {
    Ok(current_field_hlc(conn, entity_type, entity_id, field_name)?
        .is_none_or(|cur| HlcTimestamp::compare_canonical(incoming_hlc, &cur) == Ordering::Greater))
}

fn write_claim_field(
    conn: &Connection,
    entity_type: &str,
    entity_id: &str,
    field_name: &str,
    incoming_hlc: &str,
) -> MiaoResult<()> {
    conn.prepare_cached(
        "INSERT INTO sync_field_hlc (entity_type, entity_id, field_name, hlc_ts) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(entity_type, entity_id, field_name) DO UPDATE SET hlc_ts = excluded.hlc_ts",
    )?
    .execute(params![entity_type, entity_id, field_name, incoming_hlc])?;
    Ok(())
}

fn claim_field(
    conn: &Connection,
    entity_type: &str,
    entity_id: &str,
    field_name: &str,
    incoming_hlc: &str,
) -> MiaoResult<bool> {
    if !can_claim_field(conn, entity_type, entity_id, field_name, incoming_hlc)? {
        return Ok(false);
    }
    write_claim_field(conn, entity_type, entity_id, field_name, incoming_hlc)?;
    Ok(true)
}

fn has_entity_hlc(conn: &Connection, entity_type: &str, entity_id: &str, field_name: &str) -> MiaoResult<bool> {
    Ok(current_field_hlc(conn, entity_type, entity_id, field_name)?.is_some())
}

fn row_exists(conn: &Connection, table: EntityTable, id: &str) -> MiaoResult<bool> {
    let sql = match table {
        EntityTable::Assets => "SELECT 1 FROM assets WHERE id = ?1",
        EntityTable::Folders => "SELECT 1 FROM folders WHERE id = ?1",
        EntityTable::Boards => "SELECT 1 FROM boards WHERE id = ?1",
        EntityTable::BoardNodes => "SELECT 1 FROM board_nodes WHERE id = ?1",
        EntityTable::Stacks => "SELECT 1 FROM asset_stacks WHERE id = ?1",
        EntityTable::ReferencePacks => "SELECT 1 FROM reference_packs WHERE id = ?1",
    };
    Ok(conn.prepare_cached(sql)?.query_row(params![id], |r| r.get::<_, i64>(0)).optional()?.is_some())
}

/// 校验必填外键父实体：存在返回 `None`；曾同步过（已删）返回 `Some(Skipped)`；否则 `Some(Deferred)`。
fn require_parent(
    conn: &Connection,
    table: EntityTable,
    etype: &str,
    field: &str,
    id: &str,
) -> MiaoResult<Option<ApplyOutcome>> {
    if row_exists(conn, table, id)? {
        Ok(None)
    } else if has_entity_hlc(conn, etype, id, field)? {
        Ok(Some(ApplyOutcome::Skipped))
    } else {
        Ok(Some(ApplyOutcome::Deferred))
    }
}

/// 解析可选外键引用：存在则保留；已删/因果墓碑则安全降级为 `None`；未到达则返回 `Err(Deferred)`。
#[allow(clippy::too_many_arguments)]
fn resolve_optional_fk(
    conn: &Connection,
    table: EntityTable,
    etype: &str,
    field: &str,
    raw: Option<&str>,
    incoming_hlc: &str,
    resolve_alias: bool,
    forbid_id: Option<&str>,
) -> MiaoResult<Result<Option<String>, ApplyOutcome>> {
    let Some(raw_id) = raw.filter(|s| !s.is_empty()) else {
        return Ok(Ok(None));
    };
    let pid = if resolve_alias { resolve_canonical_id(conn, etype, raw_id)? } else { raw_id.to_string() };
    if pid.is_empty() || forbid_id == Some(pid.as_str()) {
        return Ok(Ok(None));
    }
    if row_exists(conn, table, &pid)? {
        Ok(Ok(Some(pid)))
    } else if is_superseded_by_tombstone(conn, etype, &pid, incoming_hlc)?
        || has_entity_hlc(conn, etype, &pid, field)?
    {
        Ok(Ok(None))
    } else {
        Ok(Err(ApplyOutcome::Deferred))
    }
}

fn finalize_delete(
    conn: &Connection,
    etype: &str,
    raw_id: &str,
    target_id: &str,
    field: &str,
    hlc: &str,
) -> MiaoResult<ApplyOutcome> {
    record_tombstone(conn, etype, target_id, hlc)?;
    if target_id != raw_id {
        record_tombstone(conn, etype, raw_id, hlc)?;
    }
    write_claim_field(conn, etype, target_id, field, hlc)?;
    Ok(ApplyOutcome::Applied)
}

fn refresh_asset_fts(conn: &Connection, asset_id: &str) -> MiaoResult<()> {
    // 复用 fts::refresh_for_assets，保留 asset_ai_metadata 中的 ocr_text 与 positive_prompt，避免同步合并抹除全文索引
    crate::db::fts::refresh_for_assets(conn, &[asset_id.to_string()])
}

fn mark_asset_fts_dirty(
    conn: &Connection,
    asset_id: &str,
    deferred_fts: Option<&mut HashSet<String>>,
) -> MiaoResult<()> {
    if let Some(dirty) = deferred_fts {
        dirty.insert(asset_id.to_string());
        Ok(())
    } else {
        refresh_asset_fts(conn, asset_id)
    }
}

struct AssetBaseRef<'a> {
    rel_path: &'a str,
    file_name: &'a str,
    ext: &'a str,
    file_size: i64,
    file_hash: &'a str,
    phash: Option<i64>,
    natural_width: i64,
    natural_height: i64,
    aspect_ratio: f64,
    color_mode: &'a str,
    bit_depth: i64,
    icc_profile: Option<&'a str>,
    hdr_type: &'a str,
    imported_at: i64,
    mtime_ms: i64,
}

fn update_asset_base(conn: &Connection, id: &str, a: &AssetBaseRef<'_>, ts: i64, hlc: &str) -> MiaoResult<()> {
    conn.prepare_cached(
        "UPDATE assets
         SET rel_path = ?2, file_name = ?3, ext = ?4, file_size = ?5,
             file_hash = CASE
                 WHEN ?6 != '' THEN ?6
                 WHEN file_size = ?5 AND mtime_ms = ?15 AND file_hash != '' THEN file_hash
                 ELSE ?6
             END,
             phash = COALESCE(?7, phash),
             natural_width = CASE
                 WHEN ?8 > 0 THEN ?8
                 WHEN file_size = ?5 AND mtime_ms = ?15 AND natural_width > 0 THEN natural_width
                 ELSE ?8
             END,
             natural_height = CASE
                 WHEN ?9 > 0 THEN ?9
                 WHEN file_size = ?5 AND mtime_ms = ?15 AND natural_height > 0 THEN natural_height
                 ELSE ?9
             END,
             aspect_ratio = CASE
                 WHEN ?8 > 0 AND ?9 > 0 THEN ?10
                 WHEN file_size = ?5 AND mtime_ms = ?15 AND natural_width > 0 AND natural_height > 0 THEN aspect_ratio
                 ELSE ?10
             END,
             color_mode = CASE
                 WHEN ?8 > 0 THEN ?11
                 WHEN file_size = ?5 AND mtime_ms = ?15 AND natural_width > 0 THEN color_mode
                 ELSE ?11
             END,
             bit_depth = CASE
                 WHEN ?8 > 0 THEN ?12
                 WHEN file_size = ?5 AND mtime_ms = ?15 AND natural_width > 0 THEN bit_depth
                 ELSE ?12
             END,
             icc_profile = COALESCE(?13, icc_profile),
             hdr_type = CASE WHEN ?14 != 'none' THEN ?14 ELSE hdr_type END,
             mtime_ms = ?15, is_offline = 0, updated_at = ?16, hlc_ts = ?17
         WHERE id = ?1",
    )?
    .execute(params![
        id, a.rel_path, a.file_name, a.ext, a.file_size, a.file_hash, a.phash,
        a.natural_width, a.natural_height, a.aspect_ratio, a.color_mode, a.bit_depth,
        a.icc_profile, a.hdr_type, a.mtime_ms, ts, hlc,
    ])?;
    Ok(())
}

fn folder_would_cycle(
    conn: &Connection,
    folder_id: &str,
    candidate_parent_id: &str,
) -> MiaoResult<bool> {
    if candidate_parent_id == folder_id {
        return Ok(true);
    }
    let mut cur = Some(candidate_parent_id.to_string());
    let mut visited = HashSet::new();
    while let Some(pid) = cur {
        if pid == folder_id || !visited.insert(pid.clone()) {
            return Ok(true);
        }
        cur = conn
            .prepare_cached("SELECT parent_id FROM folders WHERE id = ?1")?
            .query_row(params![pid], |r| r.get::<_, Option<String>>(0))
            .optional()?
            .flatten();
    }
    Ok(false)
}

fn is_valid_root_folder_path(p: &str) -> bool {
    let Some(inner) = p.strip_prefix('/').and_then(|s| s.strip_suffix('/')) else {
        return false;
    };
    !inner.is_empty() && !inner.contains('/')
}

fn compute_effective_folder_path(
    conn: &Connection,
    folder_id: &str,
    requested_parent: Option<&str>,
    effective_parent: Option<&str>,
    requested_path: &str,
) -> MiaoResult<String> {
    match effective_parent {
        Some(pid) => {
            let parent_raw = conn
                .prepare_cached("SELECT path FROM folders WHERE id = ?1")?
                .query_row(params![pid], |r| r.get::<_, String>(0))
                .optional()?
                .unwrap_or_else(|| "/".to_string());
            let parent_prefix = if parent_raw.ends_with('/') {
                parent_raw
            } else {
                format!("{parent_raw}/")
            };
            if let Some(rest) = requested_path.strip_prefix(&parent_prefix) {
                if let Some(leaf) = rest.strip_suffix('/') {
                    if !leaf.is_empty() && !leaf.contains('/') {
                        return Ok(requested_path.to_string());
                    }
                }
            }
            Ok(format!("{parent_prefix}{folder_id}/"))
        }
        None => {
            if requested_parent.is_some_and(|p| !p.is_empty())
                || !is_valid_root_folder_path(requested_path)
            {
                Ok(format!("/{folder_id}/"))
            } else {
                Ok(requested_path.to_string())
            }
        }
    }
}

/// 沿 `parent_id` 树广度优先重写全部后代文件夹的物化 `path` 前缀（防环保护）。
fn rewrite_descendant_folder_paths(
    conn: &Connection,
    root_folder_id: &str,
    old_root_path: Option<&str>,
    new_root_path: &str,
    ts: i64,
) -> MiaoResult<()> {
    let mut queue = VecDeque::new();
    let mut visited = HashSet::new();
    visited.insert(root_folder_id.to_string());
    let norm_old = old_root_path.map(|s| {
        if s.ends_with('/') { s.to_string() } else { format!("{s}/") }
    });
    let norm_new = if new_root_path.ends_with('/') {
        new_root_path.to_string()
    } else {
        format!("{new_root_path}/")
    };
    queue.push_back((root_folder_id.to_string(), norm_old, norm_new));

    while let Some((pid, old_parent_prefix, new_parent_prefix)) = queue.pop_front() {
        let children: Vec<(String, String)> = {
            let mut stmt = conn.prepare_cached("SELECT id, path FROM folders WHERE parent_id = ?1")?;
            let rows = stmt.query_map(params![&pid], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };
        for (cid, cur_path) in children {
            if !visited.insert(cid.clone()) {
                continue;
            }
            let next_path = old_parent_prefix
                .as_deref()
                .and_then(|op| cur_path.strip_prefix(op))
                .filter(|rest| !rest.is_empty() && !rest.starts_with('/'))
                .map(|rest| {
                    let norm = if rest.ends_with('/') {
                        rest.to_string()
                    } else {
                        format!("{rest}/")
                    };
                    format!("{new_parent_prefix}{norm}")
                })
                .unwrap_or_else(|| format!("{new_parent_prefix}{cid}/"));
            if next_path != cur_path {
                conn.prepare_cached("UPDATE folders SET path = ?2, updated_at = ?3 WHERE id = ?1")?
                    .execute(params![&cid, &next_path, ts])?;
            }
            let next_old = if cur_path.ends_with('/') {
                cur_path
            } else {
                format!("{cur_path}/")
            };
            queue.push_back((cid, Some(next_old), next_path));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn upsert_folder_row(
    conn: &Connection,
    id: &str,
    parent_id: Option<&str>,
    name: &str,
    path: &str,
    sort_order: &str,
    color: Option<&str>,
    icon: Option<&str>,
    ts: i64,
    hlc: &str,
) -> MiaoResult<()> {
    conn.prepare_cached(
        "INSERT INTO folders (id, parent_id, name, path, sort_order, color, icon, created_at, updated_at, hlc_ts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9)
         ON CONFLICT(id) DO UPDATE SET
           parent_id = excluded.parent_id, name = excluded.name, path = excluded.path,
           sort_order = excluded.sort_order, color = excluded.color, icon = excluded.icon,
           updated_at = excluded.updated_at, hlc_ts = excluded.hlc_ts",
    )?
    .execute(params![id, parent_id, name, path, sort_order, color, icon, ts, hlc])?;
    Ok(())
}

/// 将单条远端 OpLog 合并到本地 SQLite。
pub fn apply_op(conn: &Connection, managed_root_id: &str, op: &OpEntry) -> MiaoResult<bool> {
    Ok(apply_op_outcome(conn, managed_root_id, op)? == ApplyOutcome::Applied)
}

/// 将单条远端 OpLog 合并到本地 SQLite，区分 `Applied` / `Skipped` / `Deferred`。
#[derive(Default)]
struct DeferredStackRepairs {
    shrunk: HashSet<String>,
    cover_only: HashSet<String>,
}

pub fn apply_op_outcome(
    conn: &Connection,
    managed_root_id: &str,
    op: &OpEntry,
) -> MiaoResult<ApplyOutcome> {
    apply_op_outcome_inner(conn, managed_root_id, op, None, None)
}

fn apply_op_outcome_inner(
    conn: &Connection,
    managed_root_id: &str,
    op: &OpEntry,
    mut deferred_fts: Option<&mut HashSet<String>>,
    mut deferred_stacks: Option<&mut DeferredStackRepairs>,
) -> MiaoResult<ApplyOutcome> {
    let ts = system_now_ms() as i64;
    match &op.kind {
        OpKind::AssetUpsert {
            id, rel_path, file_name, ext, file_size, file_hash, phash,
            natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
            icc_profile, hdr_type, imported_at, mtime_ms,
        } => {
            super::validate_safe_rel_path(rel_path)?;
            let target_id = resolve_canonical_id(conn, "asset", id)?;
            if is_superseded_by_tombstone(conn, "asset", &target_id, &op.hlc)?
                || is_superseded_by_tombstone(conn, "asset", id, &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            if !can_claim_field(conn, "asset", &target_id, "__base", &op.hlc)? {
                return Ok(ApplyOutcome::Skipped);
            }
            let base = AssetBaseRef {
                rel_path, file_name, ext, file_size: *file_size, file_hash, phash: *phash,
                natural_width: *natural_width, natural_height: *natural_height,
                aspect_ratio: *aspect_ratio, color_mode, bit_depth: *bit_depth,
                icc_profile: icc_profile.as_deref(), hdr_type,
                imported_at: *imported_at, mtime_ms: *mtime_ms,
            };

            if row_exists(conn, EntityTable::Assets, &target_id)? {
                // 防止远端改名/搬迁/路径互换时撞上其他行的 UNIQUE(root_id, rel_path) 导致批次同步永久卡死
                let conflict: Option<(String, String)> = conn
                    .query_row(
                        "SELECT id, file_hash FROM assets WHERE root_id = ?1 AND rel_path = ?2 AND id != ?3",
                        params![managed_root_id, rel_path, &target_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                if let Some((other_id, other_hash)) = conflict {
                    let other_unsynced = !has_entity_hlc(conn, "asset", &other_id, "__base")?;
                    let same_content_newer = !file_hash.is_empty()
                        && other_hash == *file_hash
                        && can_claim_field(conn, "asset", &other_id, "__base", &op.hlc)?;
                    if other_unsynced || same_content_newer {
                        merge_asset_relations_into_existing(conn, &other_id, &target_id)?;
                        record_id_alias(conn, "asset", &other_id, &target_id)?;
                    } else {
                        // 不同内容文件（如双文件互换路径）：先让出目标路径，等待对方后续 Upsert/Delete 收敛
                        conn.execute(
                            "UPDATE assets SET rel_path = ?2, updated_at = ?3 WHERE id = ?1",
                            params![&other_id, format!("__sync_parked__{other_id}"), ts],
                        )?;
                    }
                }
                update_asset_base(conn, &target_id, &base, ts, &op.hlc)?;
                clear_tombstone(conn, "asset", &target_id)?;
                if id != &target_id {
                    clear_tombstone(conn, "asset", id)?;
                }
                write_claim_field(conn, "asset", &target_id, "__base", &op.hlc)?;
                mark_asset_fts_dirty(conn, &target_id, deferred_fts)?;
                return Ok(ApplyOutcome::Applied);
            }

            let dup_by_path: Option<String> = conn
                .query_row(
                    "SELECT id FROM assets WHERE root_id = ?1 AND rel_path = ?2 AND id != ?3",
                    params![managed_root_id, rel_path, &target_id],
                    |r| r.get(0),
                )
                .optional()?;

            if let Some(old_id) = dup_by_path {
                if should_migrate_dup(conn, "asset", "__base", &old_id, &target_id)? {
                    let incoming_fresher = can_claim_field(conn, "asset", &old_id, "__base", &op.hlc)?;
                    let preserved = current_field_hlc(conn, "asset", &old_id, "__base")?;
                    let winning_hlc = if incoming_fresher {
                        op.hlc.as_str()
                    } else {
                        preserved.as_deref().unwrap_or(op.hlc.as_str())
                    };
                    migrate_asset_by_path(conn, managed_root_id, &old_id, &target_id, &base, ts, winning_hlc)?;
                    record_id_alias(conn, "asset", &old_id, &target_id)?;
                    clear_tombstone(conn, "asset", &target_id)?;
                    write_claim_field(conn, "asset", &target_id, "__base", winning_hlc)?;
                    if let Some(dirty) = deferred_fts.as_deref_mut() {
                        dirty.remove(&old_id);
                    }
                    mark_asset_fts_dirty(conn, &target_id, deferred_fts)?;
                } else {
                    record_id_alias(conn, "asset", &target_id, &old_id)?;
                    if !can_claim_field(conn, "asset", &old_id, "__base", &op.hlc)? {
                        return Ok(ApplyOutcome::Skipped);
                    }
                    update_asset_base(conn, &old_id, &base, ts, &op.hlc)?;
                    clear_tombstone(conn, "asset", &old_id)?;
                    write_claim_field(conn, "asset", &old_id, "__base", &op.hlc)?;
                    mark_asset_fts_dirty(conn, &old_id, deferred_fts)?;
                }
                return Ok(ApplyOutcome::Applied);
            }

            conn.prepare_cached(
                "INSERT INTO assets
                   (id, root_id, rel_path, file_name, ext, file_size, file_hash, phash,
                    natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                    icc_profile, hdr_type,
                    rating, note, source_url, is_offline, is_trashed, imported_at, mtime_ms, updated_at, hlc_ts)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,0,'','',0,0,?16,?17,?18,?19)",
            )?
            .execute(params![
                &target_id, managed_root_id, rel_path, file_name, ext, file_size, file_hash, phash,
                natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                icc_profile, hdr_type, imported_at, mtime_ms, ts, op.hlc,
            ])?;
            clear_tombstone(conn, "asset", &target_id)?;
            if id != &target_id {
                clear_tombstone(conn, "asset", id)?;
            }
            write_claim_field(conn, "asset", &target_id, "__base", &op.hlc)?;
            mark_asset_fts_dirty(conn, &target_id, deferred_fts)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::AssetDelete { id } => {
            let target_id = resolve_canonical_id(conn, "asset", id)?;
            if is_superseded_by_tombstone(conn, "asset", &target_id, &op.hlc)?
                || !can_claim_field(conn, "asset", &target_id, "__base", &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            if let Some(dirty) = deferred_fts.as_deref_mut() {
                dirty.remove(&target_id);
            }
            let affected_stacks = crate::db::stacks::collect_stack_ids_for_assets(
                conn,
                std::slice::from_ref(&target_id),
            )?;
            let _ = crate::db::fts::delete_row(conn, &target_id);
            conn.execute("DELETE FROM assets WHERE id = ?1", params![&target_id])?;
            crate::db::stacks::repair_stacks(conn, &affected_stacks, ts)?;
            crate::color::index::invalidate_conn(conn);
            crate::vector::index::invalidate_conn(conn);
            finalize_delete(conn, "asset", id, &target_id, "__base", &op.hlc)
        }

        OpKind::AssetSetField { asset_id, change } => {
            let target_id = resolve_canonical_id(conn, "asset", asset_id)?;
            let field_key = asset_field_key(change);
            if is_superseded_by_tombstone(conn, "asset", &target_id, &op.hlc)?
                || !can_claim_field(conn, "asset", &target_id, field_key, &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            if let Some(out) = require_parent(conn, EntityTable::Assets, "asset", "__base", &target_id)? {
                return Ok(out);
            }
            match change {
                AssetFieldValue::Rating(r) => {
                    conn.prepare_cached("UPDATE assets SET rating = ?2, updated_at = ?3, hlc_ts = ?4 WHERE id = ?1")?
                        .execute(params![&target_id, (*r).clamp(0, 5), ts, op.hlc])?;
                }
                AssetFieldValue::Note(note) => {
                    conn.prepare_cached("UPDATE assets SET note = ?2, updated_at = ?3, hlc_ts = ?4 WHERE id = ?1")?
                        .execute(params![&target_id, note, ts, op.hlc])?;
                    mark_asset_fts_dirty(conn, &target_id, deferred_fts)?;
                }
                AssetFieldValue::SourceUrl(url) => {
                    conn.prepare_cached("UPDATE assets SET source_url = ?2, updated_at = ?3, hlc_ts = ?4 WHERE id = ?1")?
                        .execute(params![&target_id, url, ts, op.hlc])?;
                }
                AssetFieldValue::Trashed { is_trashed, trashed_at } => {
                    let norm_at = is_trashed.then(|| trashed_at.unwrap_or(ts));
                    conn.prepare_cached(
                        "UPDATE assets SET is_trashed = ?2, trashed_at = ?3, updated_at = ?4, hlc_ts = ?5 WHERE id = ?1",
                    )?
                    .execute(params![&target_id, i64::from(*is_trashed), norm_at, ts, op.hlc])?;
                    let affected_stacks = crate::db::stacks::collect_stack_ids_for_assets(
                        conn,
                        std::slice::from_ref(&target_id),
                    )?;
                    if *is_trashed {
                        crate::db::stacks::repair_stacks(conn, &affected_stacks, ts)?;
                    } else {
                        crate::db::stacks::repair_stacks_if_cover_invalid(
                            conn,
                            &affected_stacks,
                            ts,
                        )?;
                    }
                    crate::vector::index::invalidate_conn(conn);
                }
            }
            write_claim_field(conn, "asset", &target_id, field_key, &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::AssetTagSet { asset_id, tag_name, present } => {
            let target_id = resolve_canonical_id(conn, "asset", asset_id)?;
            let norm = tag_name.trim().to_lowercase();
            let field_key = format!("tag:{norm}");
            if norm.is_empty()
                || is_superseded_by_tombstone(conn, "asset", &target_id, &op.hlc)?
                || !can_claim_field(conn, "asset", &target_id, &field_key, &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            if let Some(out) = require_parent(conn, EntityTable::Assets, "asset", "__base", &target_id)? {
                return Ok(out);
            }
            let tag_id = crate::db::tags::find_or_create(conn, tag_name)?;
            if *present {
                conn.prepare_cached("INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1, ?2, ?3)")?
                    .execute(params![&target_id, tag_id, ts])?;
            } else {
                conn.prepare_cached("DELETE FROM asset_tags WHERE asset_id = ?1 AND tag_id = ?2")?
                    .execute(params![&target_id, tag_id])?;
            }
            write_claim_field(conn, "asset", &target_id, &field_key, &op.hlc)?;
            mark_asset_fts_dirty(conn, &target_id, deferred_fts)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::FolderUpsert { id, parent_id, name, path, sort_order, color, icon } => {
            let target_id = resolve_canonical_id(conn, "folder", id)?;
            if is_superseded_by_tombstone(conn, "folder", &target_id, &op.hlc)?
                || is_superseded_by_tombstone(conn, "folder", id, &op.hlc)?
                || !can_claim_field(conn, "folder", &target_id, "__row", &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            let mut effective_parent = match resolve_optional_fk(
                conn, EntityTable::Folders, "folder", "__row", parent_id.as_deref(), &op.hlc, true, Some(&target_id),
            )? {
                Ok(p) => p,
                Err(out) => return Ok(out),
            };
            if let Some(ref pid) = effective_parent {
                if folder_would_cycle(conn, &target_id, pid)? {
                    effective_parent = None;
                }
            }
            let mut effective_path = compute_effective_folder_path(
                conn,
                &target_id,
                parent_id.as_deref(),
                effective_parent.as_deref(),
                path,
            )?;

            // 先按物化 path 查重，再对尚未落库的新文件夹按同级逻辑同名 (parent_id, lower(name)) 去重合流
            let target_exists = row_exists(conn, EntityTable::Folders, &target_id)?;
            let dup_by_path: Option<(String, String)> = conn
                .query_row(
                    "SELECT id, path FROM folders WHERE path = ?1 AND id != ?2",
                    params![&effective_path, &target_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .or_else(|| {
                    if target_exists {
                        return None;
                    }
                    conn.query_row(
                        "SELECT id, path FROM folders WHERE parent_id IS ?1 AND lower(name) = lower(?2) AND id != ?3 LIMIT 1",
                        params![effective_parent.as_deref(), name, &target_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .ok()
                    .flatten()
                });
            if let Some((old_id, old_path)) = dup_by_path {
                if should_migrate_dup(conn, "folder", "__row", &old_id, &target_id)? {
                    if let Some(ref pid) = effective_parent {
                        if folder_would_cycle(conn, &old_id, pid)? {
                            effective_parent = None;
                            effective_path = compute_effective_folder_path(
                                conn,
                                &target_id,
                                Some("__cycle_broken__"),
                                None,
                                path,
                            )?;
                        }
                    }
                    conn.execute("UPDATE folders SET path = ?2 WHERE id = ?1", params![&old_id, format!("/__merge_tmp__{old_id}")])?;
                    upsert_folder_row(conn, &target_id, effective_parent.as_deref(), name, &effective_path, sort_order, color.as_deref(), icon.as_deref(), ts, &op.hlc)?;
                    conn.execute("UPDATE folders SET parent_id = ?1 WHERE parent_id = ?2", params![&target_id, &old_id])?;
                    conn.execute(
                        "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at)
                         SELECT asset_id, ?1, added_at FROM asset_folders WHERE folder_id = ?2",
                        params![&target_id, &old_id],
                    )?;
                    conn.execute("UPDATE boards SET folder_id = ?1 WHERE folder_id = ?2", params![&target_id, &old_id])?;
                    conn.execute(
                        "INSERT INTO sync_field_hlc (entity_type, entity_id, field_name, hlc_ts)
                         SELECT entity_type, entity_id, ?1, hlc_ts FROM sync_field_hlc
                         WHERE entity_type = 'asset' AND field_name = ?2
                         ON CONFLICT(entity_type, entity_id, field_name) DO UPDATE SET
                           hlc_ts = CASE WHEN excluded.hlc_ts > sync_field_hlc.hlc_ts THEN excluded.hlc_ts ELSE sync_field_hlc.hlc_ts END",
                        params![format!("folder:{target_id}"), format!("folder:{old_id}")],
                    )?;
                    conn.execute("DELETE FROM folders WHERE id = ?1", params![&old_id])?;
                    rewrite_descendant_folder_paths(conn, &target_id, Some(&old_path), &effective_path, ts)?;
                    record_id_alias(conn, "folder", &old_id, &target_id)?;
                    clear_tombstone(conn, "folder", &target_id)?;
                    write_claim_field(conn, "folder", &target_id, "__row", &op.hlc)?;
                } else {
                    record_id_alias(conn, "folder", &target_id, &old_id)?;
                    if !can_claim_field(conn, "folder", &old_id, "__row", &op.hlc)? {
                        return Ok(ApplyOutcome::Skipped);
                    }
                    let mut old_effective_parent = effective_parent;
                    if let Some(ref pid) = old_effective_parent {
                        if folder_would_cycle(conn, &old_id, pid)? {
                            old_effective_parent = None;
                        }
                    }
                    let new_old_path = compute_effective_folder_path(
                        conn,
                        &old_id,
                        parent_id.as_deref(),
                        old_effective_parent.as_deref(),
                        &old_path,
                    )?;
                    conn.execute(
                        "UPDATE folders SET parent_id = ?2, name = ?3, path = ?4, sort_order = ?5, color = ?6, icon = ?7, updated_at = ?8, hlc_ts = ?9 WHERE id = ?1",
                        params![&old_id, old_effective_parent.as_deref(), name, &new_old_path, sort_order, color, icon, ts, op.hlc],
                    )?;
                    if new_old_path != old_path {
                        rewrite_descendant_folder_paths(conn, &old_id, Some(&old_path), &new_old_path, ts)?;
                    }
                    clear_tombstone(conn, "folder", &old_id)?;
                    write_claim_field(conn, "folder", &old_id, "__row", &op.hlc)?;
                }
                return Ok(ApplyOutcome::Applied);
            }

            let prev_path: Option<String> = conn
                .query_row("SELECT path FROM folders WHERE id = ?1", params![&target_id], |r| r.get(0))
                .optional()?;
            upsert_folder_row(conn, &target_id, effective_parent.as_deref(), name, &effective_path, sort_order, color.as_deref(), icon.as_deref(), ts, &op.hlc)?;
            if prev_path.as_deref() != Some(effective_path.as_str()) {
                rewrite_descendant_folder_paths(conn, &target_id, prev_path.as_deref(), &effective_path, ts)?;
            }
            clear_tombstone(conn, "folder", &target_id)?;
            if id != &target_id {
                clear_tombstone(conn, "folder", id)?;
            }
            write_claim_field(conn, "folder", &target_id, "__row", &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::FolderDelete { id } => {
            let target_id = resolve_canonical_id(conn, "folder", id)?;
            if is_superseded_by_tombstone(conn, "folder", &target_id, &op.hlc)?
                || !can_claim_field(conn, "folder", &target_id, "__row", &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            conn.execute("DELETE FROM folders WHERE id = ?1", params![&target_id])?;
            finalize_delete(conn, "folder", id, &target_id, "__row", &op.hlc)
        }

        OpKind::AssetFolderSet { asset_id, folder_id, present } => {
            let target_asset = resolve_canonical_id(conn, "asset", asset_id)?;
            let target_folder = resolve_canonical_id(conn, "folder", folder_id)?;
            let field_key = format!("folder:{target_folder}");
            if is_superseded_by_tombstone(conn, "asset", &target_asset, &op.hlc)?
                || is_superseded_by_tombstone(conn, "folder", &target_folder, &op.hlc)?
                || !can_claim_field(conn, "asset", &target_asset, &field_key, &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            if *present {
                let a_miss = require_parent(conn, EntityTable::Assets, "asset", "__base", &target_asset)?;
                let f_miss = require_parent(conn, EntityTable::Folders, "folder", "__row", &target_folder)?;
                if a_miss == Some(ApplyOutcome::Skipped) || f_miss == Some(ApplyOutcome::Skipped) {
                    return Ok(ApplyOutcome::Skipped);
                }
                if a_miss.is_some() || f_miss.is_some() {
                    return Ok(ApplyOutcome::Deferred);
                }
                conn.prepare_cached("INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)")?
                    .execute(params![&target_asset, &target_folder, ts])?;
            } else {
                conn.prepare_cached("DELETE FROM asset_folders WHERE asset_id = ?1 AND folder_id = ?2")?
                    .execute(params![&target_asset, &target_folder])?;
            }
            write_claim_field(conn, "asset", &target_asset, &field_key, &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::BoardUpsert { id, name, folder_id, viewport_x, viewport_y, viewport_zoom, bg_style } => {
            if is_superseded_by_tombstone(conn, "board", id, &op.hlc)?
                || !can_claim_field(conn, "board", id, "__row", &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            let effective_folder = match resolve_optional_fk(
                conn, EntityTable::Folders, "folder", "__row", folder_id.as_deref(), &op.hlc, true, None,
            )? {
                Ok(f) => f,
                Err(out) => return Ok(out),
            };
            conn.prepare_cached(
                "INSERT INTO boards (id, name, folder_id, viewport_x, viewport_y, viewport_zoom, bg_style, created_at, updated_at, hlc_ts)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET
                   name = excluded.name, folder_id = excluded.folder_id,
                   viewport_x = excluded.viewport_x, viewport_y = excluded.viewport_y,
                   viewport_zoom = excluded.viewport_zoom, bg_style = excluded.bg_style,
                   updated_at = excluded.updated_at, hlc_ts = excluded.hlc_ts",
            )?
            .execute(params![id, name, effective_folder.as_deref(), viewport_x, viewport_y, viewport_zoom, bg_style, ts, op.hlc])?;
            clear_tombstone(conn, "board", id)?;
            write_claim_field(conn, "board", id, "__row", &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::BoardDelete { id } => {
            if is_superseded_by_tombstone(conn, "board", id, &op.hlc)?
                || !can_claim_field(conn, "board", id, "__row", &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            let _ = crate::board::fts::delete_board_fts(conn, id);
            conn.execute("DELETE FROM boards WHERE id = ?1", params![id])?;
            finalize_delete(conn, "board", id, id, "__row", &op.hlc)
        }

        OpKind::BoardNodeUpsert {
            id, board_id, parent_id, node_type, asset_id, x, y, width, height, rotation, z_index, props_json,
        } => {
            if is_superseded_by_tombstone(conn, "board_node", id, &op.hlc)?
                || is_superseded_by_tombstone(conn, "board", board_id, &op.hlc)?
                || !can_claim_field(conn, "board_node", id, "__row", &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            if let Some(out) = require_parent(conn, EntityTable::Boards, "board", "__row", board_id)? {
                return Ok(out);
            }
            let effective_parent = match resolve_optional_fk(
                conn, EntityTable::BoardNodes, "board_node", "__row", parent_id.as_deref(), &op.hlc, false, None,
            )? {
                Ok(Some(pid)) => crate::board::patch::validate_parent(conn, board_id, id, &pid).ok().map(|()| pid),
                Ok(None) => None,
                Err(out) => return Ok(out),
            };
            let effective_asset = match resolve_optional_fk(
                conn, EntityTable::Assets, "asset", "__base", asset_id.as_deref(), &op.hlc, true, None,
            )? {
                Ok(a) => a,
                Err(out) => return Ok(out),
            };
            let parsed_type = BoardNodeType::parse(node_type)?;
            conn.prepare_cached(
                "INSERT INTO board_nodes
                   (id, board_id, parent_id, type, asset_id, x, y, width, height, rotation, z_index, props_json, updated_at, hlc_ts)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
                 ON CONFLICT(id) DO UPDATE SET
                   parent_id = excluded.parent_id, asset_id = excluded.asset_id,
                   x = excluded.x, y = excluded.y, width = excluded.width, height = excluded.height,
                   rotation = excluded.rotation, z_index = excluded.z_index,
                   props_json = excluded.props_json, updated_at = excluded.updated_at, hlc_ts = excluded.hlc_ts",
            )?
            .execute(params![
                id, board_id, effective_parent.as_deref(), node_type, effective_asset.as_deref(),
                x, y, width, height, rotation, z_index, props_json, ts, op.hlc,
            ])?;
            clear_tombstone(conn, "board_node", id)?;
            write_claim_field(conn, "board_node", id, "__row", &op.hlc)?;
            crate::board::fts::sync_node_fts(conn, board_id, id, parsed_type, props_json)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::BoardNodeDelete { board_id, node_id } => {
            if is_superseded_by_tombstone(conn, "board_node", node_id, &op.hlc)?
                || !can_claim_field(conn, "board_node", node_id, "__row", &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            crate::board::fts::delete_node_fts_in_board(conn, board_id, node_id)?;
            conn.execute("DELETE FROM board_nodes WHERE board_id = ?1 AND id = ?2", params![board_id, node_id])?;
            finalize_delete(conn, "board_node", node_id, node_id, "__row", &op.hlc)
        }

        OpKind::AnnotationUpsert { id, asset_id, x_norm, y_norm, content, color } => {
            let target_asset = resolve_canonical_id(conn, "asset", asset_id)?;
            if is_superseded_by_tombstone(conn, "annotation", id, &op.hlc)?
                || is_superseded_by_tombstone(conn, "asset", &target_asset, &op.hlc)?
                || !can_claim_field(conn, "annotation", id, "__row", &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            if let Some(out) = require_parent(conn, EntityTable::Assets, "asset", "__base", &target_asset)? {
                return Ok(out);
            }
            let x = if x_norm.is_finite() { x_norm.clamp(0.0, 1.0) } else { 0.5 };
            let y = if y_norm.is_finite() { y_norm.clamp(0.0, 1.0) } else { 0.5 };
            conn.prepare_cached(
                "INSERT INTO asset_annotations (id, asset_id, x_norm, y_norm, content, color, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
                 ON CONFLICT(id) DO UPDATE SET
                   x_norm = excluded.x_norm, y_norm = excluded.y_norm,
                   content = excluded.content, color = excluded.color, updated_at = excluded.updated_at",
            )?
            .execute(params![id, &target_asset, x, y, content, color, ts])?;
            clear_tombstone(conn, "annotation", id)?;
            write_claim_field(conn, "annotation", id, "__row", &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::AnnotationDelete { id, .. } => {
            if is_superseded_by_tombstone(conn, "annotation", id, &op.hlc)?
                || !can_claim_field(conn, "annotation", id, "__row", &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            conn.execute("DELETE FROM asset_annotations WHERE id = ?1", params![id])?;
            finalize_delete(conn, "annotation", id, id, "__row", &op.hlc)
        }

        OpKind::PluginMetaSet { asset_id, plugin_id, meta_key, present, meta_value, num_value } => {
            let target_asset = resolve_canonical_id(conn, "asset", asset_id)?;
            let field_key = format!("{plugin_id}\x1f{meta_key}");
            if is_superseded_by_tombstone(conn, "asset", &target_asset, &op.hlc)?
                || !can_claim_field(conn, "plugin_meta", &target_asset, &field_key, &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            if *present {
                if let Some(out) = require_parent(conn, EntityTable::Assets, "asset", "__base", &target_asset)? {
                    return Ok(out);
                }
                conn.prepare_cached(
                    "INSERT INTO plugin_asset_meta (asset_id, plugin_id, meta_key, meta_value, num_value, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(asset_id, plugin_id, meta_key) DO UPDATE SET
                       meta_value = excluded.meta_value, num_value = excluded.num_value, updated_at = excluded.updated_at",
                )?
                .execute(params![&target_asset, plugin_id, meta_key, meta_value, num_value, ts])?;
            } else {
                conn.prepare_cached(
                    "DELETE FROM plugin_asset_meta WHERE asset_id = ?1 AND plugin_id = ?2 AND meta_key = ?3",
                )?
                .execute(params![&target_asset, plugin_id, meta_key])?;
            }
            write_claim_field(conn, "plugin_meta", &target_asset, &field_key, &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::TagMetaSet { tag_name, color, group_name } => {
            let norm = tag_name.trim().to_lowercase();
            if norm.is_empty() || !can_claim_field(conn, "tag_meta", &norm, "__meta", &op.hlc)? {
                return Ok(ApplyOutcome::Skipped);
            }
            let tag_id = crate::db::tags::find_or_create(conn, tag_name)?;
            conn.prepare_cached(
                "UPDATE tags SET color = ?2, group_name = ?3, updated_at = ?4 WHERE id = ?1",
            )?
            .execute(params![tag_id, color.as_deref(), group_name, ts])?;
            write_claim_field(conn, "tag_meta", &norm, "__meta", &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::AssetExifSet { asset_id, present, data } => {
            let target_asset = resolve_canonical_id(conn, "asset", asset_id)?;
            if is_superseded_by_tombstone(conn, "asset", &target_asset, &op.hlc)?
                || !can_claim_field(conn, "asset_exif", &target_asset, "__row", &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            if *present {
                if let Some(out) = require_parent(conn, EntityTable::Assets, "asset", "__base", &target_asset)? {
                    return Ok(out);
                }
                let Some(d) = data.as_deref() else {
                    return Ok(ApplyOutcome::Skipped);
                };
                conn.prepare_cached(
                    "INSERT INTO asset_exif_metadata (
                        asset_id, make, model, lens_make, lens_model, software, date_time_original,
                        exposure_time_s, exposure_label, f_number, iso, focal_length_mm, focal_length_35mm,
                        exposure_bias_ev, metering_mode, exposure_program, white_balance, flash,
                        color_space, orientation, artist, copyright, gps_lat, gps_lon, gps_alt,
                        raw_exif_json, parsed_hash, parser_version, updated_at
                     ) VALUES (
                        ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29
                     ) ON CONFLICT(asset_id) DO UPDATE SET
                        make = excluded.make, model = excluded.model, lens_make = excluded.lens_make,
                        lens_model = excluded.lens_model, software = excluded.software,
                        date_time_original = excluded.date_time_original,
                        exposure_time_s = excluded.exposure_time_s, exposure_label = excluded.exposure_label,
                        f_number = excluded.f_number, iso = excluded.iso,
                        focal_length_mm = excluded.focal_length_mm, focal_length_35mm = excluded.focal_length_35mm,
                        exposure_bias_ev = excluded.exposure_bias_ev, metering_mode = excluded.metering_mode,
                        exposure_program = excluded.exposure_program, white_balance = excluded.white_balance,
                        flash = excluded.flash, color_space = excluded.color_space,
                        orientation = excluded.orientation, artist = excluded.artist,
                        copyright = excluded.copyright, gps_lat = excluded.gps_lat,
                        gps_lon = excluded.gps_lon, gps_alt = excluded.gps_alt,
                        raw_exif_json = excluded.raw_exif_json, parsed_hash = excluded.parsed_hash,
                        parser_version = excluded.parser_version, updated_at = excluded.updated_at",
                )?
                .execute(params![
                    &target_asset, d.make, d.model, d.lens_make, d.lens_model, d.software, d.date_time_original,
                    d.exposure_time_s, d.exposure_label, d.f_number, d.iso, d.focal_length_mm, d.focal_length_35mm,
                    d.exposure_bias_ev, d.metering_mode, d.exposure_program, d.white_balance, d.flash,
                    d.color_space, d.orientation, d.artist, d.copyright, d.gps_lat, d.gps_lon, d.gps_alt,
                    d.raw_exif_json, d.parsed_hash, d.parser_version, ts,
                ])?;
            } else {
                conn.prepare_cached("DELETE FROM asset_exif_metadata WHERE asset_id = ?1")?
                    .execute(params![&target_asset])?;
            }
            write_claim_field(conn, "asset_exif", &target_asset, "__row", &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::AssetAiMetaSet { asset_id, present, data } => {
            let target_asset = resolve_canonical_id(conn, "asset", asset_id)?;
            if is_superseded_by_tombstone(conn, "asset", &target_asset, &op.hlc)?
                || !can_claim_field(conn, "asset_ai", &target_asset, "__row", &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            if *present {
                if let Some(out) = require_parent(conn, EntityTable::Assets, "asset", "__base", &target_asset)? {
                    return Ok(out);
                }
                let Some(d) = data.as_deref() else {
                    return Ok(ApplyOutcome::Skipped);
                };
                let prov = match d.provenance_type.as_str() {
                    "original_commercial" | "ai_generated" | "reference_only" | "unknown" => {
                        d.provenance_type.as_str()
                    }
                    _ => "unknown",
                };
                conn.prepare_cached(
                    "INSERT INTO asset_ai_metadata (
                        asset_id, generator, positive_prompt, negative_prompt, seed, sampler, steps,
                        cfg_scale, base_model, loras_json, raw_workflow_json, provenance_type, c2pa_json,
                        ocr_text, sharpness_score, scheduler, clip_skip, vae, model_hash,
                        extra_params_json, parsed_hash, parser_version, updated_at
                     ) VALUES (
                        ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23
                     ) ON CONFLICT(asset_id) DO UPDATE SET
                        generator = excluded.generator, positive_prompt = excluded.positive_prompt,
                        negative_prompt = excluded.negative_prompt, seed = excluded.seed,
                        sampler = excluded.sampler, steps = excluded.steps, cfg_scale = excluded.cfg_scale,
                        base_model = excluded.base_model, loras_json = excluded.loras_json,
                        raw_workflow_json = excluded.raw_workflow_json, provenance_type = excluded.provenance_type,
                        c2pa_json = excluded.c2pa_json, ocr_text = excluded.ocr_text,
                        sharpness_score = excluded.sharpness_score, scheduler = excluded.scheduler,
                        clip_skip = excluded.clip_skip, vae = excluded.vae, model_hash = excluded.model_hash,
                        extra_params_json = excluded.extra_params_json, parsed_hash = excluded.parsed_hash,
                        parser_version = excluded.parser_version, updated_at = excluded.updated_at",
                )?
                .execute(params![
                    &target_asset, d.generator, d.positive_prompt, d.negative_prompt, d.seed, d.sampler,
                    d.steps, d.cfg_scale, d.base_model, d.loras_json, d.raw_workflow_json, prov, d.c2pa_json,
                    d.ocr_text, d.sharpness_score, d.scheduler, d.clip_skip, d.vae, d.model_hash,
                    d.extra_params_json, d.parsed_hash, d.parser_version, ts,
                ])?;
                conn.prepare_cached("DELETE FROM asset_loras WHERE asset_id = ?1")?
                    .execute(params![&target_asset])?;
                let mut lstmt = conn.prepare_cached(
                    "INSERT OR REPLACE INTO asset_loras (asset_id, lora_name, weight) VALUES (?1, ?2, ?3)",
                )?;
                for lora in &d.loras {
                    if !lora.lora_name.trim().is_empty() {
                        lstmt.execute(params![&target_asset, lora.lora_name.trim(), lora.weight])?;
                    }
                }
            } else {
                conn.prepare_cached("DELETE FROM asset_ai_metadata WHERE asset_id = ?1")?
                    .execute(params![&target_asset])?;
                conn.prepare_cached("DELETE FROM asset_loras WHERE asset_id = ?1")?
                    .execute(params![&target_asset])?;
            }
            write_claim_field(conn, "asset_ai", &target_asset, "__row", &op.hlc)?;
            // 同步合并 OCR 与 AI 提示词后标记 FTS5 脏集（批内统一去重刷新）
            mark_asset_fts_dirty(conn, &target_asset, deferred_fts)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::StackUpsert { id, kind, title, cover_asset_id } => {
            if is_superseded_by_tombstone(conn, "stack", id, &op.hlc)?
                || !can_claim_field(conn, "stack", id, "__row", &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            let effective_cover = match resolve_optional_fk(
                conn, EntityTable::Assets, "asset", "__base", cover_asset_id.as_deref(), &op.hlc, true, None,
            )? {
                Ok(c) => c,
                Err(out) => return Ok(out),
            };
            let norm_kind = match kind.as_str() {
                "lineage" | "batch" | "manual" => kind.as_str(),
                _ => "manual",
            };
            conn.prepare_cached(
                "INSERT INTO asset_stacks (id, kind, title, cover_asset_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                 ON CONFLICT(id) DO UPDATE SET
                   kind = excluded.kind, title = excluded.title,
                   cover_asset_id = excluded.cover_asset_id, updated_at = excluded.updated_at",
            )?
            .execute(params![id, norm_kind, title, effective_cover.as_deref(), ts])?;
            clear_tombstone(conn, "stack", id)?;
            write_claim_field(conn, "stack", id, "__row", &op.hlc)?;
            if let Some(ds) = deferred_stacks.as_deref_mut() {
                ds.cover_only.insert(id.clone());
            } else {
                crate::db::stacks::repair_stack_cover_without_dissolve(conn, id, ts)?;
            }
            Ok(ApplyOutcome::Applied)
        }

        OpKind::StackDelete { id } => {
            if is_superseded_by_tombstone(conn, "stack", id, &op.hlc)?
                || !can_claim_field(conn, "stack", id, "__row", &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            conn.execute("DELETE FROM asset_stacks WHERE id = ?1", params![id])?;
            finalize_delete(conn, "stack", id, id, "__row", &op.hlc)
        }

        OpKind::StackItemSet { stack_id, asset_id, present, sort_order } => {
            let target_asset = resolve_canonical_id(conn, "asset", asset_id)?;
            if is_superseded_by_tombstone(conn, "stack", stack_id, &op.hlc)?
                || is_superseded_by_tombstone(conn, "asset", &target_asset, &op.hlc)?
                || !can_claim_field(conn, "stack_item", stack_id, &target_asset, &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            let prev_stack_id: Option<String> = conn
                .query_row(
                    "SELECT stack_id FROM asset_stack_items WHERE asset_id = ?1",
                    params![&target_asset],
                    |r| r.get(0),
                )
                .optional()?;
            if *present {
                let s_miss = require_parent(conn, EntityTable::Stacks, "stack", "__row", stack_id)?;
                let a_miss = require_parent(conn, EntityTable::Assets, "asset", "__base", &target_asset)?;
                if s_miss == Some(ApplyOutcome::Skipped) || a_miss == Some(ApplyOutcome::Skipped) {
                    return Ok(ApplyOutcome::Skipped);
                }
                if s_miss.is_some() || a_miss.is_some() {
                    return Ok(ApplyOutcome::Deferred);
                }
                conn.prepare_cached(
                    "INSERT INTO asset_stack_items (stack_id, asset_id, sort_order, added_at)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(asset_id) DO UPDATE SET
                       stack_id = excluded.stack_id, sort_order = excluded.sort_order",
                )?
                .execute(params![stack_id, &target_asset, sort_order, ts])?;
                if let Some(prev_sid) = prev_stack_id.as_deref().filter(|s| *s != stack_id) {
                    if let Some(ds) = deferred_stacks.as_deref_mut() {
                        ds.shrunk.insert(prev_sid.to_string());
                    } else {
                        crate::db::stacks::repair_or_dissolve_stack(conn, prev_sid, ts)?;
                    }
                }
                if let Some(ds) = deferred_stacks.as_deref_mut() {
                    ds.cover_only.insert(stack_id.clone());
                } else {
                    crate::db::stacks::repair_stack_cover_without_dissolve(conn, stack_id, ts)?;
                }
            } else {
                let deleted = conn
                    .prepare_cached(
                        "DELETE FROM asset_stack_items WHERE stack_id = ?1 AND asset_id = ?2",
                    )?
                    .execute(params![stack_id, &target_asset])?;
                if deleted > 0 {
                    if let Some(ds) = deferred_stacks.as_deref_mut() {
                        ds.shrunk.insert(stack_id.clone());
                    } else {
                        crate::db::stacks::repair_or_dissolve_stack(conn, stack_id, ts)?;
                    }
                }
            }
            write_claim_field(conn, "stack_item", stack_id, &target_asset, &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::SmartFolderUpsert { id, name, query_text, ast_json, sort_order } => {
            if is_superseded_by_tombstone(conn, "smart_folder", id, &op.hlc)?
                || !can_claim_field(conn, "smart_folder", id, "__row", &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            conn.prepare_cached(
                "INSERT INTO smart_folders (id, name, query_text, ast_json, sort_order, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
                 ON CONFLICT(id) DO UPDATE SET
                   name = excluded.name, query_text = excluded.query_text,
                   ast_json = excluded.ast_json, sort_order = excluded.sort_order,
                   updated_at = excluded.updated_at",
            )?
            .execute(params![id, name, query_text, ast_json, sort_order, ts])?;
            clear_tombstone(conn, "smart_folder", id)?;
            write_claim_field(conn, "smart_folder", id, "__row", &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::SmartFolderDelete { id } => {
            if is_superseded_by_tombstone(conn, "smart_folder", id, &op.hlc)?
                || !can_claim_field(conn, "smart_folder", id, "__row", &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            conn.execute("DELETE FROM smart_folders WHERE id = ?1", params![id])?;
            finalize_delete(conn, "smart_folder", id, id, "__row", &op.hlc)
        }

        OpKind::ReferencePackUpsert {
            id, name, prompt_template, negative_prompt, style_notes, source_board_id, source_frame_id,
        } => {
            if is_superseded_by_tombstone(conn, "ref_pack", id, &op.hlc)?
                || !can_claim_field(conn, "ref_pack", id, "__row", &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            let effective_board = match resolve_optional_fk(
                conn, EntityTable::Boards, "board", "__row", source_board_id.as_deref(), &op.hlc, false, None,
            )? {
                Ok(b) => b,
                Err(out) => return Ok(out),
            };
            conn.prepare_cached(
                "INSERT INTO reference_packs
                   (id, name, prompt_template, negative_prompt, style_notes, source_board_id, source_frame_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
                 ON CONFLICT(id) DO UPDATE SET
                   name = excluded.name, prompt_template = excluded.prompt_template,
                   negative_prompt = excluded.negative_prompt, style_notes = excluded.style_notes,
                   source_board_id = excluded.source_board_id, source_frame_id = excluded.source_frame_id,
                   updated_at = excluded.updated_at",
            )?
            .execute(params![
                id, name, prompt_template, negative_prompt, style_notes,
                effective_board.as_deref(), source_frame_id.as_deref(), ts,
            ])?;
            clear_tombstone(conn, "ref_pack", id)?;
            write_claim_field(conn, "ref_pack", id, "__row", &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::ReferencePackDelete { id } => {
            if is_superseded_by_tombstone(conn, "ref_pack", id, &op.hlc)?
                || !can_claim_field(conn, "ref_pack", id, "__row", &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            conn.execute("DELETE FROM reference_packs WHERE id = ?1", params![id])?;
            finalize_delete(conn, "ref_pack", id, id, "__row", &op.hlc)
        }

        OpKind::ReferencePackItemSet { pack_id, asset_id, present, role, weight, sort_order } => {
            let target_asset = resolve_canonical_id(conn, "asset", asset_id)?;
            if is_superseded_by_tombstone(conn, "ref_pack", pack_id, &op.hlc)?
                || is_superseded_by_tombstone(conn, "asset", &target_asset, &op.hlc)?
                || !can_claim_field(conn, "ref_pack_item", pack_id, &target_asset, &op.hlc)?
            {
                return Ok(ApplyOutcome::Skipped);
            }
            if *present {
                let p_miss = require_parent(conn, EntityTable::ReferencePacks, "ref_pack", "__row", pack_id)?;
                let a_miss = require_parent(conn, EntityTable::Assets, "asset", "__base", &target_asset)?;
                if p_miss == Some(ApplyOutcome::Skipped) || a_miss == Some(ApplyOutcome::Skipped) {
                    return Ok(ApplyOutcome::Skipped);
                }
                if p_miss.is_some() || a_miss.is_some() {
                    return Ok(ApplyOutcome::Deferred);
                }
                conn.prepare_cached(
                    "INSERT INTO reference_pack_items (pack_id, asset_id, role, weight, sort_order, added_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(pack_id, asset_id) DO UPDATE SET
                       role = excluded.role, weight = excluded.weight, sort_order = excluded.sort_order",
                )?
                .execute(params![pack_id, &target_asset, role, weight, sort_order, ts])?;
            } else {
                conn.prepare_cached(
                    "DELETE FROM reference_pack_items WHERE pack_id = ?1 AND asset_id = ?2",
                )?
                .execute(params![pack_id, &target_asset])?;
            }
            write_claim_field(conn, "ref_pack_item", pack_id, &target_asset, &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }
    }
}

/// 将冲突行 `old_id` 的全部关联子表合并到已存在的 `target_id` 后安全删除 `old_id`。
fn merge_asset_relations_into_existing(
    conn: &Connection,
    old_id: &str,
    target_id: &str,
) -> MiaoResult<()> {
    let mut affected_stacks: Vec<String> = conn
        .prepare(
            "SELECT stack_id FROM asset_stack_items WHERE asset_id IN (?1, ?2)
             UNION
             SELECT id FROM asset_stacks WHERE cover_asset_id IN (?1, ?2)",
        )?
        .query_map(params![old_id, target_id], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    affected_stacks.sort();
    affected_stacks.dedup();

    conn.execute(
        "UPDATE assets SET rel_path = ?2 WHERE id = ?1",
        params![old_id, format!("__merge_tmp__{old_id}")],
    )?;
    for sql in ASSET_RELATION_MIGRATION_SQLS {
        conn.execute(sql, params![target_id, old_id])?;
    }
    crate::db::fts::delete_row(conn, old_id)?;
    conn.execute("DELETE FROM assets WHERE id = ?1", params![old_id])?;
    if !affected_stacks.is_empty() {
        crate::db::stacks::repair_stacks(conn, &affected_stacks, system_now_ms() as i64)?;
    }
    crate::color::index::invalidate_conn(conn);
    crate::vector::index::invalidate_conn(conn);
    Ok(())
}

const ASSET_RELATION_MIGRATION_SQLS: &[&str] = &[
    "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) SELECT ?1, tag_id, added_at FROM asset_tags WHERE asset_id = ?2",
    "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) SELECT ?1, folder_id, added_at FROM asset_folders WHERE asset_id = ?2",
    "INSERT OR IGNORE INTO asset_colors (asset_id, rank, hex, lab_l, lab_a, lab_b, ratio) SELECT ?1, rank, hex, lab_l, lab_a, lab_b, ratio FROM asset_colors WHERE asset_id = ?2",
    "UPDATE asset_annotations SET asset_id = ?1 WHERE asset_id = ?2",
    "INSERT OR IGNORE INTO plugin_asset_meta (asset_id, plugin_id, meta_key, meta_value, num_value, updated_at) SELECT ?1, plugin_id, meta_key, meta_value, num_value, updated_at FROM plugin_asset_meta WHERE asset_id = ?2",
    "UPDATE board_nodes SET asset_id = ?1 WHERE asset_id = ?2",
    "INSERT OR IGNORE INTO asset_lineage (child_asset_id, parent_asset_id, relation_type, provider, model, workflow_id, prompt, params_json, created_at)
     SELECT ?1, parent_asset_id, relation_type, provider, model, workflow_id, prompt, params_json, created_at
     FROM asset_lineage WHERE child_asset_id = ?2 AND parent_asset_id != ?1",
    "INSERT OR IGNORE INTO asset_lineage (child_asset_id, parent_asset_id, relation_type, provider, model, workflow_id, prompt, params_json, created_at)
     SELECT child_asset_id, ?1, relation_type, provider, model, workflow_id, prompt, params_json, created_at
     FROM asset_lineage WHERE parent_asset_id = ?2 AND child_asset_id != ?1",
    "INSERT OR IGNORE INTO asset_embeddings (asset_id, model_key, dimensions, source_hash, vector_blob, updated_at)
     SELECT ?1, model_key, dimensions, source_hash, vector_blob, updated_at FROM asset_embeddings WHERE asset_id = ?2",
    "INSERT OR IGNORE INTO asset_ai_metadata (asset_id, generator, positive_prompt, negative_prompt, seed, sampler, steps, cfg_scale, base_model, loras_json, raw_workflow_json, provenance_type, c2pa_json, ocr_text, sharpness_score, scheduler, clip_skip, vae, model_hash, extra_params_json, parsed_hash, parser_version, updated_at)
     SELECT ?1, generator, positive_prompt, negative_prompt, seed, sampler, steps, cfg_scale, base_model, loras_json, raw_workflow_json, provenance_type, c2pa_json, ocr_text, sharpness_score, scheduler, clip_skip, vae, model_hash, extra_params_json, parsed_hash, parser_version, updated_at
     FROM asset_ai_metadata WHERE asset_id = ?2",
    "INSERT OR IGNORE INTO asset_exif_metadata (asset_id, make, model, lens_make, lens_model, software, date_time_original, exposure_time_s, exposure_label, f_number, iso, focal_length_mm, focal_length_35mm, exposure_bias_ev, metering_mode, exposure_program, white_balance, flash, color_space, orientation, artist, copyright, gps_lat, gps_lon, gps_alt, raw_exif_json, parsed_hash, parser_version, updated_at)
     SELECT ?1, make, model, lens_make, lens_model, software, date_time_original, exposure_time_s, exposure_label, f_number, iso, focal_length_mm, focal_length_35mm, exposure_bias_ev, metering_mode, exposure_program, white_balance, flash, color_space, orientation, artist, copyright, gps_lat, gps_lon, gps_alt, raw_exif_json, parsed_hash, parser_version, updated_at
     FROM asset_exif_metadata WHERE asset_id = ?2",
    "INSERT OR IGNORE INTO asset_loras (asset_id, lora_name, weight) SELECT ?1, lora_name, weight FROM asset_loras WHERE asset_id = ?2",
    "UPDATE asset_stacks SET cover_asset_id = ?1 WHERE cover_asset_id = ?2",
    "INSERT OR IGNORE INTO asset_stack_items (stack_id, asset_id, sort_order, added_at) SELECT stack_id, ?1, sort_order, added_at FROM asset_stack_items WHERE asset_id = ?2",
    "INSERT OR IGNORE INTO asset_embeddings_v2 (asset_id, track, model_key, dimensions, quant, source_hash, vector_blob, updated_at)
     SELECT ?1, track, model_key, dimensions, quant, source_hash, vector_blob, updated_at FROM asset_embeddings_v2 WHERE asset_id = ?2",
    "INSERT OR IGNORE INTO reference_pack_items (pack_id, asset_id, role, weight, sort_order, added_at)
     SELECT pack_id, ?1, role, weight, sort_order, added_at FROM reference_pack_items WHERE asset_id = ?2",
    "INSERT INTO sync_field_hlc (entity_type, entity_id, field_name, hlc_ts)
     SELECT entity_type, ?1, field_name, hlc_ts FROM sync_field_hlc
     WHERE entity_type IN ('asset', 'plugin_meta') AND entity_id = ?2 AND field_name != '__base'
     ON CONFLICT(entity_type, entity_id, field_name) DO UPDATE SET
       hlc_ts = CASE WHEN excluded.hlc_ts > sync_field_hlc.hlc_ts THEN excluded.hlc_ts ELSE sync_field_hlc.hlc_ts END",
];

/// 同路径冲突无损迁移：保留 `old_id` 全部业务字段、子表与字段级 HLC 水位至 `new_id`，再清理 `old_id`。
fn migrate_asset_by_path(
    conn: &Connection,
    managed_root_id: &str,
    old_id: &str,
    new_id: &str,
    a: &AssetBaseRef<'_>,
    ts: i64,
    hlc: &str,
) -> MiaoResult<()> {
    struct OldAssetMeta {
        rating: i64,
        note: String,
        source_url: String,
        is_trashed: i64,
        trashed_at: Option<i64>,
        phash: Option<i64>,
        icc_profile: Option<String>,
        hdr_type: String,
        file_size: i64,
        mtime_ms: i64,
        file_hash: String,
        natural_width: i64,
        natural_height: i64,
        aspect_ratio: f64,
        color_mode: String,
        bit_depth: i64,
    }
    let old: OldAssetMeta = conn.query_row(
        "SELECT rating, note, source_url, is_trashed, trashed_at, phash, icc_profile, hdr_type,
                file_size, mtime_ms, file_hash, natural_width, natural_height, aspect_ratio,
                color_mode, bit_depth
         FROM assets WHERE id = ?1",
        params![old_id],
        |r| {
            Ok(OldAssetMeta {
                rating: r.get(0)?,
                note: r.get(1)?,
                source_url: r.get(2)?,
                is_trashed: r.get(3)?,
                trashed_at: r.get(4)?,
                phash: r.get(5)?,
                icc_profile: r.get(6)?,
                hdr_type: r.get(7)?,
                file_size: r.get(8)?,
                mtime_ms: r.get(9)?,
                file_hash: r.get(10)?,
                natural_width: r.get(11)?,
                natural_height: r.get(12)?,
                aspect_ratio: r.get(13)?,
                color_mode: r.get(14)?,
                bit_depth: r.get(15)?,
            })
        },
    )?;

    let same_ver = old.file_size == a.file_size && old.mtime_ms == a.mtime_ms;
    let effective_hash = if !a.file_hash.is_empty() {
        a.file_hash
    } else if same_ver && !old.file_hash.is_empty() {
        old.file_hash.as_str()
    } else {
        a.file_hash
    };
    let preserve_dims = a.natural_width <= 0
        && a.natural_height <= 0
        && same_ver
        && old.natural_width > 0
        && old.natural_height > 0;
    let effective_w = if preserve_dims { old.natural_width } else { a.natural_width };
    let effective_h = if preserve_dims { old.natural_height } else { a.natural_height };
    let effective_ar = if preserve_dims { old.aspect_ratio } else { a.aspect_ratio };
    let effective_color = if preserve_dims { old.color_mode.as_str() } else { a.color_mode };
    let effective_depth = if preserve_dims { old.bit_depth } else { a.bit_depth };
    let effective_phash = a.phash.or(old.phash);
    let effective_icc = a.icc_profile.or(old.icc_profile.as_deref());
    let effective_hdr = if a.hdr_type != "none" { a.hdr_type } else { old.hdr_type.as_str() };

    conn.execute("UPDATE assets SET rel_path = ?2 WHERE id = ?1", params![old_id, format!("__merge_tmp__{old_id}")])?;
    conn.execute(
        "INSERT INTO assets
           (id, root_id, rel_path, file_name, ext, file_size, file_hash, phash,
            natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
            icc_profile, hdr_type,
            rating, note, source_url, is_offline, is_trashed, trashed_at,
            imported_at, mtime_ms, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,0,?19,?20,?21,?22,?23,?24)",
        params![
            new_id, managed_root_id, a.rel_path, a.file_name, a.ext, a.file_size, effective_hash, effective_phash,
            effective_w, effective_h, effective_ar, effective_color, effective_depth,
            effective_icc, effective_hdr,
            old.rating, old.note, old.source_url, old.is_trashed, old.trashed_at,
            a.imported_at, a.mtime_ms, ts, hlc,
        ],
    )?;

    for sql in ASSET_RELATION_MIGRATION_SQLS {
        conn.execute(sql, params![new_id, old_id])?;
    }

    crate::db::fts::delete_row(conn, old_id)?;
    conn.execute("DELETE FROM assets WHERE id = ?1", params![old_id])?;
    crate::color::index::invalidate_conn(conn);
    crate::vector::index::invalidate_conn(conn);
    Ok(())
}

fn enqueue_with_drift_check(
    op: OpEntry,
    retries: i64,
    clock: &mut HlcClock,
    now_ms: u64,
    ready: &mut Vec<(OpEntry, i64)>,
    future: &mut Vec<(OpEntry, i64)>,
) {
    let Ok(parsed) = op.hlc.parse::<HlcTimestamp>() else {
        return;
    };
    if parsed.is_within_drift(now_ms) {
        clock.receive(&parsed, now_ms);
        ready.push((op, retries));
    } else if now_ms > 0 && parsed.physical_ms <= now_ms.saturating_add(MAX_DEFER_FUTURE_MS) {
        future.push((op, retries));
    }
}

fn table_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
        params![name],
        |_| Ok(true),
    )
    .optional()
    .ok()
    .flatten()
    .unwrap_or(false)
}

/// 读取当前库中的字段级 HLC、因果墓碑与 ID 别名表，供 v2 检查点快照完整持久化。
pub(crate) fn load_checkpoint_watermarks(conn: &Connection) -> MiaoResult<CheckpointWatermarks> {
    let mut out = CheckpointWatermarks::default();
    if table_exists(conn, "sync_field_hlc") {
        let mut stmt = conn.prepare(
            "SELECT entity_type, entity_id, field_name, hlc_ts
             FROM sync_field_hlc
             ORDER BY entity_type ASC, entity_id ASC, field_name ASC",
        )?;
        for row in stmt.query_map([], |r| {
            Ok(CheckpointFieldHlc {
                entity_type: r.get(0)?,
                entity_id: r.get(1)?,
                field_name: r.get(2)?,
                hlc_ts: r.get(3)?,
            })
        })? {
            out.field_hlcs.push(row?);
        }
    }
    if table_exists(conn, "sync_tombstones") {
        let mut stmt = conn.prepare(
            "SELECT entity_type, entity_id, deleted_hlc
             FROM sync_tombstones
             ORDER BY entity_type ASC, entity_id ASC",
        )?;
        for row in stmt.query_map([], |r| {
            Ok(CheckpointTombstone {
                entity_type: r.get(0)?,
                entity_id: r.get(1)?,
                deleted_hlc: r.get(2)?,
            })
        })? {
            out.tombstones.push(row?);
        }
    }
    if table_exists(conn, "sync_id_aliases") {
        let mut stmt = conn.prepare(
            "SELECT entity_type, loser_id, canonical_id
             FROM sync_id_aliases
             ORDER BY entity_type ASC, loser_id ASC",
        )?;
        for row in stmt.query_map([], |r| {
            Ok(CheckpointIdAlias {
                entity_type: r.get(0)?,
                loser_id: r.get(1)?,
                canonical_id: r.get(2)?,
            })
        })? {
            out.id_aliases.push(row?);
        }
    }
    Ok(out)
}

/// 合并检查点快照（v2）中的 ID 别名映射（应在 `checkpoint.ops` 与未覆盖远端分片合并前执行）。
pub(crate) fn apply_checkpoint_id_aliases(
    conn: &Connection,
    aliases: &[CheckpointIdAlias],
) -> MiaoResult<()> {
    for alias in aliases {
        if !alias.entity_type.is_empty()
            && !alias.loser_id.is_empty()
            && !alias.canonical_id.is_empty()
            && alias.loser_id != alias.canonical_id
        {
            record_id_alias(conn, &alias.entity_type, &alias.loser_id, &alias.canonical_id)?;
        }
    }
    Ok(())
}

fn primary_field_for_entity(entity_type: &str) -> &'static str {
    if entity_type == "asset" {
        "__base"
    } else {
        "__row"
    }
}

fn live_entity_exists(conn: &Connection, entity_type: &str, entity_id: &str) -> MiaoResult<bool> {
    let table = match entity_type {
        "asset" => EntityTable::Assets,
        "folder" => EntityTable::Folders,
        "board" => EntityTable::Boards,
        "board_node" => EntityTable::BoardNodes,
        "stack" => EntityTable::Stacks,
        "ref_pack" => EntityTable::ReferencePacks,
        "annotation" => {
            return Ok(conn
                .prepare_cached("SELECT 1 FROM asset_annotations WHERE id = ?1")?
                .query_row(params![entity_id], |r| r.get::<_, i64>(0))
                .optional()?
                .is_some());
        }
        "smart_folder" => {
            return Ok(conn
                .prepare_cached("SELECT 1 FROM smart_folders WHERE id = ?1")?
                .query_row(params![entity_id], |r| r.get::<_, i64>(0))
                .optional()?
                .is_some());
        }
        _ => return Ok(false),
    };
    row_exists(conn, table, entity_id)
}

/// 将检查点快照（v2）中的字段级 HLC 水位与因果墓碑按单调最大规则写入本地。
/// 必须在 `checkpoint.ops` 应用之后、未覆盖远端分片（`pending_segments`）合并之前调用。
pub(crate) fn apply_checkpoint_watermarks(
    conn: &Connection,
    wm: &CheckpointWatermarks,
    clock: &mut HlcClock,
    now_ms: u64,
) -> MiaoResult<()> {
    for row in &wm.field_hlcs {
        let Ok(parsed) = row.hlc_ts.parse::<HlcTimestamp>() else {
            continue;
        };
        let canon = parsed.to_canonical();
        if parsed.is_within_drift(now_ms) {
            clock.receive(&parsed, now_ms);
        }
        let cur = current_field_hlc(conn, &row.entity_type, &row.entity_id, &row.field_name)?;
        if cur.is_none_or(|c| HlcTimestamp::compare_canonical(&canon, &c) == Ordering::Greater) {
            write_claim_field(conn, &row.entity_type, &row.entity_id, &row.field_name, &canon)?;
        }
    }

    for tb in &wm.tombstones {
        let Ok(parsed) = tb.deleted_hlc.parse::<HlcTimestamp>() else {
            continue;
        };
        let canon = parsed.to_canonical();
        if parsed.is_within_drift(now_ms) {
            clock.receive(&parsed, now_ms);
        }
        let primary_field = primary_field_for_entity(&tb.entity_type);
        let newer_live = live_entity_exists(conn, &tb.entity_type, &tb.entity_id)?
            && current_field_hlc(conn, &tb.entity_type, &tb.entity_id, primary_field)?
                .is_some_and(|c| HlcTimestamp::compare_canonical(&c, &canon) == Ordering::Greater);
        if newer_live {
            continue;
        }
        let cur_del = tombstone_hlc(conn, &tb.entity_type, &tb.entity_id)?;
        if cur_del.is_none_or(|c| HlcTimestamp::compare_canonical(&canon, &c) == Ordering::Greater) {
            conn.prepare_cached(
                "INSERT INTO sync_tombstones (entity_type, entity_id, deleted_hlc) VALUES (?1, ?2, ?3)
                 ON CONFLICT(entity_type, entity_id) DO UPDATE SET deleted_hlc = excluded.deleted_hlc",
            )?
            .execute(params![&tb.entity_type, &tb.entity_id, &canon])?;
        }
        let cur_primary = current_field_hlc(conn, &tb.entity_type, &tb.entity_id, primary_field)?;
        if cur_primary
            .is_none_or(|c| HlcTimestamp::compare_canonical(&canon, &c) == Ordering::Greater)
        {
            write_claim_field(conn, &tb.entity_type, &tb.entity_id, primary_field, &canon)?;
        }
    }

    Ok(())
}

/// 批量按 HLC 全序合并远端 OpLog（前向漂移过滤 + 64 轮 FK 不动点收敛 + 延迟队列落盘）。
pub fn apply_remote_batch(
    conn: &Connection,
    target_root_id: &str,
    incoming_ops: Vec<OpEntry>,
    clock: &mut HlcClock,
    now_ms: u64,
) -> MiaoResult<u32> {
    let mut ready_queue = Vec::new();
    let mut future_deferred = Vec::new();
    {
        let mut stmt = conn.prepare("SELECT op_json, retries FROM sync_deferred_ops ORDER BY hlc ASC")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
            let (json_str, retries) = row?;
            if let Ok(op) = serde_json::from_str::<OpEntry>(&json_str) {
                enqueue_with_drift_check(op, retries, clock, now_ms, &mut ready_queue, &mut future_deferred);
            }
        }
    }
    conn.execute("DELETE FROM sync_deferred_ops", [])?;

    for op in incoming_ops {
        enqueue_with_drift_check(op, 0, clock, now_ms, &mut ready_queue, &mut future_deferred);
    }
    ready_queue.sort_by(|a, b| HlcTimestamp::compare_canonical(&a.0.hlc, &b.0.hlc));

    let mut total_applied = 0u32;
    let mut dirty_fts_ids = HashSet::new();
    let mut dirty_stacks = DeferredStackRepairs::default();
    let mut pending = ready_queue;
    for _ in 0..MAX_CONVERGENCE_PASSES {
        if pending.is_empty() {
            break;
        }
        let mut next_pending = Vec::new();
        let mut applied_this_pass = 0u32;
        for (op, retries) in pending {
            match apply_op_outcome_inner(
                conn,
                target_root_id,
                &op,
                Some(&mut dirty_fts_ids),
                Some(&mut dirty_stacks),
            )? {
                ApplyOutcome::Applied => {
                    applied_this_pass += 1;
                    total_applied += 1;
                }
                ApplyOutcome::Skipped => {}
                ApplyOutcome::Deferred => next_pending.push((op, retries)),
            }
        }
        pending = next_pending;
        if applied_this_pass == 0 {
            break;
        }
    }

    let repair_ts = system_now_ms() as i64;
    if !dirty_stacks.shrunk.is_empty() {
        let mut sids: Vec<String> = dirty_stacks.shrunk.iter().cloned().collect();
        sids.sort();
        crate::db::stacks::repair_stacks(conn, &sids, repair_ts)?;
    }
    if !dirty_stacks.cover_only.is_empty() {
        let mut cids: Vec<String> = dirty_stacks
            .cover_only
            .into_iter()
            .filter(|id| !dirty_stacks.shrunk.contains(id))
            .collect();
        cids.sort();
        for cid in &cids {
            crate::db::stacks::repair_stack_cover_without_dissolve(conn, cid, repair_ts)?;
        }
    }

    if !dirty_fts_ids.is_empty() {
        let ids: Vec<String> = dirty_fts_ids.into_iter().collect();
        crate::db::fts::refresh_for_assets(conn, &ids)?;
    }

    if !pending.is_empty() || !future_deferred.is_empty() {
        let mut ins = conn.prepare(
            "INSERT OR REPLACE INTO sync_deferred_ops (op_id, hlc, op_json, retries) VALUES (?1, ?2, ?3, ?4)",
        )?;
        let to_save = pending
            .into_iter()
            .filter_map(|(op, r)| (r < MAX_DEFERRED_RETRIES).then_some((op, r + 1)))
            .chain(future_deferred);
        for (op, retries) in to_save {
            if let Ok(json_str) = serde_json::to_string(&op) {
                ins.execute(params![op.op_id, op.hlc, json_str, retries])?;
            }
        }
    }

    Ok(total_applied)
}
