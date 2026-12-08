//! Eagle 扫描结果落库：两阶段并行流水线（Stage 1 锁外并发流式 BLAKE3 / 色卡 Lab / FTS 预分词 → Stage 2 短事务批量落库）。
//!
//! ## 索引模式（不复制文件）
//!
//! `library_roots.mode = 'indexed'`，`root_path` 指向 Eagle 库的根目录，
//! `assets.rel_path` 存相对 POSIX 路径。素材文件留在原处，不产生双份拷贝。
//!
//! ## 阶段 3 优化要点
//!
//! - 文件流式 BLAKE3 哈希（64 KB 分块，零整文件堆分配）、色卡 Lab 转换与 jieba 预分词全部在
//!   受限 Rayon 线程池并发执行，绝不占住 SQLite 写锁；
//! - 补齐 Eagle `star` 星级评分写入 `assets.rating`；
//! - 文件夹 `sort_order` 改由 `db::fractional::between` 安全生成，避免 `"0000000000"` 无法前插；
//! - 批量导入走 `db::fts::insert_new_row_tokenized` 直插（跳过全表 `DELETE`）与内存标签缓存。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use rayon::prelude::*;
use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};
use crate::import::types::{CancelToken, ImportProgress, ImportStatus, NoopSink, ProgressSink};
use crate::media::cache::content_hash_file;

use super::parse::{EagleFolder, EagleItem, EagleLibraryScan};

const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

trait EagleDbAccess {
    fn with_rw<T>(&mut self, f: impl FnOnce(&mut Connection) -> MiaoResult<T>) -> MiaoResult<T>;
}

struct DirectConn<'a>(&'a mut Connection);

impl EagleDbAccess for DirectConn<'_> {
    fn with_rw<T>(&mut self, f: impl FnOnce(&mut Connection) -> MiaoResult<T>) -> MiaoResult<T> {
        f(self.0)
    }
}

struct PooledDb<'a>(&'a Path);

impl EagleDbAccess for PooledDb<'_> {
    fn with_rw<T>(&mut self, f: impl FnOnce(&mut Connection) -> MiaoResult<T>) -> MiaoResult<T> {
        crate::db::pool::with_rw(self.0, |db| f(db.conn_mut()))
    }
}

/// 导入选项。
#[derive(Debug, Clone)]
pub struct ImportOptions {
    /// 库显示名（默认取 `<Name>.library` 的 `<Name>`）
    pub display_name: String,
    /// 是否导入 `isDeleted = true` 的条目（默认否）
    pub include_deleted: bool,
    /// 每多少条提交一次事务
    pub batch_size: usize,
}

impl ImportOptions {
    pub fn new(display_name: impl Into<String>) -> Self {
        Self {
            display_name: display_name.into(),
            include_deleted: false,
            batch_size: 200,
        }
    }
}

/// 导入结果报告。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImportOutcome {
    pub root_id: String,
    /// 新建的文件夹数
    pub folders_created: usize,
    /// 写入的素材数
    pub assets_created: usize,
    /// 跳过的已删除素材
    pub assets_skipped_deleted: usize,
    /// 跳过的损坏条目（来自扫描阶段的 skipped）
    pub assets_skipped_invalid: usize,
    /// 写入的主色调记录数
    pub colors_created: usize,
    /// 未匹配到任何文件夹的素材数（孤儿）
    pub orphan_assets: usize,
    /// 是否中途取消（取消时保留已提交批次，绝不回滚）
    pub cancelled: bool,
    /// 耗时（毫秒）
    pub elapsed_ms: u128,
}

struct PreparedEagleColor {
    rank: i64,
    hex: String,
    lab_l: f64,
    lab_a: f64,
    lab_b: f64,
    ratio: f64,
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
    colors: Vec<PreparedEagleColor>,
    fts_fn_tok: String,
    fts_note_tok: String,
    fts_tags_tok: String,
}

enum PreparedEagleStage {
    Ready(Box<PreparedEagleItem>),
    SkippedDeleted,
    SkippedInvalid,
    Cancelled,
}

