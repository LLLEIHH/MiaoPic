//! Eagle 扫描结果两阶段落库（Stage 1 锁外并发流式 BLAKE3 / Lab 色卡 / FTS 预分词 → Stage 2 短事务 + 单条 `SAVEPOINT` 批量落库）。

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use rayon::prelude::*;
use rusqlite::{params, Connection};

use crate::db::util::with_savepoint;
use crate::error::MiaoResult;
use crate::import::bundle::{
    eagle_palettes_to_colors, insert_asset_bundle, normalize_dims, tokenize_optional_fts,
    AssetBundle, DbAccess, DirectConn, FtsPayload, PooledDb,
};
use crate::import::rel_path_of;
use crate::import::types::{CancelToken, ImportProgress, ImportStatus, NoopSink, ProgressSink};
use crate::media::cache::content_hash_file;
use crate::media::PaletteColor;

use super::parse::{EagleFolder, EagleItem, EagleLibraryScan};

const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// 导入选项。
#[derive(Debug, Clone)]
pub struct ImportOptions {
    pub display_name: String,
    pub include_deleted: bool,
    pub batch_size: usize,
}

impl ImportOptions {
    pub fn new(display_name: impl Into<String>) -> Self {
        Self { display_name: display_name.into(), include_deleted: false, batch_size: 200 }
    }
}

/// 导入结果报告。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImportOutcome {
    pub root_id: String,
    pub folders_created: usize,
    pub assets_created: usize,
    pub assets_skipped_deleted: usize,
    pub assets_skipped_invalid: usize,
    pub colors_created: usize,
    pub orphan_assets: usize,
    pub cancelled: bool,
    pub elapsed_ms: u128,
}

struct PreparedEagleItem {
    asset_id: String,
    rel_path: String,
    file_name: String,
    ext: String,
    file_size: i64,
    hash: String,
    width: i64,
    height: i64,
    aspect_ratio: f64,
    rating: i64,
    annotation: String,
    source_url: String,
    mtime_ms: i64,
    folder_ids: Vec<String>,
    tags: Vec<String>,
    colors: Vec<PaletteColor>,
    fts_fn_tok: String,
    fts_note_tok: String,
    fts_tags_tok: String,
    fts_ocr_tok: String,
    fts_prompt_tok: String,
    parsed_meta: Option<crate::ingest_meta::ParsedAssetMetadata>,
}

enum PreparedEagleStage {
    Ready(Box<PreparedEagleItem>),
    SkippedDeleted,
    SkippedInvalid,
    Cancelled,
}

/// 把扫描结果写入数据库。
pub fn import_library(
    conn: &mut Connection,
    scan: &EagleLibraryScan,
    opts: &ImportOptions,
) -> MiaoResult<ImportOutcome> {
    import_library_with_progress(conn, scan, opts, None, &NoopSink, "")
}

/// 支持取消令牌与 100ms 节流进度推送的 Eagle 库导入（直接连接）。
pub fn import_library_with_progress(
    conn: &mut Connection,
    scan: &EagleLibraryScan,
    opts: &ImportOptions,
    cancel: Option<CancelToken>,
    sink: &dyn ProgressSink,
    task_id: &str,
) -> MiaoResult<ImportOutcome> {
    import_library_inner(&mut DirectConn(conn), scan, opts, cancel, sink, task_id)
}

/// 连接池模式 Eagle 导入：Stage 1 并发哈希/分词完全不占 `pool.rw` 锁。
pub fn import_library_pooled(
    db_path: &Path,
    scan: &EagleLibraryScan,
    opts: &ImportOptions,
    cancel: Option<CancelToken>,
    sink: &dyn ProgressSink,
    task_id: &str,
) -> MiaoResult<ImportOutcome> {
    import_library_inner(&mut PooledDb(db_path), scan, opts, cancel, sink, task_id)
}

/// 连接池模式快速流式 Eagle 导入（生产入口）：
/// 1) 毫秒级解析根 `metadata.json` 并立即创建全部文件夹树推送 UI；
/// 2) 分块并发扫描 `.info/metadata.json` 并复用 Eagle 自带宽高/色板/标签，跳过全文件 BLAKE3 与 EXIF/AI 解析；
/// 3) 缺失的 `file_hash` / EXIF / AI / 缩略图交由后台单遍管线异步补齐。
pub fn import_library_dir_fast_pooled(
    db_path: &Path,
    eagle_dir: &Path,
    opts: &ImportOptions,
    cancel: Option<CancelToken>,
    sink: &dyn ProgressSink,
    task_id: &str,
) -> MiaoResult<ImportOutcome> {
    import_library_dir_fast_inner(&mut PooledDb(db_path), eagle_dir, opts, cancel, sink, task_id)
}

