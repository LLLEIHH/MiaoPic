//! 增量扫描：把监听到的文件系统变化落到数据库。
//!
//! ## 处理规则（对齐 AGENTS.md 四.1 与 TODO-IMPORT-4）
//!
//! | 变化 | 动作 |
//! |---|---|
//! | 新增 `.info` 目录 | 解析 metadata.json → 入库 |
//! | 删除 `.info` 目录 | 标 `is_offline = 1`（**绝不删元数据**） |
//! | 目录重新出现 | 清除 `is_offline`，必要时补写元数据 |
//!
//! 「删除只标离线」是硬要求：用户可能只是临时拔掉移动硬盘，
//! 或者同步盘短暂不同步。真删元数据会连带丢掉星标、备注、标签、
//! 白板引用 —— 那才是真正的数据丢失。
//!
//! ## 为什么不用 `mtime` 全库扫盘做启动兜底
//!
//! 3700 个目录的 `stat` 在现代 SSD 上约 20ms，完全可接受，
//! 但**每次打开库都扫**会让首屏多等一小段。折中方案：
//! 启动兜底扫盘只在「离线根目录 > 0」或「上次非正常退出」时执行。
//! 当前实现放在 `roots::refresh_offline` 里（按根目录粒度），
//! 本模块只处理运行期的增量事件。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};

/// 变化类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// 新增（含改名后的新名）
    Added,
    /// 删除（含改名前的旧名）
    Removed,
}

/// 一条文件系统变化。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsChange {
    pub kind: ChangeKind,
    /// 变动条目的绝对路径
    pub path: PathBuf,
}

/// 应用一批变化，返回 (新增, 离线标记, 恢复) 三个计数。
///
/// 幂等：重复应用同一批变化不会产生重复素材（靠 `UNIQUE(root_id, rel_path)`
/// 与 `INSERT OR IGNORE`）。
pub fn apply_changes(
    conn: &mut Connection,
    root_id: &str,
    root_path: &Path,
    changes: &[FsChange],
) -> MiaoResult<ApplyOutcome> {
    let mut out = ApplyOutcome::default();
    if changes.is_empty() {
        return Ok(out);
    }

    // 去重：同一路径在一批里出现多次只保留最后一次的语义
    // （先删后建 = 重新出现；先建后删 = 最终不存在）
    let mut seen: HashSet<&Path> = HashSet::new();
    let mut deduped: Vec<&FsChange> = Vec::with_capacity(changes.len());
    for ch in changes.iter().rev() {
        if seen.insert(ch.path.as_path()) {
            deduped.push(ch);
        }
    }
    deduped.reverse();

    let images_dir = root_path.join(crate::import::IMAGES_DIR);
    let eagle_layout = images_dir.is_dir();

    for ch in deduped {
        if eagle_layout {
            // Eagle 库布局：只处理 images/ 下的直属条目（`.info` 目录），其余忽略
            let is_direct_child = ch.path.parent() == Some(images_dir.as_path());
            if !is_direct_child {
                continue;
            }

            match ch.kind {
                ChangeKind::Added => {
                    if !ch.path.is_dir() {
                        // 可能是 `.info` 之外的文件（如 Eagle 的 `.DS_Store`）
                        continue;
                    }
                    match ingest_info_dir(conn, root_id, root_path, &ch.path) {
                        Ok(IngestResult::Created) => out.created += 1,
                        Ok(IngestResult::Restored) => out.restored += 1,
                        Ok(IngestResult::Skipped) => out.skipped += 1,
                        Err(e) => {
                            out.failed += 1;
                            eprintln!("[watcher] 处理新增 {} 失败: {e}", ch.path.display());
                        }
                    }
                }
                ChangeKind::Removed => {
                    // 目录已经不存在了，只能按路径反查（rel_path 是唯一线索）；
                    // 对 LIKE 通配符（_ / % / \）进行转义，防止下划线目录名误伤其他素材。
                    let rel = crate::import::rel_path_of(root_path, &ch.path);
                    let prefix_pat = format!("{}/%", escape_like(&rel));
                    let n = conn
                        .execute(
                            "UPDATE assets SET is_offline = 1, updated_at = ?4
                             WHERE root_id = ?1 AND (rel_path = ?2 OR rel_path LIKE ?3 ESCAPE '\\')
                               AND is_offline = 0",
                            params![root_id, rel, prefix_pat, crate::db::migrate::now_ms()],
                        )
                        .map_err(db_err)?;
                    out.marked_offline += n;
                }
            }
        } else {
            // 通用索引目录（无 images/ 目录）：处理库根下常规支持图像文件的增删改
            if !ch.path.starts_with(root_path) || ch.path == root_path {
                continue;
            }
            match ch.kind {
                ChangeKind::Added => {
                    if !ch.path.is_file() {
                        continue;
                    }
                    match ingest_plain_file(conn, root_id, root_path, &ch.path) {
                        Ok(IngestResult::Created) => out.created += 1,
                        Ok(IngestResult::Restored) => out.restored += 1,
                        Ok(IngestResult::Skipped) => out.skipped += 1,
                        Err(e) => {
                            out.failed += 1;
                            eprintln!("[watcher] 处理新增 {} 失败: {e}", ch.path.display());
                        }
                    }
                }
                ChangeKind::Removed => {
                    let rel = crate::import::rel_path_of(root_path, &ch.path);
                    if rel.is_empty() {
                        continue;
                    }
                    let prefix_pat = format!("{}/%", escape_like(&rel));
                    let n = conn
                        .execute(
                            "UPDATE assets SET is_offline = 1, updated_at = ?4
                             WHERE root_id = ?1 AND (rel_path = ?2 OR rel_path LIKE ?3 ESCAPE '\\')
                               AND is_offline = 0",
                            params![root_id, rel, prefix_pat, crate::db::migrate::now_ms()],
                        )
                        .map_err(db_err)?;
                    out.marked_offline += n;
                }
            }
        }
    }

    Ok(out)
}