/// 把扫描结果写入数据库。
///
/// 调用方需保证 `conn` 已是可写连接且 schema 已迁移。
pub fn import_library(
    conn: &mut Connection,
    scan: &EagleLibraryScan,
    opts: &ImportOptions,
) -> MiaoResult<ImportOutcome> {
    import_library_with_progress(conn, scan, opts, None, &NoopSink, "")
}

/// 支持取消令牌与 100ms 节流进度推送的 Eagle 库导入入口（直接连接版本）。
pub fn import_library_with_progress(
    conn: &mut Connection,
    scan: &EagleLibraryScan,
    opts: &ImportOptions,
    cancel: Option<CancelToken>,
    sink: &dyn ProgressSink,
    task_id: &str,
) -> MiaoResult<ImportOutcome> {
    let mut access = DirectConn(conn);
    import_library_inner(&mut access, scan, opts, cancel, sink, task_id)
}

/// 走全局 `db::pool` 的 Eagle 导入入口：Stage 1 并发哈希/分词完全不占 `pool.rw` 锁。
pub fn import_library_pooled(
    db_path: &Path,
    scan: &EagleLibraryScan,
    opts: &ImportOptions,
    cancel: Option<CancelToken>,
    sink: &dyn ProgressSink,
    task_id: &str,
) -> MiaoResult<ImportOutcome> {
    let mut access = PooledDb(db_path);
    import_library_inner(&mut access, scan, opts, cancel, sink, task_id)
}