/// 直接连接版本快速流式 Eagle 导入（供单测复用）。
pub fn import_library_dir_fast(
    conn: &mut Connection,
    eagle_dir: &Path,
    opts: &ImportOptions,
    cancel: Option<CancelToken>,
    sink: &dyn ProgressSink,
    task_id: &str,
) -> MiaoResult<ImportOutcome> {
    import_library_dir_fast_inner(&mut DirectConn(conn), eagle_dir, opts, cancel, sink, task_id)
}

fn create_eagle_root_and_folders(
    db: &mut impl DbAccess,
    root_id: &str,
    display_name: &str,
    root_path: &str,
    folders: &[EagleFolder],
    now: i64,
    outcome: &mut ImportOutcome,
) -> MiaoResult<HashMap<String, String>> {
    db.with_rw(|conn| {
        let tx = conn.transaction()?;
        if crate::db::indexed_fs::read_persisted_library_kind(&tx)?.is_none()
            && crate::db::roots::list(&tx)?.is_empty()
        {
            crate::db::indexed_fs::set_library_kind(
                &tx,
                crate::db::indexed_fs::LibraryKind::Managed,
            )?;
        }
        tx.execute(
            "INSERT INTO library_roots (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
             VALUES (?1, ?2, ?3, NULL, 'indexed', 0, ?4, ?4)",
            params![root_id, display_name, root_path, now],
        )?;

        let mut folder_by_index: Vec<(String, String)> = Vec::with_capacity(folders.len());
        let mut by_eagle = HashMap::with_capacity(folders.len());
        let mut last_sort_by_parent: HashMap<Option<usize>, String> = HashMap::new();

        for f in folders {
            let sort_order = crate::db::fractional::between(
                last_sort_by_parent.get(&f.parent).map(String::as_str),
                None,
            )?;
            last_sort_by_parent.insert(f.parent, sort_order.clone());
            let (new_id, full_path) = insert_folder(&tx, f, &folder_by_index, &sort_order, now)?;
            folder_by_index.push((new_id.clone(), full_path));
            by_eagle.insert(f.eagle_id.clone(), new_id);
            outcome.folders_created += 1;
        }
        tx.commit()?;
        Ok(by_eagle)
    })
}

fn commit_eagle_ready_chunk(
    db: &mut impl DbAccess,
    ready_items: &[PreparedEagleItem],
    now: i64,
    tag_cache: &mut HashMap<String, String>,
    outcome: &mut ImportOutcome,
) -> MiaoResult<()> {
    if ready_items.is_empty() {
        return Ok(());
    }
    db.with_rw(|conn| {
        let tx = conn.transaction()?;
        for item in ready_items {
            let res = with_savepoint(&tx, "sp_eagle_item", || {
                let (_, colors_n) = insert_asset_bundle(
                    &tx,
                    &AssetBundle {
                        id: &item.asset_id,
                        root_id: &outcome.root_id,
                        rel_path: &item.rel_path,
                        file_name: &item.file_name,
                        ext: &item.ext,
                        file_size: item.file_size,
                        file_hash: &item.hash,
                        phash: None,
                        width: item.width,
                        height: item.height,
                        aspect_ratio: item.aspect_ratio,
                        color_mode: "RGB",
                        bit_depth: 8,
                        icc_profile: None,
                        hdr_type: "none",
                        rating: item.rating,
                        note: &item.annotation,
                        source_url: &item.source_url,
                        mtime_ms: item.mtime_ms,
                        now_ms: now,
                        folder_ids: &item.folder_ids,
                        palette: &item.colors,
                        fts: FtsPayload::Tokenized {
                            file_name: &item.fts_fn_tok,
                            note: &item.fts_note_tok,
                            tags: &item.fts_tags_tok,
                            ocr: &item.fts_ocr_tok,
                            ai_prompt: &item.fts_prompt_tok,
                        },
                        ignore_conflict: false,
                        best_effort_extras: false,
                    },
                )?;
                let mut newly_created_tags = Vec::new();
                if !item.tags.is_empty() {
                    let mut at_stmt = tx.prepare_cached(
                        "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1,?2,?3)",
                    )?;
                    for tag_name in &item.tags {
                        let key = tag_name.to_lowercase();
                        let tag_id = match tag_cache.get(&key) {
                            Some(id) => id.clone(),
                            None => {
                                let id = crate::db::tags::find_or_create(&tx, tag_name)?;
                                newly_created_tags.push((key, id.clone()));
                                id
                            }
                        };
                        at_stmt.execute(params![item.asset_id, tag_id, now])?;
                    }
                }
                if let Some(ref pm) = item.parsed_meta {
                    crate::ingest_meta::persist_parsed_metadata(&tx, pm, false)?;
                }
                Ok((colors_n, newly_created_tags))
            });
            match res {
                Ok((colors_n, newly_created_tags)) => {
                    tag_cache.extend(newly_created_tags);
                    outcome.assets_created += 1;
                    outcome.colors_created += colors_n;
                    if item.folder_ids.is_empty() {
                        outcome.orphan_assets += 1;
                    }
                }
                Err(e) => {
                    eprintln!("[eagle] 落库跳过 {}: {e}", item.file_name);
                    outcome.assets_skipped_invalid += 1;
                }
            }
        }
        tx.commit()?;
        Ok(())
    })
}

