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
use crate::sync::hlc::{system_now_ms, HlcTimestamp};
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
        );",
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
            } else {
                conn.execute(
                    "UPDATE assets
                     SET file_name = ?2, ext = ?3, file_size = ?4, file_hash = ?5,
                         natural_width = ?6, natural_height = ?7, aspect_ratio = ?8,
                         color_mode = ?9, bit_depth = ?10, updated_at = ?11, hlc_ts = ?12
                     WHERE id = ?1",
                    params![
                        id,
                        file_name,
                        ext,
                        file_size,
                        file_hash,
                        natural_width,
                        natural_height,
                        aspect_ratio,
                        color_mode,
                        bit_depth,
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
                params![id, parent_id, name, path, sort_order, color, icon, ts, op.hlc],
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
