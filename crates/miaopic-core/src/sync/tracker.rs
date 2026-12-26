//! 基于 SQLite 本地变更跟踪表（`sync_change_log` + 表驱动触发器）的增量 OpLog 采集器。

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use rusqlite::{params, Connection, OptionalExtension, Params, Row};

use crate::error::MiaoResult;
use crate::sync::hlc::{system_now_ms, HlcClock};
use crate::sync::oplog::{AssetFieldValue, OpEntry, OpKind, SyncedAiMeta, SyncedExifMeta, SyncedLora};

const SUPPRESS_WHEN: &str = "(SELECT active FROM sync_suppress WHERE id = 1) = 0";
const NOW_MS_EXPR: &str = "CAST(unixepoch('subsec') * 1000 AS INTEGER)";

#[derive(Clone, Copy)]
enum DiffCmp {
    Eq,
    OptStr,
    OptI64,
    IsNot,
}

fn log_values(entity: &str, id_expr: &str, field_expr: &str, action: &str, aux_expr: &str) -> String {
    format!(
        "INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at) \
         VALUES ('{entity}', {id_expr}, {field_expr}, '{action}', {aux_expr}, {NOW_MS_EXPR});"
    )
}

fn log_select(
    entity: &str,
    id_expr: &str,
    field_expr: &str,
    action: &str,
    aux_expr: &str,
    from_where: &str,
) -> String {
    format!(
        "INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at) \
         SELECT '{entity}', {id_expr}, {field_expr}, '{action}', {aux_expr}, {NOW_MS_EXPR} {from_where};"
    )
}

fn push_trigger(sql: &mut String, name: &str, event: &str, extra_when: Option<&str>, body: &str) {
    let _ = write!(sql, "CREATE TRIGGER IF NOT EXISTS {name} {event} WHEN {SUPPRESS_WHEN}");
    if let Some(cond) = extra_when {
        let _ = write!(sql, " AND ({cond})");
    }
    let _ = writeln!(sql, " BEGIN {body} END;");
}

fn diff_clause(cols: &[(&str, DiffCmp)]) -> String {
    cols.iter()
        .map(|(c, cmp)| match cmp {
            DiffCmp::Eq => format!("OLD.{c} != NEW.{c}"),
            DiffCmp::OptStr => format!("COALESCE(OLD.{c}, '') != COALESCE(NEW.{c}, '')"),
            DiffCmp::OptI64 => format!("COALESCE(OLD.{c}, -1) != COALESCE(NEW.{c}, -1)"),
            DiffCmp::IsNot => format!("OLD.{c} IS NOT NEW.{c}"),
        })
        .collect::<Vec<_>>()
        .join(" OR ")
}

fn col_list(cols: &[(&str, DiffCmp)]) -> String {
    cols.iter().map(|(c, _)| *c).collect::<Vec<_>>().join(", ")
}

struct CrudTriggerSpec<'a> {
    prefix: &'a str,
    table: &'a str,
    entity: &'a str,
    id_col: &'a str,
    field_new: &'a str,
    field_old: &'a str,
    aux_new: &'a str,
    aux_old: &'a str,
    before_delete: bool,
    extra_del_body: Option<String>,
    update_cols: &'a [(&'a str, DiffCmp)],
}