fn import_library_dir_fast_inner(
    db: &mut impl DbAccess,
    eagle_dir: &Path,
    opts: &ImportOptions,
    cancel: Option<CancelToken>,
    sink: &dyn ProgressSink,
    task_id: &str,
) -> MiaoResult<ImportOutcome> {
    let started = Instant::now();
    let (folders, _app_version, info_dirs) = super::parse_scan::parse_root_and_list_info_dirs(eagle_dir)?;
    let total_items = info_dirs.len();
    let mut outcome = ImportOutcome {
        root_id: crate::db::ids::new_id(),
        ..Default::default()
    };
    let root_path = eagle_dir.to_string_lossy().to_string();
    let now = crate::db::migrate::now_ms();

    // 1) 毫秒级写入 library_roots 与全部 Eagle 文件夹并立刻推送目录树就绪事件
    let root_id = outcome.root_id.clone();
    let folder_by_eagle = create_eagle_root_and_folders(
        db,
        &root_id,
        &opts.display_name,
        &root_path,
        &folders,
        now,
        &mut outcome,
    )?;
    let folders_ready = true;
    sink.emit(&eagle_progress(
        task_id,
        total_items,
        0,
        0,
        0,
        folders_ready,
        "",
        ImportStatus::Running,
    ));

    // 2) 分块并发扫描 .info 目录并流式落库（不读原图算全文件哈希）
    let batch_size = opts.batch_size.max(1);
    let mut processed = 0usize;
    let mut first_batch_emitted = false;
    let mut last_emit = Instant::now() - PROGRESS_INTERVAL;
    let mut tag_cache: HashMap<String, String> = HashMap::new();

    for chunk in info_dirs.chunks(batch_size) {
        if cancel.as_ref().is_some_and(|t| t.load(Ordering::Relaxed)) {
            outcome.cancelled = true;
            break;
        }
        let cancel_ref = cancel.as_ref();
        let prepared: Vec<PreparedEagleStage> = crate::import::run::import_thread_pool().install(|| {
            chunk
                .par_iter()
                .map(|dir| {
                    if cancel_ref.is_some_and(|t| t.load(Ordering::Relaxed)) {
                        return PreparedEagleStage::Cancelled;
                    }
                    match super::parse_scan::scan_single_info_dir(dir) {
                        Ok(item) => {
                            if item.is_deleted && !opts.include_deleted {
                                PreparedEagleStage::SkippedDeleted
                            } else {
                                prepare_eagle_item_fast(&item, eagle_dir, &folder_by_eagle, now)
                            }
                        }
                        Err(_) => PreparedEagleStage::SkippedInvalid,
                    }
                })
                .collect()
        });

        let mut chunk_cancelled = false;
        let mut ready_items = Vec::with_capacity(chunk.len());
        for st in prepared {
            match st {
                PreparedEagleStage::Ready(p) => { processed += 1; ready_items.push(*p); }
                PreparedEagleStage::SkippedDeleted => { processed += 1; outcome.assets_skipped_deleted += 1; }
                PreparedEagleStage::SkippedInvalid => { processed += 1; outcome.assets_skipped_invalid += 1; }
                PreparedEagleStage::Cancelled => chunk_cancelled = true,
            }
        }

        let last_file_name = ready_items.last().map(|i| i.file_name.clone()).unwrap_or_default();
        commit_eagle_ready_chunk(db, &ready_items, now, &mut tag_cache, &mut outcome)?;

        let should_emit_first = !first_batch_emitted && outcome.assets_created > 0;
        if should_emit_first || last_emit.elapsed() >= PROGRESS_INTERVAL {
            if should_emit_first {
                first_batch_emitted = true;
            }
            sink.emit(&eagle_progress(
                task_id,
                total_items,
                processed,
                outcome.assets_created,
                outcome.assets_skipped_invalid,
                folders_ready,
                &last_file_name,
                ImportStatus::Running,
            ));
            last_emit = Instant::now();
        }
        if chunk_cancelled || cancel.as_ref().is_some_and(|t| t.load(Ordering::Relaxed)) {
            outcome.cancelled = true;
            break;
        }
    }

    outcome.elapsed_ms = started.elapsed().as_millis();
    let status = if outcome.cancelled { ImportStatus::Cancelled } else { ImportStatus::Completed };
    sink.emit(&eagle_progress(
        task_id,
        total_items,
        processed,
        outcome.assets_created,
        outcome.assets_skipped_invalid,
        folders_ready,
        "",
        status,
    ));
    Ok(outcome)
}

