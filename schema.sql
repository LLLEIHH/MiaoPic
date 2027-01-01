-- ============================================================================
-- MiaoPic Core SQLite Schema (v1.0)
-- Target Engine: SQLite 3.45+ (rusqlite with `bundled` + `fts5` features)
-- Runtime Pragmas (execute on connection open in Rust):
--   PRAGMA foreign_keys = ON;
--   PRAGMA journal_mode = WAL;
--   PRAGMA synchronous = NORMAL;
--   PRAGMA temp_store = MEMORY;
--   PRAGMA cache_size = -64000; -- 64MB page cache
--   PRAGMA journal_size_limit = 67108864; -- 64MB WAL cap
--   PRAGMA mmap_size = 134217728; -- 128MB memory-mapped reads (local disks)
-- ============================================================================

PRAGMA foreign_keys = ON;

-- ----------------------------------------------------------------------------
-- 1. Schema Migrations
-- ----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS schema_migrations (
    version     INTEGER PRIMARY KEY,
    name        TEXT    NOT NULL,
    applied_at  INTEGER NOT NULL -- Unix epoch milliseconds
);

-- ----------------------------------------------------------------------------
-- 2. Library Roots (支持托管库与本地索引模式、离线卷保护与一键重定位)
-- ----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS library_roots (
    id          TEXT    PRIMARY KEY, -- ULID
    name        TEXT    NOT NULL,
    root_path   TEXT    NOT NULL,    -- 本地绝对路径（支持一键 Relocate Root 修改）
    volume_id   TEXT,                -- 磁盘卷序列号 / UUID（用于识别外接盘/NAS）
    mode        TEXT    NOT NULL CHECK (mode IN ('managed', 'indexed')),
    is_offline  INTEGER NOT NULL DEFAULT 0 CHECK (is_offline IN (0, 1)),
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);

-- ----------------------------------------------------------------------------
-- 3. Assets (主素材表：强制存相对路径，不含 folder_path 以支持一图多分组)
-- ----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS assets (
    id              TEXT    PRIMARY KEY, -- ULID
    root_id         TEXT    NOT NULL REFERENCES library_roots(id) ON DELETE RESTRICT,
    rel_path        TEXT    NOT NULL,    -- 相对 library_roots.root_path 的 POSIX 风格路径
    file_name       TEXT    NOT NULL,
    ext             TEXT    NOT NULL,    -- 小写无点后缀，如 'png', 'psd', 'raw'
    file_size       INTEGER NOT NULL DEFAULT 0,
    file_hash       TEXT    NOT NULL,    -- BLAKE3 64位十六进制哈希（用于去重、缓存分片与 CAS）
    phash           INTEGER,             -- 64-bit 感知哈希（相似图去重）
    natural_width   INTEGER NOT NULL DEFAULT 0, -- 0 表示未知，前端按 1:1 锁定占位
    natural_height  INTEGER NOT NULL DEFAULT 0,
    aspect_ratio    REAL    NOT NULL DEFAULT 1.0, -- 预计算 natural_width / natural_height
    color_mode      TEXT    NOT NULL DEFAULT 'RGB', -- 'RGB', 'CMYK', 'GRAYSCALE', 'LAB', 'HDR'
    bit_depth       INTEGER NOT NULL DEFAULT 8,
    icc_profile     TEXT,                -- 如 'sRGB', 'Display P3', 'BT.2020 PQ', 'Linear EXR'
    hdr_type        TEXT    NOT NULL DEFAULT 'none', -- 'none' | 'scene_linear' | 'pq' | 'hlg' | 'gain_map'
    media_kind      TEXT    NOT NULL DEFAULT 'image', -- 'image' | 'video'
    duration_ms     INTEGER NOT NULL DEFAULT 0,       -- 视频时长（毫秒），静态图为 0
    rating          INTEGER NOT NULL DEFAULT 0 CHECK (rating BETWEEN 0 AND 5),
    note            TEXT    NOT NULL DEFAULT '',
    source_url      TEXT    NOT NULL DEFAULT '',
    is_offline      INTEGER NOT NULL DEFAULT 0 CHECK (is_offline IN (0, 1)),
    is_trashed      INTEGER NOT NULL DEFAULT 0 CHECK (is_trashed IN (0, 1)),
    trashed_at      INTEGER,
    mtime_ms        INTEGER NOT NULL DEFAULT 0, -- 原文件最后修改时间（本地索引增量扫盘用）
    imported_at     INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL,
    hlc_ts          TEXT    NOT NULL DEFAULT '', -- Phase 2 混合逻辑时钟时间戳（字段级 LWW 合并）
    UNIQUE (root_id, rel_path)
);