fn build_sync_triggers_sql() -> String {
    let mut sql = String::with_capacity(8192);
    sql.push_str(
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
        );\n",
    );

    // 1. 标准三件套（INSERT / UPDATE / DELETE）表驱动生成
    let folder_cascade = log_select(
        "folder",
        "f.id",
        "'__row'",
        "delete",
        "''",
        "FROM folders f WHERE f.id != OLD.id AND substr(f.path, 1, length(OLD.path)) = OLD.path",
    );
    let specs = [
        CrudTriggerSpec {
            prefix: "trg_sync_folders",
            table: "folders",
            entity: "folder",
            id_col: "id",
            field_new: "'__row'",
            field_old: "'__row'",
            aux_new: "''",
            aux_old: "''",
            before_delete: true,
            extra_del_body: Some(folder_cascade),
            update_cols: &[
                ("parent_id", DiffCmp::OptStr),
                ("name", DiffCmp::Eq),
                ("path", DiffCmp::Eq),
                ("sort_order", DiffCmp::Eq),
                ("color", DiffCmp::OptStr),
                ("icon", DiffCmp::OptStr),
            ],
        },
        CrudTriggerSpec {
            prefix: "trg_sync_boards",
            table: "boards",
            entity: "board",
            id_col: "id",
            field_new: "'__row'",
            field_old: "'__row'",
            aux_new: "''",
            aux_old: "''",
            before_delete: true,
            extra_del_body: None,
            update_cols: &[
                ("name", DiffCmp::Eq),
                ("folder_id", DiffCmp::OptStr),
                ("viewport_x", DiffCmp::Eq),
                ("viewport_y", DiffCmp::Eq),
                ("viewport_zoom", DiffCmp::Eq),
                ("bg_style", DiffCmp::Eq),
            ],
        },
        CrudTriggerSpec {
            prefix: "trg_sync_board_nodes",
            table: "board_nodes",
            entity: "board_node",
            id_col: "id",
            field_new: "'__row'",
            field_old: "'__row'",
            aux_new: "NEW.board_id",
            aux_old: "OLD.board_id",
            before_delete: false,
            extra_del_body: None,
            update_cols: &[
                ("board_id", DiffCmp::Eq),
                ("parent_id", DiffCmp::OptStr),
                ("type", DiffCmp::Eq),
                ("asset_id", DiffCmp::OptStr),
                ("x", DiffCmp::Eq),
                ("y", DiffCmp::Eq),
                ("width", DiffCmp::Eq),
                ("height", DiffCmp::Eq),
                ("rotation", DiffCmp::Eq),
                ("z_index", DiffCmp::Eq),
                ("props_json", DiffCmp::Eq),
            ],
        },
        CrudTriggerSpec {
            prefix: "trg_sync_annotations",
            table: "asset_annotations",
            entity: "annotation",
            id_col: "id",
            field_new: "'__row'",
            field_old: "'__row'",
            aux_new: "NEW.asset_id",
            aux_old: "OLD.asset_id",
            before_delete: false,
            extra_del_body: None,
            update_cols: &[
                ("x_norm", DiffCmp::Eq),
                ("y_norm", DiffCmp::Eq),
                ("content", DiffCmp::Eq),
                ("color", DiffCmp::Eq),
            ],
        },
        CrudTriggerSpec {
            prefix: "trg_sync_plugin_meta",
            table: "plugin_asset_meta",
            entity: "plugin_meta",
            id_col: "asset_id",
            field_new: "NEW.plugin_id || char(31) || NEW.meta_key",
            field_old: "OLD.plugin_id || char(31) || OLD.meta_key",
            aux_new: "''",
            aux_old: "''",
            before_delete: false,
            extra_del_body: None,
            update_cols: &[("meta_value", DiffCmp::Eq), ("num_value", DiffCmp::IsNot)],
        },
        CrudTriggerSpec {
            prefix: "trg_sync_stacks",
            table: "asset_stacks",
            entity: "stack",
            id_col: "id",
            field_new: "'__row'",
            field_old: "'__row'",
            aux_new: "''",
            aux_old: "''",
            before_delete: true,
            extra_del_body: None,
            update_cols: &[
                ("kind", DiffCmp::Eq),
                ("title", DiffCmp::Eq),
                ("cover_asset_id", DiffCmp::OptStr),
            ],
        },
        CrudTriggerSpec {
            prefix: "trg_sync_smart_folders",
            table: "smart_folders",
            entity: "smart_folder",
            id_col: "id",
            field_new: "'__row'",
            field_old: "'__row'",
            aux_new: "''",
            aux_old: "''",
            before_delete: true,
            extra_del_body: None,
            update_cols: &[
                ("name", DiffCmp::Eq),
                ("query_text", DiffCmp::Eq),
                ("ast_json", DiffCmp::Eq),
                ("sort_order", DiffCmp::Eq),
            ],
        },
        CrudTriggerSpec {
            prefix: "trg_sync_ref_packs",
            table: "reference_packs",
            entity: "ref_pack",
            id_col: "id",
            field_new: "'__row'",
            field_old: "'__row'",
            aux_new: "''",
            aux_old: "''",
            before_delete: true,
            extra_del_body: None,
            update_cols: &[
                ("name", DiffCmp::Eq),
                ("prompt_template", DiffCmp::Eq),
                ("negative_prompt", DiffCmp::Eq),
                ("style_notes", DiffCmp::Eq),
                ("source_board_id", DiffCmp::OptStr),
                ("source_frame_id", DiffCmp::OptStr),
            ],
        },
    ];

    for s in &specs {
        let id_new = format!("NEW.{}", s.id_col);
        let id_old = format!("OLD.{}", s.id_col);
        let upsert_body = log_values(s.entity, &id_new, s.field_new, "upsert", s.aux_new);
        push_trigger(&mut sql, &format!("{}_ai", s.prefix), &format!("AFTER INSERT ON {}", s.table), None, &upsert_body);
        push_trigger(
            &mut sql,
            &format!("{}_au", s.prefix),
            &format!("AFTER UPDATE OF {} ON {}", col_list(s.update_cols), s.table),
            Some(&diff_clause(s.update_cols)),
            &upsert_body,
        );
        let del_suffix = if s.before_delete { "bd" } else { "ad" };
        let del_timing = if s.before_delete { "BEFORE DELETE" } else { "AFTER DELETE" };
        let mut del_body = log_values(s.entity, &id_old, s.field_old, "delete", s.aux_old);
        if let Some(extra) = &s.extra_del_body {
            del_body.push(' ');
            del_body.push_str(extra);
        }
        push_trigger(&mut sql, &format!("{}_{del_suffix}", s.prefix), &format!("{del_timing} ON {}", s.table), None, &del_body);
    }

    // 2. assets（基础字段 + 4 个独立 LWW 并发字段）
    let mut asset_ai = log_values("asset", "NEW.id", "'__base'", "upsert", "NEW.root_id");
    for (field, cond) in [
        ("rating", "NEW.rating != 0"),
        ("note", "NEW.note != ''"),
        ("source_url", "NEW.source_url != ''"),
        ("is_trashed", "NEW.is_trashed != 0"),
    ] {
        asset_ai.push(' ');
        asset_ai.push_str(&log_select("asset", "NEW.id", &format!("'{field}'"), "upsert", "NEW.root_id", &format!("WHERE {cond}")));
    }
    push_trigger(&mut sql, "trg_sync_assets_ai", "AFTER INSERT ON assets", None, &asset_ai);

    let asset_base_cols = [
        ("rel_path", DiffCmp::Eq), ("file_name", DiffCmp::Eq), ("ext", DiffCmp::Eq),
        ("file_size", DiffCmp::Eq), ("file_hash", DiffCmp::Eq), ("natural_width", DiffCmp::Eq),
        ("natural_height", DiffCmp::Eq), ("aspect_ratio", DiffCmp::Eq), ("color_mode", DiffCmp::Eq),
        ("bit_depth", DiffCmp::Eq), ("icc_profile", DiffCmp::OptStr), ("hdr_type", DiffCmp::Eq),
        ("mtime_ms", DiffCmp::Eq),
    ];
    push_trigger(
        &mut sql,
        "trg_sync_assets_au_base",
        &format!("AFTER UPDATE OF {} ON assets", col_list(&asset_base_cols)),
        Some(&diff_clause(&asset_base_cols)),
        &log_values("asset", "NEW.id", "'__base'", "upsert", "NEW.root_id"),
    );
    // 独立 phash 触发器（确保已建旧触发器的存量库升级后也能自动捕获 phash 计算结果）
    push_trigger(
        &mut sql,
        "trg_sync_assets_au_phash",
        "AFTER UPDATE OF phash ON assets",
        Some("OLD.phash IS NOT NEW.phash"),
        &log_values("asset", "NEW.id", "'__base'", "upsert", "NEW.root_id"),
    );
    type FieldTriggerSpec<'a> = (&'a str, &'a str, &'a [(&'a str, DiffCmp)]);
    let asset_field_triggers: [FieldTriggerSpec<'_>; 4] = [
        ("trg_sync_assets_au_rating", "rating", &[("rating", DiffCmp::Eq)]),
        ("trg_sync_assets_au_note", "note", &[("note", DiffCmp::Eq)]),
        ("trg_sync_assets_au_url", "source_url", &[("source_url", DiffCmp::Eq)]),
        ("trg_sync_assets_au_trash", "is_trashed", &[("is_trashed", DiffCmp::Eq), ("trashed_at", DiffCmp::OptI64)]),
    ];
    for (name, field, cols) in asset_field_triggers {
        push_trigger(
            &mut sql,
            name,
            &format!("AFTER UPDATE OF {} ON assets", col_list(cols)),
            Some(&diff_clause(cols)),
            &log_values("asset", "NEW.id", &format!("'{field}'"), "upsert", "NEW.root_id"),
        );
    }
    push_trigger(
        &mut sql,
        "trg_sync_assets_ad",
        "AFTER DELETE ON assets",
        None,
        &log_values("asset", "OLD.id", "'__base'", "delete", "OLD.root_id"),
    );

    // 3. asset_tags / tags & asset_folders
    push_trigger(
        &mut sql,
        "trg_sync_asset_tags_ai",
        "AFTER INSERT ON asset_tags",
        None,
        &log_select("asset_tag", "NEW.asset_id", "lower(trim(t.name))", "upsert", "t.name", "FROM tags t WHERE t.id = NEW.tag_id AND trim(t.name) != ''"),
    );
    push_trigger(
        &mut sql,
        "trg_sync_asset_tags_ad",
        "AFTER DELETE ON asset_tags",
        None,
        &log_select("asset_tag", "OLD.asset_id", "lower(trim(t.name))", "delete", "t.name", "FROM tags t WHERE t.id = OLD.tag_id AND trim(t.name) != ''"),
    );
    push_trigger(
        &mut sql,
        "trg_sync_tags_bd",
        "BEFORE DELETE ON tags",
        Some("trim(OLD.name) != ''"),
        &log_select("asset_tag", "at.asset_id", "lower(trim(OLD.name))", "delete", "OLD.name", "FROM asset_tags at WHERE at.tag_id = OLD.id"),
    );
    let tags_bu_body = format!(
        "{} {}",
        log_select("asset_tag", "at.asset_id", "lower(trim(OLD.name))", "delete", "OLD.name", "FROM asset_tags at WHERE at.tag_id = OLD.id AND trim(OLD.name) != ''"),
        log_select("asset_tag", "at.asset_id", "lower(trim(NEW.name))", "upsert", "NEW.name", "FROM asset_tags at WHERE at.tag_id = OLD.id AND trim(NEW.name) != ''"),
    );
    push_trigger(
        &mut sql,
        "trg_sync_tags_bu",
        "BEFORE UPDATE OF name ON tags",
        Some("lower(trim(OLD.name)) != lower(trim(NEW.name))"),
        &tags_bu_body,
    );
    push_trigger(
        &mut sql,
        "trg_sync_asset_folders_ai",
        "AFTER INSERT ON asset_folders",
        None,
        &log_values("asset_folder", "NEW.asset_id", "NEW.folder_id", "upsert", "''"),
    );
    push_trigger(
        &mut sql,
        "trg_sync_asset_folders_ad",
        "AFTER DELETE ON asset_folders",
        None,
        &log_values("asset_folder", "OLD.asset_id", "OLD.folder_id", "delete", "''"),
    );

    // 4. A 类扩展：标签颜色/分组、EXIF 元数据、AI 元数据（含 LoRA）、叠放项
    push_trigger(
        &mut sql,
        "trg_sync_tag_meta_ai",
        "AFTER INSERT ON tags",
        Some("trim(NEW.name) != '' AND (NEW.color IS NOT NULL OR NEW.group_name != '')"),
        &log_values("tag_meta", "lower(trim(NEW.name))", "'__meta'", "upsert", "NEW.name"),
    );
    push_trigger(
        &mut sql,
        "trg_sync_tag_meta_au",
        "AFTER UPDATE OF name, color, group_name ON tags",
        Some(
            "trim(NEW.name) != '' AND (\
                COALESCE(OLD.color, '') != COALESCE(NEW.color, '') \
                OR OLD.group_name != NEW.group_name \
                OR (OLD.name != NEW.name AND (NEW.color IS NOT NULL OR NEW.group_name != ''))\
            )",
        ),
        &log_values("tag_meta", "lower(trim(NEW.name))", "'__meta'", "upsert", "NEW.name"),
    );

    push_trigger(
        &mut sql,
        "trg_sync_asset_exif_ai",
        "AFTER INSERT ON asset_exif_metadata",
        None,
        &log_values("asset_exif", "NEW.asset_id", "'__row'", "upsert", "''"),
    );
    push_trigger(
        &mut sql,
        "trg_sync_asset_exif_au",
        "AFTER UPDATE ON asset_exif_metadata",
        None,
        &log_values("asset_exif", "NEW.asset_id", "'__row'", "upsert", "''"),
    );
    push_trigger(
        &mut sql,
        "trg_sync_asset_exif_ad",
        "AFTER DELETE ON asset_exif_metadata",
        None,
        &log_values("asset_exif", "OLD.asset_id", "'__row'", "delete", "''"),
    );

    push_trigger(
        &mut sql,
        "trg_sync_asset_ai_ai",
        "AFTER INSERT ON asset_ai_metadata",
        None,
        &log_values("asset_ai", "NEW.asset_id", "'__row'", "upsert", "''"),
    );
    push_trigger(
        &mut sql,
        "trg_sync_asset_ai_au",
        "AFTER UPDATE ON asset_ai_metadata",
        None,
        &log_values("asset_ai", "NEW.asset_id", "'__row'", "upsert", "''"),
    );
    push_trigger(
        &mut sql,
        "trg_sync_asset_ai_ad",
        "AFTER DELETE ON asset_ai_metadata",
        None,
        &log_values("asset_ai", "OLD.asset_id", "'__row'", "delete", "''"),
    );
    push_trigger(
        &mut sql,
        "trg_sync_asset_loras_ai",
        "AFTER INSERT ON asset_loras",
        None,
        &log_values("asset_ai", "NEW.asset_id", "'__row'", "upsert", "''"),
    );
    push_trigger(
        &mut sql,
        "trg_sync_asset_loras_au",
        "AFTER UPDATE ON asset_loras",
        None,
        &log_values("asset_ai", "NEW.asset_id", "'__row'", "upsert", "''"),
    );
    push_trigger(
        &mut sql,
        "trg_sync_asset_loras_ad",
        "AFTER DELETE ON asset_loras",
        None,
        &log_values("asset_ai", "OLD.asset_id", "'__row'", "upsert", "''"),
    );

    push_trigger(
        &mut sql,
        "trg_sync_stack_items_ai",
        "AFTER INSERT ON asset_stack_items",
        None,
        &log_values("stack_item", "NEW.stack_id", "NEW.asset_id", "upsert", "''"),
    );
    push_trigger(
        &mut sql,
        "trg_sync_stack_items_au",
        "AFTER UPDATE OF sort_order ON asset_stack_items",
        Some("OLD.sort_order != NEW.sort_order"),
        &log_values("stack_item", "NEW.stack_id", "NEW.asset_id", "upsert", "''"),
    );
    push_trigger(
        &mut sql,
        "trg_sync_stack_items_ad",
        "AFTER DELETE ON asset_stack_items",
        None,
        &log_values("stack_item", "OLD.stack_id", "OLD.asset_id", "delete", "''"),
    );

    // 5. B 类扩展：参考包条目（严禁为 C 类表 ai_chat_* / asset_embeddings* / ai_library_prefs 建触发器）
    push_trigger(
        &mut sql,
        "trg_sync_ref_pack_items_ai",
        "AFTER INSERT ON reference_pack_items",
        None,
        &log_values("ref_pack_item", "NEW.pack_id", "NEW.asset_id", "upsert", "''"),
    );
    push_trigger(
        &mut sql,
        "trg_sync_ref_pack_items_au",
        "AFTER UPDATE OF role, weight, sort_order ON reference_pack_items",
        Some("OLD.role != NEW.role OR OLD.weight != NEW.weight OR OLD.sort_order != NEW.sort_order"),
        &log_values("ref_pack_item", "NEW.pack_id", "NEW.asset_id", "upsert", "''"),
    );
    push_trigger(
        &mut sql,
        "trg_sync_ref_pack_items_ad",
        "AFTER DELETE ON reference_pack_items",
        None,
        &log_values("ref_pack_item", "OLD.pack_id", "OLD.asset_id", "delete", "''"),
    );
    sql
}

/// 确保变更跟踪表与全部同步触发器存在（幂等；自动刷新旧库遗留的 `trg_sync_tag_meta_au` 定义）。
pub fn ensure_tracker_tables(conn: &Connection) -> MiaoResult<()> {
    let stale_tag_meta_trg = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'trigger' AND name = 'trg_sync_tag_meta_au'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .is_some_and(|ddl| !ddl.contains("AFTER UPDATE OF name, color, group_name ON tags"));
    if stale_tag_meta_trg {
        conn.execute_batch("DROP TRIGGER IF EXISTS trg_sync_tag_meta_au;")?;
    }
    conn.execute_batch(&build_sync_triggers_sql())?;
    Ok(())
}

/// 在远端 OpLog 合并期间临时屏蔽本地变更触发器，防止回声推送。
pub fn with_sync_suppressed<T>(
    conn: &Connection,
    f: impl FnOnce() -> MiaoResult<T>,
) -> MiaoResult<T> {
    conn.execute("UPDATE sync_suppress SET active = 1 WHERE id = 1", [])?;
    struct ResetGuard<'a>(&'a Connection);
    impl Drop for ResetGuard<'_> {
        fn drop(&mut self) {
            let _ = self.0.execute("UPDATE sync_suppress SET active = 0 WHERE id = 1", []);
        }
    }
    let _guard = ResetGuard(conn);
    f()
}