fn import_library_inner(
    db: &mut impl DbAccess,
    scan: &EagleLibraryScan,
    opts: &ImportOptions,
    cancel: Option<CancelToken>,
    sink: &dyn ProgressSink,
    task_id: &str,
) -> MiaoResult<ImportOutcome> {
    let started = Instant::now();
    let total_items = scan.items.len();
    let mut outcome = ImportOutcome {
        assets_skipped_invalid: scan.skipped.len(),
        root_id: crate::db::ids::new_id(),
        ..Default::default()
    };
    sink.emit(&eagle_progress(
        task_id,
        total_items,
        0,
        0,
        outcome.assets_skipped_invalid,
        false,
        "",
        ImportStatus::Running,
    ));

    let root_path = scan.library_dir.to_string_lossy().to_string();
    let now = crate::db::migrate::now_ms();

    // 1) 单事务写入 library_roots 与全部 Eagle 文件夹
    let root_id = outcome.root_id.clone();
    let folder_by_eagle = create_eagle_root_and_folders(
        db,
        &root_id,
        &opts.display_name,
        &root_path,
        &scan.folders,
        now,
        &mut outcome,
    )?;
    let folders_ready = true;
    sink.emit(&eagle_progress(
        task_id,
        total_items,
        0,
        0,
        outcome.assets_skipped_invalid,
        folders_ready,
        "",
        ImportStatus::Running,
    ));

    // 2) 两阶段流水线
    let batch_size = opts.batch_size.max(1);
    let mut processed = 0usize;
    let mut first_batch_emitted = false;
    let mut last_emit = Instant::now() - PROGRESS_INTERVAL;
    let mut tag_cache: HashMap<String, String> = HashMap::new();

    for chunk in scan.items.chunks(batch_size) {
        if cancel.as_ref().is_some_and(|t| t.load(Ordering::Relaxed)) {
            outcome.cancelled = true;
            break;
        }

        let cancel_ref = cancel.as_ref();
        let prepared: Vec<PreparedEagleStage> = crate::import::run::import_thread_pool().install(|| {
            chunk
                .par_iter()
                .map(|item| {
                    if cancel_ref.is_some_and(|t| t.load(Ordering::Relaxed)) {
                        PreparedEagleStage::Cancelled
                    } else if item.is_deleted && !opts.include_deleted {
                        PreparedEagleStage::SkippedDeleted
                    } else {
                        prepare_eagle_item(item, &scan.library_dir, &folder_by_eagle, now)
                    }
                })
                .collect()
        });

        let mut chunk_cancelled = false;
        let mut ready_items = Vec::with_capacity(chunk.len());
        for st in prepared {
            match st {
                PreparedEagleStage::Ready(p) => { processed += 1; ready_items.push(*p); }
                PreparedEagleStage::SkippedDeleted => { processed += 1; outcome.assets_skipped_deleted += 1; }
                PreparedEagleStage::SkippedInvalid => { processed += 1; outcome.assets_skipped_invalid += 1; }
                PreparedEagleStage::Cancelled => chunk_cancelled = true,
            }
        }

        let last_file_name = ready_items.last().map(|i| i.file_name.clone()).unwrap_or_default();
        commit_eagle_ready_chunk(db, &ready_items, now, &mut tag_cache, &mut outcome)?;

        let should_emit_first = !first_batch_emitted && outcome.assets_created > 0;
        if should_emit_first || last_emit.elapsed() >= PROGRESS_INTERVAL {
            if should_emit_first {
                first_batch_emitted = true;
            }
            sink.emit(&eagle_progress(
                task_id,
                total_items,
                processed,
                outcome.assets_created,
                outcome.assets_skipped_invalid,
                folders_ready,
                &last_file_name,
                ImportStatus::Running,
            ));
            last_emit = Instant::now();
        }
        if chunk_cancelled || cancel.as_ref().is_some_and(|t| t.load(Ordering::Relaxed)) {
            outcome.cancelled = true;
            break;
        }
    }

    outcome.elapsed_ms = started.elapsed().as_millis();
    let status = if outcome.cancelled { ImportStatus::Cancelled } else { ImportStatus::Completed };
    sink.emit(&eagle_progress(
        task_id,
        total_items,
        processed,
        outcome.assets_created,
        outcome.assets_skipped_invalid,
        folders_ready,
        "",
        status,
    ));
    Ok(outcome)
}

