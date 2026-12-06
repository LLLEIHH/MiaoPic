//! Eagle 扫描结果落库。
//!
//! ## 索引模式（不复制文件）
//!
//! `library_roots.mode = 'indexed'`，`root_path` 指向 Eagle 库的**父目录**，
//! `assets.rel_path` 存相对 POSIX 路径。素材文件留在原处 ——
//! 用户的 3.5 GB 库不会被复制双份，Eagle 那边继续用也不冲突。
//!
//! 代价：Eagle 里删掉的文件，MiaoPic 会标记 `is_offline`（由 Step 1.7 的
//! 扫盘逻辑处理），而不是真的丢数据。
//!
//! ## 为什么仍然算全内容哈希
//!
//! 缓存键 = 源文件 BLAKE3（`media/router.rs`）。若为赶速度用
//! `eagle_id` 之类弱标识做缓存键，Eagle 里替换同名文件后会看到过期缩略图。
//! 实测整库哈希约 20 秒（3.5 GB），相对于「导入一次」完全可接受，
//! 不值得为省几十秒牺牲正确性。
//!
//! ## 事务策略
//!
//! 每 200 条提交一次（对齐 AGENTS.md 四.2 的批量导入约定）。
//! 单事务 3700 条在 WAL 模式下虽然也能完成，但会长时间持有写锁，
//! 期间任何并发读取都会被阻塞。

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};
use crate::import::types::{CancelToken, ImportProgress, ImportStatus, NoopSink, ProgressSink};
use crate::media::cache::content_hash;

use super::parse::{EagleFolder, EagleItem, EagleLibraryScan};

const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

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

