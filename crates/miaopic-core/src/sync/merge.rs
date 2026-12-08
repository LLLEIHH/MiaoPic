//! 字段级 LWW（Last-Write-Wins）合并引擎（Phase 2.3 + Phase 5 FK 延迟队列与全量元数据迁移）。
//!
//! 数学不变量：
//! - 每个 `(entity_type, entity_id, field_name)` 在 `sync_field_hlc` 中维护独立 HLC 水位
//! - 仅当目标外键存在且 `incoming_hlc > current_hlc` 时才写入水位并覆盖数据（绝不提前燃烧外键缺失操作的水位）
//! - 并发改同一素材的星标与备注时，因分属不同字段槽位，同步后两者同时保留
//! - 路径去重合并时完整保留 `phash`、`icc_profile`、`hdr_type`、`asset_colors`、`asset_annotations`、
//!   `plugin_asset_meta` 与字段水位，绝不因 `ON DELETE CASCADE` 丢元数据
//! - 变更后自动同步 `assets_fts` 与 `board_text_fts`（由本地派生，绝不同步 FTS 表本身）

use std::cmp::Ordering;

use rusqlite::{params, Connection, OptionalExtension};

use crate::board::BoardNodeType;
use crate::error::{MiaoError, MiaoResult};
use crate::sync::hlc::{system_now_ms, HlcClock, HlcTimestamp};
use crate::sync::oplog::{AssetFieldValue, OpEntry, OpKind};
use crate::sync::tracker;

/// 延迟队列中单条操作的最大重试轮次，超过后视为远端父实体永久缺失并淘汰。
const MAX_DEFERRED_RETRIES: i64 = 20;

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::Unknown(format!("同步合并 SQLite 错误: {e}"))
}

/// 单条远端 OpLog 合并结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// 水位胜出且已实际改写本地表
    Applied,
    /// 被更晚的 LWW 水位拒绝或属于合法无操作
    Skipped,
    /// 目标外键父实体尚未到达，未燃烧水位，应留待后续 pass 或下次同步重试
    Deferred,
}

/// 确保本地同步辅助表与变更跟踪触发器存在（幂等，仅存本地，绝不跨端传输 .db）。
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
        CREATE TABLE IF NOT EXISTS sync_last_exported (
            entity_key TEXT PRIMARY KEY,
            state_json TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS sync_pushed_thumbs (
            file_hash TEXT PRIMARY KEY,
            bucket    INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS sync_pushed_blobs (
            blob_key TEXT PRIMARY KEY
        );",
    )
    .map_err(db_err)?;
    tracker::ensure_tracker_tables(conn)?;
    Ok(())
}

/// 从 `sync_field_hlc` 中已有最大水位初始化本地 HLC 时钟，防止进程重启或时钟回拨导致新操作被 LWW 丢弃。
/// 受 [`HlcClock::receive`] 前向漂移钳位保护，历史异常未来水位不会污染本地时钟。
pub fn seed_hlc_clock(conn: &Connection, clock: &mut HlcClock) {
    let max_hlc: Option<String> = conn
        .query_row("SELECT MAX(hlc_ts) FROM sync_field_hlc", [], |r| r.get(0))
        .optional()
        .ok()
        .flatten();
    if let Some(s) = max_hlc {
        if let Ok(parsed) = s.parse::<HlcTimestamp>() {
            clock.receive(&parsed, system_now_ms());
        }
    }
}

/// 为同一毫秒内多次同步分配严格递增的段序号，防止覆盖远端既有 OpLog 分片。
pub fn next_segment_seq(conn: &Connection, device_id: &str, now_ms: u64) -> u32 {
    let prefix = format!("oplogs/{device_id}/{now_ms:013}_");
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sync_applied_logs WHERE segment_key LIKE ?1",
            params![format!("{prefix}%")],
            |r| r.get(0),
        )
        .unwrap_or(0);
    (count.max(0) as u32).saturating_add(1)
}