/// 快速 Eagle 单条预处理：仅 `stat` 校验原图存在，复用 Eagle JSON 自带的宽高/色板/标签，`file_hash` 留空由后台单遍缩略图管线异步补全。
fn prepare_eagle_item_fast(
    item: &EagleItem,
    library_dir: &Path,
    folder_by_eagle: &HashMap<String, String>,
    now: i64,
) -> PreparedEagleStage {
    let Ok(fs_meta) = std::fs::metadata(&item.file_path) else {
        return PreparedEagleStage::SkippedInvalid;
    };
    if !fs_meta.is_file() || fs_meta.len() == 0 {
        return PreparedEagleStage::SkippedInvalid;
    }

    let (mut w_raw, mut h_raw) = (item.width, item.height);
    if w_raw <= 0 || h_raw <= 0 {
        if let Some(m) = crate::sync::disk_scan::probe_header_meta_fast(&item.file_path) {
            if m.width > 0 && m.height > 0 {
                w_raw = i64::from(m.width);
                h_raw = i64::from(m.height);
            }
        }
    }
    let (aspect_ratio, width, height) = normalize_dims(w_raw, h_raw);
    let file_name = item
        .file_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| item.name.clone());

    let asset_id = crate::db::ids::new_id();
    let ext_lower = item.ext.to_ascii_lowercase();
    let fs_mtime = crate::import::bundle::file_mtime_ms(&fs_meta);

    PreparedEagleStage::Ready(Box::new(PreparedEagleItem {
        asset_id,
        rel_path: rel_path_of(library_dir, &item.file_path),
        file_name,
        ext: ext_lower,
        file_size: if item.file_size > 0 { item.file_size } else { fs_meta.len() as i64 },
        hash: String::new(),
        width,
        height,
        aspect_ratio,
        rating: item.rating.clamp(0, 5),
        annotation: item.annotation.clone(),
        source_url: item.source_url.clone(),
        mtime_ms: if item.mtime_ms > 0 { item.mtime_ms } else if fs_mtime > 0 { fs_mtime } else { now },
        folder_ids: item.folder_ids.iter().filter_map(|eid| folder_by_eagle.get(eid.as_str()).cloned()).collect(),
        tags: item.tags.iter().map(|t| t.trim()).filter(|t| !t.is_empty()).map(ToString::to_string).collect(),
        colors: eagle_palettes_to_colors(&item.palettes),
        fts_fn_tok: crate::search::fts::tokenize_for_index(&item.name).unwrap_or_default(),
        fts_note_tok: crate::search::fts::tokenize_for_index(&item.annotation).unwrap_or_default(),
        fts_tags_tok: crate::search::fts::tokenize_for_index(&item.tags.join(" ")).unwrap_or_default(),
        fts_ocr_tok: String::new(),
        fts_prompt_tok: String::new(),
        parsed_meta: None,
    }))
}