pub fn max_change_seq(conn: &Connection) -> MiaoResult<i64> {
    Ok(conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM sync_change_log", [], |r| r.get(0))?)
}

/// 精确删除本次同步已实际物化并覆盖的 `sync_change_log.seq`，避免多根目录同步误清另一根目录的未推编辑。
pub fn clear_change_log_seqs(conn: &Connection, seqs: &[i64]) -> MiaoResult<()> {
    if seqs.is_empty() {
        return Ok(());
    }
    for chunk in seqs.chunks(crate::db::util::SQL_IN_CHUNK) {
        let ph = crate::db::util::in_placeholders(1, chunk.len());
        let binds: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|s| s as &dyn rusqlite::ToSql).collect();
        conn.execute(&format!("DELETE FROM sync_change_log WHERE seq IN ({ph})"), binds.as_slice())?;
    }
    Ok(())
}

pub fn is_bootstrapped(conn: &Connection) -> MiaoResult<bool> {
    let val: Option<String> = conn
        .query_row("SELECT value FROM sync_meta WHERE key = 'bootstrapped'", [], |r| r.get(0))
        .optional()?;
    Ok(val.as_deref() == Some("1"))
}

pub fn mark_bootstrapped(conn: &Connection) -> MiaoResult<()> {
    conn.execute(
        "INSERT INTO sync_meta (key, value) VALUES ('bootstrapped', '1')
         ON CONFLICT(key) DO UPDATE SET value = '1'",
        [],
    )?;
    Ok(())
}

/// 按根目录作用域查询是否已完成首次全量快照引导（兼容历史单根目录库的全局 `'bootstrapped'` 标记）。
pub fn is_bootstrapped_for_root(conn: &Connection, root_id: &str) -> MiaoResult<bool> {
    let scoped_key = format!("bootstrapped:{root_id}");
    let scoped: Option<String> = conn
        .query_row("SELECT value FROM sync_meta WHERE key = ?1", params![scoped_key], |r| r.get(0))
        .optional()?;
    if let Some(v) = scoped {
        return Ok(v == "1");
    }
    let root_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM library_roots", [], |r| r.get(0))
        .unwrap_or(0);
    if root_count <= 1 {
        return is_bootstrapped(conn);
    }
    Ok(false)
}

/// 按根目录作用域写入首次引导完成标记（多根目录库互不串扰）。
pub fn mark_bootstrapped_for_root(conn: &Connection, root_id: &str) -> MiaoResult<()> {
    let scoped_key = format!("bootstrapped:{root_id}");
    conn.execute(
        "INSERT INTO sync_meta (key, value) VALUES (?1, '1')
         ON CONFLICT(key) DO UPDATE SET value = '1'",
        params![scoped_key],
    )?;
    Ok(())
}

// ===========================================================================
// 共享行→OpKind 映射（bootstrap 与 dirty 物化统一复用）
// ===========================================================================

const FOLDER_SELECT: &str = "SELECT id, parent_id, name, path, sort_order, color, icon FROM folders";
const ASSET_BASE_COLS: &str =
    "id, rel_path, file_name, ext, file_size, file_hash, phash, natural_width, natural_height, \
     aspect_ratio, color_mode, bit_depth, icc_profile, hdr_type, imported_at, mtime_ms";