/// 将本机增量编辑的 HLC 水位提前写入 `sync_field_hlc`（必须在 Pull 合并远端 OpLog 之前调用，
/// 防止同事更旧的远端 OpLog 覆盖本机更新的并发编辑造成双端永久 LWW 分叉）。
///
/// 键名严格与 [`apply_op_outcome`] 中的槽位三元组对齐。
pub fn record_local_op_watermarks(conn: &Connection, ops: &[OpEntry]) -> MiaoResult<()> {
    for op in ops {
        match &op.kind {
            OpKind::AssetUpsert { id, .. } | OpKind::AssetDelete { id } => {
                let _ = claim_field(conn, "asset", id, "__base", &op.hlc)?;
            }
            OpKind::AssetSetField { asset_id, change } => {
                let field_key = match change {
                    AssetFieldValue::Rating(_) => "rating",
                    AssetFieldValue::Note(_) => "note",
                    AssetFieldValue::SourceUrl(_) => "source_url",
                    AssetFieldValue::Trashed { .. } => "is_trashed",
                };
                let _ = claim_field(conn, "asset", asset_id, field_key, &op.hlc)?;
            }
            OpKind::AssetTagSet {
                asset_id, tag_name, ..
            } => {
                let norm = tag_name.trim().to_lowercase();
                if !norm.is_empty() {
                    let field_key = format!("tag:{norm}");
                    let _ = claim_field(conn, "asset", asset_id, &field_key, &op.hlc)?;
                }
            }
            OpKind::FolderUpsert { id, .. } | OpKind::FolderDelete { id } => {
                let _ = claim_field(conn, "folder", id, "__row", &op.hlc)?;
            }
            OpKind::AssetFolderSet {
                asset_id,
                folder_id,
                ..
            } => {
                let field_key = format!("folder:{folder_id}");
                let _ = claim_field(conn, "asset", asset_id, &field_key, &op.hlc)?;
            }
            OpKind::BoardUpsert { id, .. } | OpKind::BoardDelete { id } => {
                let _ = claim_field(conn, "board", id, "__row", &op.hlc)?;
            }
            OpKind::BoardNodeUpsert { id, .. } => {
                let _ = claim_field(conn, "board_node", id, "__row", &op.hlc)?;
            }
            OpKind::BoardNodeDelete { node_id, .. } => {
                let _ = claim_field(conn, "board_node", node_id, "__row", &op.hlc)?;
            }
            OpKind::AnnotationUpsert { id, .. } | OpKind::AnnotationDelete { id, .. } => {
                let _ = claim_field(conn, "annotation", id, "__row", &op.hlc)?;
            }
            OpKind::PluginMetaSet {
                asset_id,
                plugin_id,
                meta_key,
                ..
            } => {
                let field_key = format!("{plugin_id}\x1f{meta_key}");
                let _ = claim_field(conn, "plugin_meta", asset_id, &field_key, &op.hlc)?;
            }
        }
    }
    Ok(())
}

/// 只读检查 `incoming_hlc` 是否严格大于当前水位（绝不提前写入，避免 FK 缺失时燃烧水位）。
fn can_claim_field(
    conn: &Connection,
    entity_type: &str,
    entity_id: &str,
    field_name: &str,
    incoming_hlc: &str,
) -> MiaoResult<bool> {
    let current: Option<String> = conn
        .query_row(
            "SELECT hlc_ts FROM sync_field_hlc
             WHERE entity_type = ?1 AND entity_id = ?2 AND field_name = ?3",
            params![entity_type, entity_id, field_name],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;

    if let Some(cur) = current {
        if HlcTimestamp::compare_canonical(incoming_hlc, &cur) != Ordering::Greater {
            return Ok(false);
        }
    }
    Ok(true)
}

/// 写入（推进）字段水位。应在目标外键校验全部通过后调用。
fn write_claim_field(
    conn: &Connection,
    entity_type: &str,
    entity_id: &str,
    field_name: &str,
    incoming_hlc: &str,
) -> MiaoResult<()> {
    conn.execute(
        "INSERT INTO sync_field_hlc (entity_type, entity_id, field_name, hlc_ts)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(entity_type, entity_id, field_name) DO UPDATE
           SET hlc_ts = excluded.hlc_ts",
        params![entity_type, entity_id, field_name, incoming_hlc],
    )
    .map_err(db_err)?;
    Ok(())
}

/// 尝试以字段级 HLC 抢占写入权：仅当 `incoming_hlc > current_hlc` 时更新水位并返回 `true`。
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

/// 检查指定实体是否曾在本地同步历史上出现过（用于区分「已被墓碑删除」与「乱序尚未到达」）。
fn has_entity_hlc(conn: &Connection, entity_type: &str, entity_id: &str, field_name: &str) -> MiaoResult<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sync_field_hlc
             WHERE entity_type = ?1 AND entity_id = ?2 AND field_name = ?3",
            params![entity_type, entity_id, field_name],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;
    Ok(found.is_some())
}

fn asset_exists(conn: &Connection, asset_id: &str) -> MiaoResult<bool> {
    let found: Option<i64> = conn
        .query_row("SELECT 1 FROM assets WHERE id = ?1", params![asset_id], |r| r.get(0))
        .optional()
        .map_err(db_err)?;
    Ok(found.is_some())
}

fn folder_exists(conn: &Connection, folder_id: &str) -> MiaoResult<bool> {
    let found: Option<i64> = conn
        .query_row("SELECT 1 FROM folders WHERE id = ?1", params![folder_id], |r| r.get(0))
        .optional()
        .map_err(db_err)?;
    Ok(found.is_some())
}

fn board_exists(conn: &Connection, board_id: &str) -> MiaoResult<bool> {
    let found: Option<i64> = conn
        .query_row("SELECT 1 FROM boards WHERE id = ?1", params![board_id], |r| r.get(0))
        .optional()
        .map_err(db_err)?;
    Ok(found.is_some())
}

fn board_node_exists(conn: &Connection, node_id: &str) -> MiaoResult<bool> {
    let found: Option<i64> = conn
        .query_row("SELECT 1 FROM board_nodes WHERE id = ?1", params![node_id], |r| r.get(0))
        .optional()
        .map_err(db_err)?;
    Ok(found.is_some())
}

/// 按最新表数据重建单张素材的 FTS5 索引行。
fn refresh_asset_fts(conn: &Connection, asset_id: &str) -> MiaoResult<()> {
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT file_name, note FROM assets WHERE id = ?1",
            params![asset_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db_err)?;
    let Some((file_name, note)) = row else {
        return Ok(());
    };
    let tags = crate::db::tags::tags_of_asset(conn, asset_id)?;
    let tags_text = tags
        .into_iter()
        .map(|t| t.name)
        .collect::<Vec<_>>()
        .join(" ");
    crate::db::fts::insert_row(conn, asset_id, &file_name, &note, &tags_text)
}

