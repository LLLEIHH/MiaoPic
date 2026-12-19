//! 增量扫描：两阶段锁外探测/解码 + 单事务原子落库（删除只标 `is_offline = 1`，绝不删元数据）。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, ToSql};

use crate::db::util::{in_placeholders, prefix_upper_bound, with_savepoint, SQL_IN_CHUNK};
use crate::error::{MiaoError, MiaoResult};
use crate::import::bundle::{
    eagle_palettes_to_colors, file_mtime_ms, insert_asset_bundle, normalize_dims, AssetBundle,
    DbAccess, DirectConn, FtsPayload, PooledDb,
};
use crate::media::PaletteColor;

const MAX_PALETTE_READ_BYTES: u64 = 64 * 1024 * 1024;

/// 变化类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Removed,
}

/// 一条文件系统变化。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsChange {
    pub kind: ChangeKind,
    pub path: PathBuf,
}

/// 应用结果统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApplyOutcome {
    pub created: usize,
    pub restored: usize,
    pub marked_offline: usize,
    pub skipped: usize,
    pub failed: usize,
}

impl ApplyOutcome {
    pub fn changed(&self) -> bool {
        self.created > 0 || self.restored > 0 || self.marked_offline > 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IngestResult {
    Restored,
    Skipped,
}

enum Stage0Item {
    Remove {
        rel_path: String,
    },
    AddEagle {
        rel_path: String,
        item: Box<crate::eagle::parse::EagleItem>,
    },
    AddPlain {
        rel_path: String,
        file_path: PathBuf,
        ext: String,
    },
    Skipped,
    Failed,
}

struct PreparedWatchInsert {
    asset_id: String,
    rel_path: String,
    file_name: String,
    ext: String,
    file_size: i64,
    file_hash: String,
    width: i64,
    height: i64,
    aspect_ratio: f64,
    color_mode: String,
    bit_depth: i64,
    icc_profile: Option<String>,
    hdr_type: String,
    rating: i64,
    note: String,
    source_url: String,
    mtime_ms: i64,
    palette: Vec<PaletteColor>,
    fts_file_name_tok: String,
    fts_note_tok: String,
    fts_tags_tok: String,
    tags: Vec<String>,
    ai_meta: Option<crate::db::ai_meta::AssetAiMetadata>,
}

enum PreparedWatchOp {
    Remove { rel_path: String },
    RestoreOrSkip { rel_path: String },
    Insert(Box<PreparedWatchInsert>),
}

/// 幂等应用一批文件系统变化（直接连接版本，锁外读盘/解码，单事务落库）。
pub fn apply_changes(
    conn: &mut Connection,
    root_id: &str,
    root_path: &Path,
    changes: &[FsChange],
) -> MiaoResult<ApplyOutcome> {
    apply_changes_inner(&mut DirectConn(conn), root_id, root_path, changes)
}

/// 连接池版本：短 RO 查既有路径 → 彻底无 DB 锁读取/哈希/解码/提取主色调与分词 → 单次短 RW 事务落库。
pub fn apply_changes_pooled(
    db_path: &Path,
    root_id: &str,
    root_path: &Path,
    changes: &[FsChange],
) -> MiaoResult<ApplyOutcome> {
    apply_changes_inner(&mut PooledDb(db_path), root_id, root_path, changes)
}

fn apply_changes_inner(
    db: &mut impl DbAccess,
    root_id: &str,
    root_path: &Path,
    changes: &[FsChange],
) -> MiaoResult<ApplyOutcome> {
    let mut out = ApplyOutcome::default();
    if changes.is_empty() {
        return Ok(out);
    }

    let mut seen: HashSet<&Path> = HashSet::new();
    let mut deduped: Vec<&FsChange> = changes
        .iter()
        .rev()
        .filter(|ch| seen.insert(ch.path.as_path()))
        .collect();
    deduped.reverse();

    let images_dir = root_path.join(crate::import::IMAGES_DIR);
    let eagle_layout = super::is_eagle_root(root_path);

    // Stage 0（零 DB 锁）：过滤作用域、解析 Eagle metadata.json 并收集新增候选 rel_path
    let mut stage0 = Vec::with_capacity(deduped.len());
    let mut candidate_rels: Vec<String> = Vec::new();
    for ch in deduped {
        let in_scope = if eagle_layout {
            ch.path.parent() == Some(images_dir.as_path())
        } else {
            ch.path.starts_with(root_path) && ch.path != root_path
        };
        if !in_scope {
            continue;
        }

        match ch.kind {
            ChangeKind::Added => {
                if eagle_layout {
                    if !ch.path.is_dir() {
                        continue;
                    }
                    match parse_eagle_info_dir(root_path, &ch.path) {
                        Ok(Some((rel_path, item))) => {
                            candidate_rels.push(rel_path.clone());
                            stage0.push(Stage0Item::AddEagle { rel_path, item: Box::new(item) });
                        }
                        Ok(None) => stage0.push(Stage0Item::Skipped),
                        Err(e) => {
                            eprintln!("[watcher] 处理新增 {} 失败: {e}", ch.path.display());
                            stage0.push(Stage0Item::Failed);
                        }
                    }
                } else {
                    if !ch.path.is_file() {
                        continue;
                    }
                    let ext = ch
                        .path
                        .extension()
                        .and_then(|s| s.to_str())
                        .map(str::to_ascii_lowercase)
                        .unwrap_or_default();
                    if ext.is_empty() || crate::media::format::format_from_ext(&ext).is_none() {
                        stage0.push(Stage0Item::Skipped);
                        continue;
                    }
                    let rel_path = crate::import::rel_path_of(root_path, &ch.path);
                    if rel_path.is_empty() {
                        stage0.push(Stage0Item::Skipped);
                        continue;
                    }
                    candidate_rels.push(rel_path.clone());
                    stage0.push(Stage0Item::AddPlain { rel_path, file_path: ch.path.clone(), ext });
                }
            }
            ChangeKind::Removed => {
                let rel = crate::import::rel_path_of(root_path, &ch.path);
                if !rel.is_empty() {
                    stage0.push(Stage0Item::Remove { rel_path: rel });
                }
            }
        }
    }

    // Stage 1（短 RO 查询）：批量检查哪些新增路径已在库中，已入库项跳过昂贵哈希/解码
    let existing_rels: HashSet<String> = if candidate_rels.is_empty() {
        HashSet::new()
    } else {
        let mut uniq_set = HashSet::with_capacity(candidate_rels.len());
        let unique: Vec<String> = candidate_rels
            .into_iter()
            .filter(|r| uniq_set.insert(r.clone()))
            .collect();
        db.with_ro(|conn| query_existing_rel_paths(conn, root_id, &unique))?
    };

    // Stage 2（完全零 DB 锁）：对全新文件执行磁盘读取、哈希、探测、主色调提取与 jieba 分词
    let mut ops = Vec::with_capacity(stage0.len());
    for item in stage0 {
        match item {
            Stage0Item::Remove { rel_path } => ops.push(PreparedWatchOp::Remove { rel_path }),
            Stage0Item::Skipped => out.skipped += 1,
            Stage0Item::Failed => out.failed += 1,
            Stage0Item::AddEagle { rel_path, item } => {
                if existing_rels.contains(&rel_path) {
                    ops.push(PreparedWatchOp::RestoreOrSkip { rel_path });
                } else {
                    match prepare_eagle_insert(rel_path, *item) {
                        Ok(ins) => ops.push(PreparedWatchOp::Insert(Box::new(ins))),
                        Err(e) => {
                            out.failed += 1;
                            eprintln!("[watcher] 处理新增失败: {e}");
                        }
                    }
                }
            }
            Stage0Item::AddPlain { rel_path, file_path, ext } => {
                if existing_rels.contains(&rel_path) {
                    ops.push(PreparedWatchOp::RestoreOrSkip { rel_path });
                } else {
                    match prepare_plain_insert(rel_path, &file_path, &ext) {
                        Ok(Some(ins)) => ops.push(PreparedWatchOp::Insert(Box::new(ins))),
                        Ok(None) => out.skipped += 1,
                        Err(e) => {
                            out.failed += 1;
                            eprintln!("[watcher] 处理新增 {} 失败: {e}", file_path.display());
                        }
                    }
                }
            }
        }
    }

    // Stage 3（单次短 RW 事务）：原子应用所有离线标记、恢复与新增写入
    if !ops.is_empty() {
        db.with_rw(|conn| {
            let tx = conn.transaction()?;
            let now = crate::db::migrate::now_ms();
            for op in &ops {
                match op {
                    PreparedWatchOp::Remove { rel_path } => {
                        out.marked_offline += mark_path_offline_indexed(&tx, root_id, rel_path, now)?;
                    }
                    PreparedWatchOp::RestoreOrSkip { rel_path } => {
                        match restore_if_existing(&tx, root_id, rel_path, now)? {
                            Some(IngestResult::Restored) => out.restored += 1,
                            Some(IngestResult::Skipped) | None => out.skipped += 1,
                        }
                    }
                    PreparedWatchOp::Insert(ins) => {
                        if let Some(res) = restore_if_existing(&tx, root_id, &ins.rel_path, now)? {
                            match res {
                                IngestResult::Restored => out.restored += 1,
                                IngestResult::Skipped => out.skipped += 1,
                            }
                            continue;
                        }
                        match commit_prepared_insert(&tx, root_id, ins, now) {
                            Ok(()) => out.created += 1,
                            Err(e) => {
                                out.failed += 1;
                                eprintln!("[watcher] 写入新增 {} 失败: {e}", ins.rel_path);
                            }
                        }
                    }
                }
            }
            tx.commit()?;
            Ok(())
        })?;
    }

    Ok(out)
}

fn query_existing_rel_paths(
    conn: &Connection,
    root_id: &str,
    rels: &[String],
) -> MiaoResult<HashSet<String>> {
    let mut found = HashSet::with_capacity(rels.len());
    for chunk in rels.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(2, chunk.len());
        let mut binds: Vec<&dyn ToSql> = Vec::with_capacity(chunk.len() + 1);
        binds.push(&root_id);
        for r in chunk {
            binds.push(r);
        }
        let mut stmt = conn.prepare(&format!(
            "SELECT rel_path FROM assets WHERE root_id = ?1 AND rel_path IN ({ph})"
        ))?;
        for row in stmt.query_map(binds.as_slice(), |r| r.get::<_, String>(0))? {
            found.insert(row?);
        }
    }
    Ok(found)
}

/// 优先走 `UNIQUE(root_id, rel_path)` 精确点查；若非单文件命中再走 `rel_path >= ? AND rel_path < ?` 索引范围扫描。
fn mark_path_offline_indexed(
    conn: &Connection,
    root_id: &str,
    rel: &str,
    now: i64,
) -> MiaoResult<usize> {
    let clean = rel.trim_end_matches('/');
    if clean.is_empty() {
        return Ok(0);
    }
    let exact = conn
        .prepare_cached(
            "UPDATE assets SET is_offline = 1, updated_at = ?3
             WHERE root_id = ?1 AND rel_path = ?2 AND is_offline = 0",
        )?
        .execute(params![root_id, clean, now])?;
    if exact > 0 {
        return Ok(exact);
    }
    let prefix = format!("{clean}/");
    let upper = prefix_upper_bound(&prefix);
    let subtree = conn
        .prepare_cached(
            "UPDATE assets SET is_offline = 1, updated_at = ?4
             WHERE root_id = ?1 AND rel_path >= ?2 AND rel_path < ?3 AND is_offline = 0",
        )?
        .execute(params![root_id, prefix, upper, now])?;
    Ok(subtree)
}

/// 若 `(root_id, rel_path)` 已入库：离线则恢复并返回 `Restored`，在线则返回 `Skipped`。
fn restore_if_existing(
    conn: &Connection,
    root_id: &str,
    rel_path: &str,
    now: i64,
) -> MiaoResult<Option<IngestResult>> {
    let existing: Option<(String, i64)> = conn
        .prepare_cached("SELECT id, is_offline FROM assets WHERE root_id = ?1 AND rel_path = ?2")?
        .query_row(params![root_id, rel_path], |r| Ok((r.get(0)?, r.get(1)?)))
        .ok();
    let Some((id, was_offline)) = existing else {
        return Ok(None);
    };
    if was_offline == 1 {
        conn.prepare_cached("UPDATE assets SET is_offline = 0, updated_at = ?2 WHERE id = ?1")?
            .execute(params![id, now])?;
        Ok(Some(IngestResult::Restored))
    } else {
        Ok(Some(IngestResult::Skipped))
    }
}

fn parse_eagle_info_dir(
    root_path: &Path,
    info_dir: &Path,
) -> MiaoResult<Option<(String, crate::eagle::parse::EagleItem)>> {
    let Ok(raw) = std::fs::read_to_string(info_dir.join("metadata.json")) else {
        return Ok(None);
    };
    let files: Vec<String> = std::fs::read_dir(info_dir)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|f| f != "metadata.json")
                .collect()
        })
        .unwrap_or_default();

    let item = crate::eagle::parse::parse_item_metadata(&raw, info_dir, &files).map_err(|e| {
        MiaoError::DecodeFailed(format!("{} 的 metadata.json 解析失败: {e}", info_dir.display()))
    })?;
    let rel_path = crate::import::rel_path_of(root_path, &item.file_path);
    Ok(Some((rel_path, item)))
}