CREATE INDEX IF NOT EXISTS idx_assets_hash       ON assets(file_hash);
CREATE INDEX IF NOT EXISTS idx_assets_phash      ON assets(phash) WHERE phash IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_assets_ext        ON assets(ext) WHERE is_trashed = 0;
CREATE INDEX IF NOT EXISTS idx_assets_dims       ON assets(natural_width, natural_height) WHERE is_trashed = 0;
CREATE INDEX IF NOT EXISTS idx_assets_ratio      ON assets(aspect_ratio) WHERE is_trashed = 0;
CREATE INDEX IF NOT EXISTS idx_assets_rating     ON assets(rating) WHERE is_trashed = 0;
CREATE INDEX IF NOT EXISTS idx_assets_imported_id ON assets(imported_at DESC, id ASC) WHERE is_trashed = 0;
CREATE INDEX IF NOT EXISTS idx_assets_trashed    ON assets(trashed_at DESC) WHERE is_trashed = 1;
CREATE INDEX IF NOT EXISTS idx_assets_size       ON assets(file_size DESC) WHERE is_trashed = 0;
CREATE INDEX IF NOT EXISTS idx_assets_unhashed   ON assets(imported_at DESC, id ASC) WHERE is_trashed = 0 AND phash IS NULL;
CREATE INDEX IF NOT EXISTS idx_assets_hdr        ON assets(hdr_type) WHERE is_trashed = 0 AND hdr_type != 'none';
CREATE INDEX IF NOT EXISTS idx_assets_media_kind ON assets(media_kind) WHERE is_trashed = 0 AND media_kind != 'image';
CREATE INDEX IF NOT EXISTS idx_assets_root_off   ON assets(root_id, is_offline);

-- ----------------------------------------------------------------------------
-- 4. Folders & N:M Asset-Folders (folders 维护物化路径，移动目录零写放大)
-- ----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS folders (
    id          TEXT    PRIMARY KEY, -- ULID
    parent_id   TEXT    REFERENCES folders(id) ON DELETE CASCADE,
    name        TEXT    NOT NULL,
    path        TEXT    NOT NULL UNIQUE, -- 物化路径，如 '/f01/f08/'，支持 B-Tree 右模糊前缀索引
    sort_order  TEXT    NOT NULL,        -- 分数索引字符串（Fractional Indexing）
    color       TEXT,
    icon        TEXT,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    hlc_ts      TEXT    NOT NULL DEFAULT ''
);

CREATE INDEX IF NOT EXISTS idx_folders_parent_sort ON folders(parent_id, sort_order);

CREATE TABLE IF NOT EXISTS asset_folders (
    asset_id    TEXT    NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    folder_id   TEXT    NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    added_at    INTEGER NOT NULL,
    PRIMARY KEY (asset_id, folder_id)
);

CREATE INDEX IF NOT EXISTS idx_asset_folders_folder ON asset_folders(folder_id, asset_id);