/// 将单条远端 OpLog 合并到本地 SQLite。返回 `true` 表示该操作胜出并实际改写了本地数据。
pub fn apply_op(conn: &Connection, managed_root_id: &str, op: &OpEntry) -> MiaoResult<bool> {
    Ok(apply_op_outcome(conn, managed_root_id, op)? == ApplyOutcome::Applied)
}

/// 将单条远端 OpLog 合并到本地 SQLite，区分 `Applied` / `Skipped` / `Deferred`。
pub fn apply_op_outcome(
    conn: &Connection,
    managed_root_id: &str,
    op: &OpEntry,
) -> MiaoResult<ApplyOutcome> {
    let ts = system_now_ms() as i64;
    match &op.kind {
        OpKind::AssetUpsert {
            id,
            rel_path,
            file_name,
            ext,
            file_size,
            file_hash,
            natural_width,
            natural_height,
            aspect_ratio,
            color_mode,
            bit_depth,
            icc_profile,
            hdr_type,
            imported_at,
            mtime_ms,
        } => {
            if !can_claim_field(conn, "asset", id, "__base", &op.hlc)? {
                return Ok(ApplyOutcome::Skipped);
            }
            let exists = asset_exists(conn, id)?;
            if !exists {
                // 若同一 `(root_id, rel_path)` 已以其他 ID 存在（例如多端并发扫盘），完整迁移全部关联数据到远端 ID
                let dup_by_path: Option<String> = conn
                    .query_row(
                        "SELECT id FROM assets WHERE root_id = ?1 AND rel_path = ?2 AND id != ?3",
                        params![managed_root_id, rel_path, id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(db_err)?;

                if let Some(old_id) = dup_by_path {
                    migrate_asset_by_path(
                        conn,
                        managed_root_id,
                        &old_id,
                        id,
                        rel_path,
                        file_name,
                        ext,
                        *file_size,
                        file_hash,
                        *natural_width,
                        *natural_height,
                        *aspect_ratio,
                        color_mode,
                        *bit_depth,
                        icc_profile.as_deref(),
                        hdr_type,
                        *imported_at,
                        *mtime_ms,
                        ts,
                        &op.hlc,
                    )?;
                } else {
                    conn.execute(
                        "INSERT INTO assets
                           (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                            natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                            icc_profile, hdr_type,
                            rating, note, source_url, is_offline, is_trashed, imported_at, mtime_ms, updated_at, hlc_ts)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7,
                                 ?8, ?9, ?10, ?11, ?12,
                                 ?13, ?14,
                                 0, '', '', 0, 0, ?15, ?16, ?17, ?18)",
                        params![
                            id,
                            managed_root_id,
                            rel_path,
                            file_name,
                            ext,
                            file_size,
                            file_hash,
                            natural_width,
                            natural_height,
                            aspect_ratio,
                            color_mode,
                            bit_depth,
                            icc_profile,
                            hdr_type,
                            imported_at,
                            mtime_ms,
                            ts,
                            op.hlc,
                        ],
                    )
                    .map_err(db_err)?;
                }
            } else {
                conn.execute(
                    "UPDATE assets
                     SET rel_path = ?2, file_name = ?3, ext = ?4, file_size = ?5, file_hash = ?6,
                         natural_width = ?7, natural_height = ?8, aspect_ratio = ?9,
                         color_mode = ?10, bit_depth = ?11,
                         icc_profile = COALESCE(?12, icc_profile),
                         hdr_type = CASE WHEN ?13 != 'none' THEN ?13 ELSE hdr_type END,
                         mtime_ms = ?14, is_offline = 0,
                         updated_at = ?15, hlc_ts = ?16
                     WHERE id = ?1",
                    params![
                        id,
                        rel_path,
                        file_name,
                        ext,
                        file_size,
                        file_hash,
                        natural_width,
                        natural_height,
                        aspect_ratio,
                        color_mode,
                        bit_depth,
                        icc_profile,
                        hdr_type,
                        mtime_ms,
                        ts,
                        op.hlc,
                    ],
                )
                .map_err(db_err)?;
            }
            write_claim_field(conn, "asset", id, "__base", &op.hlc)?;
            refresh_asset_fts(conn, id)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::AssetDelete { id } => {
            if !can_claim_field(conn, "asset", id, "__base", &op.hlc)? {
                return Ok(ApplyOutcome::Skipped);
            }
            // 必须先按 rowid 删除 FTS，再删 assets 行（级联清理子表）
            let _ = crate::db::fts::delete_row(conn, id);
            conn.execute("DELETE FROM assets WHERE id = ?1", params![id])
                .map_err(db_err)?;
            write_claim_field(conn, "asset", id, "__base", &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::AssetSetField { asset_id, change } => {
            let field_key = match change {
                AssetFieldValue::Rating(_) => "rating",
                AssetFieldValue::Note(_) => "note",
                AssetFieldValue::SourceUrl(_) => "source_url",
                AssetFieldValue::Trashed { .. } => "is_trashed",
            };
            if !can_claim_field(conn, "asset", asset_id, field_key, &op.hlc)? {
                return Ok(ApplyOutcome::Skipped);
            }
            if !asset_exists(conn, asset_id)? {
                if has_entity_hlc(conn, "asset", asset_id, "__base")? {
                    return Ok(ApplyOutcome::Skipped);
                }
                return Ok(ApplyOutcome::Deferred);
            }
            match change {
                AssetFieldValue::Rating(r) => {
                    let clamped = (*r).clamp(0, 5);
                    conn.execute(
                        "UPDATE assets SET rating = ?2, updated_at = ?3, hlc_ts = ?4 WHERE id = ?1",
                        params![asset_id, clamped, ts, op.hlc],
                    )
                    .map_err(db_err)?;
                }
                AssetFieldValue::Note(note) => {
                    conn.execute(
                        "UPDATE assets SET note = ?2, updated_at = ?3, hlc_ts = ?4 WHERE id = ?1",
                        params![asset_id, note, ts, op.hlc],
                    )
                    .map_err(db_err)?;
                    refresh_asset_fts(conn, asset_id)?;
                }
                AssetFieldValue::SourceUrl(url) => {
                    conn.execute(
                        "UPDATE assets SET source_url = ?2, updated_at = ?3, hlc_ts = ?4 WHERE id = ?1",
                        params![asset_id, url, ts, op.hlc],
                    )
                    .map_err(db_err)?;
                }
                AssetFieldValue::Trashed {
                    is_trashed,
                    trashed_at,
                } => {
                    conn.execute(
                        "UPDATE assets SET is_trashed = ?2, trashed_at = ?3, updated_at = ?4, hlc_ts = ?5 WHERE id = ?1",
                        params![asset_id, i64::from(*is_trashed), trashed_at, ts, op.hlc],
                    )
                    .map_err(db_err)?;
                }
            }
            write_claim_field(conn, "asset", asset_id, field_key, &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::AssetTagSet {
            asset_id,
            tag_name,
            present,
        } => {
            let norm = tag_name.trim().to_lowercase();
            if norm.is_empty() {
                return Ok(ApplyOutcome::Skipped);
            }
            let field_key = format!("tag:{norm}");
            if !can_claim_field(conn, "asset", asset_id, &field_key, &op.hlc)? {
                return Ok(ApplyOutcome::Skipped);
            }
            if !asset_exists(conn, asset_id)? {
                if has_entity_hlc(conn, "asset", asset_id, "__base")? {
                    return Ok(ApplyOutcome::Skipped);
                }
                // 外键缺失绝不燃烧 sync_field_hlc 水位
                return Ok(ApplyOutcome::Deferred);
            }
            let tag_id = crate::db::tags::find_or_create(conn, tag_name)?;
            if *present {
                conn.execute(
                    "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1, ?2, ?3)",
                    params![asset_id, tag_id, ts],
                )
                .map_err(db_err)?;
            } else {
                conn.execute(
                    "DELETE FROM asset_tags WHERE asset_id = ?1 AND tag_id = ?2",
                    params![asset_id, tag_id],
                )
                .map_err(db_err)?;
            }
            write_claim_field(conn, "asset", asset_id, &field_key, &op.hlc)?;
            refresh_asset_fts(conn, asset_id)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::FolderUpsert {
            id,
            parent_id,
            name,
            path,
            sort_order,
            color,
            icon,
        } => {
            if !can_claim_field(conn, "folder", id, "__row", &op.hlc)? {
                return Ok(ApplyOutcome::Skipped);
            }
            let effective_parent: Option<&str> = match parent_id.as_deref() {
                Some(pid) if !pid.is_empty() => {
                    if folder_exists(conn, pid)? {
                        Some(pid)
                    } else if has_entity_hlc(conn, "folder", pid, "__row")? {
                        // 父目录已被删（墓碑存在），安全挂载根层避免外键失败
                        None
                    } else {
                        // 父目录尚未到达，延后等待父目录落地，绝不提前燃烧水位或错误挂载根层
                        return Ok(ApplyOutcome::Deferred);
                    }
                }
                _ => None,
            };

            // 若同路径文件夹已以其他 ID 存在（多端各自扫盘创建），平滑合并到远端 ID 并迁移全部外键与水位
            let dup_by_path: Option<String> = conn
                .query_row(
                    "SELECT id FROM folders WHERE path = ?1 AND id != ?2",
                    params![path, id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(db_err)?;
            if let Some(old_id) = dup_by_path {
                let tmp_path = format!("/__merge_tmp__{old_id}");
                conn.execute(
                    "UPDATE folders SET path = ?2 WHERE id = ?1",
                    params![old_id, tmp_path],
                )
                .map_err(db_err)?;
                conn.execute(
                    "INSERT INTO folders (id, parent_id, name, path, sort_order, color, icon, created_at, updated_at, hlc_ts)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9)
                     ON CONFLICT(id) DO UPDATE SET
                       parent_id = excluded.parent_id,
                       name = excluded.name,
                       path = excluded.path,
                       sort_order = excluded.sort_order,
                       color = excluded.color,
                       icon = excluded.icon,
                       updated_at = excluded.updated_at,
                       hlc_ts = excluded.hlc_ts",
                    params![id, effective_parent, name, path, sort_order, color, icon, ts, op.hlc],
                )
                .map_err(db_err)?;
                conn.execute(
                    "UPDATE folders SET parent_id = ?1 WHERE parent_id = ?2",
                    params![id, old_id],
                )
                .map_err(db_err)?;
                conn.execute(
                    "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at)
                     SELECT asset_id, ?1, added_at FROM asset_folders WHERE folder_id = ?2",
                    params![id, old_id],
                )
                .map_err(db_err)?;
                conn.execute(
                    "UPDATE boards SET folder_id = ?1 WHERE folder_id = ?2",
                    params![id, old_id],
                )
                .map_err(db_err)?;
                // 迁移旧目录关联水位（`asset` / `folder:{old_id}` → `folder:{id}`）
                let old_fk = format!("folder:{old_id}");
                let new_fk = format!("folder:{id}");
                conn.execute(
                    "INSERT INTO sync_field_hlc (entity_type, entity_id, field_name, hlc_ts)
                     SELECT entity_type, entity_id, ?1, hlc_ts
                     FROM sync_field_hlc
                     WHERE entity_type = 'asset' AND field_name = ?2
                     ON CONFLICT(entity_type, entity_id, field_name) DO UPDATE SET
                       hlc_ts = CASE WHEN excluded.hlc_ts > sync_field_hlc.hlc_ts
                                     THEN excluded.hlc_ts ELSE sync_field_hlc.hlc_ts END",
                    params![new_fk, old_fk],
                )
                .map_err(db_err)?;
                conn.execute("DELETE FROM folders WHERE id = ?1", params![old_id])
                    .map_err(db_err)?;
                write_claim_field(conn, "folder", id, "__row", &op.hlc)?;
                return Ok(ApplyOutcome::Applied);
            }

            conn.execute(
                "INSERT INTO folders (id, parent_id, name, path, sort_order, color, icon, created_at, updated_at, hlc_ts)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET
                   parent_id = excluded.parent_id,
                   name = excluded.name,
                   path = excluded.path,
                   sort_order = excluded.sort_order,
                   color = excluded.color,
                   icon = excluded.icon,
                   updated_at = excluded.updated_at,
                   hlc_ts = excluded.hlc_ts",
                params![id, effective_parent, name, path, sort_order, color, icon, ts, op.hlc],
            )
            .map_err(db_err)?;
            write_claim_field(conn, "folder", id, "__row", &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::FolderDelete { id } => {
            if !can_claim_field(conn, "folder", id, "__row", &op.hlc)? {
                return Ok(ApplyOutcome::Skipped);
            }
            conn.execute("DELETE FROM folders WHERE id = ?1", params![id])
                .map_err(db_err)?;
            write_claim_field(conn, "folder", id, "__row", &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::AssetFolderSet {
            asset_id,
            folder_id,
            present,
        } => {
            let field_key = format!("folder:{folder_id}");
            if !can_claim_field(conn, "asset", asset_id, &field_key, &op.hlc)? {
                return Ok(ApplyOutcome::Skipped);
            }
            if *present {
                let has_asset = asset_exists(conn, asset_id)?;
                let has_folder = folder_exists(conn, folder_id)?;
                if !has_asset || !has_folder {
                    let asset_dead = !has_asset && has_entity_hlc(conn, "asset", asset_id, "__base")?;
                    let folder_dead =
                        !has_folder && has_entity_hlc(conn, "folder", folder_id, "__row")?;
                    if asset_dead || folder_dead {
                        return Ok(ApplyOutcome::Skipped);
                    }
                    // 外键尚未就绪：绝不提前燃烧水位，留待重放
                    return Ok(ApplyOutcome::Deferred);
                }
                conn.execute(
                    "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)",
                    params![asset_id, folder_id, ts],
                )
                .map_err(db_err)?;
            } else {
                conn.execute(
                    "DELETE FROM asset_folders WHERE asset_id = ?1 AND folder_id = ?2",
                    params![asset_id, folder_id],
                )
                .map_err(db_err)?;
            }
            write_claim_field(conn, "asset", asset_id, &field_key, &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::BoardUpsert {
            id,
            name,
            folder_id,
            viewport_x,
            viewport_y,
            viewport_zoom,
            bg_style,
        } => {
            if !can_claim_field(conn, "board", id, "__row", &op.hlc)? {
                return Ok(ApplyOutcome::Skipped);
            }
            let effective_folder: Option<&str> = match folder_id.as_deref() {
                Some(fid) if !fid.is_empty() => {
                    if folder_exists(conn, fid)? {
                        Some(fid)
                    } else if has_entity_hlc(conn, "folder", fid, "__row")? {
                        None
                    } else {
                        return Ok(ApplyOutcome::Deferred);
                    }
                }
                _ => None,
            };
            conn.execute(
                "INSERT INTO boards (id, name, folder_id, viewport_x, viewport_y, viewport_zoom, bg_style, created_at, updated_at, hlc_ts)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET
                   name = excluded.name,
                   folder_id = excluded.folder_id,
                   viewport_x = excluded.viewport_x,
                   viewport_y = excluded.viewport_y,
                   viewport_zoom = excluded.viewport_zoom,
                   bg_style = excluded.bg_style,
                   updated_at = excluded.updated_at,
                   hlc_ts = excluded.hlc_ts",
                params![id, name, effective_folder, viewport_x, viewport_y, viewport_zoom, bg_style, ts, op.hlc],
            )
            .map_err(db_err)?;
            write_claim_field(conn, "board", id, "__row", &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::BoardDelete { id } => {
            if !can_claim_field(conn, "board", id, "__row", &op.hlc)? {
                return Ok(ApplyOutcome::Skipped);
            }
            // 先按 rowid 清理该白板全部文本节点的 FTS，再删白板触发 ON DELETE CASCADE
            let node_ids: Vec<String> = {
                let mut stmt = conn
                    .prepare("SELECT id FROM board_nodes WHERE board_id = ?1")
                    .map_err(db_err)?;
                let rows = stmt
                    .query_map(params![id], |r| r.get::<_, String>(0))
                    .map_err(db_err)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(db_err)?
            };
            for nid in &node_ids {
                let _ = crate::board::fts::delete_node_fts(conn, nid);
            }
            conn.execute("DELETE FROM boards WHERE id = ?1", params![id])
                .map_err(db_err)?;
            write_claim_field(conn, "board", id, "__row", &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::BoardNodeUpsert {
            id,
            board_id,
            parent_id,
            node_type,
            asset_id,
            x,
            y,
            width,
            height,
            rotation,
            z_index,
            props_json,
        } => {
            if !can_claim_field(conn, "board_node", id, "__row", &op.hlc)? {
                return Ok(ApplyOutcome::Skipped);
            }
            if !board_exists(conn, board_id)? {
                if has_entity_hlc(conn, "board", board_id, "__row")? {
                    return Ok(ApplyOutcome::Skipped);
                }
                return Ok(ApplyOutcome::Deferred);
            }
            let effective_parent: Option<&str> = match parent_id.as_deref() {
                Some(pid) if !pid.is_empty() => {
                    if board_node_exists(conn, pid)? {
                        Some(pid)
                    } else if has_entity_hlc(conn, "board_node", pid, "__row")? {
                        None
                    } else {
                        return Ok(ApplyOutcome::Deferred);
                    }
                }
                _ => None,
            };
            let effective_asset: Option<&str> = match asset_id.as_deref() {
                Some(aid) if !aid.is_empty() => {
                    if asset_exists(conn, aid)? {
                        Some(aid)
                    } else if has_entity_hlc(conn, "asset", aid, "__base")? {
                        // 原图已删：按 schema 语义降级为占位节点（asset_id = NULL）
                        None
                    } else {
                        return Ok(ApplyOutcome::Deferred);
                    }
                }
                _ => None,
            };

            let parsed_type = BoardNodeType::parse(node_type)?;
            conn.execute(
                "INSERT INTO board_nodes
                   (id, board_id, parent_id, type, asset_id, x, y, width, height, rotation, z_index, props_json, updated_at, hlc_ts)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                 ON CONFLICT(id) DO UPDATE SET
                   parent_id = excluded.parent_id,
                   asset_id = excluded.asset_id,
                   x = excluded.x, y = excluded.y,
                   width = excluded.width, height = excluded.height,
                   rotation = excluded.rotation, z_index = excluded.z_index,
                   props_json = excluded.props_json,
                   updated_at = excluded.updated_at, hlc_ts = excluded.hlc_ts",
                params![
                    id,
                    board_id,
                    effective_parent,
                    node_type,
                    effective_asset,
                    x,
                    y,
                    width,
                    height,
                    rotation,
                    z_index,
                    props_json,
                    ts,
                    op.hlc
                ],
            )
            .map_err(db_err)?;
            write_claim_field(conn, "board_node", id, "__row", &op.hlc)?;
            crate::board::fts::sync_node_fts(conn, board_id, id, parsed_type, props_json)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::BoardNodeDelete { node_id, .. } => {
            if !can_claim_field(conn, "board_node", node_id, "__row", &op.hlc)? {
                return Ok(ApplyOutcome::Skipped);
            }
            crate::board::fts::delete_node_fts(conn, node_id)?;
            conn.execute("DELETE FROM board_nodes WHERE id = ?1", params![node_id])
                .map_err(db_err)?;
            write_claim_field(conn, "board_node", node_id, "__row", &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::AnnotationUpsert {
            id,
            asset_id,
            x_norm,
            y_norm,
            content,
            color,
        } => {
            if !can_claim_field(conn, "annotation", id, "__row", &op.hlc)? {
                return Ok(ApplyOutcome::Skipped);
            }
            if !asset_exists(conn, asset_id)? {
                if has_entity_hlc(conn, "asset", asset_id, "__base")? {
                    return Ok(ApplyOutcome::Skipped);
                }
                return Ok(ApplyOutcome::Deferred);
            }
            conn.execute(
                "INSERT INTO asset_annotations (id, asset_id, x_norm, y_norm, content, color, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
                 ON CONFLICT(id) DO UPDATE SET
                   x_norm = excluded.x_norm,
                   y_norm = excluded.y_norm,
                   content = excluded.content,
                   color = excluded.color,
                   updated_at = excluded.updated_at",
                params![id, asset_id, x_norm, y_norm, content, color, ts],
            )
            .map_err(db_err)?;
            write_claim_field(conn, "annotation", id, "__row", &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::AnnotationDelete { id, .. } => {
            if !can_claim_field(conn, "annotation", id, "__row", &op.hlc)? {
                return Ok(ApplyOutcome::Skipped);
            }
            conn.execute("DELETE FROM asset_annotations WHERE id = ?1", params![id])
                .map_err(db_err)?;
            write_claim_field(conn, "annotation", id, "__row", &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }

        OpKind::PluginMetaSet {
            asset_id,
            plugin_id,
            meta_key,
            present,
            meta_value,
            num_value,
        } => {
            let field_key = format!("{plugin_id}\x1f{meta_key}");
            if !can_claim_field(conn, "plugin_meta", asset_id, &field_key, &op.hlc)? {
                return Ok(ApplyOutcome::Skipped);
            }
            if *present {
                if !asset_exists(conn, asset_id)? {
                    if has_entity_hlc(conn, "asset", asset_id, "__base")? {
                        return Ok(ApplyOutcome::Skipped);
                    }
                    return Ok(ApplyOutcome::Deferred);
                }
                conn.execute(
                    "INSERT INTO plugin_asset_meta (asset_id, plugin_id, meta_key, meta_value, num_value, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(asset_id, plugin_id, meta_key) DO UPDATE SET
                       meta_value = excluded.meta_value,
                       num_value = excluded.num_value,
                       updated_at = excluded.updated_at",
                    params![asset_id, plugin_id, meta_key, meta_value, num_value, ts],
                )
                .map_err(db_err)?;
            } else {
                conn.execute(
                    "DELETE FROM plugin_asset_meta WHERE asset_id = ?1 AND plugin_id = ?2 AND meta_key = ?3",
                    params![asset_id, plugin_id, meta_key],
                )
                .map_err(db_err)?;
            }
            write_claim_field(conn, "plugin_meta", asset_id, &field_key, &op.hlc)?;
            Ok(ApplyOutcome::Applied)
        }
    }
}

/// 同路径冲突合并：将本地旧素材 `old_id` 的全部业务字段、色板、图钉批注、插件扩展元数据、
/// 标签、文件夹、白板引用及字段级 HLC 水位无损迁移至远端权威 `new_id`，再安全清理 `old_id`。
#[allow(clippy::too_many_arguments)]
fn migrate_asset_by_path(
    conn: &Connection,
    managed_root_id: &str,
    old_id: &str,
    new_id: &str,
    rel_path: &str,
    file_name: &str,
    ext: &str,
    file_size: i64,
    file_hash: &str,
    natural_width: i64,
    natural_height: i64,
    aspect_ratio: f64,
    color_mode: &str,
    bit_depth: i64,
    incoming_icc: Option<&str>,
    incoming_hdr: &str,
    imported_at: i64,
    mtime_ms: i64,
    ts: i64,
    hlc: &str,
) -> MiaoResult<()> {
    let (
        old_rating,
        old_note,
        old_url,
        old_trashed,
        old_trashed_at,
        old_phash,
        old_icc,
        old_hdr,
    ): (
        i64,
        String,
        String,
        i64,
        Option<i64>,
        Option<i64>,
        Option<String>,
        String,
    ) = conn
        .query_row(
            "SELECT rating, note, source_url, is_trashed, trashed_at, phash, icc_profile, hdr_type
             FROM assets WHERE id = ?1",
            params![old_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            },
        )
        .map_err(db_err)?;

    let effective_icc = incoming_icc.or(old_icc.as_deref());
    let effective_hdr = if incoming_hdr != "none" {
        incoming_hdr
    } else {
        old_hdr.as_str()
    };

    let tmp_rel = format!("__merge_tmp__{old_id}");
    conn.execute(
        "UPDATE assets SET rel_path = ?2 WHERE id = ?1",
        params![old_id, tmp_rel],
    )
    .map_err(db_err)?;

    conn.execute(
        "INSERT INTO assets
           (id, root_id, rel_path, file_name, ext, file_size, file_hash, phash,
            natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
            icc_profile, hdr_type,
            rating, note, source_url, is_offline, is_trashed, trashed_at,
            imported_at, mtime_ms, updated_at, hlc_ts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                 ?9, ?10, ?11, ?12, ?13,
                 ?14, ?15,
                 ?16, ?17, ?18, 0, ?19, ?20,
                 ?21, ?22, ?23, ?24)",
        params![
            new_id,
            managed_root_id,
            rel_path,
            file_name,
            ext,
            file_size,
            file_hash,
            old_phash,
            natural_width,
            natural_height,
            aspect_ratio,
            color_mode,
            bit_depth,
            effective_icc,
            effective_hdr,
            old_rating,
            old_note,
            old_url,
            old_trashed,
            old_trashed_at,
            imported_at,
            mtime_ms,
            ts,
            hlc,
        ],
    )
    .map_err(db_err)?;

    // 完整迁移全部子表，防止 DELETE FROM assets 触发 ON DELETE CASCADE 丢失数据
    conn.execute(
        "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at)
         SELECT ?1, tag_id, added_at FROM asset_tags WHERE asset_id = ?2",
        params![new_id, old_id],
    )
    .map_err(db_err)?;
    conn.execute(
        "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at)
         SELECT ?1, folder_id, added_at FROM asset_folders WHERE asset_id = ?2",
        params![new_id, old_id],
    )
    .map_err(db_err)?;
    conn.execute(
        "INSERT OR IGNORE INTO asset_colors (asset_id, rank, hex, lab_l, lab_a, lab_b, ratio)
         SELECT ?1, rank, hex, lab_l, lab_a, lab_b, ratio FROM asset_colors WHERE asset_id = ?2",
        params![new_id, old_id],
    )
    .map_err(db_err)?;
    conn.execute(
        "UPDATE asset_annotations SET asset_id = ?1 WHERE asset_id = ?2",
        params![new_id, old_id],
    )
    .map_err(db_err)?;
    conn.execute(
        "INSERT OR IGNORE INTO plugin_asset_meta (asset_id, plugin_id, meta_key, meta_value, num_value, updated_at)
         SELECT ?1, plugin_id, meta_key, meta_value, num_value, updated_at
         FROM plugin_asset_meta WHERE asset_id = ?2",
        params![new_id, old_id],
    )
    .map_err(db_err)?;
    conn.execute(
        "UPDATE board_nodes SET asset_id = ?1 WHERE asset_id = ?2",
        params![new_id, old_id],
    )
    .map_err(db_err)?;

    // 迁移旧素材的字段级 LWW 水位与插件元数据水位（保留较大 HLC）
    conn.execute(
        "INSERT INTO sync_field_hlc (entity_type, entity_id, field_name, hlc_ts)
         SELECT entity_type, ?1, field_name, hlc_ts
         FROM sync_field_hlc
         WHERE entity_type IN ('asset', 'plugin_meta') AND entity_id = ?2 AND field_name != '__base'
         ON CONFLICT(entity_type, entity_id, field_name) DO UPDATE SET
           hlc_ts = CASE WHEN excluded.hlc_ts > sync_field_hlc.hlc_ts
                         THEN excluded.hlc_ts ELSE sync_field_hlc.hlc_ts END",
        params![new_id, old_id],
    )
    .map_err(db_err)?;

    // 必须先按 rowid 删除 FTS，再删旧 assets 行
    crate::db::fts::delete_row(conn, old_id)?;
    conn.execute("DELETE FROM assets WHERE id = ?1", params![old_id])
        .map_err(db_err)?;
    crate::color::index::invalidate_conn(conn);
    Ok(())
}

/// 批量按 HLC 全序合并远端 OpLog（带前向漂移过滤、多轮外键收敛与持久化延迟重试队列）。
pub fn apply_remote_batch(
    conn: &Connection,
    target_root_id: &str,
    incoming_ops: Vec<OpEntry>,
    clock: &mut HlcClock,
    now_ms: u64,
) -> MiaoResult<u32> {
    // 1. 取出历史延迟队列中的待重试操作
    let mut queue: Vec<(OpEntry, i64)> = {
        let mut stmt = conn
            .prepare("SELECT op_json, retries FROM sync_deferred_ops ORDER BY hlc ASC")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map_err(db_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (json_str, retries) = row.map_err(db_err)?;
            if let Ok(op) = serde_json::from_str::<OpEntry>(&json_str) {
                out.push((op, retries));
            }
        }
        out
    };
    conn.execute("DELETE FROM sync_deferred_ops", [])
        .map_err(db_err)?;

    // 2. 过滤超过前向时钟漂移上限的异常远端操作，防止误设未来时间的设备永久锁死 LWW 字段
    for op in incoming_ops {
        if let Ok(parsed) = op.hlc.parse::<HlcTimestamp>() {
            if !parsed.is_within_drift(now_ms) {
                continue;
            }
            clock.receive(&parsed, now_ms);
        }
        queue.push((op, 0));
    }

    queue.sort_by(|a, b| HlcTimestamp::compare_canonical(&a.0.hlc, &b.0.hlc));

    // 3. 多轮收敛（最多 4 轮），解决同批次乱序父子外键依赖（如子文件夹先于父文件夹、标签先于素材）
    let mut total_applied = 0u32;
    let mut pending = queue;
    for _pass in 0..4 {
        if pending.is_empty() {
            break;
        }
        let mut next_pending = Vec::new();
        let mut applied_this_pass = 0u32;
        for (op, retries) in pending {
            match apply_op_outcome(conn, target_root_id, &op)? {
                ApplyOutcome::Applied => {
                    applied_this_pass += 1;
                    total_applied += 1;
                }
                ApplyOutcome::Skipped => {}
                ApplyOutcome::Deferred => {
                    next_pending.push((op, retries));
                }
            }
        }
        pending = next_pending;
        if applied_this_pass == 0 {
            break;
        }
    }

    // 4. 仍因跨分片乱序缺父实体的操作落盘 `sync_deferred_ops`（水位未燃烧，下次拉到父分片自动回放）
    if !pending.is_empty() {
        let mut ins = conn
            .prepare(
                "INSERT OR REPLACE INTO sync_deferred_ops (op_id, hlc, op_json, retries)
                 VALUES (?1, ?2, ?3, ?4)",
            )
            .map_err(db_err)?;
        for (op, retries) in pending {
            let next_retry = retries + 1;
            if next_retry > MAX_DEFERRED_RETRIES {
                continue;
            }
            if let Ok(json_str) = serde_json::to_string(&op) {
                ins.execute(params![op.op_id, op.hlc, json_str, next_retry])
                    .map_err(db_err)?;
            }
        }
    }

    Ok(total_applied)
}