/// 应用结果统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApplyOutcome {
    /// 新写入的素材数
    pub created: usize,
    /// 从离线恢复的素材数
    pub restored: usize,
    /// 标记为离线的素材数
    pub marked_offline: usize,
    /// 跳过（条目本身不合格，如空 metadata.json）
    pub skipped: usize,
    /// 处理失败数
    pub failed: usize,
}

impl ApplyOutcome {
    pub fn changed(&self) -> bool {
        self.created > 0 || self.restored > 0 || self.marked_offline > 0
    }
}

/// 单条入库的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IngestResult {
    Created,
    Restored,
    Skipped,
}

/// 处理一个新增的 `.info` 目录。
///
/// 复用 `eagle::parse` 的解析逻辑 —— Eagle 的 `.info` 结构就是它的
/// 磁盘格式，没必要为增量场景重写一份。这也是「Eagle 库能增量感知」
/// 与「通用库能增量感知」共用同一条路径的原因。
fn ingest_info_dir(
    conn: &Connection,
    root_id: &str,
    root_path: &Path,
    info_dir: &Path,
) -> MiaoResult<IngestResult> {
    use crate::eagle::parse::parse_item_metadata;

    let meta_path = info_dir.join("metadata.json");
    let raw = match std::fs::read_to_string(&meta_path) {
        Ok(s) => s,
        // 没有 metadata.json 的目录是空壳（Eagle 建目录了但还没写元数据，
        // 或用户手动清空了）—— 跳过而不是报错。
        Err(_) => return Ok(IngestResult::Skipped),
    };

    let files: Vec<String> = std::fs::read_dir(info_dir)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|f| f != "metadata.json")
                .collect()
        })
        .unwrap_or_default();

    let item = match parse_item_metadata(&raw, info_dir, &files) {
        Ok(i) => i,
        Err(e) => {
            return Err(MiaoError::DecodeFailed(format!(
                "{} 的 metadata.json 解析失败: {e}",
                info_dir.display()
            )))
        }
    };

    // rel_path 以 images/ 开头（与 eagle::import 保持一致）
    let rel_path = crate::import::rel_path_of(root_path, &item.file_path);

    // ---- 已存在？可能是从离线恢复 ----
    let existing: Option<(String, i64)> = conn
        .query_row(
            "SELECT id, is_offline FROM assets WHERE root_id = ?1 AND rel_path = ?2",
            params![root_id, rel_path],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();

    if let Some((id, was_offline)) = existing {
        if was_offline == 1 {
            conn.execute(
                "UPDATE assets SET is_offline = 0, updated_at = ?2 WHERE id = ?1",
                params![id, crate::db::migrate::now_ms()],
            )
            .map_err(db_err)?;
            return Ok(IngestResult::Restored);
        }
        // 已在线：无需改动（文件 mtime 变化不影响元数据）
        return Ok(IngestResult::Skipped);
    }

    // ---- 全新素材：流式 BLAKE3 哈希（避免大图无条件全量读入内存）----
    const MAX_PALETTE_READ_BYTES: u64 = 64 * 1024 * 1024;
    let (hash, file_size) = match crate::media::cache::content_hash_file(&item.file_path, 0) {
        Ok((h, sz, _)) => (h, sz),
        Err(_) => {
            return Err(MiaoError::AssetNotFound(format!(
                "读不到源文件: {}",
                item.file_path.display()
            )))
        }
    };

    let now = crate::db::migrate::now_ms();
    let asset_id = crate::db::ids::new_id();
    let (aspect, w, h) = if item.width > 0 && item.height > 0 {
        (
            item.width as f64 / item.height as f64,
            item.width,
            item.height,
        )
    } else {
        (1.0, 0, 0)
    };
    let mtime = if item.mtime_ms > 0 { item.mtime_ms } else { now };
    let file_name = item
        .file_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| item.name.clone());

    conn.execute(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash,
          natural_width, natural_height, aspect_ratio,
          color_mode, bit_depth, rating, note, source_url,
          is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'RGB',8,0,?11,?12,0,0,?13,?14,?14,'')",
        params![
            asset_id,
            root_id,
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

    // 同步写入标签关联（与 eagle::import 保持一致，避免仅进 FTS 而漏掉标签筛选）
    for raw_tag in &item.tags {
        let tag_name = raw_tag.trim();
        if tag_name.is_empty() {
            continue;
        }
        let tag_id = crate::db::tags::find_or_create(conn, tag_name)?;
        conn.execute(
            "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at)
             VALUES (?1, ?2, ?3)",
            params![asset_id, tag_id, now],
        )
        .map_err(db_err)?;
    }

    // Step 1.4：FTS 统一走分词入口
    crate::db::fts::insert_row(
        conn,
        &asset_id,
        &item.name,
        &item.annotation,
        &item.tags.join(" "),
    )?;

    // Step 1.4：主色调补齐（优先复用 Eagle palettes，仅在缺失且文件 ≤64MB 时读入提取）
    let palette_bytes = if item.palettes.is_empty() && file_size <= MAX_PALETTE_READ_BYTES {
        std::fs::read(&item.file_path).ok()
    } else {
        None
    };
    store_watched_palette(conn, &asset_id, &item, palette_bytes.as_deref());

    // 文件夹归属：按物化路径反查。Eagle 卸载后文件夹结构脱离原库，
    // 这里只在能唯一定位时挂接，不新建文件夹（避免污染树）。
    Ok(IngestResult::Created)
}