-- ----------------------------------------------------------------------------
-- 5. Tags & Asset-Tags
-- ----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS tags (
    id          TEXT    PRIMARY KEY, -- ULID
    group_name  TEXT    NOT NULL DEFAULT '',
    name        TEXT    NOT NULL UNIQUE COLLATE NOCASE,
    color       TEXT,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS asset_tags (
    asset_id    TEXT    NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    tag_id      TEXT    NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    added_at    INTEGER NOT NULL,
    PRIMARY KEY (asset_id, tag_id)
);

CREATE INDEX IF NOT EXISTS idx_asset_tags_tag ON asset_tags(tag_id, asset_id);

-- ----------------------------------------------------------------------------
-- 6. Asset Colors (CIELAB 主色调，启动时加载至 Rust 内存做 SIMD 检索)
-- ----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS asset_colors (
    asset_id    TEXT    NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    rank        INTEGER NOT NULL CHECK (rank BETWEEN 0 AND 7), -- 0 为最主色，最多 8 色
    hex         TEXT    NOT NULL, -- '#RRGGBB'
    lab_l       REAL    NOT NULL,
    lab_a       REAL    NOT NULL,
    lab_b       REAL    NOT NULL,
    ratio       REAL    NOT NULL, -- 像素占比 0.0 ~ 1.0
    PRIMARY KEY (asset_id, rank)
);

-- ----------------------------------------------------------------------------
-- 7. Smart Folders (与 Omni-Bar 指令搜索 AST 彻底统一)
-- ----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS smart_folders (
    id          TEXT    PRIMARY KEY, -- ULID
    name        TEXT    NOT NULL,
    query_text  TEXT    NOT NULL,    -- 原始指令字符串，如 'A/W+2000 F=PSD *+4'
    ast_json    TEXT    NOT NULL,    -- 序列化后的 SearchAst JSON
    sort_order  TEXT    NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);

-- ----------------------------------------------------------------------------
-- 8. Moodboard (白板元信息与扁平化场景图节点表)
-- ----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS boards (
    id              TEXT    PRIMARY KEY, -- ULID
    name            TEXT    NOT NULL,
    folder_id       TEXT    REFERENCES folders(id) ON DELETE SET NULL,
    viewport_x      REAL    NOT NULL DEFAULT 0.0,
    viewport_y      REAL    NOT NULL DEFAULT 0.0,
    viewport_zoom   REAL    NOT NULL DEFAULT 1.0,
    bg_style        TEXT    NOT NULL DEFAULT 'dots', -- 'plain' | 'dots' | 'grid'
    thumb_path      TEXT,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL,
    hlc_ts          TEXT    NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS board_nodes (
    id          TEXT    PRIMARY KEY, -- ULID
    board_id    TEXT    NOT NULL REFERENCES boards(id) ON DELETE CASCADE,
    parent_id   TEXT    REFERENCES board_nodes(id) ON DELETE SET NULL, -- NULL=根画布，非NULL=小画板ID
    type        TEXT    NOT NULL CHECK (type IN ('frame', 'image', 'text')),
    asset_id    TEXT    REFERENCES assets(id) ON DELETE SET NULL,      -- 原图删除时保留节点降级为占位符
    x           REAL    NOT NULL DEFAULT 0.0, -- 相对 parent_id 的局部坐标
    y           REAL    NOT NULL DEFAULT 0.0,
    width       REAL    NOT NULL DEFAULT 200.0,
    height      REAL    NOT NULL DEFAULT 200.0,
    rotation    REAL    NOT NULL DEFAULT 0.0,
    z_index     TEXT    NOT NULL,             -- 分数索引字符串（Fractional Indexing）
    props_json  TEXT    NOT NULL DEFAULT '{}',-- 特有属性 JSON（文字内容/小画板标题底色/非破坏裁剪框）
    updated_at  INTEGER NOT NULL,
    hlc_ts      TEXT    NOT NULL DEFAULT ''
);

CREATE INDEX IF NOT EXISTS idx_boards_folder         ON boards(folder_id) WHERE folder_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_board_nodes_board_z   ON board_nodes(board_id, z_index);
CREATE INDEX IF NOT EXISTS idx_board_nodes_parent    ON board_nodes(parent_id) WHERE parent_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_board_nodes_asset     ON board_nodes(asset_id)  WHERE asset_id IS NOT NULL;

-- ----------------------------------------------------------------------------
-- 9. Plugin Isolated Storage & Custom Asset Metadata
-- ----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS plugin_kv (
    plugin_id   TEXT    NOT NULL,
    key         TEXT    NOT NULL,
    value_json  TEXT    NOT NULL,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (plugin_id, key)
);

CREATE TABLE IF NOT EXISTS plugin_asset_meta (
    asset_id    TEXT    NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    plugin_id   TEXT    NOT NULL,
    meta_key    TEXT    NOT NULL, -- 如 'exif.iso', 'comfy.model', 'comfy.prompt'
    meta_value  TEXT    NOT NULL,
    num_value   REAL,             -- 若为数值型字段，冗余存储以支持范围比较（如 ISO+1600）
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (asset_id, plugin_id, meta_key)
);

CREATE INDEX IF NOT EXISTS idx_plugin_meta_lookup ON plugin_asset_meta(plugin_id, meta_key, meta_value);
CREATE INDEX IF NOT EXISTS idx_plugin_meta_num    ON plugin_asset_meta(plugin_id, meta_key, num_value) WHERE num_value IS NOT NULL;

-- ----------------------------------------------------------------------------
-- 9b. Asset Spatial Pin Annotations (v3: 图像空间图钉批注)
-- ----------------------------------------------------------------------------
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

-- ----------------------------------------------------------------------------
-- 9c. AI / MCP Batch Audit Log, Derivative Lineage & Per-Library AI Prefs (v9)
-- ----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS ai_action_batches (
    id              TEXT    PRIMARY KEY, -- ULID
    source          TEXT    NOT NULL CHECK (source IN ('mcp_http', 'mcp_stdio', 'sidebar', 'builtin_action')),
    client_name     TEXT    NOT NULL DEFAULT '',
    summary         TEXT    NOT NULL DEFAULT '',
    status          TEXT    NOT NULL DEFAULT 'applied' CHECK (status IN ('applied', 'undone', 'failed')),
    affected_count  INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL,
    undone_at       INTEGER
);

CREATE TABLE IF NOT EXISTS ai_action_ops (
    id              TEXT    PRIMARY KEY, -- ULID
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

-- ----------------------------------------------------------------------------
-- 9d. Semantic Embeddings & Built-in AI Chat Persistence (v10)
-- ----------------------------------------------------------------------------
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

-- ----------------------------------------------------------------------------
-- 9e. ComfyUI Workflow Template Registry (v11)
-- ----------------------------------------------------------------------------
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

-- ----------------------------------------------------------------------------
-- 9f. Structured AI Metadata, LoRA Index, Provenance/C2PA & Asset Stacks (v12)
-- ----------------------------------------------------------------------------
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
    scheduler         TEXT NOT NULL DEFAULT '',
    clip_skip         INTEGER,
    vae               TEXT NOT NULL DEFAULT '',
    model_hash        TEXT NOT NULL DEFAULT '',
    extra_params_json TEXT NOT NULL DEFAULT '',
    parsed_hash       TEXT NOT NULL DEFAULT '',
    parser_version    INTEGER NOT NULL DEFAULT 0,
    updated_at        INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_ai_meta_model      ON asset_ai_metadata(base_model) WHERE base_model != '';
CREATE INDEX IF NOT EXISTS idx_ai_meta_provenance ON asset_ai_metadata(provenance_type);
CREATE INDEX IF NOT EXISTS idx_ai_meta_generator  ON asset_ai_metadata(generator) WHERE generator != '';
CREATE INDEX IF NOT EXISTS idx_ai_meta_steps      ON asset_ai_metadata(steps) WHERE steps IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_ai_meta_cfg        ON asset_ai_metadata(cfg_scale) WHERE cfg_scale IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_ai_meta_sampler    ON asset_ai_metadata(sampler) WHERE sampler != '';

-- ----------------------------------------------------------------------------
-- 9i. Built-in Camera EXIF Metadata (v16)
-- ----------------------------------------------------------------------------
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

-- ----------------------------------------------------------------------------
-- 9g. Multi-Track Semantic & Visual Embeddings (v13: visual + text, f16/f32)
-- ----------------------------------------------------------------------------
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

-- ----------------------------------------------------------------------------
-- 9h. MCP / AI Diff Change Proposals & Constrained Taxonomy Suggested Tags (v14)
-- ----------------------------------------------------------------------------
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

-- ----------------------------------------------------------------------------
-- 9i. ReferencePack Multi-Modal Reference Bundles & Watch Inbox Rules (v15)
-- ----------------------------------------------------------------------------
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

-- ----------------------------------------------------------------------------
-- 9j. Indexed Library Ignored Paths (v17: 本地索引库「仅移除索引」忽略名单)
-- ----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS indexed_ignored_paths (
    root_id    TEXT    NOT NULL REFERENCES library_roots(id) ON DELETE CASCADE,
    rel_key    TEXT    NOT NULL,
    ignored_at INTEGER NOT NULL,
    PRIMARY KEY (root_id, rel_key)
);

CREATE INDEX IF NOT EXISTS idx_indexed_ignored_root ON indexed_ignored_paths(root_id, ignored_at DESC);

-- ----------------------------------------------------------------------------
-- 9k. Video Media Metadata (v19: 视频流元信息、帧率、编码与音轨参数)
-- ----------------------------------------------------------------------------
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

-- ----------------------------------------------------------------------------
-- 10. Sync State (Phase 2 OpenDAL + OpLog 同步游标记录，仅本地存储)
-- ----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS sync_state (
    device_id       TEXT    PRIMARY KEY,
    last_oplog_key  TEXT    NOT NULL DEFAULT '',
    last_synced_at  INTEGER NOT NULL DEFAULT 0
);

-- ----------------------------------------------------------------------------
-- 11. FTS5 Full-Text Search Virtual Tables (由 Rust 接入 jieba 分词后写入)
-- ----------------------------------------------------------------------------
CREATE VIRTUAL TABLE IF NOT EXISTS assets_fts USING fts5(
    asset_id    UNINDEXED,
    file_name,
    note,
    tags_text,
    ocr_text,
    ai_prompt_text,
    tokenize = 'unicode61'
);

CREATE VIRTUAL TABLE IF NOT EXISTS board_text_fts USING fts5(
    node_id     UNINDEXED,
    board_id    UNINDEXED,
    content,
    tokenize = 'unicode61'
);

-- ----------------------------------------------------------------------------
-- 12. Vector Extension Placeholder (Phase 2+ sqlite-vec 语义搜图预留)
-- 加载 sqlite-vec 扩展后由迁移脚本启用：
-- CREATE VIRTUAL TABLE IF NOT EXISTS vec_assets USING vec0(
--     asset_id TEXT PRIMARY KEY,
--     embedding float[512]
-- );
-- ----------------------------------------------------------------------------
