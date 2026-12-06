//! 字段级 LWW（Last-Write-Wins）合并引擎（Phase 2.3）。
//!
//! 数学不变量（`miaopic_v1_3.md §八.2.2`）：
//! - 每个 `(entity_type, entity_id, field_name)` 在 `sync_field_hlc` 中维护独立 HLC 水位
//! - 仅当 `incoming_hlc > current_hlc` 时覆盖写入；乱序重放满足交换律与幂等律
//! - 并发改同一素材的星标与备注时，因为分属不同字段槽位，同步后两者同时保留
//! - 变更后自动同步 `assets_fts` 与 `board_text_fts`（由本地派生，绝不同步 FTS 表本身）

use std::cmp::Ordering;

use rusqlite::{params, Connection, OptionalExtension};

use crate::board::BoardNodeType;
use crate::error::{MiaoError, MiaoResult};
use crate::sync::hlc::{system_now_ms, HlcClock, HlcTimestamp};
use crate::sync::oplog::{AssetFieldValue, OpEntry, OpKind};

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::Unknown(format!("同步合并 SQLite 错误: {e}"))
}

/// 确保本地同步辅助表存在（幂等，仅存本地，绝不跨端传输 .db）。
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
        );",
    )
    .map_err(db_err)?;
    Ok(())
}