fn prepare_eagle_insert(
    rel_path: String,
    item: crate::eagle::parse::EagleItem,
) -> MiaoResult<PreparedWatchInsert> {
    let (hash, file_size) = crate::media::cache::content_hash_file(&item.file_path, 0)
        .map(|(h, sz, _)| (h, sz))
        .map_err(|_| MiaoError::AssetNotFound(format!("读不到源文件: {}", item.file_path.display())))?;

    let palette = if !item.palettes.is_empty() {
        eagle_palettes_to_colors(&item.palettes)
    } else if file_size <= MAX_PALETTE_READ_BYTES {
        std::fs::read(&item.file_path)
            .ok()
            .and_then(|raw| crate::media::Router::decode_bytes(&item.file_path, &raw).ok())
            .map(|(_, img)| crate::media::palette::extract(&img))
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let now = crate::db::migrate::now_ms();
    let (aspect, w, h) = normalize_dims(item.width, item.height);
    let mtime = if item.mtime_ms > 0 { item.mtime_ms } else { now };
    let file_name = item
        .file_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| item.name.clone());
    let tags_joined = item.tags.join(" ");

    let effective_file_size = if item.file_size > 0 {
        item.file_size
    } else if file_size > 0 {
        file_size as i64
    } else {
        std::fs::metadata(&item.file_path)
            .map(|m| m.len() as i64)
            .unwrap_or(0)
    };

    let asset_id = crate::db::ids::new_id();
    let ai_meta = crate::ingest_meta::inspect_file_ai_metadata(&asset_id, &item.file_path, &item.ext, &hash)
        .filter(|m| m.has_meaningful_data());

    Ok(PreparedWatchInsert {
        asset_id,
        rel_path,
        file_name,
        ext: item.ext,
        file_size: effective_file_size,
        file_hash: hash,
        width: w,
        height: h,
        aspect_ratio: aspect,
        color_mode: "RGB".to_string(),
        bit_depth: 8,
        icc_profile: None,
        hdr_type: "none".to_string(),
        rating: item.rating.clamp(0, 5),
        note: item.annotation.clone(),
        source_url: item.source_url,
        mtime_ms: mtime,
        palette,
        fts_file_name_tok: crate::search::fts::tokenize_for_index(&item.name).unwrap_or_default(),
        fts_note_tok: crate::search::fts::tokenize_for_index(&item.annotation).unwrap_or_default(),
        fts_tags_tok: crate::search::fts::tokenize_for_index(&tags_joined).unwrap_or_default(),
        tags: item.tags,
        ai_meta,
    })
}