fn import_library_inner(
    db: &mut impl EagleDbAccess,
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
        ..Default::default()
    };

    sink.emit(&eagle_progress(
        task_id,
        total_items,
        0,
        outcome.assets_skipped_invalid,
        "",
        ImportStatus::Running,
    ));

    // root_path 指向 `<Name>.library`，rel_path 以 `images/...` 开头。
    let root_path = scan.library_dir.to_string_lossy().to_string();
    let now = crate::db::migrate::now_ms();
    outcome.root_id = crate::db::ids::new_id();

    // ---- 1) 单事务写入 library_roots 与全部 Eagle 文件夹（安全 fractional sort_order）----
    let folder_by_eagle: HashMap<String, String> = db.with_rw(|conn| {
        let tx = conn.transaction().map_err(db_err)?;
        tx.execute(
            "INSERT INTO library_roots (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
             VALUES (?1, ?2, ?3, NULL, 'indexed', 0, ?4, ?4)",
            params![outcome.root_id, opts.display_name, root_path, now],
        )
        .map_err(db_err)?;

        let mut folder_by_index: Vec<(String, String)> = Vec::with_capacity(scan.folders.len());
        let mut by_eagle: HashMap<String, String> = HashMap::with_capacity(scan.folders.len());
        let mut last_sort_by_parent: HashMap<Option<usize>, String> = HashMap::new();

        for f in &scan.folders {
            let prev_sort = last_sort_by_parent.get(&f.parent).map(String::as_str);
            let sort_order = crate::db::fractional::between(prev_sort, None)?;
            last_sort_by_parent.insert(f.parent, sort_order.clone());

            let (new_id, full_path) =
                insert_folder(&tx, f, &folder_by_index, &sort_order, now)?;
            folder_by_index.push((new_id.clone(), full_path));
            by_eagle.insert(f.eagle_id.clone(), new_id);
            outcome.folders_created += 1;
        }
        tx.commit().map_err(db_err)?;
        Ok(by_eagle)
    })?;

    // ---- 2) 素材两阶段流水线（Stage 1 锁外并发流式哈希+Lab+分词 → Stage 2 短事务落库）----
    let batch_size = opts.batch_size.max(1);
    let mut processed = 0usize;
    let mut last_emit = Instant::now() - PROGRESS_INTERVAL;
    let mut tag_cache: HashMap<String, String> = HashMap::new();

    for chunk in scan.items.chunks(batch_size) {
        if cancel.as_ref().is_some_and(|t| t.load(Ordering::Relaxed)) {
            outcome.cancelled = true;
            break;
        }

        let cancel_ref = cancel.as_ref();
        let include_deleted = opts.include_deleted;
        let lib_dir = &scan.library_dir;

        // Stage 1：受限 Rayon 并发预处理（零 DB 锁、64 KB 流式哈希零整文件堆分配）
        let prepared: Vec<PreparedEagleStage> = crate::import::run::import_thread_pool().install(|| {
            chunk
                .par_iter()
                .map(|item| {
                    if cancel_ref.is_some_and(|t| t.load(Ordering::Relaxed)) {
                        return PreparedEagleStage::Cancelled;
                    }
                    if item.is_deleted && !include_deleted {
                        return PreparedEagleStage::SkippedDeleted;
                    }
                    prepare_eagle_item(item, lib_dir, &folder_by_eagle, now)
                })
                .collect()
        });

        let mut chunk_cancelled = false;
        let mut ready_items: Vec<PreparedEagleItem> = Vec::with_capacity(chunk.len());
        for st in prepared {
            match st {
                PreparedEagleStage::Ready(p) => {
                    processed += 1;
                    ready_items.push(*p);
                }
                PreparedEagleStage::SkippedDeleted => {
                    processed += 1;
                    outcome.assets_skipped_deleted += 1;
                }
                PreparedEagleStage::SkippedInvalid => {
                    processed += 1;
                    outcome.assets_skipped_invalid += 1;
                }
                PreparedEagleStage::Cancelled => {
                    chunk_cancelled = true;
                }
            }
        }

        // Stage 2：极短事务纯 SQL 批量写入（已处理成果哪怕随后取消也绝不回滚）
        let mut last_file_name = String::new();
        if !ready_items.is_empty() {
            if let Some(last) = ready_items.last() {
                last_file_name = last.file_name.clone();
            }
            db.with_rw(|conn| {
                let tx = conn.transaction().map_err(db_err)?;
                for item in &ready_items {
                    tx.prepare_cached(
                        "INSERT INTO assets
                         (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                          natural_width, natural_height, aspect_ratio,
                          color_mode, bit_depth, rating, note, source_url,
                          is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
                         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'RGB',8,?11,?12,?13,0,0,?14,?15,?15,'')",
                    )
                    .map_err(db_err)?
                    .execute(params![
                        item.asset_id,
                        outcome.root_id,
                        item.rel_path,
                        item.file_name,
                        item.ext,
                        item.file_size,
                        item.hash,
                        item.width,
                        item.height,
                        item.aspect_ratio,
                        item.rating,
                        item.annotation,
                        item.source_url,
                        item.mtime_ms,
                        now,
                    ])
                    .map_err(db_err)?;
                    let asset_rowid = tx.last_insert_rowid();
                    outcome.assets_created += 1;

                    if item.folder_ids.is_empty() {
                        outcome.orphan_assets += 1;
                    } else {
                        let mut af_stmt = tx
                            .prepare_cached(
                                "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at)
                                 VALUES (?1, ?2, ?3)",
                            )
                            .map_err(db_err)?;
                        for fid in &item.folder_ids {
                            af_stmt
                                .execute(params![item.asset_id, fid, now])
                                .map_err(db_err)?;
                        }
                    }

                    if !item.tags.is_empty() {
                        let mut at_stmt = tx
                            .prepare_cached(
                                "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at)
                                 VALUES (?1, ?2, ?3)",
                            )
                            .map_err(db_err)?;
                        for tag_name in &item.tags {
                            let cache_key = tag_name.to_lowercase();
                            let tag_id = if let Some(cached) = tag_cache.get(&cache_key) {
                                cached.clone()
                            } else {
                                let id = crate::db::tags::find_or_create(&tx, tag_name)?;
                                tag_cache.insert(cache_key, id.clone());
                                id
                            };
                            at_stmt
                                .execute(params![item.asset_id, tag_id, now])
                                .map_err(db_err)?;
                        }
                    }

                    if !item.colors.is_empty() {
                        let mut col_stmt = tx
                            .prepare_cached(
                                "INSERT OR REPLACE INTO asset_colors
                                 (asset_id, rank, hex, lab_l, lab_a, lab_b, ratio)
                                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
                            )
                            .map_err(db_err)?;
                        for c in &item.colors {
                            col_stmt
                                .execute(params![
                                    item.asset_id,
                                    c.rank,
                                    c.hex,
                                    c.lab_l,
                                    c.lab_a,
                                    c.lab_b,
                                    c.ratio,
                                ])
                                .map_err(db_err)?;
                            outcome.colors_created += 1;
                        }
                    }

                    crate::db::fts::insert_new_row_tokenized(
                        &tx,
                        asset_rowid,
                        &item.asset_id,
                        &item.fts_fn_tok,
                        &item.fts_note_tok,
                        &item.fts_tags_tok,
                    )?;
                }
                tx.commit().map_err(db_err)?;
                if outcome.colors_created > 0 {
                    crate::color::index::invalidate_conn(conn);
                }
                Ok(())
            })?;
        }

        if last_emit.elapsed() >= PROGRESS_INTERVAL {
            sink.emit(&eagle_progress(
                task_id,
                total_items,
                processed,
                outcome.assets_skipped_invalid,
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
    let final_status = if outcome.cancelled {
        ImportStatus::Cancelled
    } else {
        ImportStatus::Completed
    };
    sink.emit(&eagle_progress(
        task_id,
        total_items,
        processed,
        outcome.assets_skipped_invalid,
        "",
        final_status,
    ));
    Ok(outcome)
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
            eprintln!(
                "[eagle] 跳过 {}（{}）: {e}",
                item.eagle_id,
                item.file_path.display()
            );
            return PreparedEagleStage::SkippedInvalid;
        }
    };

    let asset_id = crate::db::ids::new_id();
    let rel_path = rel_path_of(library_dir, &item.file_path);
    let file_name = item
        .file_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| item.name.clone());
    let (aspect_ratio, width, height) = normalize_dims(item.width, item.height);
    let mtime_ms = if item.mtime_ms > 0 { item.mtime_ms } else { now };
    let file_size = if item.file_size > 0 {
        item.file_size
    } else {
        actual_len as i64
    };

    let folder_ids: Vec<String> = item
        .folder_ids
        .iter()
        .filter_map(|eid| folder_by_eagle.get(eid.as_str()).cloned())
        .collect();

    let tags: Vec<String> = item
        .tags
        .iter()
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .map(ToString::to_string)
        .collect();

    let colors = prepare_palettes(item);

    let fts_fn_tok = crate::search::fts::tokenize_for_index(&item.name).unwrap_or_default();
    let fts_note_tok = crate::search::fts::tokenize_for_index(&item.annotation).unwrap_or_default();
    let fts_tags_tok =
        crate::search::fts::tokenize_for_index(&item.tags.join(" ")).unwrap_or_default();

    PreparedEagleStage::Ready(Box::new(PreparedEagleItem {
        asset_id,
        rel_path,
        file_name,
        ext: item.ext.to_ascii_lowercase(),
        file_size,
        hash,
        width,
        height,
        aspect_ratio,
        rating: item.rating.clamp(0, 5),
        annotation: item.annotation.clone(),
        source_url: item.source_url.clone(),
        mtime_ms,
        folder_ids,
        tags,
        colors,
        fts_fn_tok,
        fts_note_tok,
        fts_tags_tok,
    }))
}