/// 从 `sync_field_hlc` 中已有最大水位初始化本地 HLC 时钟，防止进程重启或时钟回拨导致新操作被 LWW 丢弃。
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
/// 键名严格与 [`apply_op`] 中的 `claim_field` 三元组对齐。
pub fn record_local_op_watermarks(conn: &Connection, ops: &[OpEntry]) -> MiaoResult<()> {
    for op in ops {
        match &op.kind {
            OpKind::AssetUpsert { id, .. } => {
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
            OpKind::BoardUpsert { id, .. } => {
                let _ = claim_field(conn, "board", id, "__row", &op.hlc)?;
            }
            OpKind::BoardNodeUpsert { id, .. } => {
                let _ = claim_field(conn, "board_node", id, "__row", &op.hlc)?;
            }
            OpKind::BoardNodeDelete { node_id, .. } => {
                let _ = claim_field(conn, "board_node", node_id, "__row", &op.hlc)?;
            }
        }
    }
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

    conn.execute(
        "INSERT INTO sync_field_hlc (entity_type, entity_id, field_name, hlc_ts)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(entity_type, entity_id, field_name) DO UPDATE
           SET hlc_ts = excluded.hlc_ts",
        params![entity_type, entity_id, field_name, incoming_hlc],
    )
    .map_err(db_err)?;
    Ok(true)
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
            imported_at,
            mtime_ms,
        } => {
            if !claim_field(conn, "asset", id, "__base", &op.hlc)? {
                return Ok(false);
            }
            let exists: Option<i64> = conn
                .query_row("SELECT 1 FROM assets WHERE id = ?1", params![id], |r| r.get(0))
                .optional()
                .map_err(db_err)?;
            if exists.is_none() {
                // 若同一 `(root_id, rel_path)` 已以其他 ID 存在（例如同事先直接扫盘入库），迁移到远端 ID 避免 UNIQUE 冲突
                let dup_by_path: Option<String> = conn
                    .query_row(
                        "SELECT id FROM assets WHERE root_id = ?1 AND rel_path = ?2 AND id != ?3",
                        params![managed_root_id, rel_path, id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(db_err)?;

                if let Some(old_id) = dup_by_path {
                    let (old_rating, old_note, old_url, old_trashed, old_trashed_at): (
                        i64,
                        String,
                        String,
                        i64,
                        Option<i64>,
                    ) = conn
                        .query_row(
                            "SELECT rating, note, source_url, is_trashed, trashed_at FROM assets WHERE id = ?1",
                            params![old_id],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                        )
                        .map_err(db_err)?;
                    let tmp_rel = format!("__merge_tmp__{old_id}");
                    conn.execute(
                        "UPDATE assets SET rel_path = ?2 WHERE id = ?1",
                        params![old_id, tmp_rel],
                    )
                    .map_err(db_err)?;
                    conn.execute(
                        "INSERT INTO assets
                           (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                            natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                            rating, note, source_url, is_offline, is_trashed, trashed_at,
                            imported_at, mtime_ms, updated_at, hlc_ts)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7,
                                 ?8, ?9, ?10, ?11, ?12,
                                 ?13, ?14, ?15, 0, ?16, ?17,
                                 ?18, ?19, ?20, ?21)",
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
                            old_rating,
                            old_note,
                            old_url,
                            old_trashed,
                            old_trashed_at,
                            imported_at,
                            mtime_ms,
                            ts,
                            op.hlc,
                        ],
                    )
                    .map_err(db_err)?;
                    let _ = conn.execute(
                        "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at)
                         SELECT ?1, tag_id, added_at FROM asset_tags WHERE asset_id = ?2",
                        params![id, old_id],
                    );
                    let _ = conn.execute(
                        "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at)
                         SELECT ?1, folder_id, added_at FROM asset_folders WHERE asset_id = ?2",
                        params![id, old_id],
                    );
                    let _ = conn.execute(
                        "UPDATE board_nodes SET asset_id = ?1 WHERE asset_id = ?2",
                        params![id, old_id],
                    );
                    let _ = conn.execute("DELETE FROM assets WHERE id = ?1", params![old_id]);
                    let _ = conn.execute("DELETE FROM assets_fts WHERE asset_id = ?1", params![old_id]);
                } else {
                    conn.execute(
                        "INSERT INTO assets
                           (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                            natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                            rating, note, source_url, is_offline, is_trashed, imported_at, mtime_ms, updated_at, hlc_ts)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7,
                                 ?8, ?9, ?10, ?11, ?12,
                                 0, '', '', 0, 0, ?13, ?14, ?15, ?16)",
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
                         color_mode = ?10, bit_depth = ?11, mtime_ms = ?12, is_offline = 0,
                         updated_at = ?13, hlc_ts = ?14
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
                        mtime_ms,
                        ts,
                        op.hlc,
                    ],
                )
                .map_err(db_err)?;
            }
            refresh_asset_fts(conn, id)?;
            Ok(true)
        }

        OpKind::AssetSetField { asset_id, change } => {
            let field_key = match change {
                AssetFieldValue::Rating(_) => "rating",
                AssetFieldValue::Note(_) => "note",
                AssetFieldValue::SourceUrl(_) => "source_url",
                AssetFieldValue::Trashed { .. } => "is_trashed",
            };
            if !claim_field(conn, "asset", asset_id, field_key, &op.hlc)? {
                return Ok(false);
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
            Ok(true)
        }

        OpKind::AssetTagSet {
            asset_id,
            tag_name,
            present,
        } => {
            let norm = tag_name.trim().to_lowercase();
            if norm.is_empty() {
                return Ok(false);
            }
            let field_key = format!("tag:{norm}");
            if !claim_field(conn, "asset", asset_id, &field_key, &op.hlc)? {
                return Ok(false);
            }
            let exists: Option<i64> = conn
                .query_row("SELECT 1 FROM assets WHERE id = ?1", params![asset_id], |r| {
                    r.get(0)
                })
                .optional()
                .map_err(db_err)?;
            if exists.is_none() {
                return Ok(false);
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
            refresh_asset_fts(conn, asset_id)?;
            Ok(true)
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
            if !claim_field(conn, "folder", id, "__row", &op.hlc)? {
                return Ok(false);
            }
            // 若父目录尚未存在（极端乱序），降级挂载根层避免 FK 失败
            let effective_parent: Option<&str> = match parent_id.as_deref() {
                Some(pid) if !pid.is_empty() => {
                    let parent_exists: Option<i64> = conn
                        .query_row("SELECT 1 FROM folders WHERE id = ?1", params![pid], |r| r.get(0))
                        .optional()
                        .map_err(db_err)?;
                    if parent_exists.is_some() { Some(pid) } else { None }
                }
                _ => None,
            };

            // 若同路径文件夹已以其他 ID 存在（多端各自扫盘创建），平滑合并到远端 ID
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
                let _ = conn.execute(
                    "UPDATE folders SET parent_id = ?1 WHERE parent_id = ?2",
                    params![id, old_id],
                );
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at)
                     SELECT asset_id, ?1, added_at FROM asset_folders WHERE folder_id = ?2",
                    params![id, old_id],
                );
                let _ = conn.execute(
                    "UPDATE boards SET folder_id = ?1 WHERE folder_id = ?2",
                    params![id, old_id],
                );
                let _ = conn.execute("DELETE FROM folders WHERE id = ?1", params![old_id]);
                return Ok(true);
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
            Ok(true)
        }

        OpKind::FolderDelete { id } => {
            if !claim_field(conn, "folder", id, "__row", &op.hlc)? {
                return Ok(false);
            }
            conn.execute("DELETE FROM folders WHERE id = ?1", params![id])
                .map_err(db_err)?;
            Ok(true)
        }

        OpKind::AssetFolderSet {
            asset_id,
            folder_id,
            present,
        } => {
            let field_key = format!("folder:{folder_id}");
            if !claim_field(conn, "asset", asset_id, &field_key, &op.hlc)? {
                return Ok(false);
            }
            if *present {
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)",
                    params![asset_id, folder_id, ts],
                );
            } else {
                conn.execute(
                    "DELETE FROM asset_folders WHERE asset_id = ?1 AND folder_id = ?2",
                    params![asset_id, folder_id],
                )
                .map_err(db_err)?;
            }
            Ok(true)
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
            if !claim_field(conn, "board", id, "__row", &op.hlc)? {
                return Ok(false);
            }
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
                params![id, name, folder_id, viewport_x, viewport_y, viewport_zoom, bg_style, ts, op.hlc],
            )
            .map_err(db_err)?;
            Ok(true)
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
            if !claim_field(conn, "board_node", id, "__row", &op.hlc)? {
                return Ok(false);
            }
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
                    id, board_id, parent_id, node_type, asset_id, x, y, width, height, rotation,
                    z_index, props_json, ts, op.hlc
                ],
            )
            .map_err(db_err)?;
            crate::board::fts::sync_node_fts(conn, board_id, id, parsed_type, props_json)?;
            Ok(true)
        }

        OpKind::BoardNodeDelete { node_id, .. } => {
            if !claim_field(conn, "board_node", node_id, "__row", &op.hlc)? {
                return Ok(false);
            }
            conn.execute("DELETE FROM board_nodes WHERE id = ?1", params![node_id])
                .map_err(db_err)?;
            crate::board::fts::delete_node_fts(conn, node_id)?;
            Ok(true)
        }
    }
}