fn prepare_plain_insert(
    rel_path: String,
    file_path: &Path,
    ext: &str,
) -> MiaoResult<Option<PreparedWatchInsert>> {
    let Ok(fs_meta) = std::fs::metadata(file_path) else {
        return Ok(None);
    };
    if !fs_meta.is_file() || fs_meta.len() == 0 {
        return Ok(None);
    }
    let file_size = fs_meta.len();
    let now = crate::db::migrate::now_ms();
    let mtime = match file_mtime_ms(&fs_meta) {
        0 => now,
        t => t,
    };

    let (meta, palette) = if file_size <= MAX_PALETTE_READ_BYTES {
        let bytes = std::fs::read(file_path)
            .map_err(|_| MiaoError::AssetNotFound(format!("读不到源文件: {}", file_path.display())))?;
        crate::media::Router::probe_and_palette_from_bytes(file_path, &bytes)?
    } else if let Some((_, _, meta)) = crate::sync::nas_scan::stream_hash_and_probe_header(file_path) {
        (meta, Vec::new())
    } else {
        (crate::media::Router::probe_metadata(file_path)?, Vec::new())
    };

    let file_name = file_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| format!("unnamed.{ext}"));
    let stem = file_path
        .file_stem()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| file_name.clone());
    let (aspect, w, h) = normalize_dims(i64::from(meta.width), i64::from(meta.height));

    let asset_id = crate::db::ids::new_id();
    let ai_meta = crate::ingest_meta::inspect_file_ai_metadata(&asset_id, file_path, ext, &meta.hash)
        .filter(|m| m.has_meaningful_data());

    Ok(Some(PreparedWatchInsert {
        asset_id,
        rel_path,
        file_name,
        ext: ext.to_string(),
        file_size: file_size as i64,
        file_hash: meta.hash,
        width: w,
        height: h,
        aspect_ratio: aspect,
        color_mode: meta.color_mode,
        bit_depth: i64::from(meta.bit_depth),
        icc_profile: meta.icc_profile,
        hdr_type: meta.hdr_type,
        rating: 0,
        note: String::new(),
        source_url: String::new(),
        mtime_ms: mtime,
        palette,
        fts_file_name_tok: crate::search::fts::tokenize_for_index(&stem).unwrap_or_default(),
        fts_note_tok: String::new(),
        fts_tags_tok: String::new(),
        tags: Vec::new(),
        ai_meta,
    }))
}