const ANNOTATION_COLS: &str = "an.id, an.asset_id, an.x_norm, an.y_norm, an.content, an.color";
const BOARD_SELECT: &str =
    "SELECT id, name, folder_id, viewport_x, viewport_y, viewport_zoom, bg_style FROM boards";
const BOARD_NODE_SELECT: &str =
    "SELECT id, board_id, parent_id, type, asset_id, x, y, width, height, rotation, z_index, props_json FROM board_nodes";
const EXIF_COLS: &str =
    "e.asset_id, e.make, e.model, e.lens_make, e.lens_model, e.software, e.date_time_original, \
     e.exposure_time_s, e.exposure_label, e.f_number, e.iso, e.focal_length_mm, e.focal_length_35mm, \
     e.exposure_bias_ev, e.metering_mode, e.exposure_program, e.white_balance, e.flash, \
     e.color_space, e.orientation, e.artist, e.copyright, e.gps_lat, e.gps_lon, e.gps_alt, \
     e.raw_exif_json, e.parsed_hash, e.parser_version";
const AI_META_COLS: &str =
    "m.asset_id, m.generator, m.positive_prompt, m.negative_prompt, m.seed, m.sampler, m.steps, \
     m.cfg_scale, m.base_model, m.loras_json, m.raw_workflow_json, m.provenance_type, m.c2pa_json, \
     m.ocr_text, m.sharpness_score, m.scheduler, m.clip_skip, m.vae, m.model_hash, \
     m.extra_params_json, m.parsed_hash, m.parser_version";
const STACK_SELECT: &str = "SELECT id, kind, title, cover_asset_id FROM asset_stacks";
const SMART_FOLDER_SELECT: &str = "SELECT id, name, query_text, ast_json, sort_order FROM smart_folders";
const REF_PACK_SELECT: &str =
    "SELECT id, name, prompt_template, negative_prompt, style_notes, source_board_id, source_frame_id FROM reference_packs";

fn map_folder(r: &Row<'_>) -> rusqlite::Result<OpKind> {
    Ok(OpKind::FolderUpsert {
        id: r.get(0)?,
        parent_id: r.get(1)?,
        name: r.get(2)?,
        path: r.get(3)?,
        sort_order: r.get(4)?,
        color: r.get(5)?,
        icon: r.get(6)?,
    })
}

fn map_asset_base(r: &Row<'_>) -> rusqlite::Result<OpKind> {
    Ok(OpKind::AssetUpsert {
        id: r.get(0)?,
        rel_path: r.get(1)?,
        file_name: r.get(2)?,
        ext: r.get(3)?,
        file_size: r.get(4)?,
        file_hash: r.get(5)?,
        phash: r.get(6)?,
        natural_width: r.get(7)?,
        natural_height: r.get(8)?,
        aspect_ratio: r.get(9)?,
        color_mode: r.get(10)?,
        bit_depth: r.get(11)?,
        icc_profile: r.get(12)?,
        hdr_type: r.get(13)?,
        imported_at: r.get(14)?,
        mtime_ms: r.get(15)?,
    })
}

fn map_exif_row(r: &Row<'_>) -> rusqlite::Result<(String, SyncedExifMeta)> {
    Ok((
        r.get(0)?,
        SyncedExifMeta {
            make: r.get(1)?,
            model: r.get(2)?,
            lens_make: r.get(3)?,
            lens_model: r.get(4)?,
            software: r.get(5)?,
            date_time_original: r.get(6)?,
            exposure_time_s: r.get(7)?,
            exposure_label: r.get(8)?,
            f_number: r.get(9)?,
            iso: r.get(10)?,
            focal_length_mm: r.get(11)?,
            focal_length_35mm: r.get(12)?,
            exposure_bias_ev: r.get(13)?,
            metering_mode: r.get(14)?,
            exposure_program: r.get(15)?,
            white_balance: r.get(16)?,
            flash: r.get(17)?,
            color_space: r.get(18)?,
            orientation: r.get(19)?,
            artist: r.get(20)?,
            copyright: r.get(21)?,
            gps_lat: r.get(22)?,
            gps_lon: r.get(23)?,
            gps_alt: r.get(24)?,
            raw_exif_json: r.get(25)?,
            parsed_hash: r.get(26)?,
            parser_version: r.get(27)?,
        },
    ))
}