fn prepare_eagle_item(
    item: &EagleItem,
    library_dir: &Path,
    folder_by_eagle: &HashMap<String, String>,
    now: i64,
) -> PreparedEagleStage {
    let (hash, actual_len, _) = match content_hash_file(&item.file_path, 0) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[eagle] 跳过 {}（{}）: {e}", item.eagle_id, item.file_path.display());
            return PreparedEagleStage::SkippedInvalid;
        }
    };

    let (aspect_ratio, width, height) = normalize_dims(item.width, item.height);
    let file_name = item
        .file_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| item.name.clone());

    let asset_id = crate::db::ids::new_id();
    let ext_lower = item.ext.to_ascii_lowercase();
    let parsed_meta = crate::ingest_meta::inspect_file_metadata(&asset_id, &item.file_path, &ext_lower, &hash);

    PreparedEagleStage::Ready(Box::new(PreparedEagleItem {
        asset_id,
        rel_path: rel_path_of(library_dir, &item.file_path),
        file_name,
        ext: ext_lower,
        file_size: if item.file_size > 0 { item.file_size } else { actual_len as i64 },
        hash,
        width,
        height,
        aspect_ratio,
        rating: item.rating.clamp(0, 5),
        annotation: item.annotation.clone(),
        source_url: item.source_url.clone(),
        mtime_ms: if item.mtime_ms > 0 { item.mtime_ms } else { now },
        folder_ids: item.folder_ids.iter().filter_map(|eid| folder_by_eagle.get(eid.as_str()).cloned()).collect(),
        tags: item.tags.iter().map(|t| t.trim()).filter(|t| !t.is_empty()).map(ToString::to_string).collect(),
        colors: eagle_palettes_to_colors(&item.palettes),
        fts_fn_tok: crate::search::fts::tokenize_for_index(&item.name).unwrap_or_default(),
        fts_note_tok: crate::search::fts::tokenize_for_index(&item.annotation).unwrap_or_default(),
        fts_tags_tok: crate::search::fts::tokenize_for_index(&item.tags.join(" ")).unwrap_or_default(),
        fts_ocr_tok: parsed_meta
            .as_ref()
            .map(|pm| tokenize_optional_fts(&pm.ai.ocr_text))
            .unwrap_or_default(),
        fts_prompt_tok: parsed_meta
            .as_ref()
            .map(|pm| tokenize_optional_fts(&pm.ai.positive_prompt))
            .unwrap_or_default(),
        parsed_meta,
    }))
}

#[allow(clippy::too_many_arguments)]
fn eagle_progress(
    task_id: &str,
    total: usize,
    done: usize,
    created: usize,
    failed: usize,
    folders_ready: bool,
    current_file: &str,
    status: ImportStatus,
) -> ImportProgress {
    ImportProgress {
        task_id: task_id.to_string(),
        total,
        done,
        created,
        failed,
        duplicates: 0,
        folders_ready,
        current_file: current_file.to_string(),
        status,
        errors: Vec::new(),
    }
}

fn insert_folder(
    conn: &Connection,
    f: &EagleFolder,
    inserted: &[(String, String)],
    sort_order: &str,
    now: i64,
) -> MiaoResult<(String, String)> {
    let id = crate::db::ids::new_id();
    let (parent_id, parent_path) = f
        .parent
        .and_then(|pidx| inserted.get(pidx))
        .map_or((None, "/"), |(pid, ppath)| (Some(pid.as_str()), ppath.as_str()));
    let full_path = format!("{parent_path}{id}/");

    conn.prepare_cached(
        "INSERT INTO folders
         (id, parent_id, name, path, sort_order, color, icon, created_at, updated_at, hlc_ts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, '')",
    )?
    .execute(params![id, parent_id, f.name, full_path, sort_order, f.icon_color, f.icon, now])?;

    Ok((id, full_path))
}

#[cfg(test)]
fn rgb_to_lab(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let lab = crate::color::rgb_to_lab(r, g, b);
    (lab.l, lab.a, lab.b)
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "import_tests2.rs"]
mod tests2;