fn commit_prepared_insert(
    conn: &Connection,
    root_id: &str,
    ins: &PreparedWatchInsert,
    now: i64,
) -> MiaoResult<()> {
    with_savepoint(conn, "sp_watch_item", || {
        insert_asset_bundle(
            conn,
            &AssetBundle {
                id: &ins.asset_id,
                root_id,
                rel_path: &ins.rel_path,
                file_name: &ins.file_name,
                ext: &ins.ext,
                file_size: ins.file_size,
                file_hash: &ins.file_hash,
                phash: None,
                width: ins.width,
                height: ins.height,
                aspect_ratio: ins.aspect_ratio,
                color_mode: &ins.color_mode,
                bit_depth: ins.bit_depth,
                icc_profile: ins.icc_profile.as_deref(),
                hdr_type: &ins.hdr_type,
                rating: ins.rating,
                note: &ins.note,
                source_url: &ins.source_url,
                mtime_ms: ins.mtime_ms,
                now_ms: now,
                folder_ids: &[],
                palette: &ins.palette,
                fts: FtsPayload::Tokenized {
                    file_name: &ins.fts_file_name_tok,
                    note: &ins.fts_note_tok,
                    tags: &ins.fts_tags_tok,
                },
                ignore_conflict: false,
                best_effort_extras: false,
            },
        )?;
        for tag_name in ins.tags.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            let tag_id = crate::db::tags::find_or_create(conn, tag_name)?;
            conn.prepare_cached(
                "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1,?2,?3)",
            )?
            .execute(params![ins.asset_id, tag_id, now])?;
        }
        if let Some(ref ai) = ins.ai_meta {
            let need_fts = !ai.positive_prompt.is_empty() || !ai.ocr_text.is_empty();
            crate::db::ai_meta::upsert_ai_metadata(conn, ai, need_fts)?;
        }
        Ok(())
    })
}

/// 统计某根目录下的素材总数（供前端刷新左栏数字）。
pub fn count_assets_of_root(conn: &Connection, root_id: &str) -> MiaoResult<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM assets WHERE root_id = ?1 AND is_trashed = 0",
        [root_id],
        |r| r.get(0),
    )?)
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