/// 支持取消令牌与 100ms 节流进度推送的 Eagle 库导入入口。
pub fn import_library_with_progress(
    conn: &mut Connection,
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
    conn.execute(
        "INSERT INTO library_roots (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
         VALUES (?1, ?2, ?3, NULL, 'indexed', 0, ?4, ?4)",
        params![outcome.root_id, opts.display_name, root_path, now],
    )
    .map_err(db_err)?;

    let mut folder_by_index: Vec<String> = Vec::with_capacity(scan.folders.len());
    let mut folder_by_eagle: std::collections::HashMap<&str, String> =
        std::collections::HashMap::with_capacity(scan.folders.len());
    for f in &scan.folders {
        let new_id = insert_folder(conn, f, &folder_by_index, now)?;
        folder_by_index.push(new_id.clone());
        folder_by_eagle.insert(f.eagle_id.as_str(), new_id);
        outcome.folders_created += 1;
    }

    // ---- 2) 素材（分批提交 + 取消保留已提交批次 + 100ms 进度节流）----
    let batch_size = opts.batch_size.max(1);
    let mut processed = 0usize;
    let mut last_emit = Instant::now() - PROGRESS_INTERVAL;

    for chunk in scan.items.chunks(batch_size) {
        if cancel.as_ref().is_some_and(|t| t.load(Ordering::Relaxed)) {
            outcome.cancelled = true;
            break;
        }

        let tx = conn.transaction().map_err(db_err)?;
        for item in chunk {
            if cancel.as_ref().is_some_and(|t| t.load(Ordering::Relaxed)) {
                outcome.cancelled = true;
                break;
            }
            processed += 1;
            if item.is_deleted && !opts.include_deleted {
                outcome.assets_skipped_deleted += 1;
                continue;
            }

            let bytes = match std::fs::read(&item.file_path) {
                Ok(b) => b,
                Err(e) => {
                    outcome.assets_skipped_invalid += 1;
                    eprintln!(
                        "[eagle] 跳过 {}（{}）: {e}",
                        item.eagle_id,
                        item.file_path.display()
                    );
                    continue;
                }
            };
            let hash = content_hash(&bytes);
            drop(bytes);

            let asset_id = crate::db::ids::new_id();
            let rel_path = rel_path_of(&scan.library_dir, &item.file_path);
            let file_name = item
                .file_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| item.name.clone());

            let (aspect, w, h) = normalize_dims(item.width, item.height);
            let mtime = if item.mtime_ms > 0 { item.mtime_ms } else { now };

            tx.execute(
                "INSERT INTO assets
                 (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                  natural_width, natural_height, aspect_ratio,
                  color_mode, bit_depth, rating, note, source_url,
                  is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'RGB',8,0,?11,?12,0,0,?13,?14,?14,'')",
                params![
                    asset_id,
                    outcome.root_id,
                    rel_path,
                    file_name,
                    item.ext,
                    item.file_size,
                    hash,
                    w,
                    h,
                    aspect,
                    item.annotation,
                    item.source_url,
                    mtime,
                    now,
                ],
            )
            .map_err(db_err)?;
            outcome.assets_created += 1;

            let mut matched = false;
            for eagle_folder in &item.folder_ids {
                if let Some(new_folder) = folder_by_eagle.get(eagle_folder.as_str()) {
                    tx.execute(
                        "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at)
                         VALUES (?1, ?2, ?3)",
                        params![asset_id, new_folder, now],
                    )
                    .map_err(db_err)?;
                    matched = true;
                }
            }
            if !matched {
                outcome.orphan_assets += 1;
            }

            for raw_tag in &item.tags {
                let tag_name = raw_tag.trim();
                if tag_name.is_empty() {
                    continue;
                }
                let tag_id = crate::db::tags::find_or_create(&tx, tag_name)?;
                tx.execute(
                    "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at)
                     VALUES (?1, ?2, ?3)",
                    params![asset_id, tag_id, now],
                )
                .map_err(db_err)?;
            }

            outcome.colors_created += insert_palettes(&tx, &asset_id, item, now)?;
            crate::db::fts::insert_row(
                &tx,
                &asset_id,
                &item.name,
                &item.annotation,
                &item.tags.join(" "),
            )?;

            if last_emit.elapsed() >= PROGRESS_INTERVAL {
                sink.emit(&eagle_progress(
                    task_id,
                    total_items,
                    processed,
                    outcome.assets_skipped_invalid,
                    &file_name,
                    ImportStatus::Running,
                ));
                last_emit = Instant::now();
            }
        }
        // 已写入条目一律提交，哪怕中途收到取消信号也绝不回滚已处理成果
        tx.commit().map_err(db_err)?;
        if outcome.cancelled {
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

/// 插入一个文件夹，返回新 ID。
///
/// `inserted` 是已插入文件夹的新 ID 列表，下标与 `scan.folders` 对齐 ——
/// 因为 `EagleFolder.parent` 存的就是那个下标。深度优先遍历保证
/// 父一定先于子插入，所以这里 `parent` 下标必然已存在。
fn insert_folder(
    conn: &Connection,
    f: &EagleFolder,
    inserted: &[String],
    now: i64,
) -> MiaoResult<String> {
    let id = crate::db::ids::new_id();

    // 父被跳过（畸形节点）时退化为根层，避免整棵子树丢失
    let (parent_id, parent_path) = match f.parent {
        None => (None, "/".to_string()),
        Some(pidx) => match inserted.get(pidx) {
            None => (None, "/".to_string()),
            Some(pid) => {
                let path: String = conn
                    .query_row("SELECT path FROM folders WHERE id = ?1", [pid], |r| r.get(0))
                    .map_err(db_err)?;
                (Some(pid.clone()), path)
            }
        },
    };

    conn.execute(
        "INSERT INTO folders
         (id, parent_id, name, path, sort_order, color, icon, created_at, updated_at, hlc_ts)
         VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, ?7, '')",
        params![
            id,
            parent_id,
            f.name,
            format!("{parent_path}{id}/"),
            format!("{:010}", f.sort_index),
            f.icon,
            now,
        ],
    )
    .map_err(db_err)?;

    // iconColor 落 color 字段（Eagle 用它做文件夹色标）
    if let Some(color) = &f.icon_color {
        conn.execute(
            "UPDATE folders SET color = ?2 WHERE id = ?1",
            params![id, color],
        )
        .map_err(db_err)?;
    }

    Ok(id)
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

/// 写入主色调。Eagle 的 `ratio` 是百分比，这里转成 0.0~1.0。
///
/// `asset_colors.rank` 有 `CHECK (rank BETWEEN 0 AND 7)`，最多只取前 8 个。
fn insert_palettes(
    conn: &Connection,
    asset_id: &str,
    item: &EagleItem,
    _now: i64,
) -> MiaoResult<usize> {
    if item.palettes.is_empty() {
        return Ok(0);
    }

    // 按占比降序，取前 8 —— Eagle 最多给 11 个，schema 只允许 8 个
    let mut sorted: Vec<&super::parse::EaglePalette> = item.palettes.iter().collect();
    sorted.sort_by(|a, b| b.ratio.total_cmp(&a.ratio));

    let mut count = 0usize;
    for (rank, p) in sorted.into_iter().take(8).enumerate() {
        let hex = format!("#{:02X}{:02X}{:02X}", p.r, p.g, p.b);
        let lab = crate::color::rgb_to_lab(p.r, p.g, p.b);
        conn.execute(
            "INSERT OR REPLACE INTO asset_colors
             (asset_id, rank, hex, lab_l, lab_a, lab_b, ratio)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                asset_id,
                rank as i64,
                hex,
                lab.l,
                lab.a,
                lab.b,
                (p.ratio / 100.0).clamp(0.0, 1.0)
            ],
        )
        .map_err(db_err)?;
        count += 1;
    }
    Ok(count)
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
