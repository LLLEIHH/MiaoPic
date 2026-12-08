//! 基于 SQLite 本地变更跟踪表（`sync_change_log` + 触发器）的增量 OpLog 采集器（Phase 5）。
//!
//! ## 核心设计
//! - 所有业务写入（UI 控制器、目录监听、导入管线、NAS 扫盘或测试直写 SQL）统一由 SQLite 触发器
//!   记录至 `sync_change_log(seq, entity_type, entity_id, field_name, action, aux_text, changed_at)`；
//! - 应用远端 OpLog 时通过 `with_sync_suppressed` 将 `sync_suppress.active` 置 `1`，避免远端合并回声；
//! - 每轮同步仅消费 `seq <= captured_seq` 的增量记录并按需查询变更实体（复杂度 `O(变更数)`），
//!   彻底消除 `sync_last_exported` 每轮全库 JSON 序列化与并发 UI 编辑被快照吞没的缺陷。

use std::collections::{HashMap, HashSet};

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{MiaoError, MiaoResult};
use crate::sync::hlc::{system_now_ms, HlcClock};
use crate::sync::oplog::{AssetFieldValue, OpEntry, OpKind};

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::Unknown(format!("同步变更跟踪 SQLite 错误: {e}"))
}

/// 确保变更跟踪表与全部同步触发器存在（幂等）。
pub fn ensure_tracker_tables(conn: &Connection) -> MiaoResult<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sync_suppress (
            id     INTEGER PRIMARY KEY CHECK (id = 1),
            active INTEGER NOT NULL DEFAULT 0
        );
        INSERT OR IGNORE INTO sync_suppress (id, active) VALUES (1, 0);

        CREATE TABLE IF NOT EXISTS sync_meta (
            key   TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS sync_change_log (
            seq         INTEGER PRIMARY KEY AUTOINCREMENT,
            entity_type TEXT    NOT NULL,
            entity_id   TEXT    NOT NULL,
            field_name  TEXT    NOT NULL,
            action      TEXT    NOT NULL,
            aux_text    TEXT    NOT NULL DEFAULT '',
            changed_at  INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_sync_change_log_entity
            ON sync_change_log(entity_type, entity_id, field_name);

        CREATE TABLE IF NOT EXISTS sync_deferred_ops (
            op_id   TEXT PRIMARY KEY,
            hlc     TEXT NOT NULL,
            op_json TEXT NOT NULL,
            retries INTEGER NOT NULL DEFAULT 0
        );

        -- ---- folders ----
        CREATE TRIGGER IF NOT EXISTS trg_sync_folders_ai AFTER INSERT ON folders
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('folder', NEW.id, '__row', 'upsert', '', CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_folders_au
        AFTER UPDATE OF parent_id, name, path, sort_order, color, icon ON folders
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
         AND (COALESCE(OLD.parent_id, '') != COALESCE(NEW.parent_id, '')
              OR OLD.name != NEW.name
              OR OLD.path != NEW.path
              OR OLD.sort_order != NEW.sort_order
              OR COALESCE(OLD.color, '') != COALESCE(NEW.color, '')
              OR COALESCE(OLD.icon, '') != COALESCE(NEW.icon, ''))
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('folder', NEW.id, '__row', 'upsert', '', CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_folders_bd BEFORE DELETE ON folders
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('folder', OLD.id, '__row', 'delete', '', CAST(unixepoch('subsec') * 1000 AS INTEGER));
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            SELECT 'folder', f.id, '__row', 'delete', '', CAST(unixepoch('subsec') * 1000 AS INTEGER)
            FROM folders f
            WHERE f.id != OLD.id AND substr(f.path, 1, length(OLD.path)) = OLD.path;
        END;

        -- ---- assets ----
        CREATE TRIGGER IF NOT EXISTS trg_sync_assets_ai AFTER INSERT ON assets
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('asset', NEW.id, '__base', 'upsert', NEW.root_id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            SELECT 'asset', NEW.id, 'rating', 'upsert', NEW.root_id, CAST(unixepoch('subsec') * 1000 AS INTEGER)
            WHERE NEW.rating != 0;
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            SELECT 'asset', NEW.id, 'note', 'upsert', NEW.root_id, CAST(unixepoch('subsec') * 1000 AS INTEGER)
            WHERE NEW.note != '';
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            SELECT 'asset', NEW.id, 'source_url', 'upsert', NEW.root_id, CAST(unixepoch('subsec') * 1000 AS INTEGER)
            WHERE NEW.source_url != '';
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            SELECT 'asset', NEW.id, 'is_trashed', 'upsert', NEW.root_id, CAST(unixepoch('subsec') * 1000 AS INTEGER)
            WHERE NEW.is_trashed != 0;
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_assets_au_base
        AFTER UPDATE OF rel_path, file_name, ext, file_size, file_hash, natural_width, natural_height,
                        aspect_ratio, color_mode, bit_depth, icc_profile, hdr_type, mtime_ms ON assets
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
         AND (OLD.rel_path != NEW.rel_path
              OR OLD.file_name != NEW.file_name
              OR OLD.ext != NEW.ext
              OR OLD.file_size != NEW.file_size
              OR OLD.file_hash != NEW.file_hash
              OR OLD.natural_width != NEW.natural_width
              OR OLD.natural_height != NEW.natural_height
              OR OLD.aspect_ratio != NEW.aspect_ratio
              OR OLD.color_mode != NEW.color_mode
              OR OLD.bit_depth != NEW.bit_depth
              OR COALESCE(OLD.icc_profile, '') != COALESCE(NEW.icc_profile, '')
              OR OLD.hdr_type != NEW.hdr_type
              OR OLD.mtime_ms != NEW.mtime_ms)
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('asset', NEW.id, '__base', 'upsert', NEW.root_id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_assets_au_rating
        AFTER UPDATE OF rating ON assets
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0 AND OLD.rating != NEW.rating
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('asset', NEW.id, 'rating', 'upsert', NEW.root_id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_assets_au_note
        AFTER UPDATE OF note ON assets
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0 AND OLD.note != NEW.note
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('asset', NEW.id, 'note', 'upsert', NEW.root_id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_assets_au_url
        AFTER UPDATE OF source_url ON assets
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0 AND OLD.source_url != NEW.source_url
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('asset', NEW.id, 'source_url', 'upsert', NEW.root_id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_assets_au_trash
        AFTER UPDATE OF is_trashed, trashed_at ON assets
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
         AND (OLD.is_trashed != NEW.is_trashed
              OR COALESCE(OLD.trashed_at, -1) != COALESCE(NEW.trashed_at, -1))
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('asset', NEW.id, 'is_trashed', 'upsert', NEW.root_id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_assets_ad AFTER DELETE ON assets
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('asset', OLD.id, '__base', 'delete', OLD.root_id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        -- ---- asset_tags & tags ----
        CREATE TRIGGER IF NOT EXISTS trg_sync_asset_tags_ai AFTER INSERT ON asset_tags
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            SELECT 'asset_tag', NEW.asset_id, lower(trim(t.name)), 'upsert', t.name,
                   CAST(unixepoch('subsec') * 1000 AS INTEGER)
            FROM tags t WHERE t.id = NEW.tag_id AND trim(t.name) != '';
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_asset_tags_ad AFTER DELETE ON asset_tags
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            SELECT 'asset_tag', OLD.asset_id, lower(trim(t.name)), 'delete', t.name,
                   CAST(unixepoch('subsec') * 1000 AS INTEGER)
            FROM tags t WHERE t.id = OLD.tag_id AND trim(t.name) != '';
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_tags_bd BEFORE DELETE ON tags
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0 AND trim(OLD.name) != ''
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            SELECT 'asset_tag', at.asset_id, lower(trim(OLD.name)), 'delete', OLD.name,
                   CAST(unixepoch('subsec') * 1000 AS INTEGER)
            FROM asset_tags at WHERE at.tag_id = OLD.id;
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_tags_bu BEFORE UPDATE OF name ON tags
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
         AND lower(trim(OLD.name)) != lower(trim(NEW.name))
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            SELECT 'asset_tag', at.asset_id, lower(trim(OLD.name)), 'delete', OLD.name,
                   CAST(unixepoch('subsec') * 1000 AS INTEGER)
            FROM asset_tags at WHERE at.tag_id = OLD.id AND trim(OLD.name) != '';
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            SELECT 'asset_tag', at.asset_id, lower(trim(NEW.name)), 'upsert', NEW.name,
                   CAST(unixepoch('subsec') * 1000 AS INTEGER)
            FROM asset_tags at WHERE at.tag_id = OLD.id AND trim(NEW.name) != '';
        END;

        -- ---- asset_folders ----
        CREATE TRIGGER IF NOT EXISTS trg_sync_asset_folders_ai AFTER INSERT ON asset_folders
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('asset_folder', NEW.asset_id, NEW.folder_id, 'upsert', '', CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_asset_folders_ad AFTER DELETE ON asset_folders
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('asset_folder', OLD.asset_id, OLD.folder_id, 'delete', '', CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        -- ---- boards ----
        CREATE TRIGGER IF NOT EXISTS trg_sync_boards_ai AFTER INSERT ON boards
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('board', NEW.id, '__row', 'upsert', '', CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_boards_au
        AFTER UPDATE OF name, folder_id, viewport_x, viewport_y, viewport_zoom, bg_style ON boards
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
         AND (OLD.name != NEW.name
              OR COALESCE(OLD.folder_id, '') != COALESCE(NEW.folder_id, '')
              OR OLD.viewport_x != NEW.viewport_x
              OR OLD.viewport_y != NEW.viewport_y
              OR OLD.viewport_zoom != NEW.viewport_zoom
              OR OLD.bg_style != NEW.bg_style)
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('board', NEW.id, '__row', 'upsert', '', CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_boards_bd BEFORE DELETE ON boards
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('board', OLD.id, '__row', 'delete', '', CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        -- ---- board_nodes ----
        CREATE TRIGGER IF NOT EXISTS trg_sync_board_nodes_ai AFTER INSERT ON board_nodes
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('board_node', NEW.id, '__row', 'upsert', NEW.board_id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_board_nodes_au
        AFTER UPDATE OF board_id, parent_id, type, asset_id, x, y, width, height, rotation, z_index, props_json ON board_nodes
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
         AND (OLD.board_id != NEW.board_id
              OR COALESCE(OLD.parent_id, '') != COALESCE(NEW.parent_id, '')
              OR OLD.type != NEW.type
              OR COALESCE(OLD.asset_id, '') != COALESCE(NEW.asset_id, '')
              OR OLD.x != NEW.x OR OLD.y != NEW.y
              OR OLD.width != NEW.width OR OLD.height != NEW.height
              OR OLD.rotation != NEW.rotation
              OR OLD.z_index != NEW.z_index
              OR OLD.props_json != NEW.props_json)
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('board_node', NEW.id, '__row', 'upsert', NEW.board_id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_board_nodes_ad AFTER DELETE ON board_nodes
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('board_node', OLD.id, '__row', 'delete', OLD.board_id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        -- ---- asset_annotations ----
        CREATE TRIGGER IF NOT EXISTS trg_sync_annotations_ai AFTER INSERT ON asset_annotations
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('annotation', NEW.id, '__row', 'upsert', NEW.asset_id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_annotations_au
        AFTER UPDATE OF x_norm, y_norm, content, color ON asset_annotations
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
         AND (OLD.x_norm != NEW.x_norm OR OLD.y_norm != NEW.y_norm
              OR OLD.content != NEW.content OR OLD.color != NEW.color)
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('annotation', NEW.id, '__row', 'upsert', NEW.asset_id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_annotations_ad AFTER DELETE ON asset_annotations
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('annotation', OLD.id, '__row', 'delete', OLD.asset_id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        -- ---- plugin_asset_meta ----
        CREATE TRIGGER IF NOT EXISTS trg_sync_plugin_meta_ai AFTER INSERT ON plugin_asset_meta
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('plugin_meta', NEW.asset_id, NEW.plugin_id || char(31) || NEW.meta_key, 'upsert', '',
                    CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_plugin_meta_au
        AFTER UPDATE OF meta_value, num_value ON plugin_asset_meta
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
         AND (OLD.meta_value != NEW.meta_value
              OR OLD.num_value IS NOT NEW.num_value)
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('plugin_meta', NEW.asset_id, NEW.plugin_id || char(31) || NEW.meta_key, 'upsert', '',
                    CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;

        CREATE TRIGGER IF NOT EXISTS trg_sync_plugin_meta_ad AFTER DELETE ON plugin_asset_meta
        WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
        BEGIN
            INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
            VALUES ('plugin_meta', OLD.asset_id, OLD.plugin_id || char(31) || OLD.meta_key, 'delete', '',
                    CAST(unixepoch('subsec') * 1000 AS INTEGER));
        END;",
    )
    .map_err(db_err)?;
    Ok(())
}

/// 在远端 OpLog 合并期间临时屏蔽本地变更触发器，避免远端变更被当作本机新编辑回声推送。
pub fn with_sync_suppressed<T>(
    conn: &Connection,
    f: impl FnOnce() -> MiaoResult<T>,
) -> MiaoResult<T> {
    conn.execute("UPDATE sync_suppress SET active = 1 WHERE id = 1", [])
        .map_err(db_err)?;
    struct ResetGuard<'a>(&'a Connection);
    impl Drop for ResetGuard<'_> {
        fn drop(&mut self) {
            let _ = self
                .0
                .execute("UPDATE sync_suppress SET active = 0 WHERE id = 1", []);
        }
    }
    let _guard = ResetGuard(conn);
    f()
}

pub fn max_change_seq(conn: &Connection) -> MiaoResult<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM sync_change_log",
        [],
        |r| r.get(0),
    )
    .map_err(db_err)
}

pub fn clear_change_log_up_to(conn: &Connection, max_seq: i64) -> MiaoResult<()> {
    if max_seq > 0 {
        conn.execute(
            "DELETE FROM sync_change_log WHERE seq <= ?1",
            params![max_seq],
        )
        .map_err(db_err)?;
    }
    Ok(())
}

pub fn is_bootstrapped(conn: &Connection) -> MiaoResult<bool> {
    let val: Option<String> = conn
        .query_row(
            "SELECT value FROM sync_meta WHERE key = 'bootstrapped'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;
    Ok(val.as_deref() == Some("1"))
}

pub fn mark_bootstrapped(conn: &Connection) -> MiaoResult<()> {
    conn.execute(
        "INSERT INTO sync_meta (key, value) VALUES ('bootstrapped', '1')
         ON CONFLICT(key) DO UPDATE SET value = '1'",
        [],
    )
    .map_err(db_err)?;
    // 清理旧版残留的全库快照表，释放空间
    let _ = conn.execute("DELETE FROM sync_last_exported", []);
    Ok(())
}

/// 首次开启同步时的一次性全量引导导出（跳过默认零值字段，避免覆盖远端已有编辑）。
/// 后续同步完全由 `sync_change_log` 增量触发器驱动，不再全表扫描。
pub fn collect_bootstrap_ops(
    conn: &Connection,
    target_root_id: &str,
    clock: &mut HlcClock,
    device_id: &str,
) -> MiaoResult<Vec<OpEntry>> {
    let now = system_now_ms();
    let mut ops = Vec::new();
    let mut push_op = |clock: &mut HlcClock, kind: OpKind| {
        let hlc = clock.tick(now).to_canonical();
        ops.push(OpEntry {
            op_id: crate::db::ids::new_id(),
            hlc,
            device_id: device_id.to_string(),
            kind,
        });
    };

    // 1. 文件夹（按 path 升序确保父先于子）
    {
        let mut stmt = conn
            .prepare(
                "SELECT id, parent_id, name, path, sort_order, color, icon
                 FROM folders ORDER BY path ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(OpKind::FolderUpsert {
                    id: r.get(0)?,
                    parent_id: r.get(1)?,
                    name: r.get(2)?,
                    path: r.get(3)?,
                    sort_order: r.get(4)?,
                    color: r.get(5)?,
                    icon: r.get(6)?,
                })
            })
            .map_err(db_err)?;
        for row in rows {
            push_op(clock, row.map_err(db_err)?);
        }
    }

    // 2. 素材基础字段 + 非默认可并发字段
    {
        let mut stmt = conn
            .prepare(
                "SELECT id, rel_path, file_name, ext, file_size, file_hash,
                        natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                        icc_profile, hdr_type, imported_at, mtime_ms,
                        rating, note, source_url, is_trashed, trashed_at
                 FROM assets WHERE root_id = ?1 ORDER BY id ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![target_root_id], |r| {
                let id: String = r.get(0)?;
                Ok((
                    id.clone(),
                    OpKind::AssetUpsert {
                        id,
                        rel_path: r.get(1)?,
                        file_name: r.get(2)?,
                        ext: r.get(3)?,
                        file_size: r.get(4)?,
                        file_hash: r.get(5)?,
                        natural_width: r.get(6)?,
                        natural_height: r.get(7)?,
                        aspect_ratio: r.get(8)?,
                        color_mode: r.get(9)?,
                        bit_depth: r.get(10)?,
                        icc_profile: r.get(11)?,
                        hdr_type: r.get(12)?,
                        imported_at: r.get(13)?,
                        mtime_ms: r.get(14)?,
                    },
                    r.get::<_, i64>(15)?,
                    r.get::<_, String>(16)?,
                    r.get::<_, String>(17)?,
                    r.get::<_, i64>(18)? != 0,
                    r.get::<_, Option<i64>>(19)?,
                ))
            })
            .map_err(db_err)?;

        for row in rows {
            let (id, base, rating, note, source_url, is_trashed, trashed_at) = row.map_err(db_err)?;
            push_op(clock, base);
            if rating > 0 {
                push_op(
                    clock,
                    OpKind::AssetSetField {
                        asset_id: id.clone(),
                        change: AssetFieldValue::Rating(rating),
                    },
                );
            }
            if !note.is_empty() {
                push_op(
                    clock,
                    OpKind::AssetSetField {
                        asset_id: id.clone(),
                        change: AssetFieldValue::Note(note),
                    },
                );
            }
            if !source_url.is_empty() {
                push_op(
                    clock,
                    OpKind::AssetSetField {
                        asset_id: id.clone(),
                        change: AssetFieldValue::SourceUrl(source_url),
                    },
                );
            }
            if is_trashed {
                push_op(
                    clock,
                    OpKind::AssetSetField {
                        asset_id: id,
                        change: AssetFieldValue::Trashed {
                            is_trashed,
                            trashed_at,
                        },
                    },
                );
            }
        }
    }

    // 3. 标签与文件夹关联
    {
        let mut stmt = conn
            .prepare(
                "SELECT at.asset_id, t.name
                 FROM asset_tags at
                 JOIN tags t ON t.id = at.tag_id
                 JOIN assets a ON a.id = at.asset_id
                 WHERE a.root_id = ?1
                 ORDER BY at.asset_id ASC, t.name ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![target_root_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(db_err)?;
        for row in rows {
            let (asset_id, tag_name) = row.map_err(db_err)?;
            push_op(
                clock,
                OpKind::AssetTagSet {
                    asset_id,
                    tag_name,
                    present: true,
                },
            );
        }
    }
    {
        let mut stmt = conn
            .prepare(
                "SELECT af.asset_id, af.folder_id
                 FROM asset_folders af
                 JOIN assets a ON a.id = af.asset_id
                 WHERE a.root_id = ?1
                 ORDER BY af.asset_id ASC, af.folder_id ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![target_root_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(db_err)?;
        for row in rows {
            let (asset_id, folder_id) = row.map_err(db_err)?;
            push_op(
                clock,
                OpKind::AssetFolderSet {
                    asset_id,
                    folder_id,
                    present: true,
                },
            );
        }
    }

    // 4. 空间图钉批注与插件/EXIF 扩展元数据
    {
        let mut stmt = conn
            .prepare(
                "SELECT an.id, an.asset_id, an.x_norm, an.y_norm, an.content, an.color
                 FROM asset_annotations an
                 JOIN assets a ON a.id = an.asset_id
                 WHERE a.root_id = ?1
                 ORDER BY an.id ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![target_root_id], |r| {
                Ok(OpKind::AnnotationUpsert {
                    id: r.get(0)?,
                    asset_id: r.get(1)?,
                    x_norm: r.get(2)?,
                    y_norm: r.get(3)?,
                    content: r.get(4)?,
                    color: r.get(5)?,
                })
            })
            .map_err(db_err)?;
        for row in rows {
            push_op(clock, row.map_err(db_err)?);
        }
    }
    {
        let mut stmt = conn
            .prepare(
                "SELECT pm.asset_id, pm.plugin_id, pm.meta_key, pm.meta_value, pm.num_value
                 FROM plugin_asset_meta pm
                 JOIN assets a ON a.id = pm.asset_id
                 WHERE a.root_id = ?1
                 ORDER BY pm.asset_id ASC, pm.plugin_id ASC, pm.meta_key ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![target_root_id], |r| {
                Ok(OpKind::PluginMetaSet {
                    asset_id: r.get(0)?,
                    plugin_id: r.get(1)?,
                    meta_key: r.get(2)?,
                    present: true,
                    meta_value: r.get(3)?,
                    num_value: r.get(4)?,
                })
            })
            .map_err(db_err)?;
        for row in rows {
            push_op(clock, row.map_err(db_err)?);
        }
    }

    // 5. 白板与节点
    {
        let mut stmt = conn
            .prepare(
                "SELECT id, name, folder_id, viewport_x, viewport_y, viewport_zoom, bg_style
                 FROM boards ORDER BY id ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(OpKind::BoardUpsert {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    folder_id: r.get(2)?,
                    viewport_x: r.get(3)?,
                    viewport_y: r.get(4)?,
                    viewport_zoom: r.get(5)?,
                    bg_style: r.get(6)?,
                })
            })
            .map_err(db_err)?;
        for row in rows {
            push_op(clock, row.map_err(db_err)?);
        }
    }
    {
        let mut stmt = conn
            .prepare(
                "SELECT id, board_id, parent_id, type, asset_id, x, y, width, height, rotation, z_index, props_json
                 FROM board_nodes
                 ORDER BY CASE WHEN parent_id IS NULL THEN 0 ELSE 1 END, z_index ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(OpKind::BoardNodeUpsert {
                    id: r.get(0)?,
                    board_id: r.get(1)?,
                    parent_id: r.get(2)?,
                    node_type: r.get(3)?,
                    asset_id: r.get(4)?,
                    x: r.get(5)?,
                    y: r.get(6)?,
                    width: r.get(7)?,
                    height: r.get(8)?,
                    rotation: r.get(9)?,
                    z_index: r.get(10)?,
                    props_json: r.get(11)?,
                })
            })
            .map_err(db_err)?;
        for row in rows {
            push_op(clock, row.map_err(db_err)?);
        }
    }

    Ok(ops)
}

#[derive(Debug, Clone)]
struct DirtyEntry {
    seq: i64,
    entity_type: String,
    entity_id: String,
    field_name: String,
    action: String,
    aux_text: String,
    changed_at: i64,
}

/// 仅将 `sync_change_log` 中 `(from_seq_exclusive, to_seq_inclusive]` 的增量记录物化为规范 `OpEntry`。
///
/// 复杂度严格为 `O(变更数)`，空闲轮询直接返回空向量、零表扫描。
pub fn materialize_dirty_ops(
    conn: &Connection,
    target_root_id: &str,
    from_seq_exclusive: i64,
    to_seq_inclusive: i64,
    clock: &mut HlcClock,
    device_id: &str,
) -> MiaoResult<Vec<OpEntry>> {
    if to_seq_inclusive <= from_seq_exclusive {
        return Ok(Vec::new());
    }

    let raw_entries: Vec<DirtyEntry> = {
        let mut stmt = conn
            .prepare(
                "SELECT seq, entity_type, entity_id, field_name, action, aux_text, changed_at
                 FROM sync_change_log
                 WHERE seq > ?1 AND seq <= ?2
                 ORDER BY seq ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![from_seq_exclusive, to_seq_inclusive], |r| {
                Ok(DirtyEntry {
                    seq: r.get(0)?,
                    entity_type: r.get(1)?,
                    entity_id: r.get(2)?,
                    field_name: r.get(3)?,
                    action: r.get(4)?,
                    aux_text: r.get(5)?,
                    changed_at: r.get(6)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)?
    };

    if raw_entries.is_empty() {
        return Ok(Vec::new());
    }

    // 同槽位折叠：同一 (entity_type, entity_id, field_name) 仅保留最后一次动作与时间戳
    let mut coalesced: HashMap<(String, String, String), DirtyEntry> =
        HashMap::with_capacity(raw_entries.len());
    for entry in raw_entries {
        let key = (
            entry.entity_type.clone(),
            entry.entity_id.clone(),
            entry.field_name.clone(),
        );
        coalesced.insert(key, entry);
    }

    // 收集已删除主实体，避免为已被删除的父实体继续发出无效子表 Upsert
    let deleted_assets: HashSet<String> = coalesced
        .values()
        .filter(|e| e.entity_type == "asset" && e.field_name == "__base" && e.action == "delete")
        .map(|e| e.entity_id.clone())
        .collect();
    let deleted_folders: HashSet<String> = coalesced
        .values()
        .filter(|e| e.entity_type == "folder" && e.action == "delete")
        .map(|e| e.entity_id.clone())
        .collect();
    let deleted_boards: HashSet<String> = coalesced
        .values()
        .filter(|e| e.entity_type == "board" && e.action == "delete")
        .map(|e| e.entity_id.clone())
        .collect();

    // 缓存校验过的 asset_id 归属（是否属于 target_root_id）
    let mut asset_in_root_cache: HashMap<String, bool> = HashMap::new();
    let mut is_asset_in_root = |asset_id: &str| -> MiaoResult<bool> {
        if let Some(&cached) = asset_in_root_cache.get(asset_id) {
            return Ok(cached);
        }
        let ok: bool = conn
            .query_row(
                "SELECT 1 FROM assets WHERE id = ?1 AND root_id = ?2",
                params![asset_id, target_root_id],
                |_| Ok(true),
            )
            .optional()
            .map_err(db_err)?
            .unwrap_or(false);
        asset_in_root_cache.insert(asset_id.to_string(), ok);
        Ok(ok)
    };

    // 按外键依赖分层收集 `(order_bucket, sort_tie, changed_at, OpKind)`
    let mut staged: Vec<(u8, String, i64, OpKind)> = Vec::with_capacity(coalesced.len());

    let mut entries: Vec<DirtyEntry> = coalesced.into_values().collect();
    entries.sort_by_key(|e| e.seq);

    for entry in entries {
        match entry.entity_type.as_str() {
            "folder" => {
                if entry.action == "delete" {
                    staged.push((
                        12,
                        entry.entity_id.clone(),
                        entry.changed_at,
                        OpKind::FolderDelete {
                            id: entry.entity_id,
                        },
                    ));
                } else {
                    let row: Option<(Option<String>, String, String, String, Option<String>, Option<String>)> = conn
                        .query_row(
                            "SELECT parent_id, name, path, sort_order, color, icon FROM folders WHERE id = ?1",
                            params![entry.entity_id],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
                        )
                        .optional()
                        .map_err(db_err)?;
                    if let Some((parent_id, name, path, sort_order, color, icon)) = row {
                        staged.push((
                            1,
                            path.clone(),
                            entry.changed_at,
                            OpKind::FolderUpsert {
                                id: entry.entity_id,
                                parent_id,
                                name,
                                path,
                                sort_order,
                                color,
                                icon,
                            },
                        ));
                    }
                }
            }

            "asset" => {
                if entry.field_name == "__base" && entry.action == "delete" {
                    if entry.aux_text.is_empty() || entry.aux_text == target_root_id {
                        staged.push((
                            13,
                            entry.entity_id.clone(),
                            entry.changed_at,
                            OpKind::AssetDelete {
                                id: entry.entity_id,
                            },
                        ));
                    }
                    continue;
                }
                if deleted_assets.contains(&entry.entity_id) {
                    continue;
                }
                if !is_asset_in_root(&entry.entity_id)? {
                    continue;
                }
                match entry.field_name.as_str() {
                    "__base" => {
                        let row: Option<OpKind> = conn
                            .query_row(
                                "SELECT rel_path, file_name, ext, file_size, file_hash,
                                        natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                                        icc_profile, hdr_type, imported_at, mtime_ms
                                 FROM assets WHERE id = ?1 AND root_id = ?2",
                                params![entry.entity_id, target_root_id],
                                |r| {
                                    Ok(OpKind::AssetUpsert {
                                        id: entry.entity_id.clone(),
                                        rel_path: r.get(0)?,
                                        file_name: r.get(1)?,
                                        ext: r.get(2)?,
                                        file_size: r.get(3)?,
                                        file_hash: r.get(4)?,
                                        natural_width: r.get(5)?,
                                        natural_height: r.get(6)?,
                                        aspect_ratio: r.get(7)?,
                                        color_mode: r.get(8)?,
                                        bit_depth: r.get(9)?,
                                        icc_profile: r.get(10)?,
                                        hdr_type: r.get(11)?,
                                        imported_at: r.get(12)?,
                                        mtime_ms: r.get(13)?,
                                    })
                                },
                            )
                            .optional()
                            .map_err(db_err)?;
                        if let Some(op) = row {
                            staged.push((2, entry.entity_id, entry.changed_at, op));
                        }
                    }
                    "rating" => {
                        if let Some(rating) = conn
                            .query_row(
                                "SELECT rating FROM assets WHERE id = ?1",
                                params![entry.entity_id],
                                |r| r.get::<_, i64>(0),
                            )
                            .optional()
                            .map_err(db_err)?
                        {
                            staged.push((
                                3,
                                format!("{}:rating", entry.entity_id),
                                entry.changed_at,
                                OpKind::AssetSetField {
                                    asset_id: entry.entity_id,
                                    change: AssetFieldValue::Rating(rating),
                                },
                            ));
                        }
                    }
                    "note" => {
                        if let Some(note) = conn
                            .query_row(
                                "SELECT note FROM assets WHERE id = ?1",
                                params![entry.entity_id],
                                |r| r.get::<_, String>(0),
                            )
                            .optional()
                            .map_err(db_err)?
                        {
                            staged.push((
                                3,
                                format!("{}:note", entry.entity_id),
                                entry.changed_at,
                                OpKind::AssetSetField {
                                    asset_id: entry.entity_id,
                                    change: AssetFieldValue::Note(note),
                                },
                            ));
                        }
                    }
                    "source_url" => {
                        if let Some(url) = conn
                            .query_row(
                                "SELECT source_url FROM assets WHERE id = ?1",
                                params![entry.entity_id],
                                |r| r.get::<_, String>(0),
                            )
                            .optional()
                            .map_err(db_err)?
                        {
                            staged.push((
                                3,
                                format!("{}:source_url", entry.entity_id),
                                entry.changed_at,
                                OpKind::AssetSetField {
                                    asset_id: entry.entity_id,
                                    change: AssetFieldValue::SourceUrl(url),
                                },
                            ));
                        }
                    }
                    "is_trashed" => {
                        if let Some((is_trashed, trashed_at)) = conn
                            .query_row(
                                "SELECT is_trashed, trashed_at FROM assets WHERE id = ?1",
                                params![entry.entity_id],
                                |r| Ok((r.get::<_, i64>(0)? != 0, r.get::<_, Option<i64>>(1)?)),
                            )
                            .optional()
                            .map_err(db_err)?
                        {
                            staged.push((
                                3,
                                format!("{}:is_trashed", entry.entity_id),
                                entry.changed_at,
                                OpKind::AssetSetField {
                                    asset_id: entry.entity_id,
                                    change: AssetFieldValue::Trashed {
                                        is_trashed,
                                        trashed_at,
                                    },
                                },
                            ));
                        }
                    }
                    _ => {}
                }
            }

            "asset_tag" => {
                if deleted_assets.contains(&entry.entity_id) {
                    continue;
                }
                if !is_asset_in_root(&entry.entity_id)? {
                    continue;
                }
                let tag_name = if entry.aux_text.trim().is_empty() {
                    entry.field_name.clone()
                } else {
                    entry.aux_text.clone()
                };
                if tag_name.trim().is_empty() {
                    continue;
                }
                let present = entry.action != "delete";
                if present {
                    // 验证关联确实仍存在（避免瞬时插入又回滚）
                    let still_exists: bool = conn
                        .query_row(
                            "SELECT 1 FROM asset_tags at JOIN tags t ON t.id = at.tag_id
                             WHERE at.asset_id = ?1 AND lower(trim(t.name)) = ?2",
                            params![entry.entity_id, entry.field_name],
                            |_| Ok(true),
                        )
                        .optional()
                        .map_err(db_err)?
                        .unwrap_or(false);
                    if !still_exists {
                        continue;
                    }
                }
                staged.push((
                    4,
                    format!("{}:{}", entry.entity_id, entry.field_name),
                    entry.changed_at,
                    OpKind::AssetTagSet {
                        asset_id: entry.entity_id,
                        tag_name,
                        present,
                    },
                ));
            }

            "asset_folder" => {
                if deleted_assets.contains(&entry.entity_id) {
                    continue;
                }
                if entry.action != "delete" && deleted_folders.contains(&entry.field_name) {
                    continue;
                }
                if !is_asset_in_root(&entry.entity_id)? {
                    continue;
                }
                let present = entry.action != "delete";
                if present {
                    let still_exists: bool = conn
                        .query_row(
                            "SELECT 1 FROM asset_folders WHERE asset_id = ?1 AND folder_id = ?2",
                            params![entry.entity_id, entry.field_name],
                            |_| Ok(true),
                        )
                        .optional()
                        .map_err(db_err)?
                        .unwrap_or(false);
                    if !still_exists {
                        continue;
                    }
                }
                staged.push((
                    5,
                    format!("{}:{}", entry.entity_id, entry.field_name),
                    entry.changed_at,
                    OpKind::AssetFolderSet {
                        asset_id: entry.entity_id,
                        folder_id: entry.field_name,
                        present,
                    },
                ));
            }

            "annotation" => {
                if deleted_assets.contains(&entry.aux_text) {
                    continue;
                }
                if entry.action == "delete" {
                    if !entry.aux_text.is_empty() && !is_asset_in_root(&entry.aux_text)? {
                        continue;
                    }
                    staged.push((
                        6,
                        entry.entity_id.clone(),
                        entry.changed_at,
                        OpKind::AnnotationDelete {
                            id: entry.entity_id,
                            asset_id: entry.aux_text,
                        },
                    ));
                } else {
                    let row: Option<(String, f64, f64, String, String)> = conn
                        .query_row(
                            "SELECT an.asset_id, an.x_norm, an.y_norm, an.content, an.color
                             FROM asset_annotations an
                             JOIN assets a ON a.id = an.asset_id
                             WHERE an.id = ?1 AND a.root_id = ?2",
                            params![entry.entity_id, target_root_id],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                        )
                        .optional()
                        .map_err(db_err)?;
                    if let Some((asset_id, x_norm, y_norm, content, color)) = row {
                        staged.push((
                            6,
                            entry.entity_id.clone(),
                            entry.changed_at,
                            OpKind::AnnotationUpsert {
                                id: entry.entity_id,
                                asset_id,
                                x_norm,
                                y_norm,
                                content,
                                color,
                            },
                        ));
                    }
                }
            }

            "plugin_meta" => {
                if deleted_assets.contains(&entry.entity_id) {
                    continue;
                }
                if !is_asset_in_root(&entry.entity_id)? {
                    continue;
                }
                let Some((plugin_id, meta_key)) = entry.field_name.split_once('\x1f') else {
                    continue;
                };
                if entry.action == "delete" {
                    staged.push((
                        7,
                        format!("{}:{}", entry.entity_id, entry.field_name),
                        entry.changed_at,
                        OpKind::PluginMetaSet {
                            asset_id: entry.entity_id,
                            plugin_id: plugin_id.to_string(),
                            meta_key: meta_key.to_string(),
                            present: false,
                            meta_value: String::new(),
                            num_value: None,
                        },
                    ));
                } else {
                    let row: Option<(String, Option<f64>)> = conn
                        .query_row(
                            "SELECT meta_value, num_value FROM plugin_asset_meta
                             WHERE asset_id = ?1 AND plugin_id = ?2 AND meta_key = ?3",
                            params![entry.entity_id, plugin_id, meta_key],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .optional()
                        .map_err(db_err)?;
                    if let Some((meta_value, num_value)) = row {
                        staged.push((
                            7,
                            format!("{}:{}", entry.entity_id, entry.field_name),
                            entry.changed_at,
                            OpKind::PluginMetaSet {
                                asset_id: entry.entity_id,
                                plugin_id: plugin_id.to_string(),
                                meta_key: meta_key.to_string(),
                                present: true,
                                meta_value,
                                num_value,
                            },
                        ));
                    }
                }
            }

            "board" => {
                if entry.action == "delete" {
                    staged.push((
                        11,
                        entry.entity_id.clone(),
                        entry.changed_at,
                        OpKind::BoardDelete {
                            id: entry.entity_id,
                        },
                    ));
                } else {
                    let row: Option<(String, Option<String>, f64, f64, f64, String)> = conn
                        .query_row(
                            "SELECT name, folder_id, viewport_x, viewport_y, viewport_zoom, bg_style
                             FROM boards WHERE id = ?1",
                            params![entry.entity_id],
                            |r| {
                                Ok((
                                    r.get(0)?,
                                    r.get(1)?,
                                    r.get(2)?,
                                    r.get(3)?,
                                    r.get(4)?,
                                    r.get(5)?,
                                ))
                            },
                        )
                        .optional()
                        .map_err(db_err)?;
                    if let Some((name, folder_id, viewport_x, viewport_y, viewport_zoom, bg_style)) =
                        row
                    {
                        staged.push((
                            8,
                            entry.entity_id.clone(),
                            entry.changed_at,
                            OpKind::BoardUpsert {
                                id: entry.entity_id,
                                name,
                                folder_id,
                                viewport_x,
                                viewport_y,
                                viewport_zoom,
                                bg_style,
                            },
                        ));
                    }
                }
            }

            "board_node" => {
                if deleted_boards.contains(&entry.aux_text) {
                    continue;
                }
                if entry.action == "delete" {
                    staged.push((
                        10,
                        entry.entity_id.clone(),
                        entry.changed_at,
                        OpKind::BoardNodeDelete {
                            board_id: entry.aux_text,
                            node_id: entry.entity_id,
                        },
                    ));
                } else {
                    let row: Option<(
                        String,
                        Option<String>,
                        String,
                        Option<String>,
                        f64,
                        f64,
                        f64,
                        f64,
                        f64,
                        String,
                        String,
                    )> = conn
                        .query_row(
                            "SELECT board_id, parent_id, type, asset_id, x, y, width, height, rotation, z_index, props_json
                             FROM board_nodes WHERE id = ?1",
                            params![entry.entity_id],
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
                                    r.get(8)?,
                                    r.get(9)?,
                                    r.get(10)?,
                                ))
                            },
                        )
                        .optional()
                        .map_err(db_err)?;
                    if let Some((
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
                    )) = row
                    {
                        let parent_rank = if parent_id.is_none() { "0" } else { "1" };
                        staged.push((
                            9,
                            format!("{parent_rank}:{z_index}:{}", entry.entity_id),
                            entry.changed_at,
                            OpKind::BoardNodeUpsert {
                                id: entry.entity_id,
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
                            },
                        ));
                    }
                }
            }

            _ => {}
        }
    }

    staged.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let now_ms = system_now_ms();
    let mut ops = Vec::with_capacity(staged.len());
    for (_, _, changed_at, kind) in staged {
        let ts = if changed_at > 0 {
            (changed_at as u64).min(now_ms)
        } else {
            now_ms
        };
        ops.push(OpEntry {
            op_id: crate::db::ids::new_id(),
            hlc: clock.tick(ts).to_canonical(),
            device_id: device_id.to_string(),
            kind,
        });
    }

    Ok(ops)
}