fn prepare_palettes(item: &EagleItem) -> Vec<PreparedEagleColor> {
    if item.palettes.is_empty() {
        return Vec::new();
    }
    let mut sorted: Vec<&super::parse::EaglePalette> = item.palettes.iter().collect();
    sorted.sort_by(|a, b| b.ratio.total_cmp(&a.ratio));

    sorted
        .into_iter()
        .take(8)
        .enumerate()
        .map(|(rank, p)| {
            let hex = format!("#{:02X}{:02X}{:02X}", p.r, p.g, p.b);
            let lab = crate::color::rgb_to_lab(p.r, p.g, p.b);
            PreparedEagleColor {
                rank: rank as i64,
                hex,
                lab_l: lab.l,
                lab_a: lab.a,
                lab_b: lab.b,
                ratio: (p.ratio / 100.0).clamp(0.0, 1.0),
            }
        })
        .collect()
}

fn eagle_progress(
    task_id: &str,
    total: usize,
    done: usize,
    failed: usize,
    current_file: &str,
    status: ImportStatus,
) -> ImportProgress {
    ImportProgress {
        task_id: task_id.to_string(),
        total,
        done,
        failed,
        duplicates: 0,
        current_file: current_file.to_string(),
        status,
        errors: Vec::new(),
    }
}