fn load_asset_loras(conn: &Connection, asset_id: &str) -> MiaoResult<Vec<SyncedLora>> {
    let mut stmt = conn.prepare_cached(
        "SELECT lora_name, weight FROM asset_loras WHERE asset_id = ?1 ORDER BY lora_name ASC",
    )?;
    let rows = stmt.query_map([asset_id], |r| {
        Ok(SyncedLora { lora_name: r.get(0)?, weight: r.get(1)? })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn map_ai_meta_row(r: &Row<'_>) -> rusqlite::Result<(String, SyncedAiMeta)> {
    Ok((
        r.get(0)?,
        SyncedAiMeta {
            generator: r.get(1)?,
            positive_prompt: r.get(2)?,
            negative_prompt: r.get(3)?,
            seed: r.get(4)?,
            sampler: r.get(5)?,
            steps: r.get(6)?,
            cfg_scale: r.get(7)?,
            base_model: r.get(8)?,
            loras_json: r.get(9)?,
            raw_workflow_json: r.get(10)?,
            provenance_type: r.get(11)?,
            c2pa_json: r.get(12)?,
            ocr_text: r.get(13)?,
            sharpness_score: r.get(14)?,
            scheduler: r.get(15)?,
            clip_skip: r.get(16)?,
            vae: r.get(17)?,
            model_hash: r.get(18)?,
            extra_params_json: r.get(19)?,
            parsed_hash: r.get(20)?,
            parser_version: r.get(21)?,
            loras: Vec::new(),
        },
    ))
}

fn map_stack(r: &Row<'_>) -> rusqlite::Result<OpKind> {
    Ok(OpKind::StackUpsert {
        id: r.get(0)?,
        kind: r.get(1)?,
        title: r.get(2)?,
        cover_asset_id: r.get(3)?,
    })
}

fn map_smart_folder(r: &Row<'_>) -> rusqlite::Result<OpKind> {
    Ok(OpKind::SmartFolderUpsert {
        id: r.get(0)?,
        name: r.get(1)?,
        query_text: r.get(2)?,
        ast_json: r.get(3)?,
        sort_order: r.get(4)?,
    })
}

fn map_ref_pack(r: &Row<'_>) -> rusqlite::Result<OpKind> {
    Ok(OpKind::ReferencePackUpsert {
        id: r.get(0)?,
        name: r.get(1)?,
        prompt_template: r.get(2)?,
        negative_prompt: r.get(3)?,
        style_notes: r.get(4)?,
        source_board_id: r.get(5)?,
        source_frame_id: r.get(6)?,
    })
}

fn map_annotation(r: &Row<'_>) -> rusqlite::Result<OpKind> {
    Ok(OpKind::AnnotationUpsert {
        id: r.get(0)?,
        asset_id: r.get(1)?,
        x_norm: r.get(2)?,
        y_norm: r.get(3)?,
        content: r.get(4)?,
        color: r.get(5)?,
    })
}

fn map_board(r: &Row<'_>) -> rusqlite::Result<OpKind> {
    Ok(OpKind::BoardUpsert {
        id: r.get(0)?,
        name: r.get(1)?,
        folder_id: r.get(2)?,
        viewport_x: r.get(3)?,
        viewport_y: r.get(4)?,
        viewport_zoom: r.get(5)?,
        bg_style: r.get(6)?,
    })
}

fn map_board_node(r: &Row<'_>) -> rusqlite::Result<OpKind> {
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
}

fn emit_query_ops<P: Params>(
    conn: &Connection,
    sql: &str,
    p: P,
    map_fn: impl FnMut(&Row<'_>) -> rusqlite::Result<OpKind>,
    push: &mut impl FnMut(OpKind),
) -> MiaoResult<()> {
    let mut stmt = conn.prepare(sql)?;
    for row in stmt.query_map(p, map_fn)? {
        push(row?);
    }
    Ok(())
}

/// 首次开启同步时的一次性全量引导导出（跳过默认零值字段，避免覆盖远端已有编辑）。
pub fn collect_bootstrap_ops(
    conn: &Connection,
    target_root_id: &str,
    clock: &mut HlcClock,
    device_id: &str,
) -> MiaoResult<Vec<OpEntry>> {
    collect_snapshot_ops_inner(conn, target_root_id, None, clock, device_id)
}

/// 为检查点快照（v2）导出当前活跃状态：复用 `sync_field_hlc` 中的真实字段 HLC（绝不伪造 `now` 覆盖并发编辑），
/// 并保留存在真实 HLC 记录的已清空/默认并发字段（如 `rating = 0`、`note = ""`、`is_trashed = false`）。
pub(crate) fn collect_checkpoint_ops(
    conn: &Connection,
    target_root_id: &str,
    known_hlcs: &crate::sync::merge::FieldHlcMap,
    clock: &mut HlcClock,
    device_id: &str,
) -> MiaoResult<Vec<OpEntry>> {
    collect_snapshot_ops_inner(conn, target_root_id, Some(known_hlcs), clock, device_id)
}

fn collect_snapshot_ops_inner(
    conn: &Connection,
    target_root_id: &str,
    known_hlcs: Option<&crate::sync::merge::FieldHlcMap>,
    clock: &mut HlcClock,
    device_id: &str,
) -> MiaoResult<Vec<OpEntry>> {
    let now = system_now_ms();
    let mut ops = Vec::new();
    let mut push = |kind: OpKind| {
        let resolved = known_hlcs.and_then(|map| {
            let (etype, eid, field, _) = crate::sync::merge::op_hlc_slot(&kind)?;
            let raw = map.get(&(etype.to_string(), eid, field))?;
            let parsed = raw.parse::<crate::sync::hlc::HlcTimestamp>().ok()?;
            Some((parsed.to_canonical(), parsed.device_id))
        });
        let (hlc, op_dev) = match resolved {
            Some((real_hlc, dev)) => (real_hlc, dev),
            None => (clock.tick(now).to_canonical(), device_id.to_string()),
        };
        ops.push(OpEntry {
            op_id: crate::db::ids::new_id(),
            hlc,
            device_id: op_dev,
            kind,
        });
    };
    let has_known = |etype: &str, eid: &str, field: &str| {
        known_hlcs.is_some_and(|m| {
            m.contains_key(&(etype.to_string(), eid.to_string(), field.to_string()))
        })
    };

    // 1. 文件夹（按 path 升序确保父先于子）
    emit_query_ops(conn, &format!("{FOLDER_SELECT} ORDER BY path ASC"), [], map_folder, &mut push)?;

    // 2. 素材基础字段 + 非默认并发字段（检查点模式下同步导出存在真实 HLC 的已清空默认字段）
    {
        let mut stmt = conn.prepare(&format!(
            "SELECT {ASSET_BASE_COLS}, rating, note, source_url, is_trashed, trashed_at \
             FROM assets WHERE root_id = ?1 ORDER BY id ASC"
        ))?;
        for row in stmt.query_map(params![target_root_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                map_asset_base(r)?,
                r.get::<_, i64>(16)?,
                r.get::<_, String>(17)?,
                r.get::<_, String>(18)?,
                r.get::<_, i64>(19)? != 0,
                r.get::<_, Option<i64>>(20)?,
            ))
        })? {
            let (id, base, rating, note, source_url, is_trashed, trashed_at) = row?;
            push(base);
            if rating > 0 || has_known("asset", &id, "rating") {
                push(OpKind::AssetSetField { asset_id: id.clone(), change: AssetFieldValue::Rating(rating) });
            }
            if !note.is_empty() || has_known("asset", &id, "note") {
                push(OpKind::AssetSetField { asset_id: id.clone(), change: AssetFieldValue::Note(note) });
            }
            if !source_url.is_empty() || has_known("asset", &id, "source_url") {
                push(OpKind::AssetSetField { asset_id: id.clone(), change: AssetFieldValue::SourceUrl(source_url) });
            }
            if is_trashed || has_known("asset", &id, "is_trashed") {
                push(OpKind::AssetSetField { asset_id: id, change: AssetFieldValue::Trashed { is_trashed, trashed_at } });
            }
        }
    }

    // 3. 标签、分组、批注、插件扩展元数据、白板与节点
    emit_query_ops(
        conn,
        "SELECT at.asset_id, t.name FROM asset_tags at JOIN tags t ON t.id = at.tag_id \
         JOIN assets a ON a.id = at.asset_id WHERE a.root_id = ?1 ORDER BY at.asset_id ASC, t.name ASC",
        params![target_root_id],
        |r| Ok(OpKind::AssetTagSet { asset_id: r.get(0)?, tag_name: r.get(1)?, present: true }),
        &mut push,
    )?;
    emit_query_ops(
        conn,
        "SELECT af.asset_id, af.folder_id FROM asset_folders af JOIN assets a ON a.id = af.asset_id \
         WHERE a.root_id = ?1 ORDER BY af.asset_id ASC, af.folder_id ASC",
        params![target_root_id],
        |r| Ok(OpKind::AssetFolderSet { asset_id: r.get(0)?, folder_id: r.get(1)?, present: true }),
        &mut push,
    )?;
    emit_query_ops(
        conn,
        &format!("SELECT {ANNOTATION_COLS} FROM asset_annotations an JOIN assets a ON a.id = an.asset_id WHERE a.root_id = ?1 ORDER BY an.id ASC"),
        params![target_root_id],
        map_annotation,
        &mut push,
    )?;
    emit_query_ops(
        conn,
        "SELECT pm.asset_id, pm.plugin_id, pm.meta_key, pm.meta_value, pm.num_value \
         FROM plugin_asset_meta pm JOIN assets a ON a.id = pm.asset_id \
         WHERE a.root_id = ?1 ORDER BY pm.asset_id ASC, pm.plugin_id ASC, pm.meta_key ASC",
        params![target_root_id],
        |r| Ok(OpKind::PluginMetaSet {
            asset_id: r.get(0)?, plugin_id: r.get(1)?, meta_key: r.get(2)?,
            present: true, meta_value: r.get(3)?, num_value: r.get(4)?,
        }),
        &mut push,
    )?;
    emit_query_ops(conn, &format!("{BOARD_SELECT} ORDER BY id ASC"), [], map_board, &mut push)?;
    emit_query_ops(
        conn,
        &format!("{BOARD_NODE_SELECT} ORDER BY CASE WHEN parent_id IS NULL THEN 0 ELSE 1 END, z_index ASC"),
        [],
        map_board_node,
        &mut push,
    )?;

    // 4. A 类扩展：标签颜色/分组、EXIF、AI 元数据（含 LoRA）、叠放组及条目
    if known_hlcs.is_some() {
        let mut stmt = conn.prepare(
            "SELECT name, color, group_name FROM tags WHERE trim(name) != '' ORDER BY name ASC",
        )?;
        for row in stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, String>(2)?))
        })? {
            let (tag_name, color, group_name) = row?;
            let norm = tag_name.trim().to_lowercase();
            if color.is_some() || !group_name.is_empty() || has_known("tag_meta", &norm, "__meta") {
                push(OpKind::TagMetaSet { tag_name, color, group_name });
            }
        }
    } else {
        emit_query_ops(
            conn,
            "SELECT name, color, group_name FROM tags WHERE trim(name) != '' AND (color IS NOT NULL OR group_name != '') ORDER BY name ASC",
            [],
            |r| Ok(OpKind::TagMetaSet { tag_name: r.get(0)?, color: r.get(1)?, group_name: r.get(2)? }),
            &mut push,
        )?;
    }
    {
        let mut stmt = conn.prepare(&format!(
            "SELECT {EXIF_COLS} FROM asset_exif_metadata e JOIN assets a ON a.id = e.asset_id \
             WHERE a.root_id = ?1 ORDER BY e.asset_id ASC"
        ))?;
        for row in stmt.query_map(params![target_root_id], map_exif_row)? {
            let (aid, data) = row?;
            push(OpKind::AssetExifSet { asset_id: aid, present: true, data: Some(Box::new(data)) });
        }
    }
    {
        let mut stmt = conn.prepare(&format!(
            "SELECT {AI_META_COLS} FROM asset_ai_metadata m JOIN assets a ON a.id = m.asset_id \
             WHERE a.root_id = ?1 ORDER BY m.asset_id ASC"
        ))?;
        let ai_rows: Vec<(String, SyncedAiMeta)> =
            stmt.query_map(params![target_root_id], map_ai_meta_row)?.collect::<Result<_, _>>()?;
        let mut loras_by_asset: HashMap<String, Vec<SyncedLora>> = HashMap::new();
        if !ai_rows.is_empty() {
            let mut lstmt = conn.prepare(
                "SELECT l.asset_id, l.lora_name, l.weight
                 FROM asset_loras l
                 JOIN assets a ON a.id = l.asset_id
                 WHERE a.root_id = ?1
                 ORDER BY l.asset_id ASC, l.lora_name ASC",
            )?;
            for row in lstmt.query_map(params![target_root_id], |r| {
                Ok((r.get::<_, String>(0)?, SyncedLora { lora_name: r.get(1)?, weight: r.get(2)? }))
            })? {
                let (aid, lora) = row?;
                loras_by_asset.entry(aid).or_default().push(lora);
            }
        }
        for (aid, mut data) in ai_rows {
            if let Some(loras) = loras_by_asset.remove(&aid) {
                data.loras = loras;
            }
            push(OpKind::AssetAiMetaSet { asset_id: aid, present: true, data: Some(Box::new(data)) });
        }
    }
    emit_query_ops(conn, &format!("{STACK_SELECT} ORDER BY id ASC"), [], map_stack, &mut push)?;
    emit_query_ops(
        conn,
        "SELECT si.stack_id, si.asset_id, si.sort_order FROM asset_stack_items si \
         JOIN assets a ON a.id = si.asset_id WHERE a.root_id = ?1 ORDER BY si.stack_id ASC, si.sort_order ASC",
        params![target_root_id],
        |r| Ok(OpKind::StackItemSet {
            stack_id: r.get(0)?, asset_id: r.get(1)?, present: true, sort_order: r.get(2)?,
        }),
        &mut push,
    )?;

    // 5. B 类扩展：团队共享智能文件夹与参考包（不含 C 类本机私有表）
    emit_query_ops(conn, &format!("{SMART_FOLDER_SELECT} ORDER BY sort_order ASC, id ASC"), [], map_smart_folder, &mut push)?;
    emit_query_ops(conn, &format!("{REF_PACK_SELECT} ORDER BY id ASC"), [], map_ref_pack, &mut push)?;
    emit_query_ops(
        conn,
        "SELECT rpi.pack_id, rpi.asset_id, rpi.role, rpi.weight, rpi.sort_order \
         FROM reference_pack_items rpi JOIN assets a ON a.id = rpi.asset_id \
         WHERE a.root_id = ?1 ORDER BY rpi.pack_id ASC, rpi.sort_order ASC",
        params![target_root_id],
        |r| Ok(OpKind::ReferencePackItemSet {
            pack_id: r.get(0)?, asset_id: r.get(1)?, present: true,
            role: r.get(2)?, weight: r.get(3)?, sort_order: r.get(4)?,
        }),
        &mut push,
    )?;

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

