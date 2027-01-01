//! 版本化迁移引擎：编译期嵌入 `schema.sql`，单版本事务提交，迁移前后校验外键完整性。

use std::io::Read;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};

/// 当前 schema 版本。
pub const CURRENT_SCHEMA_VERSION: i64 = 19;

/// 初始 schema（仓库根目录 `schema.sql` 唯一事实来源）。
pub const BASELINE_SQL: &str = include_str!("../../../../schema.sql");

/// v2：中文检索启用 jieba 分词，重建 FTS 索引（Rust 侧执行）。
pub const V2_REBUILD_FTS_SQL: &str = "-- no-op: 实际重建在 Rust 侧执行（需 jieba 分词）";

/// v3：HDR 元数据列 `assets.hdr_type` 与部分索引（幂等补列，Rust 侧执行）。
pub const V3_HDR_TYPE_SQL: &str = "-- no-op: 幂等补列在 Rust 侧执行（兼容 schema.sql 基线）";

/// v4：图像空间图钉批注表 `asset_annotations`。
pub const V4_ANNOTATIONS_SQL: &str = "
CREATE TABLE IF NOT EXISTS asset_annotations (
    id          TEXT    PRIMARY KEY,
    asset_id    TEXT    NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    x_norm      REAL    NOT NULL,
    y_norm      REAL    NOT NULL,
    content     TEXT    NOT NULL,
    color       TEXT    NOT NULL DEFAULT '#FF5A1F',
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_asset_annotations_asset ON asset_annotations(asset_id, created_at);
";

/// v5：自动修复历史导入的 AVIF / HEIF / HEIC 错误缩放分辨率（ISOBMFF `ispe`+`irot` 快速回填）。
pub const V5_REPAIR_ISOBMFF_DIMS_SQL: &str = "-- no-op: 由 Rust 侧读取 ISOBMFF 头部幂等修复";

/// v6：将 `assets_fts.rowid` / `board_text_fts.rowid` 严格对齐至主表 `rowid` 并规范小写扩展名。
pub const V6_FTS_ROWID_SYNC_SQL: &str = "-- no-op: 由 Rust 侧重建并严格对齐 FTS5 rowid";

/// v7：补齐部分索引与复合索引，删除冗余索引并清理 `hdr_type = 'sdr'` 非法值。
pub const V7_PERF_INDEXES_SQL: &str = "
DROP INDEX IF EXISTS idx_folders_path;
DROP INDEX IF EXISTS idx_folders_parent;
CREATE INDEX IF NOT EXISTS idx_assets_imported_id ON assets(imported_at DESC, id ASC) WHERE is_trashed = 0;
CREATE INDEX IF NOT EXISTS idx_assets_trashed     ON assets(trashed_at DESC) WHERE is_trashed = 1;
CREATE INDEX IF NOT EXISTS idx_assets_size        ON assets(file_size DESC) WHERE is_trashed = 0;
CREATE INDEX IF NOT EXISTS idx_assets_unhashed    ON assets(imported_at DESC, id ASC) WHERE is_trashed = 0 AND phash IS NULL;
CREATE INDEX IF NOT EXISTS idx_folders_parent_sort ON folders(parent_id, sort_order);
CREATE INDEX IF NOT EXISTS idx_boards_folder      ON boards(folder_id) WHERE folder_id IS NOT NULL;
UPDATE assets SET hdr_type = 'none' WHERE hdr_type = 'sdr';
";

/// v8：移除被 `idx_assets_imported_id(imported_at DESC, id ASC) WHERE is_trashed = 0` 严格覆盖的冗余前缀索引。
pub const V8_DROP_REDUNDANT_IMPORTED_IDX_SQL: &str = "
DROP INDEX IF EXISTS idx_assets_imported;
";

/// v9：内置 AI / MCP 批次审计与撤销日志、衍生血缘表与单库 AI 偏好表。
pub const V9_AI_AUDIT_LINEAGE_PREFS_SQL: &str = "
CREATE TABLE IF NOT EXISTS ai_action_batches (
    id              TEXT    PRIMARY KEY,
    source          TEXT    NOT NULL CHECK (source IN ('mcp_http', 'mcp_stdio', 'sidebar', 'builtin_action')),
    client_name     TEXT    NOT NULL DEFAULT '',
    summary         TEXT    NOT NULL DEFAULT '',
    status          TEXT    NOT NULL DEFAULT 'applied' CHECK (status IN ('applied', 'undone', 'failed')),
    affected_count  INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL,
    undone_at       INTEGER
);
CREATE TABLE IF NOT EXISTS ai_action_ops (
    id              TEXT    PRIMARY KEY,
    batch_id        TEXT    NOT NULL REFERENCES ai_action_batches(id) ON DELETE CASCADE,
    seq             INTEGER NOT NULL,
    op_type         TEXT    NOT NULL,
    target_id       TEXT    NOT NULL,
    before_json     TEXT    NOT NULL,
    after_json      TEXT    NOT NULL,
    created_at      INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ai_action_batches_time ON ai_action_batches(created_at DESC);
CREATE INDEX IF NOT EXISTS idx_ai_action_ops_batch    ON ai_action_ops(batch_id, seq DESC);
CREATE TABLE IF NOT EXISTS asset_lineage (
    child_asset_id  TEXT    NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    parent_asset_id TEXT    NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    relation_type   TEXT    NOT NULL,
    provider        TEXT    NOT NULL DEFAULT '',
    model           TEXT    NOT NULL DEFAULT '',
    workflow_id     TEXT    NOT NULL DEFAULT '',
    prompt          TEXT    NOT NULL DEFAULT '',
    params_json     TEXT    NOT NULL DEFAULT '{}',
    created_at      INTEGER NOT NULL,
    PRIMARY KEY (child_asset_id, parent_asset_id)
);
CREATE INDEX IF NOT EXISTS idx_asset_lineage_parent ON asset_lineage(parent_asset_id, created_at DESC);
CREATE TABLE IF NOT EXISTS ai_library_prefs (
    key         TEXT    PRIMARY KEY,
    value_json  TEXT    NOT NULL,
    updated_at  INTEGER NOT NULL
);
";

/// v10：语义向量嵌入表 `asset_embeddings` 与内置 AI 对话会话持久化表 `ai_chat_sessions`/`ai_chat_messages`。
pub const V10_SEMANTIC_EMBEDDINGS_AND_CHAT_SQL: &str = "
CREATE TABLE IF NOT EXISTS asset_embeddings (
    asset_id        TEXT    PRIMARY KEY REFERENCES assets(id) ON DELETE CASCADE,
    model_key       TEXT    NOT NULL,
    dimensions      INTEGER NOT NULL,
    source_hash     TEXT    NOT NULL,
    vector_blob     BLOB    NOT NULL,
    updated_at      INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_asset_emb_model ON asset_embeddings(model_key, updated_at DESC);
CREATE TABLE IF NOT EXISTS ai_chat_sessions (
    id              TEXT    PRIMARY KEY,
    title           TEXT    NOT NULL,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS ai_chat_messages (
    id               TEXT    PRIMARY KEY,
    session_id       TEXT    NOT NULL REFERENCES ai_chat_sessions(id) ON DELETE CASCADE,
    role             TEXT    NOT NULL CHECK (role IN ('user', 'assistant', 'tool')),
    content          TEXT    NOT NULL DEFAULT '',
    attachments_json TEXT    NOT NULL DEFAULT '[]',
    tool_calls_json  TEXT    NOT NULL DEFAULT '[]',
    batch_id         TEXT    REFERENCES ai_action_batches(id) ON DELETE SET NULL,
    created_at       INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ai_chat_msgs_session ON ai_chat_messages(session_id, created_at ASC);
";

/// v11：ComfyUI 工作流模板注册表 `comfy_workflow_templates`。
pub const V11_COMFY_TEMPLATES_SQL: &str = "
CREATE TABLE IF NOT EXISTS comfy_workflow_templates (
    id                TEXT    PRIMARY KEY,
    name              TEXT    NOT NULL,
    category          TEXT    NOT NULL DEFAULT 'general',
    description       TEXT    NOT NULL DEFAULT '',
    workflow_json     TEXT    NOT NULL,
    bindings_json     TEXT    NOT NULL DEFAULT '[]',
    output_nodes_json TEXT    NOT NULL DEFAULT '[]',
    is_builtin        INTEGER NOT NULL DEFAULT 0 CHECK (is_builtin IN (0, 1)),
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL
);
";

/// v12：结构化 AI 元数据与 C2PA 版权溯源（`asset_ai_metadata` / `asset_loras`）及素材叠放表（`asset_stacks` / `asset_stack_items`）。
pub const V12_AI_META_AND_STACKS_SQL: &str = "
CREATE TABLE IF NOT EXISTS asset_ai_metadata (
    asset_id          TEXT PRIMARY KEY REFERENCES assets(id) ON DELETE CASCADE,
    generator         TEXT NOT NULL DEFAULT '',
    positive_prompt   TEXT NOT NULL DEFAULT '',
    negative_prompt   TEXT NOT NULL DEFAULT '',
    seed              TEXT NOT NULL DEFAULT '',
    sampler           TEXT NOT NULL DEFAULT '',
    steps             INTEGER,
    cfg_scale         REAL,
    base_model        TEXT NOT NULL DEFAULT '',
    loras_json        TEXT NOT NULL DEFAULT '[]',
    raw_workflow_json TEXT NOT NULL DEFAULT '',
    provenance_type   TEXT NOT NULL DEFAULT 'unknown'
                      CHECK (provenance_type IN ('original_commercial', 'ai_generated', 'reference_only', 'unknown')),
    c2pa_json         TEXT NOT NULL DEFAULT '',
    ocr_text          TEXT NOT NULL DEFAULT '',
    sharpness_score   REAL,
    parsed_hash       TEXT NOT NULL DEFAULT '',
    updated_at        INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ai_meta_model      ON asset_ai_metadata(base_model) WHERE base_model != '';
CREATE INDEX IF NOT EXISTS idx_ai_meta_provenance ON asset_ai_metadata(provenance_type);
CREATE INDEX IF NOT EXISTS idx_ai_meta_generator  ON asset_ai_metadata(generator) WHERE generator != '';
CREATE TABLE IF NOT EXISTS asset_loras (
    asset_id    TEXT NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    lora_name   TEXT NOT NULL COLLATE NOCASE,
    weight      REAL NOT NULL DEFAULT 1.0,
    PRIMARY KEY (asset_id, lora_name)
);
CREATE INDEX IF NOT EXISTS idx_asset_loras_name ON asset_loras(lora_name, asset_id);
CREATE TABLE IF NOT EXISTS asset_stacks (
    id              TEXT PRIMARY KEY,
    kind            TEXT NOT NULL DEFAULT 'manual' CHECK (kind IN ('lineage', 'batch', 'manual')),
    title           TEXT NOT NULL DEFAULT '',
    cover_asset_id  TEXT REFERENCES assets(id) ON DELETE SET NULL,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_stacks_cover ON asset_stacks(cover_asset_id) WHERE cover_asset_id IS NOT NULL;
CREATE TABLE IF NOT EXISTS asset_stack_items (
    stack_id    TEXT NOT NULL REFERENCES asset_stacks(id) ON DELETE CASCADE,
    asset_id    TEXT NOT NULL UNIQUE REFERENCES assets(id) ON DELETE CASCADE,
    sort_order  TEXT NOT NULL,
    added_at    INTEGER NOT NULL,
    PRIMARY KEY (stack_id, asset_id)
);
CREATE INDEX IF NOT EXISTS idx_stack_items_stack ON asset_stack_items(stack_id, sort_order);
";

/// v13：多轨语义与视觉向量表 `asset_embeddings_v2`（支持 `visual`/`text` 双轨与 `f16`/`f32` 量化，平滑迁移旧 `asset_embeddings`）。
pub const V13_EMBEDDINGS_V2_SQL: &str = "
CREATE TABLE IF NOT EXISTS asset_embeddings_v2 (
    asset_id    TEXT    NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    track       TEXT    NOT NULL CHECK (track IN ('visual', 'text')),
    model_key   TEXT    NOT NULL,
    dimensions  INTEGER NOT NULL,
    quant       TEXT    NOT NULL DEFAULT 'f16' CHECK (quant IN ('f16', 'f32')),
    source_hash TEXT    NOT NULL,
    vector_blob BLOB    NOT NULL,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (asset_id, track)
);
CREATE INDEX IF NOT EXISTS idx_emb_v2_track_model ON asset_embeddings_v2(track, model_key);
INSERT OR IGNORE INTO asset_embeddings_v2
    (asset_id, track, model_key, dimensions, quant, source_hash, vector_blob, updated_at)
SELECT asset_id, 'text', model_key, dimensions, 'f32', source_hash, vector_blob, updated_at
FROM asset_embeddings;
";

/// v14：MCP / AI Diff 变更预览提案表 `ai_change_proposals` 与受控词表建议新标签池 `ai_suggested_tags`（E3）。
pub const V14_PROPOSALS_AND_SUGGESTED_TAGS_SQL: &str = "
CREATE TABLE IF NOT EXISTS ai_change_proposals (
    id            TEXT    PRIMARY KEY,
    source        TEXT    NOT NULL CHECK (source IN ('mcp_http', 'mcp_stdio', 'sidebar', 'builtin_action')),
    client_name   TEXT    NOT NULL DEFAULT '',
    title         TEXT    NOT NULL DEFAULT '',
    summary       TEXT    NOT NULL DEFAULT '',
    ops_json      TEXT    NOT NULL,
    affected_cnt  INTEGER NOT NULL DEFAULT 0,
    status        TEXT    NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'rejected', 'expired')),
    batch_id      TEXT    REFERENCES ai_action_batches(id) ON DELETE SET NULL,
    created_at    INTEGER NOT NULL,
    resolved_at   INTEGER
);
CREATE INDEX IF NOT EXISTS idx_proposals_status_time ON ai_change_proposals(status, created_at DESC);
CREATE TABLE IF NOT EXISTS ai_suggested_tags (
    id             TEXT    PRIMARY KEY,
    suggested_name TEXT    NOT NULL COLLATE NOCASE,
    group_hint     TEXT    NOT NULL DEFAULT '',
    asset_ids_json TEXT    NOT NULL DEFAULT '[]',
    hit_count      INTEGER NOT NULL DEFAULT 1,
    status         TEXT    NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'accepted', 'mapped', 'ignored')),
    mapped_tag_id  TEXT    REFERENCES tags(id) ON DELETE SET NULL,
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_suggested_tags_status ON ai_suggested_tags(status, hit_count DESC, updated_at DESC);
";

/// v15：多模态参考包（`reference_packs` / `reference_pack_items`）与外部输出目录监听规则（`watch_inboxes`）（E4）。
pub const V15_REFERENCE_PACKS_AND_WATCH_INBOX_SQL: &str = "
CREATE TABLE IF NOT EXISTS reference_packs (
    id              TEXT    PRIMARY KEY,
    name            TEXT    NOT NULL,
    prompt_template TEXT    NOT NULL DEFAULT '',
    negative_prompt TEXT    NOT NULL DEFAULT '',
    style_notes     TEXT    NOT NULL DEFAULT '',
    source_board_id TEXT    REFERENCES boards(id) ON DELETE SET NULL,
    source_frame_id TEXT,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ref_packs_board   ON reference_packs(source_board_id) WHERE source_board_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_ref_packs_updated ON reference_packs(updated_at DESC);
CREATE TABLE IF NOT EXISTS reference_pack_items (
    pack_id     TEXT    NOT NULL REFERENCES reference_packs(id) ON DELETE CASCADE,
    asset_id    TEXT    NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    role        TEXT    NOT NULL DEFAULT 'reference',
    weight      REAL    NOT NULL DEFAULT 1.0,
    sort_order  TEXT    NOT NULL,
    added_at    INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (pack_id, asset_id)
);
CREATE INDEX IF NOT EXISTS idx_ref_pack_items_pack ON reference_pack_items(pack_id, sort_order);
CREATE TABLE IF NOT EXISTS watch_inboxes (
    id               TEXT    PRIMARY KEY,
    name             TEXT    NOT NULL,
    watch_path       TEXT    NOT NULL,
    import_mode      TEXT    NOT NULL DEFAULT 'copy' CHECK (import_mode IN ('copy', 'move', 'index_in_place')),
    target_folder_id TEXT    REFERENCES folders(id) ON DELETE SET NULL,
    auto_tags_json   TEXT    NOT NULL DEFAULT '[]',
    auto_parse_ai    INTEGER NOT NULL DEFAULT 1,
    auto_stack_batch INTEGER NOT NULL DEFAULT 1,
    enabled          INTEGER NOT NULL DEFAULT 1,
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_watch_inboxes_enabled ON watch_inboxes(enabled, updated_at DESC);
";

/// v16：内置相机 EXIF 元数据表 `asset_exif_metadata` 与扩展 AI 参数列（退役 `miaopic.exif-ai-inspector` 官方插件）。
pub const V16_EXIF_AND_AI_SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS asset_exif_metadata (
    asset_id            TEXT PRIMARY KEY REFERENCES assets(id) ON DELETE CASCADE,
    make                TEXT NOT NULL DEFAULT '',
    model               TEXT NOT NULL DEFAULT '',
    lens_make           TEXT NOT NULL DEFAULT '',
    lens_model          TEXT NOT NULL DEFAULT '',
    software            TEXT NOT NULL DEFAULT '',
    date_time_original  TEXT NOT NULL DEFAULT '',
    exposure_time_s     REAL,
    exposure_label      TEXT NOT NULL DEFAULT '',
    f_number            REAL,
    iso                 INTEGER,
    focal_length_mm     REAL,
    focal_length_35mm   INTEGER,
    exposure_bias_ev    REAL,
    metering_mode       TEXT NOT NULL DEFAULT '',
    exposure_program    TEXT NOT NULL DEFAULT '',
    white_balance       TEXT NOT NULL DEFAULT '',
    flash               TEXT NOT NULL DEFAULT '',
    color_space         TEXT NOT NULL DEFAULT '',
    orientation         INTEGER,
    artist              TEXT NOT NULL DEFAULT '',
    copyright           TEXT NOT NULL DEFAULT '',
    gps_lat             REAL,
    gps_lon             REAL,
    gps_alt             REAL,
    raw_exif_json       TEXT NOT NULL DEFAULT '',
    parsed_hash         TEXT NOT NULL DEFAULT '',
    parser_version      INTEGER NOT NULL DEFAULT 0,
    updated_at          INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_exif_iso       ON asset_exif_metadata(iso) WHERE iso IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_exif_camera    ON asset_exif_metadata(make, model) WHERE model != '' OR make != '';
CREATE INDEX IF NOT EXISTS idx_exif_lens      ON asset_exif_metadata(lens_model) WHERE lens_model != '';
CREATE INDEX IF NOT EXISTS idx_exif_f_number  ON asset_exif_metadata(f_number) WHERE f_number IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_exif_focal     ON asset_exif_metadata(focal_length_mm) WHERE focal_length_mm IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_exif_exposure  ON asset_exif_metadata(exposure_time_s) WHERE exposure_time_s IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_exif_date_orig ON asset_exif_metadata(date_time_original) WHERE date_time_original != '';
";

/// v17：本地索引库忽略路径名单（执行「仅从图库移除索引」后避免被扫盘与监听重新收录）。
pub const V17_INDEXED_IGNORED_PATHS_SQL: &str = "
CREATE TABLE IF NOT EXISTS indexed_ignored_paths (
    root_id     TEXT    NOT NULL REFERENCES library_roots(id) ON DELETE CASCADE,
    rel_key     TEXT    NOT NULL,
    ignored_at  INTEGER NOT NULL,
    PRIMARY KEY (root_id, rel_key)
);
CREATE INDEX IF NOT EXISTS idx_indexed_ignored_root ON indexed_ignored_paths(root_id, ignored_at DESC);
";

/// v18：移除历史重复/冗余 B-Tree 索引（消除写入放大与页缓存浪费，对齐新库与升级库索引集合）。
pub const V18_DROP_DUPLICATE_INDEXES_SQL: &str = "
DROP INDEX IF EXISTS idx_assets_file_hash;
DROP INDEX IF EXISTS idx_assets_root_rel;
DROP INDEX IF EXISTS idx_asset_folders_folder_asset;
DROP INDEX IF EXISTS idx_asset_tags_tag_asset;
DROP INDEX IF EXISTS idx_ignored_paths_root_time;
DROP INDEX IF EXISTS idx_assets_active_rating;
CREATE INDEX IF NOT EXISTS idx_indexed_ignored_root ON indexed_ignored_paths(root_id, ignored_at DESC);
CREATE INDEX IF NOT EXISTS idx_board_nodes_board_z ON board_nodes(board_id, z_index);
";

/// v19：视频媒体类型/时长列（`assets.media_kind` / `assets.duration_ms`）及结构化视频元信息表 `asset_video_metadata`。
pub const V19_VIDEO_MEDIA_SQL: &str = "
CREATE TABLE IF NOT EXISTS asset_video_metadata (
    asset_id          TEXT    PRIMARY KEY REFERENCES assets(id) ON DELETE CASCADE,
    duration_ms       INTEGER NOT NULL DEFAULT 0,
    fps_num           INTEGER NOT NULL DEFAULT 30,
    fps_den           INTEGER NOT NULL DEFAULT 1,
    frame_count       INTEGER NOT NULL DEFAULT 0,
    video_codec       TEXT    NOT NULL DEFAULT '',
    audio_codec       TEXT    NOT NULL DEFAULT '',
    audio_channels    INTEGER NOT NULL DEFAULT 0,
    audio_sample_rate INTEGER NOT NULL DEFAULT 0,
    bitrate_bps       INTEGER NOT NULL DEFAULT 0,
    rotation_deg      INTEGER NOT NULL DEFAULT 0,
    has_audio         INTEGER NOT NULL DEFAULT 0 CHECK (has_audio IN (0, 1)),
    has_alpha         INTEGER NOT NULL DEFAULT 0 CHECK (has_alpha IN (0, 1)),
    pix_fmt           TEXT    NOT NULL DEFAULT '',
    color_primaries   TEXT    NOT NULL DEFAULT '',
    color_trc         TEXT    NOT NULL DEFAULT '',
    parsed_hash       TEXT    NOT NULL DEFAULT '',
    updated_at        INTEGER NOT NULL DEFAULT 0
);
";

/// 迁移脚本条目。
pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub sql: &'static str,
}

/// 全部迁移（按 version 升序）。
pub const MIGRATIONS: &[Migration] = &[
    Migration { version: 1, name: "baseline_core_schema", sql: BASELINE_SQL },
    Migration { version: 2, name: "assets_fts_jieba_tokens", sql: V2_REBUILD_FTS_SQL },
    Migration { version: 3, name: "assets_hdr_type", sql: V3_HDR_TYPE_SQL },
    Migration { version: 4, name: "asset_annotations_table", sql: V4_ANNOTATIONS_SQL },
    Migration { version: 5, name: "repair_isobmff_dimensions", sql: V5_REPAIR_ISOBMFF_DIMS_SQL },
    Migration { version: 6, name: "fts_rowid_sync", sql: V6_FTS_ROWID_SYNC_SQL },
    Migration { version: 7, name: "perf_indexes_and_hdr_cleanup", sql: V7_PERF_INDEXES_SQL },
    Migration { version: 8, name: "drop_redundant_assets_imported_idx", sql: V8_DROP_REDUNDANT_IMPORTED_IDX_SQL },
    Migration { version: 9, name: "ai_audit_lineage_prefs", sql: V9_AI_AUDIT_LINEAGE_PREFS_SQL },
    Migration { version: 10, name: "semantic_embeddings_and_chat", sql: V10_SEMANTIC_EMBEDDINGS_AND_CHAT_SQL },
    Migration { version: 11, name: "comfy_workflow_templates", sql: V11_COMFY_TEMPLATES_SQL },
    Migration { version: 12, name: "ai_metadata_provenance_and_stacks", sql: V12_AI_META_AND_STACKS_SQL },
    Migration { version: 13, name: "multi_track_embeddings_v2", sql: V13_EMBEDDINGS_V2_SQL },
    Migration { version: 14, name: "ai_proposals_and_suggested_tags", sql: V14_PROPOSALS_AND_SUGGESTED_TAGS_SQL },
    Migration { version: 15, name: "reference_packs_and_watch_inboxes", sql: V15_REFERENCE_PACKS_AND_WATCH_INBOX_SQL },
    Migration { version: 16, name: "builtin_exif_and_extended_ai_meta", sql: V16_EXIF_AND_AI_SCHEMA_SQL },
    Migration { version: 17, name: "indexed_ignored_paths", sql: V17_INDEXED_IGNORED_PATHS_SQL },
    Migration { version: 18, name: "drop_duplicate_indexes", sql: V18_DROP_DUPLICATE_INDEXES_SQL },
    Migration { version: 19, name: "video_media_and_metadata", sql: V19_VIDEO_MEDIA_SQL },
];

/// 迁移执行结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    pub before: i64,
    pub after: i64,
    pub applied: Vec<i64>,
}

impl MigrationReport {
    pub fn changed(&self) -> bool {
        !self.applied.is_empty()
    }
}

fn ensure_migration_table(conn: &Connection) -> MiaoResult<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
             version     INTEGER PRIMARY KEY,
             name        TEXT    NOT NULL,
             applied_at  INTEGER NOT NULL
         );",
    )
    .map_err(|e| MiaoError::DbMigration(format!("创建 schema_migrations 失败: {e}")))
}

fn has_migration_table(conn: &Connection) -> MiaoResult<bool> {
    let cnt: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='schema_migrations'",
        [],
        |r| r.get(0),
    )?;
    Ok(cnt > 0)
}

/// 读取当前已应用的最大版本号；空库返回 0。
pub fn current_version(conn: &Connection) -> MiaoResult<i64> {
    if !has_migration_table(conn)? {
        return Ok(0);
    }
    let v: Option<i64> =
        conn.query_row("SELECT MAX(version) FROM schema_migrations", [], |r| r.get(0))?;
    Ok(v.unwrap_or(0))
}

/// 列出已应用的版本号（升序）。
pub fn applied_versions(conn: &Connection) -> MiaoResult<Vec<i64>> {
    if !has_migration_table(conn)? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare("SELECT version FROM schema_migrations ORDER BY version ASC")?;
    let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// 执行所有尚未应用的迁移（单版本事务，迁移期间关闭 FK、结束后恢复并校验完整性）。
pub fn migrate(conn: &mut Connection) -> MiaoResult<MigrationReport> {
    // 快路径：已是最新 schema 版本时直接返回，跳过外键切换、DDL 写锁与全库 PRAGMA foreign_key_check
    let before = current_version(conn)?;
    if before == CURRENT_SCHEMA_VERSION {
        return Ok(MigrationReport { before, after: before, applied: Vec::new() });
    }

    let fk_before: i64 = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
    conn.pragma_update(None, "foreign_keys", "OFF")?;

    let result = migrate_inner(conn);
    conn.pragma_update(None, "foreign_keys", if fk_before == 1 { "ON" } else { "OFF" })?;

    let report = result?;
    if fk_before == 1 && report.changed() {
        verify_foreign_keys(conn)?;
    }
    Ok(report)
}

fn migrate_inner(conn: &mut Connection) -> MiaoResult<MigrationReport> {
    ensure_migration_table(conn)?;
    let before = current_version(conn)?;
    let mut applied = Vec::new();

    for m in MIGRATIONS.iter().filter(|m| m.version > before) {
        let tx = conn
            .transaction()
            .map_err(|e| MiaoError::DbMigration(format!("开启迁移事务失败: {e}")))?;

        tx.execute_batch(m.sql).map_err(|e| {
            MiaoError::DbMigration(format!("迁移 v{} ({}) 执行失败: {e}", m.version, m.name))
        })?;
        // 数据迁移必须在同一事务内、写入版本号之前完成，避免半残索引永不重试
        apply_data_migration(&tx, m.version)?;
        tx.execute(
            "INSERT OR REPLACE INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
            params![m.version, m.name, now_ms()],
        )
        .map_err(|e| MiaoError::DbMigration(format!("写入迁移记录失败: {e}")))?;

        tx.commit()
            .map_err(|e| MiaoError::DbMigration(format!("提交迁移 v{} 失败: {e}", m.version)))?;
        applied.push(m.version);
    }

    let after = current_version(conn)?;
    if after != CURRENT_SCHEMA_VERSION {
        return Err(MiaoError::DbMigration(format!(
            "schema 版本不一致：期望 {CURRENT_SCHEMA_VERSION}，实际 {after}"
        )));
    }
    Ok(MigrationReport { before, after, applied })
}

fn apply_data_migration(conn: &Connection, version: i64) -> MiaoResult<()> {
    match version {
        2 => {
            let n = super::fts::rebuild_index(conn)?;
            if n > 0 {
                eprintln!("[migrate] v2: 已用 jieba 分词重建 {n} 条 FTS 索引");
            }
        }
        3 => {
            let has_hdr_type = conn
                .prepare("PRAGMA table_info(assets)")?
                .query_map([], |r| r.get::<_, String>(1))?
                .filter_map(Result::ok)
                .any(|col| col == "hdr_type");
            if !has_hdr_type {
                conn.execute_batch(
                    "ALTER TABLE assets ADD COLUMN hdr_type TEXT NOT NULL DEFAULT 'none';",
                )
                .map_err(|e| MiaoError::DbMigration(format!("v3 补加 hdr_type 列失败: {e}")))?;
            }
            conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_assets_hdr ON assets(hdr_type) WHERE is_trashed = 0 AND hdr_type != 'none';",
            )
            .map_err(|e| MiaoError::DbMigration(format!("v3 创建 idx_assets_hdr 失败: {e}")))?;
        }
        5 => {
            let rows: Vec<(String, String, String, i64, i64)> = conn
                .prepare(
                    "SELECT a.id, r.root_path, a.rel_path, a.natural_width, a.natural_height
                     FROM assets a JOIN library_roots r ON r.id = a.root_id
                     WHERE LOWER(a.ext) IN ('avif', 'heif', 'heic', 'hif')",
                )?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
                .flatten()
                .collect();

            const ISOBMFF_HEADER_LIMIT: usize = 64 * 1024;
            let mut fixed = 0usize;
            for (id, root_path, rel_path, cur_w, cur_h) in rows {
                let abs = PathBuf::from(super::util::join_root_rel(&root_path, &rel_path));
                let Ok(bytes) = read_file_prefix(&abs, ISOBMFF_HEADER_LIMIT) else { continue };
                if let Some((w, h)) = crate::media::hdr::isobmff::probe_isobmff(&bytes).effective_dimensions() {
                    let (nw, nh) = (i64::from(w), i64::from(h));
                    if nw != cur_w || nh != cur_h {
                        conn.execute(
                            "UPDATE assets SET natural_width = ?1, natural_height = ?2, aspect_ratio = ?3 WHERE id = ?4",
                            params![nw, nh, f64::from(w) / f64::from(h), id],
                        )
                        .map_err(|e| MiaoError::DbMigration(format!("v5 更新分辨率失败: {e}")))?;
                        fixed += 1;
                    }
                }
            }
            if fixed > 0 {
                eprintln!("[migrate] v5: 已自动修复 {fixed} 张 AVIF/HEIF 图片的原图分辨率");
            }
        }
        6 => {
            // 统一规范历史扩展名为小写，确保 query_spec 稳定命中 idx_assets_ext
            conn.execute("UPDATE assets SET ext = LOWER(ext) WHERE ext != LOWER(ext)", [])
                .map_err(|e| MiaoError::DbMigration(format!("v6 规范化扩展名失败: {e}")))?;
            let n_assets = super::fts::rebuild_index(conn)?;
            let n_board = crate::board::fts::rebuild_board_fts(conn)?;
            if n_assets > 0 || n_board > 0 {
                eprintln!(
                    "[migrate] v6: 已按 rowid 对齐重建 FTS5 索引（assets={n_assets}, board_nodes={n_board}）"
                );
            }
        }
        12 => {
            // 1) 为存量库将 plugin_asset_meta 中已解析的 ai.* 字段回填进 asset_ai_metadata
            backfill_ai_metadata_from_plugin_meta(conn)?;
            // 2) 升级存量库 assets_fts 增加 ocr_text / ai_prompt_text 两列并按 rowid 重建
            let has_ocr_col = conn
                .prepare("PRAGMA table_info(assets_fts)")?
                .query_map([], |r| r.get::<_, String>(1))?
                .filter_map(Result::ok)
                .any(|col| col == "ocr_text");
            if !has_ocr_col {
                conn.execute_batch(
                    "DROP TABLE IF EXISTS assets_fts;
                     CREATE VIRTUAL TABLE assets_fts USING fts5(
                         asset_id    UNINDEXED,
                         file_name,
                         note,
                         tags_text,
                         ocr_text,
                         ai_prompt_text,
                         tokenize = 'unicode61'
                     );",
                )
                .map_err(|e| MiaoError::DbMigration(format!("v12 重建 assets_fts 失败: {e}")))?;
                let n = super::fts::rebuild_index(conn)?;
                if n > 0 {
                    eprintln!("[migrate] v12: 已升级并重建 {n} 条扩展 FTS 索引（含 OCR 与 AI 提示词）");
                }
            }
        }
        16 => {
            // 1) 幂等补全 asset_ai_metadata 扩展列与检索索引（兼容从 v12~v15 升级的存量库与新库基线）
            let existing_cols: std::collections::HashSet<String> = conn
                .prepare("PRAGMA table_info(asset_ai_metadata)")?
                .query_map([], |r| r.get::<_, String>(1))?
                .filter_map(Result::ok)
                .collect();
            for (col, ddl) in [
                ("scheduler", "ALTER TABLE asset_ai_metadata ADD COLUMN scheduler TEXT NOT NULL DEFAULT ''"),
                ("clip_skip", "ALTER TABLE asset_ai_metadata ADD COLUMN clip_skip INTEGER"),
                ("vae", "ALTER TABLE asset_ai_metadata ADD COLUMN vae TEXT NOT NULL DEFAULT ''"),
                ("model_hash", "ALTER TABLE asset_ai_metadata ADD COLUMN model_hash TEXT NOT NULL DEFAULT ''"),
                ("extra_params_json", "ALTER TABLE asset_ai_metadata ADD COLUMN extra_params_json TEXT NOT NULL DEFAULT ''"),
                ("parser_version", "ALTER TABLE asset_ai_metadata ADD COLUMN parser_version INTEGER NOT NULL DEFAULT 0"),
            ] {
                if !existing_cols.contains(col) {
                    conn.execute_batch(ddl).map_err(|e| {
                        MiaoError::DbMigration(format!("v16 补加 asset_ai_metadata.{col} 失败: {e}"))
                    })?;
                }
            }
            conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_ai_meta_steps   ON asset_ai_metadata(steps) WHERE steps IS NOT NULL;
                 CREATE INDEX IF NOT EXISTS idx_ai_meta_cfg     ON asset_ai_metadata(cfg_scale) WHERE cfg_scale IS NOT NULL;
                 CREATE INDEX IF NOT EXISTS idx_ai_meta_sampler ON asset_ai_metadata(sampler) WHERE sampler != '';",
            )
            .map_err(|e| MiaoError::DbMigration(format!("v16 创建 asset_ai_metadata 索引失败: {e}")))?;

            // 2) 回填旧官方插件 miaopic.exif-ai-inspector 写入的 ai.* 与 exif.* 记录
            backfill_ai_metadata_from_plugin_meta(conn)?;
            backfill_exif_metadata_from_plugin_meta(conn)?;

            // 3) 清理已退役官方插件残留记录，避免旧记录在 InspectorPluginPanel 中重复显示
            conn.execute(
                "DELETE FROM plugin_asset_meta WHERE plugin_id = 'miaopic.exif-ai-inspector'",
                [],
            )
            .map_err(|e| MiaoError::DbMigration(format!("v16 清理旧插件 plugin_asset_meta 失败: {e}")))?;
            conn.execute(
                "DELETE FROM plugin_kv WHERE plugin_id = 'miaopic.exif-ai-inspector'",
                [],
            )
            .map_err(|e| MiaoError::DbMigration(format!("v16 清理旧插件 plugin_kv 失败: {e}")))?;
        }
        19 => {
            let existing_cols: std::collections::HashSet<String> = conn
                .prepare("PRAGMA table_info(assets)")?
                .query_map([], |r| r.get::<_, String>(1))?
                .filter_map(Result::ok)
                .collect();
            if !existing_cols.contains("media_kind") {
                conn.execute_batch(
                    "ALTER TABLE assets ADD COLUMN media_kind TEXT NOT NULL DEFAULT 'image';",
                )
                .map_err(|e| MiaoError::DbMigration(format!("v19 补加 assets.media_kind 失败: {e}")))?;
            }
            if !existing_cols.contains("duration_ms") {
                conn.execute_batch(
                    "ALTER TABLE assets ADD COLUMN duration_ms INTEGER NOT NULL DEFAULT 0;",
                )
                .map_err(|e| MiaoError::DbMigration(format!("v19 补加 assets.duration_ms 失败: {e}")))?;
            }
            conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_assets_media_kind ON assets(media_kind) WHERE is_trashed = 0 AND media_kind != 'image';",
            )
            .map_err(|e| MiaoError::DbMigration(format!("v19 创建 idx_assets_media_kind 失败: {e}")))?;
        }
        _ => {}
    }
    Ok(())
}