/// 插入一个文件夹，返回 `(新 ID, 物化路径)`。
///
/// `inserted` 缓存了已插入文件夹的 `(id, path)`，下标与 `scan.folders` 对齐，
/// 避免每文件夹多一次 `SELECT path` 与 `UPDATE color`。
fn insert_folder(
    conn: &Connection,
    f: &EagleFolder,
    inserted: &[(String, String)],
    sort_order: &str,
    now: i64,
) -> MiaoResult<(String, String)> {
    let id = crate::db::ids::new_id();

    // 父被跳过（畸形节点）时退化为根层，避免整棵子树丢失
    let (parent_id, parent_path) = match f.parent {
        None => (None, "/"),
        Some(pidx) => match inserted.get(pidx) {
            None => (None, "/"),
            Some((pid, ppath)) => (Some(pid.as_str()), ppath.as_str()),
        },
    };
    let full_path = format!("{parent_path}{id}/");

    conn.prepare_cached(
        "INSERT INTO folders
         (id, parent_id, name, path, sort_order, color, icon, created_at, updated_at, hlc_ts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, '')",
    )
    .map_err(db_err)?
    .execute(params![
        id,
        parent_id,
        f.name,
        full_path,
        sort_order,
        f.icon_color,
        f.icon,
        now,
    ])
    .map_err(db_err)?;

    Ok((id, full_path))
}

/// 归一化宽高与宽高比。
///
/// `0 / 0` 时宽高比取 1.0（红线 5：缺失按 1:1 锁死），
/// 而不是 0 —— 0 会让 Rust 排版走 `column_width / 0 = inf`。
fn normalize_dims(w: i64, h: i64) -> (f64, i64, i64) {
    if w <= 0 || h <= 0 {
        return (1.0, 0, 0);
    }
    (w as f64 / h as f64, w, h)
}

/// 计算相对 `root` 的 POSIX 风格路径。
///
/// 用 `components()` 逐段拼接而非整串替换，因为契约要求 `rel_path`
/// 始终是 POSIX 风格，而 Windows 原生的 `to_string_lossy()` 会保留 `\`。
///
/// **同时跳过 `Prefix`/`RootDir` 段**：`strip_prefix` 成功时不会有这些，
/// 但失败回退到绝对路径时会产出 `Prefix("E:")` 与 `RootDir`，
/// 拼出的 `E:/Root/other/a.png` 会让「root_path + rel_path」拼接出错。
fn rel_path_of(root: &Path, file: &Path) -> String {
    let rel: PathBuf = file
        .strip_prefix(root)
        .map(Path::to_path_buf)
        .unwrap_or_else(|_| file.to_path_buf());
    rel.components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().to_string()),
            // 防御：极深路径可能把 .. 留在中间，保留以示相对关系
            std::path::Component::ParentDir => Some("..".to_string()),
            // Prefix / RootDir / CurDir 都无法安全表达为相对路径，丢弃
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
fn rgb_to_lab(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let lab = crate::color::rgb_to_lab(r, g, b);
    (lab.l, lab.a, lab.b)
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "import_tests2.rs"]
mod tests2;