/// 处理通用索引目录下新增的常规图片文件。
fn ingest_plain_file(
    conn: &Connection,
    root_id: &str,
    root_path: &Path,
    file_path: &Path,
) -> MiaoResult<IngestResult> {
    const MAX_PALETTE_READ_BYTES: u64 = 64 * 1024 * 1024;
    let ext = file_path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext.is_empty() || crate::media::format::format_from_ext(&ext).is_none() {
        return Ok(IngestResult::Skipped);
    }

    let rel_path = crate::import::rel_path_of(root_path, file_path);
    if rel_path.is_empty() {
        return Ok(IngestResult::Skipped);
    }

    // 已存在？若是离线则恢复
    let existing: Option<(String, i64)> = conn
        .query_row(
            "SELECT id, is_offline FROM assets WHERE root_id = ?1 AND rel_path = ?2",
            params![root_id, rel_path],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    if let Some((id, was_offline)) = existing {
        if was_offline == 1 {
            conn.execute(
                "UPDATE assets SET is_offline = 0, updated_at = ?2 WHERE id = ?1",
                params![id, crate::db::migrate::now_ms()],
            )
            .map_err(db_err)?;
            return Ok(IngestResult::Restored);
        }
        return Ok(IngestResult::Skipped);
    }

    let fs_meta = match std::fs::metadata(file_path) {
        Ok(m) if m.is_file() && m.len() > 0 => m,
        _ => return Ok(IngestResult::Skipped),
    };
    let file_size = fs_meta.len();
    let mtime = fs_meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or_else(crate::db::migrate::now_ms);

    // 单遍读取：小文件直接一次读入并产出 hash / 元数据 / HDR 类型 / 主色调，消除双遍整文件读盘
    let (meta, palette) = if file_size <= MAX_PALETTE_READ_BYTES {
        let bytes = std::fs::read(file_path)
            .map_err(|_| MiaoError::AssetNotFound(format!("读不到源文件: {}", file_path.display())))?;
        crate::media::Router::probe_and_palette_from_bytes(file_path, &bytes)?
    } else {
        (crate::media::Router::probe_metadata(file_path)?, Vec::new())
    };
    let hash = meta.hash;

    let now = crate::db::migrate::now_ms();
    let asset_id = crate::db::ids::new_id();
    let file_name = file_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| format!("unnamed.{ext}"));
    let stem = file_path
        .file_stem()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| file_name.clone());
    let aspect = if meta.height > 0 {
        meta.width as f64 / meta.height as f64
    } else {
        1.0
    };

    conn.execute(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash,
          natural_width, natural_height, aspect_ratio,
          color_mode, bit_depth, icc_profile, hdr_type, rating, note, source_url,
          is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,0,'','',0,0,?15,?16,?16,'')",
        params![
            asset_id,
            root_id,
            rel_path,
            file_name,
            ext,
            file_size as i64,
            hash,
            meta.width as i64,
            meta.height as i64,
            aspect,
            meta.color_mode,
            meta.bit_depth as i64,
            meta.icc_profile,
            meta.hdr_type,
            mtime,
            now,
        ],
    )
    .map_err(db_err)?;

    crate::db::fts::insert_row(conn, &asset_id, &stem, "", "")?;
    if !palette.is_empty() {
        let _ = crate::media::palette::store(conn, &asset_id, &palette);
    }
    Ok(IngestResult::Created)
}