fn read_file_prefix(path: &Path, max_bytes: usize) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(max_bytes.min(64 * 1024));
    std::fs::File::open(path)?.take(max_bytes as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

/// 将历史 `plugin_asset_meta` 中的 `ai.*` 字段幂等回填至结构化表 `asset_ai_metadata`。
fn backfill_ai_metadata_from_plugin_meta(conn: &Connection) -> MiaoResult<()> {
    let mut stmt = conn.prepare(
        "SELECT asset_id, meta_key, meta_value, num_value
         FROM plugin_asset_meta
         WHERE meta_key IN (
             'ai.prompt', 'ai.negative_prompt', 'ai.model', 'ai.sampler',
             'ai.steps', 'ai.cfg', 'ai.seed', 'ai.engine', 'ai.ocr'
         )
         ORDER BY asset_id ASC",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<f64>>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    if rows.is_empty() {
        return Ok(());
    }

    use std::collections::BTreeMap;
    #[derive(Default)]
    struct Acc {
        generator: String,
        positive_prompt: String,
        negative_prompt: String,
        seed: String,
        sampler: String,
        steps: Option<i64>,
        cfg_scale: Option<f64>,
        base_model: String,
        ocr_text: String,
    }
    let mut by_asset: BTreeMap<String, Acc> = BTreeMap::new();
    for (aid, key, val, num) in rows {
        let e = by_asset.entry(aid).or_default();
        let trimmed = val.trim();
        match key.as_str() {
            "ai.engine" => {
                let lower = trimmed.to_ascii_lowercase();
                e.generator = if lower.contains("comfy") {
                    "comfyui".into()
                } else if lower.contains("a1111") || lower.contains("webui") {
                    "a1111".into()
                } else if lower.contains("midjourney") {
                    "midjourney".into()
                } else if !trimmed.is_empty() {
                    "other".into()
                } else {
                    String::new()
                };
            }
            "ai.prompt" if e.positive_prompt.is_empty() => e.positive_prompt = trimmed.into(),
            "ai.negative_prompt" if e.negative_prompt.is_empty() => e.negative_prompt = trimmed.into(),
            "ai.model" if e.base_model.is_empty() => e.base_model = trimmed.into(),
            "ai.sampler" if e.sampler.is_empty() => e.sampler = trimmed.into(),
            "ai.seed" if e.seed.is_empty() => e.seed = trimmed.into(),
            "ai.steps" if e.steps.is_none() => {
                e.steps = num.map(|n| n.round() as i64).or_else(|| trimmed.parse().ok());
            }
            "ai.cfg" if e.cfg_scale.is_none() => {
                e.cfg_scale = num.or_else(|| trimmed.parse().ok());
            }
            "ai.ocr" if e.ocr_text.is_empty() => e.ocr_text = trimmed.into(),
            _ => {}
        }
    }

    let now = now_ms();
    let mut ins = conn.prepare(
        "INSERT OR IGNORE INTO asset_ai_metadata
         (asset_id, generator, positive_prompt, negative_prompt, seed, sampler, steps, cfg_scale,
          base_model, loras_json, raw_workflow_json, provenance_type, c2pa_json, ocr_text,
          sharpness_score, parsed_hash, updated_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,'[]','',?10,'',?11,NULL,'',?12)",
    )?;
    for (aid, acc) in by_asset {
        let has_gen = !acc.generator.is_empty()
            || !acc.positive_prompt.is_empty()
            || !acc.base_model.is_empty();
        let prov = if has_gen { "ai_generated" } else { "unknown" };
        ins.execute(params![
            aid,
            acc.generator,
            acc.positive_prompt,
            acc.negative_prompt,
            acc.seed,
            acc.sampler,
            acc.steps,
            acc.cfg_scale,
            acc.base_model,
            prov,
            acc.ocr_text,
            now
        ])?;
    }
    Ok(())
}

fn parse_legacy_exposure_secs(raw: &str) -> Option<f64> {
    let s = raw.trim().trim_end_matches(['s', 'S']).trim();
    if let Some((num, den)) = s.split_once('/') {
        let n = num.trim().parse::<f64>().ok()?;
        let d = den.trim().parse::<f64>().ok()?;
        if d > 0.0 && n > 0.0 && n.is_finite() && d.is_finite() {
            return Some(n / d);
        }
        return None;
    }
    let v = s.parse::<f64>().ok()?;
    (v > 0.0 && v.is_finite()).then_some(v)
}

fn parse_legacy_fnumber(raw: &str) -> Option<f64> {
    let s = raw.trim();
    let s = s
        .strip_prefix("f/")
        .or_else(|| s.strip_prefix("F/"))
        .or_else(|| s.strip_prefix('f'))
        .or_else(|| s.strip_prefix('F'))
        .unwrap_or(s)
        .trim();
    let v = s.parse::<f64>().ok()?;
    (v > 0.0 && v.is_finite()).then_some(v)
}

fn parse_legacy_focal_mm(raw: &str) -> Option<f64> {
    let s = raw.trim();
    let lower = s.to_ascii_lowercase();
    let trimmed = lower.strip_suffix("mm").unwrap_or(&lower).trim();
    let v = trimmed.parse::<f64>().ok()?;
    (v > 0.0 && v.is_finite()).then_some(v)
}

/// 将历史 `plugin_asset_meta` 中的 `exif.*` 字段幂等回填至结构化表 `asset_exif_metadata`。
fn backfill_exif_metadata_from_plugin_meta(conn: &Connection) -> MiaoResult<()> {
    let mut stmt = conn.prepare(
        "SELECT asset_id, meta_key, meta_value, num_value
         FROM plugin_asset_meta
         WHERE meta_key IN (
             'exif.make', 'exif.model', 'exif.software', 'exif.iso',
             'exif.exposure', 'exif.fnumber', 'exif.focal_length'
         )
         ORDER BY asset_id ASC",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<f64>>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    if rows.is_empty() {
        return Ok(());
    }

    use std::collections::BTreeMap;
    #[derive(Default)]
    struct Acc {
        make: String,
        model: String,
        software: String,
        iso: Option<i64>,
        exposure_time_s: Option<f64>,
        exposure_label: String,
        f_number: Option<f64>,
        focal_length_mm: Option<f64>,
    }
    let mut by_asset: BTreeMap<String, Acc> = BTreeMap::new();
    for (aid, key, val, num) in rows {
        let e = by_asset.entry(aid).or_default();
        let trimmed = val.trim();
        match key.as_str() {
            "exif.make" if e.make.is_empty() => e.make = trimmed.into(),
            "exif.model" if e.model.is_empty() => e.model = trimmed.into(),
            "exif.software" if e.software.is_empty() => e.software = trimmed.into(),
            "exif.iso" if e.iso.is_none() => {
                e.iso = num
                    .filter(|n| n.is_finite() && *n > 0.0)
                    .map(|n| n.round() as i64)
                    .or_else(|| trimmed.parse().ok());
            }
            "exif.exposure" if e.exposure_time_s.is_none() => {
                e.exposure_time_s = num
                    .filter(|n| n.is_finite() && *n > 0.0)
                    .or_else(|| parse_legacy_exposure_secs(trimmed));
                if !trimmed.is_empty() {
                    e.exposure_label = trimmed.into();
                }
            }
            "exif.fnumber" if e.f_number.is_none() => {
                e.f_number = num
                    .filter(|n| n.is_finite() && *n > 0.0)
                    .or_else(|| parse_legacy_fnumber(trimmed));
            }
            "exif.focal_length" if e.focal_length_mm.is_none() => {
                e.focal_length_mm = num
                    .filter(|n| n.is_finite() && *n > 0.0)
                    .or_else(|| parse_legacy_focal_mm(trimmed));
            }
            _ => {}
        }
    }

    let now = now_ms();
    let mut ins = conn.prepare(
        "INSERT OR IGNORE INTO asset_exif_metadata
         (asset_id, make, model, software, exposure_time_s, exposure_label,
          f_number, iso, focal_length_mm, parsed_hash, parser_version, updated_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,'',0,?10)",
    )?;
    for (aid, acc) in by_asset {
        ins.execute(params![
            aid,
            acc.make,
            acc.model,
            acc.software,
            acc.exposure_time_s,
            acc.exposure_label,
            acc.f_number,
            acc.iso,
            acc.focal_length_mm,
            now
        ])?;
    }
    Ok(())
}

/// 校验全库外键完整性，返回首个违规详情。
pub fn verify_foreign_keys(conn: &Connection) -> MiaoResult<()> {
    let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
    let mut rows = stmt.query([])?;
    if let Some(row) = rows.next()? {
        let table: String = row.get(0).unwrap_or_else(|_| "?".into());
        let parent: String = row.get(2).unwrap_or_else(|_| "?".into());
        return Err(MiaoError::DbMigration(format!(
            "外键完整性校验失败：表 {table} 引用了不存在的 {parent}"
        )));
    }
    Ok(())
}

/// 当前 Unix 毫秒时间戳。
pub fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "migrate_tests.rs"]
mod tests;