/// 按目标根目录物化后的变更操作集合与精确可清理的 `sync_change_log.seq` 列表。
#[derive(Debug, Clone, Default)]
pub struct MaterializedDirtyOps {
    pub ops: Vec<OpEntry>,
    pub consumed_seqs: Vec<i64>,
}

/// 带精确 `consumed_seqs` 追踪的作用域物化：仅记录属于 `target_root_id`（及库级共享实体）的日志序号，
/// 绝不误清其他根目录待推送的变更日志。
pub fn materialize_dirty_ops_scoped(
    conn: &Connection,
    target_root_id: &str,
    from_seq_exclusive: i64,
    to_seq_inclusive: i64,
    clock: &mut HlcClock,
    device_id: &str,
) -> MiaoResult<MaterializedDirtyOps> {
    if to_seq_inclusive <= from_seq_exclusive {
        return Ok(MaterializedDirtyOps::default());
    }

    let raw_entries: Vec<DirtyEntry> = conn
        .prepare(
            "SELECT seq, entity_type, entity_id, field_name, action, aux_text, changed_at
             FROM sync_change_log WHERE seq > ?1 AND seq <= ?2 ORDER BY seq ASC",
        )?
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
        })?
        .collect::<Result<_, _>>()?;
    if raw_entries.is_empty() {
        return Ok(MaterializedDirtyOps::default());
    }

    // 同槽位折叠：同一 (entity_type, entity_id, field_name) 仅保留最后一次动作与时间戳，同时记录该槽位覆盖的全部 seq
    let mut coalesced = HashMap::with_capacity(raw_entries.len());
    let mut slot_seqs: HashMap<(String, String, String), Vec<i64>> =
        HashMap::with_capacity(raw_entries.len());
    for entry in raw_entries {
        let key = (entry.entity_type.clone(), entry.entity_id.clone(), entry.field_name.clone());
        slot_seqs.entry(key.clone()).or_default().push(entry.seq);
        coalesced.insert(key, entry);
    }

    let deleted_ids = |etype: &str, field: Option<&str>| -> HashSet<String> {
        coalesced
            .values()
            .filter(|e| e.entity_type == etype && e.action == "delete" && field.is_none_or(|f| e.field_name == f))
            .map(|e| e.entity_id.clone())
            .collect()
    };
    let deleted_assets_in_root: HashSet<String> = coalesced
        .values()
        .filter(|e| {
            e.entity_type == "asset"
                && e.field_name == "__base"
                && e.action == "delete"
                && (e.aux_text.is_empty() || e.aux_text == target_root_id)
        })
        .map(|e| e.entity_id.clone())
        .collect();
    let deleted_assets_other_root: HashSet<String> = coalesced
        .values()
        .filter(|e| {
            e.entity_type == "asset"
                && e.field_name == "__base"
                && e.action == "delete"
                && !e.aux_text.is_empty()
                && e.aux_text != target_root_id
        })
        .map(|e| e.entity_id.clone())
        .collect();
    let deleted_folders = deleted_ids("folder", None);
    let deleted_boards = deleted_ids("board", None);
    let deleted_stacks = deleted_ids("stack", None);
    let deleted_ref_packs = deleted_ids("ref_pack", None);

    let mut asset_root_cache: HashMap<String, Option<String>> = HashMap::new();
    let mut asset_root_of = |asset_id: &str| -> MiaoResult<Option<String>> {
        if let Some(cached) = asset_root_cache.get(asset_id) {
            return Ok(cached.clone());
        }
        let root: Option<String> = conn
            .query_row("SELECT root_id FROM assets WHERE id = ?1", params![asset_id], |r| r.get(0))
            .optional()?;
        asset_root_cache.insert(asset_id.to_string(), root.clone());
        Ok(root)
    };

    let mut entries: Vec<DirtyEntry> = coalesced.into_values().collect();
    entries.sort_by_key(|e| e.seq);
    let mut staged: Vec<(u8, String, i64, OpKind)> = Vec::with_capacity(entries.len());
    let mut consumed_seqs: Vec<i64> = Vec::with_capacity(entries.len());

    let consume_slot = |slot_seqs: &HashMap<(String, String, String), Vec<i64>>,
                        consumed: &mut Vec<i64>,
                        e: &DirtyEntry| {
        if let Some(seqs) =
            slot_seqs.get(&(e.entity_type.clone(), e.entity_id.clone(), e.field_name.clone()))
        {
            consumed.extend_from_slice(seqs);
        }
    };

    for entry in entries {
        let is_del = entry.action == "delete";
        match entry.entity_type.as_str() {
            "folder" => {
                consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                if is_del {
                    let still_exists = conn
                        .query_row("SELECT 1 FROM folders WHERE id = ?1", params![entry.entity_id], |_| Ok(true))
                        .optional()?
                        .is_some();
                    if !still_exists {
                        staged.push((12, entry.entity_id.clone(), entry.changed_at, OpKind::FolderDelete { id: entry.entity_id }));
                    }
                } else if let Some(op) = conn
                    .query_row(&format!("{FOLDER_SELECT} WHERE id = ?1"), params![entry.entity_id], map_folder)
                    .optional()?
                {
                    let sort_path = match &op {
                        OpKind::FolderUpsert { path, .. } => path.clone(),
                        _ => unreachable!(),
                    };
                    staged.push((1, sort_path, entry.changed_at, op));
                }
            }

            "asset" => {
                if entry.field_name == "__base" && is_del {
                    if entry.aux_text.is_empty() || entry.aux_text == target_root_id {
                        consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                        staged.push((13, entry.entity_id.clone(), entry.changed_at, OpKind::AssetDelete { id: entry.entity_id }));
                    }
                    continue;
                }
                if deleted_assets_other_root.contains(&entry.entity_id) {
                    continue;
                }
                if deleted_assets_in_root.contains(&entry.entity_id) {
                    consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                    continue;
                }
                match asset_root_of(&entry.entity_id)? {
                    Some(ref r) if r == target_root_id => {
                        consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                    }
                    Some(_) => continue, // 属于其他根目录：严禁消费，保留日志待该根目录同步
                    None => {
                        consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                        continue;
                    }
                }
                match entry.field_name.as_str() {
                    "__base" => {
                        if let Some(op) = conn
                            .query_row(
                                &format!("SELECT {ASSET_BASE_COLS} FROM assets WHERE id = ?1 AND root_id = ?2"),
                                params![entry.entity_id, target_root_id],
                                map_asset_base,
                            )
                            .optional()?
                        {
                            staged.push((2, entry.entity_id, entry.changed_at, op));
                        }
                    }
                    field @ ("rating" | "note" | "source_url" | "is_trashed") => {
                        let change: Option<AssetFieldValue> = match field {
                            "rating" => conn.query_row("SELECT rating FROM assets WHERE id = ?1", params![entry.entity_id], |r| Ok(AssetFieldValue::Rating(r.get(0)?))).optional()?,
                            "note" => conn.query_row("SELECT note FROM assets WHERE id = ?1", params![entry.entity_id], |r| Ok(AssetFieldValue::Note(r.get(0)?))).optional()?,
                            "source_url" => conn.query_row("SELECT source_url FROM assets WHERE id = ?1", params![entry.entity_id], |r| Ok(AssetFieldValue::SourceUrl(r.get(0)?))).optional()?,
                            _ => conn.query_row("SELECT is_trashed, trashed_at FROM assets WHERE id = ?1", params![entry.entity_id], |r| {
                                Ok(AssetFieldValue::Trashed { is_trashed: r.get::<_, i64>(0)? != 0, trashed_at: r.get(1)? })
                            }).optional()?,
                        };
                        if let Some(change) = change {
                            staged.push((3, format!("{}:{field}", entry.entity_id), entry.changed_at, OpKind::AssetSetField { asset_id: entry.entity_id, change }));
                        }
                    }
                    _ => {}
                }
            }

            "asset_tag" => {
                if deleted_assets_other_root.contains(&entry.entity_id) {
                    continue;
                }
                if deleted_assets_in_root.contains(&entry.entity_id) {
                    consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                    continue;
                }
                match asset_root_of(&entry.entity_id)? {
                    Some(ref r) if r == target_root_id => {
                        consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                    }
                    Some(_) => continue,
                    None => {
                        consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                        continue;
                    }
                }
                let tag_name = if entry.aux_text.trim().is_empty() { entry.field_name.clone() } else { entry.aux_text };
                if tag_name.trim().is_empty() {
                    continue;
                }
                let present = !is_del;
                let exists_now = conn
                    .query_row(
                        "SELECT 1 FROM asset_tags at JOIN tags t ON t.id = at.tag_id WHERE at.asset_id = ?1 AND lower(trim(t.name)) = ?2",
                        params![entry.entity_id, entry.field_name],
                        |_| Ok(true),
                    )
                    .optional()?
                    .is_some();
                if present != exists_now {
                    continue;
                }
                staged.push((4, format!("{}:{}", entry.entity_id, entry.field_name), entry.changed_at, OpKind::AssetTagSet { asset_id: entry.entity_id, tag_name, present }));
            }

            "asset_folder" => {
                if deleted_assets_other_root.contains(&entry.entity_id) {
                    continue;
                }
                if deleted_assets_in_root.contains(&entry.entity_id) {
                    consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                    continue;
                }
                match asset_root_of(&entry.entity_id)? {
                    Some(ref r) if r == target_root_id => {
                        consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                    }
                    Some(_) => continue,
                    None => {
                        consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                        continue;
                    }
                }
                if !is_del && deleted_folders.contains(&entry.field_name) {
                    continue;
                }
                let present = !is_del;
                let exists_now = conn
                    .query_row(
                        "SELECT 1 FROM asset_folders WHERE asset_id = ?1 AND folder_id = ?2",
                        params![entry.entity_id, entry.field_name],
                        |_| Ok(true),
                    )
                    .optional()?
                    .is_some();
                if present != exists_now {
                    continue;
                }
                staged.push((5, format!("{}:{}", entry.entity_id, entry.field_name), entry.changed_at, OpKind::AssetFolderSet { asset_id: entry.entity_id, folder_id: entry.field_name, present }));
            }

            "annotation" => {
                if deleted_assets_other_root.contains(&entry.aux_text) {
                    continue;
                }
                if deleted_assets_in_root.contains(&entry.aux_text) {
                    consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                    continue;
                }
                if is_del {
                    if !entry.aux_text.is_empty() {
                        match asset_root_of(&entry.aux_text)? {
                            Some(ref r) if r == target_root_id => {}
                            Some(_) => continue,
                            None => {}
                        }
                    }
                    consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                    staged.push((6, entry.entity_id.clone(), entry.changed_at, OpKind::AnnotationDelete { id: entry.entity_id, asset_id: entry.aux_text }));
                } else {
                    if !entry.aux_text.is_empty() {
                        if let Some(ref r) = asset_root_of(&entry.aux_text)? {
                            if r != target_root_id {
                                continue;
                            }
                        }
                    }
                    if let Some(op) = conn
                        .query_row(
                            &format!("SELECT {ANNOTATION_COLS} FROM asset_annotations an JOIN assets a ON a.id = an.asset_id WHERE an.id = ?1 AND a.root_id = ?2"),
                            params![entry.entity_id, target_root_id],
                            map_annotation,
                        )
                        .optional()?
                    {
                        consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                        staged.push((6, entry.entity_id, entry.changed_at, op));
                    } else {
                        let exists_other_root = conn
                            .query_row(
                                "SELECT 1 FROM asset_annotations an JOIN assets a ON a.id = an.asset_id WHERE an.id = ?1 AND a.root_id != ?2",
                                params![entry.entity_id, target_root_id],
                                |_| Ok(true),
                            )
                            .optional()?
                            .unwrap_or(false);
                        if !exists_other_root {
                            consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                        }
                    }
                }
            }

            "plugin_meta" => {
                if deleted_assets_other_root.contains(&entry.entity_id) {
                    continue;
                }
                if deleted_assets_in_root.contains(&entry.entity_id) {
                    consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                    continue;
                }
                match asset_root_of(&entry.entity_id)? {
                    Some(ref r) if r == target_root_id => {
                        consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                    }
                    Some(_) => continue,
                    None => {
                        consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                        continue;
                    }
                }
                let Some((plugin_id, meta_key)) = entry.field_name.split_once('\x1f') else {
                    continue;
                };
                let tie = format!("{}:{}", entry.entity_id, entry.field_name);
                if is_del {
                    staged.push((7, tie, entry.changed_at, OpKind::PluginMetaSet {
                        asset_id: entry.entity_id, plugin_id: plugin_id.into(), meta_key: meta_key.into(),
                        present: false, meta_value: String::new(), num_value: None,
                    }));
                } else if let Some((meta_value, num_value)) = conn
                    .query_row(
                        "SELECT meta_value, num_value FROM plugin_asset_meta WHERE asset_id = ?1 AND plugin_id = ?2 AND meta_key = ?3",
                        params![entry.entity_id, plugin_id, meta_key],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<f64>>(1)?)),
                    )
                    .optional()?
                {
                    staged.push((7, tie, entry.changed_at, OpKind::PluginMetaSet {
                        asset_id: entry.entity_id, plugin_id: plugin_id.into(), meta_key: meta_key.into(),
                        present: true, meta_value, num_value,
                    }));
                }
            }

            "board" => {
                consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                if is_del {
                    staged.push((11, entry.entity_id.clone(), entry.changed_at, OpKind::BoardDelete { id: entry.entity_id }));
                } else if let Some(op) = conn
                    .query_row(&format!("{BOARD_SELECT} WHERE id = ?1"), params![entry.entity_id], map_board)
                    .optional()?
                {
                    staged.push((8, entry.entity_id, entry.changed_at, op));
                }
            }

            "board_node" => {
                consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                if deleted_boards.contains(&entry.aux_text) {
                    continue;
                }
                if is_del {
                    staged.push((10, entry.entity_id.clone(), entry.changed_at, OpKind::BoardNodeDelete { board_id: entry.aux_text, node_id: entry.entity_id }));
                } else if let Some(op) = conn
                    .query_row(&format!("{BOARD_NODE_SELECT} WHERE id = ?1"), params![entry.entity_id], map_board_node)
                    .optional()?
                {
                    let tie = match &op {
                        OpKind::BoardNodeUpsert { parent_id, z_index, .. } => {
                            format!("{}:{}:{}", if parent_id.is_none() { "0" } else { "1" }, z_index, entry.entity_id)
                        }
                        _ => unreachable!(),
                    };
                    staged.push((9, tie, entry.changed_at, op));
                }
            }

            "tag_meta" => {
                consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                if let Some((tname, color, group_name)) = conn
                    .query_row(
                        "SELECT name, color, group_name FROM tags WHERE lower(trim(name)) = ?1 LIMIT 1",
                        params![entry.entity_id],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, String>(2)?)),
                    )
                    .optional()?
                {
                    staged.push((4, entry.entity_id, entry.changed_at, OpKind::TagMetaSet {
                        tag_name: tname, color, group_name,
                    }));
                }
            }

            "asset_exif" => {
                if deleted_assets_other_root.contains(&entry.entity_id) {
                    continue;
                }
                if deleted_assets_in_root.contains(&entry.entity_id) {
                    consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                    continue;
                }
                match asset_root_of(&entry.entity_id)? {
                    Some(ref r) if r == target_root_id => consume_slot(&slot_seqs, &mut consumed_seqs, &entry),
                    Some(_) => continue,
                    None => { consume_slot(&slot_seqs, &mut consumed_seqs, &entry); continue; }
                }
                if is_del {
                    staged.push((7, entry.entity_id.clone(), entry.changed_at, OpKind::AssetExifSet {
                        asset_id: entry.entity_id, present: false, data: None,
                    }));
                } else if let Some((aid, data)) = conn
                    .query_row(
                        &format!("SELECT {EXIF_COLS} FROM asset_exif_metadata e WHERE e.asset_id = ?1"),
                        params![entry.entity_id],
                        map_exif_row,
                    )
                    .optional()?
                {
                    staged.push((7, aid.clone(), entry.changed_at, OpKind::AssetExifSet {
                        asset_id: aid, present: true, data: Some(Box::new(data)),
                    }));
                }
            }

            "asset_ai" => {
                if deleted_assets_other_root.contains(&entry.entity_id) {
                    continue;
                }
                if deleted_assets_in_root.contains(&entry.entity_id) {
                    consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                    continue;
                }
                match asset_root_of(&entry.entity_id)? {
                    Some(ref r) if r == target_root_id => consume_slot(&slot_seqs, &mut consumed_seqs, &entry),
                    Some(_) => continue,
                    None => { consume_slot(&slot_seqs, &mut consumed_seqs, &entry); continue; }
                }
                if is_del {
                    staged.push((7, entry.entity_id.clone(), entry.changed_at, OpKind::AssetAiMetaSet {
                        asset_id: entry.entity_id, present: false, data: None,
                    }));
                } else if let Some((aid, mut data)) = conn
                    .query_row(
                        &format!("SELECT {AI_META_COLS} FROM asset_ai_metadata m WHERE m.asset_id = ?1"),
                        params![entry.entity_id],
                        map_ai_meta_row,
                    )
                    .optional()?
                {
                    data.loras = load_asset_loras(conn, &aid)?;
                    staged.push((7, aid.clone(), entry.changed_at, OpKind::AssetAiMetaSet {
                        asset_id: aid, present: true, data: Some(Box::new(data)),
                    }));
                }
            }

            "stack" => {
                consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                if is_del {
                    staged.push((11, entry.entity_id.clone(), entry.changed_at, OpKind::StackDelete { id: entry.entity_id }));
                } else if let Some(op) = conn
                    .query_row(&format!("{STACK_SELECT} WHERE id = ?1"), params![entry.entity_id], map_stack)
                    .optional()?
                {
                    staged.push((8, entry.entity_id, entry.changed_at, op));
                }
            }

            "stack_item" => {
                let asset_id = &entry.field_name;
                if deleted_assets_other_root.contains(asset_id) {
                    continue;
                }
                if deleted_assets_in_root.contains(asset_id) || (!is_del && deleted_stacks.contains(&entry.entity_id)) {
                    consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                    continue;
                }
                match asset_root_of(asset_id)? {
                    Some(ref r) if r == target_root_id => consume_slot(&slot_seqs, &mut consumed_seqs, &entry),
                    Some(_) => continue,
                    None => {
                        consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                        if !is_del { continue; }
                    }
                }
                let tie = format!("{}:{}", entry.entity_id, entry.field_name);
                if is_del {
                    staged.push((10, tie, entry.changed_at, OpKind::StackItemSet {
                        stack_id: entry.entity_id, asset_id: entry.field_name, present: false, sort_order: String::new(),
                    }));
                } else if let Some(sort_order) = conn
                    .query_row(
                        "SELECT sort_order FROM asset_stack_items WHERE stack_id = ?1 AND asset_id = ?2",
                        params![entry.entity_id, entry.field_name],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()?
                {
                    staged.push((9, tie, entry.changed_at, OpKind::StackItemSet {
                        stack_id: entry.entity_id, asset_id: entry.field_name, present: true, sort_order,
                    }));
                }
            }

            "smart_folder" => {
                consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                if is_del {
                    staged.push((11, entry.entity_id.clone(), entry.changed_at, OpKind::SmartFolderDelete { id: entry.entity_id }));
                } else if let Some(op) = conn
                    .query_row(&format!("{SMART_FOLDER_SELECT} WHERE id = ?1"), params![entry.entity_id], map_smart_folder)
                    .optional()?
                {
                    staged.push((8, entry.entity_id, entry.changed_at, op));
                }
            }

            "ref_pack" => {
                consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                if is_del {
                    staged.push((11, entry.entity_id.clone(), entry.changed_at, OpKind::ReferencePackDelete { id: entry.entity_id }));
                } else if let Some(op) = conn
                    .query_row(&format!("{REF_PACK_SELECT} WHERE id = ?1"), params![entry.entity_id], map_ref_pack)
                    .optional()?
                {
                    staged.push((8, entry.entity_id, entry.changed_at, op));
                }
            }

            "ref_pack_item" => {
                let asset_id = &entry.field_name;
                if deleted_assets_other_root.contains(asset_id) {
                    continue;
                }
                if deleted_assets_in_root.contains(asset_id) || (!is_del && deleted_ref_packs.contains(&entry.entity_id)) {
                    consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                    continue;
                }
                match asset_root_of(asset_id)? {
                    Some(ref r) if r == target_root_id => consume_slot(&slot_seqs, &mut consumed_seqs, &entry),
                    Some(_) => continue,
                    None => {
                        consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
                        if !is_del { continue; }
                    }
                }
                let tie = format!("{}:{}", entry.entity_id, entry.field_name);
                if is_del {
                    staged.push((10, tie, entry.changed_at, OpKind::ReferencePackItemSet {
                        pack_id: entry.entity_id, asset_id: entry.field_name, present: false,
                        role: String::new(), weight: 1.0, sort_order: String::new(),
                    }));
                } else if let Some((role, weight, sort_order)) = conn
                    .query_row(
                        "SELECT role, weight, sort_order FROM reference_pack_items WHERE pack_id = ?1 AND asset_id = ?2",
                        params![entry.entity_id, entry.field_name],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?, r.get::<_, String>(2)?)),
                    )
                    .optional()?
                {
                    staged.push((9, tie, entry.changed_at, OpKind::ReferencePackItemSet {
                        pack_id: entry.entity_id, asset_id: entry.field_name, present: true,
                        role, weight, sort_order,
                    }));
                }
            }

            _ => {
                consume_slot(&slot_seqs, &mut consumed_seqs, &entry);
            }
        }
    }

    // 先按 changed_at 升序戳 HLC，再按外键依赖桶序排列输出
    staged.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)).then_with(|| a.1.cmp(&b.1)));
    let now_ms = system_now_ms();
    let mut stamped: Vec<(u8, String, OpEntry)> = staged
        .into_iter()
        .map(|(bucket, sort_key, changed_at, kind)| {
            let ts = if changed_at > 0 { (changed_at as u64).min(now_ms) } else { now_ms };
            (
                bucket,
                sort_key,
                OpEntry {
                    op_id: crate::db::ids::new_id(),
                    hlc: clock.tick(ts).to_canonical(),
                    device_id: device_id.to_string(),
                    kind,
                },
            )
        })
        .collect();
    stamped.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    Ok(MaterializedDirtyOps {
        ops: stamped.into_iter().map(|(_, _, op)| op).collect(),
        consumed_seqs,
    })
}