/// 为监听新入库的素材写入主色调（失败静默跳过，不阻断入库）。
fn store_watched_palette(
    conn: &Connection,
    asset_id: &str,
    item: &crate::eagle::EagleItem,
    bytes: Option<&[u8]>,
) {
    if !item.palettes.is_empty() {
        let mut sorted: Vec<&crate::eagle::EaglePalette> = item.palettes.iter().collect();
        sorted.sort_by(|a, b| b.ratio.total_cmp(&a.ratio));
        let colors: Vec<crate::media::PaletteColor> = sorted
            .into_iter()
            .take(crate::media::palette::MAX_PALETTE)
            .map(|p| {
                let lab = crate::color::rgb_to_lab(p.r, p.g, p.b);
                crate::media::PaletteColor {
                    hex: format!("#{:02X}{:02X}{:02X}", p.r, p.g, p.b),
                    lab_l: lab.l,
                    lab_a: lab.a,
                    lab_b: lab.b,
                    ratio: (p.ratio / 100.0).clamp(0.0, 1.0),
                }
            })
            .collect();
        let _ = crate::media::palette::store(conn, asset_id, &colors);
        return;
    }

    if let Some(raw) = bytes {
        if let Ok((_fmt, img)) = crate::media::Router::decode_bytes(&item.file_path, raw) {
            let palette = crate::media::palette::extract(&img);
            if !palette.is_empty() {
                let _ = crate::media::palette::store(conn, asset_id, &palette);
            }
        }
    }
}

/// 统计某根目录下的素材总数（供前端刷新左栏数字）。
pub fn count_assets_of_root(conn: &Connection, root_id: &str) -> MiaoResult<i64> {
    conn.query_row(
        "SELECT COUNT(*) FROM assets WHERE root_id = ?1 AND is_trashed = 0",
        [root_id],
        |r| r.get(0),
    )
    .map_err(db_err)
}

fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
