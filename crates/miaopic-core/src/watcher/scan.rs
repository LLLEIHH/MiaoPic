//! 增量扫描：两阶段锁外探测/解码 + 单事务原子落库（删除只标 `is_offline = 1`，绝不删元数据）。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};

use crate::db::indexed_fs::{normalize_path_key, rel_path_from_root};
use crate::db::util::{in_placeholders, prefix_upper_bound, with_savepoint, SQL_IN_CHUNK};
use crate::error::{MiaoError, MiaoResult};
use crate::import::bundle::{
    eagle_palettes_to_colors, file_mtime_ms, insert_asset_bundle, normalize_dims,
    tokenize_optional_fts, AssetBundle, DbAccess, DirectConn, FtsPayload, PooledDb,
};
use crate::media::PaletteColor;
use crate::sync::disk_scan::{normalize_rel_key, should_skip_dir_name, should_skip_file_name};

const MAX_PALETTE_READ_BYTES: u64 = 64 * 1024 * 1024;
const MAX_WATCH_DIR_DEPTH: usize = 16;
const MAX_WATCH_DIR_FILES: usize = 2000;

/// 变化类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    Removed,
}

/// 一条文件系统变化。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsChange {
    pub kind: ChangeKind,
    pub path: PathBuf,
}

/// 应用结果统计。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyOutcome {
    pub created: usize,
    pub updated: usize,
    pub restored: usize,
    pub marked_offline: usize,
    pub skipped: usize,
    pub failed: usize,
    pub updated_asset_ids: Vec<String>,
}

impl ApplyOutcome {
    pub fn changed(&self) -> bool {
        self.created > 0 || self.updated > 0 || self.restored > 0 || self.marked_offline > 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IngestResult {
    Restored,
    Skipped,
}

struct ExistingWatchRow {
    id: String,
    rel_path: String,
    file_size: i64,
    mtime_ms: i64,
    file_hash: String,
    is_offline: bool,
    is_trashed: bool,
}

enum Stage0Item {
    Remove {
        rel_path: String,
    },
    AddEagle {
        rel_path: String,
        item: Box<crate::eagle::parse::EagleItem>,
    },
    AddOrModifyPlain {
        rel_path: String,
        dir_segs: Vec<String>,
        file_path: PathBuf,
        ext: String,
    },
    Skipped,
    Failed,
}

struct PreparedWatchInsert {
    asset_id: String,
    rel_path: String,
    dir_segs: Vec<String>,
    file_name: String,
    ext: String,
    file_size: i64,
    file_hash: String,
    phash: Option<i64>,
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
    fts_ocr_tok: String,
    fts_prompt_tok: String,
    tags: Vec<String>,
    parsed_meta: Option<crate::ingest_meta::ParsedAssetMetadata>,
}

struct PreparedWatchUpdate {
    asset_id: String,
    rel_path: String,
    dir_segs: Vec<String>,
    file_size: i64,
    file_hash: String,
    phash: Option<i64>,
    width: i64,
    height: i64,
    aspect_ratio: f64,
    color_mode: String,
    bit_depth: i64,
    icc_profile: Option<String>,
    hdr_type: String,
    mtime_ms: i64,
    palette: Vec<PaletteColor>,
    parsed_meta: Option<crate::ingest_meta::ParsedAssetMetadata>,
    resurrect_from_trash: bool,
    was_offline: bool,
}

enum PreparedWatchOp {
    Remove { rel_path: String },
    RestoreOrSkip { rel_path: String },
    Update(Box<PreparedWatchUpdate>),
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

    let mut seen: HashSet<String> = HashSet::new();
    let mut deduped: Vec<&FsChange> = changes
        .iter()
        .rev()
        .filter(|ch| seen.insert(normalize_path_key(&ch.path)))
        .collect();
    deduped.reverse();

    let images_dir = root_path.join(crate::import::IMAGES_DIR);
    let images_dir_key = normalize_path_key(&images_dir);
    let root_key = normalize_path_key(root_path);
    let root_prefix = format!("{root_key}/");
    let eagle_layout = super::is_eagle_root(root_path);

    // Stage 0（零 DB 锁）：过滤作用域、解析 Eagle metadata.json 或递归展开新目录
    let mut stage0 = Vec::with_capacity(deduped.len());
    let mut seen_rel_keys: HashSet<String> = HashSet::new();
    let mut dir_chains_to_ensure: Vec<Vec<String>> = Vec::new();
    let mut dir_chain_keys: HashSet<String> = HashSet::new();
    let mut need_db_snapshot = false;

    let mut push_dir_chain = |segs: Vec<String>| {
        if !segs.is_empty() {
            let key = segs.iter().map(|s| s.to_lowercase()).collect::<Vec<_>>().join("/");
            if dir_chain_keys.insert(key) {
                dir_chains_to_ensure.push(segs);
            }
        }
    };

    for ch in deduped {
        let path_key = normalize_path_key(&ch.path);
        let in_scope = if eagle_layout {
            ch.path
                .parent()
                .is_some_and(|p| normalize_path_key(p) == images_dir_key)
        } else {
            path_key.starts_with(&root_prefix)
        };
        if !in_scope {
            continue;
        }

        match ch.kind {
            ChangeKind::Added | ChangeKind::Modified => {
                if eagle_layout {
                    if !ch.path.is_dir() {
                        continue;
                    }
                    match parse_eagle_info_dir(root_path, &ch.path) {
                        Ok(Some((rel_path, item))) => {
                            need_db_snapshot = true;
                            stage0.push(Stage0Item::AddEagle { rel_path, item: Box::new(item) });
                        }
                        Ok(None) => stage0.push(Stage0Item::Skipped),
                        Err(e) => {
                            eprintln!("[watcher] 处理新增 {} 失败: {e}", ch.path.display());
                            stage0.push(Stage0Item::Failed);
                        }
                    }
                } else if ch.path.is_dir() {
                    // 新建/整目录复制：受限递归扫描目录树，补齐漏报的子目录与文件事件
                    let rel_dir = rel_path_from_root(root_path, &ch.path);
                    let base_segs: Vec<String> = rel_dir
                        .split('/')
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                    if base_segs.iter().any(|s| should_skip_dir_name(s)) {
                        continue;
                    }
                    push_dir_chain(base_segs.clone());
                    let mut budget = MAX_WATCH_DIR_FILES;
                    walk_new_watch_dir(
                        root_path,
                        &ch.path,
                        &base_segs,
                        0,
                        &mut budget,
                        &mut |segs| push_dir_chain(segs),
                        &mut |rel_path, dir_segs, file_path, ext| {
                            if seen_rel_keys.insert(normalize_rel_key(&rel_path)) {
                                need_db_snapshot = true;
                                stage0.push(Stage0Item::AddOrModifyPlain {
                                    rel_path,
                                    dir_segs,
                                    file_path,
                                    ext,
                                });
                            }
                        },
                    );
                } else if ch.path.is_file() {
                    let fname = ch
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default();
                    if should_skip_file_name(&fname) {
                        stage0.push(Stage0Item::Skipped);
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
                    let rel_path = rel_path_from_root(root_path, &ch.path);
                    if rel_path.is_empty() {
                        stage0.push(Stage0Item::Skipped);
                        continue;
                    }
                    let dir_segs = rel_dir_segments(&rel_path);
                    if dir_segs.iter().any(|s| should_skip_dir_name(s)) {
                        stage0.push(Stage0Item::Skipped);
                        continue;
                    }
                    if seen_rel_keys.insert(normalize_rel_key(&rel_path)) {
                        need_db_snapshot = true;
                        stage0.push(Stage0Item::AddOrModifyPlain {
                            rel_path,
                            dir_segs,
                            file_path: ch.path.clone(),
                            ext,
                        });
                    }
                }
            }
            ChangeKind::Removed => {
                let rel = rel_path_from_root(root_path, &ch.path);
                if !rel.is_empty() {
                    stage0.push(Stage0Item::Remove { rel_path: rel });
                }
            }
        }
    }

    // Stage 1（短 RO 按需点查）：仅查询本批变更涉及的候选路径与忽略键，杜绝单文件变动全库重载
    let (existing_map, ignored_keys): (HashMap<String, ExistingWatchRow>, HashSet<String>) =
        if need_db_snapshot {
            let mut candidate_rels: Vec<String> = Vec::new();
            let mut candidate_keys: Vec<String> = Vec::new();
            let mut seen_cand: HashSet<String> = HashSet::new();
            for item in &stage0 {
                let rel_opt = match item {
                    Stage0Item::AddEagle { rel_path, .. }
                    | Stage0Item::AddOrModifyPlain { rel_path, .. } => Some(rel_path.as_str()),
                    _ => None,
                };
                if let Some(rel) = rel_opt {
                    let key = normalize_rel_key(rel);
                    if seen_cand.insert(key.clone()) {
                        candidate_rels.push(rel.to_string());
                        candidate_keys.push(key);
                    }
                }
            }
            db.with_ro(|conn| {
                let rows = query_existing_watch_rows_for_paths(conn, root_id, &candidate_rels)?;
                let ignored = query_ignored_rel_keys_for_keys(conn, root_id, &candidate_keys)?;
                Ok((rows, ignored))
            })?
        } else {
            (HashMap::new(), HashSet::new())
        };

    // Stage 2（完全零 DB 锁）：对全新或已修改文件执行磁盘读取、哈希、探测、主色调提取与分词
    let mut ops = Vec::with_capacity(stage0.len());
    for item in stage0 {
        match item {
            Stage0Item::Remove { rel_path } => ops.push(PreparedWatchOp::Remove { rel_path }),
            Stage0Item::Skipped => out.skipped += 1,
            Stage0Item::Failed => out.failed += 1,
            Stage0Item::AddEagle { rel_path, item } => {
                let key = normalize_rel_key(&rel_path);
                if let Some(ex) = existing_map.get(&key) {
                    ops.push(PreparedWatchOp::RestoreOrSkip { rel_path: ex.rel_path.clone() });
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
            Stage0Item::AddOrModifyPlain { rel_path, dir_segs, file_path, ext } => {
                let key = normalize_rel_key(&rel_path);
                if ignored_keys.contains(&key) {
                    out.skipped += 1;
                    continue;
                }
                if let Some(ex) = existing_map.get(&key) {
                    let Ok(fs_meta) = std::fs::metadata(&file_path) else {
                        out.skipped += 1;
                        continue;
                    };
                    if !fs_meta.is_file() || fs_meta.len() == 0 {
                        out.skipped += 1;
                        continue;
                    }
                    let fs_size = fs_meta.len() as i64;
                    let fs_mtime = file_mtime_ms(&fs_meta);
                    let meta_changed = fs_size != ex.file_size
                        || (fs_mtime > 0 && fs_mtime != ex.mtime_ms);
                    if ex.is_trashed {
                        if !meta_changed {
                            out.skipped += 1;
                            continue;
                        }
                        match prepare_plain_update(ex, dir_segs, &file_path, &ext, true) {
                            Ok(Some(upd)) if upd.file_hash != ex.file_hash => {
                                ops.push(PreparedWatchOp::Update(Box::new(upd)));
                            }
                            Ok(_) => out.skipped += 1,
                            Err(e) => {
                                out.failed += 1;
                                eprintln!("[watcher] 检测回收站文件变更 {} 失败: {e}", file_path.display());
                            }
                        }
                    } else if !meta_changed {
                        if ex.is_offline {
                            ops.push(PreparedWatchOp::RestoreOrSkip { rel_path: ex.rel_path.clone() });
                        } else {
                            out.skipped += 1;
                        }
                    } else {
                        match prepare_plain_update(ex, dir_segs, &file_path, &ext, false) {
                            Ok(Some(upd)) => ops.push(PreparedWatchOp::Update(Box::new(upd))),
                            Ok(None) => out.skipped += 1,
                            Err(e) => {
                                out.failed += 1;
                                eprintln!("[watcher] 处理原地修改 {} 失败: {e}", file_path.display());
                            }
                        }
                    }
                } else {
                    match prepare_plain_insert(rel_path, dir_segs, &file_path, &ext) {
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

    // Stage 3（单次短 RW 事务）：原子建目录、应用离线标记、恢复、更新与新增写入
    if !ops.is_empty() || !dir_chains_to_ensure.is_empty() {
        db.with_rw(|conn| {
            let tx = conn.transaction()?;
            let now = crate::db::migrate::now_ms();
            let mut folder_cache: HashMap<(Option<String>, String), String> = HashMap::new();
            for segs in &dir_chains_to_ensure {
                let _ = ensure_watch_folder_chain(&tx, segs, &mut folder_cache);
            }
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
                    PreparedWatchOp::Update(upd) => {
                        let folder_id = if upd.dir_segs.is_empty() {
                            None
                        } else {
                            ensure_watch_folder_chain(&tx, &upd.dir_segs, &mut folder_cache)?
                        };
                        match commit_prepared_update(&tx, upd, folder_id.as_deref(), now) {
                            Ok(()) => {
                                if upd.was_offline && !upd.resurrect_from_trash {
                                    out.restored += 1;
                                }
                                out.updated += 1;
                                out.updated_asset_ids.push(upd.asset_id.clone());
                            }
                            Err(e) => {
                                out.failed += 1;
                                eprintln!("[watcher] 更新已修改文件 {} 失败: {e}", upd.rel_path);
                            }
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
                        let folder_id = if ins.dir_segs.is_empty() {
                            None
                        } else {
                            ensure_watch_folder_chain(&tx, &ins.dir_segs, &mut folder_cache)?
                        };
                        match commit_prepared_insert(&tx, root_id, ins, folder_id.as_deref(), now) {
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
            if out.created > 0 || out.updated > 0 || out.restored > 0 {
                crate::color::index::invalidate_conn(conn);
            }
            Ok(())
        })?;
    }

    Ok(out)
}

fn rel_dir_segments(rel_path: &str) -> Vec<String> {
    let norm = rel_path.replace('\\', "/");
    match norm.rsplit_once('/') {
        Some((dir, _)) => dir
            .split('/')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        None => Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_new_watch_dir(
    root_path: &Path,
    dir: &Path,
    segs: &[String],
    depth: usize,
    file_budget: &mut usize,
    on_dir: &mut impl FnMut(Vec<String>),
    on_file: &mut impl FnMut(String, Vec<String>, PathBuf, String),
) {
    if depth >= MAX_WATCH_DIR_DEPTH || *file_budget == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        if *file_budget == 0 {
            break;
        }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if ft.is_dir() {
            if should_skip_dir_name(&name) {
                continue;
            }
            let mut next_segs = segs.to_vec();
            next_segs.push(name);
            on_dir(next_segs.clone());
            walk_new_watch_dir(
                root_path,
                &entry.path(),
                &next_segs,
                depth + 1,
                file_budget,
                on_dir,
                on_file,
            );
        } else if ft.is_file() {
            if should_skip_file_name(&name) {
                continue;
            }
            let path = entry.path();
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            if ext.is_empty() || crate::media::format::format_from_ext(&ext).is_none() {
                continue;
            }
            let rel_path = rel_path_from_root(root_path, &path);
            if !rel_path.is_empty() {
                *file_budget = file_budget.saturating_sub(1);
                on_file(rel_path, segs.to_vec(), path, ext);
            }
        }
    }
}

fn map_existing_watch_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ExistingWatchRow> {
    Ok(ExistingWatchRow {
        id: r.get(0)?,
        rel_path: r.get(1)?,
        file_size: r.get(2)?,
        mtime_ms: r.get(3)?,
        file_hash: r.get(4)?,
        is_offline: r.get::<_, i64>(5)? != 0,
        is_trashed: r.get::<_, i64>(6)? != 0,
    })
}

fn query_existing_watch_rows_for_paths(
    conn: &Connection,
    root_id: &str,
    candidate_rels: &[String],
) -> MiaoResult<HashMap<String, ExistingWatchRow>> {
    if candidate_rels.is_empty() {
        return Ok(HashMap::new());
    }
    let mut map = HashMap::with_capacity(candidate_rels.len());

    // 1) 精确索引点查（走 UNIQUE(root_id, rel_path)，99% 场景 O(K log N) 直接命中）
    for chunk in candidate_rels.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(2, chunk.len());
        let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 1);
        binds.push(&root_id);
        for rel in chunk {
            binds.push(rel);
        }
        let mut stmt = conn.prepare(&format!(
            "SELECT id, rel_path, file_size, mtime_ms, file_hash, is_offline, is_trashed
             FROM assets WHERE root_id = ?1 AND rel_path IN ({ph})"
        ))?;
        for row in stmt.query_map(binds.as_slice(), map_existing_watch_row)? {
            let item = row?;
            map.insert(normalize_rel_key(&item.rel_path), item);
        }
    }

    // 2) 对未命中的候选做大小写不敏感补查（兼容 Windows 路径大小写差异）
    let unmatched: Vec<&String> = candidate_rels
        .iter()
        .filter(|rel| !map.contains_key(&normalize_rel_key(rel)))
        .collect();
    if !unmatched.is_empty() {
        for chunk in unmatched.chunks(SQL_IN_CHUNK) {
            let ph = in_placeholders(2, chunk.len());
            let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 1);
            binds.push(&root_id);
            for rel in chunk {
                binds.push(*rel);
            }
            let mut stmt = conn.prepare(&format!(
                "SELECT id, rel_path, file_size, mtime_ms, file_hash, is_offline, is_trashed
                 FROM assets WHERE root_id = ?1 AND rel_path COLLATE NOCASE IN ({ph})"
            ))?;
            for row in stmt.query_map(binds.as_slice(), map_existing_watch_row)? {
                let item = row?;
                map.entry(normalize_rel_key(&item.rel_path)).or_insert(item);
            }
        }
    }

    // 3) 仅当剩余未命中候选含非 ASCII 大小写字母（如拉丁扩展/西里尔）时兜底按 Unicode 规范键匹配
    let unicode_unmatched: HashSet<String> = unmatched
        .into_iter()
        .filter(|rel| !rel.chars().all(|c| !c.is_alphabetic() || c.is_ascii()))
        .map(|rel| normalize_rel_key(rel))
        .filter(|k| !map.contains_key(k))
        .collect();
    if !unicode_unmatched.is_empty() {
        let mut stmt = conn.prepare(
            "SELECT id, rel_path, file_size, mtime_ms, file_hash, is_offline, is_trashed
             FROM assets WHERE root_id = ?1",
        )?;
        for row in stmt.query_map([root_id], map_existing_watch_row)? {
            let item = row?;
            let key = normalize_rel_key(&item.rel_path);
            if unicode_unmatched.contains(&key) {
                map.entry(key).or_insert(item);
            }
        }
    }

    Ok(map)
}

fn query_ignored_rel_keys_for_keys(
    conn: &Connection,
    root_id: &str,
    candidate_keys: &[String],
) -> MiaoResult<HashSet<String>> {
    if candidate_keys.is_empty() {
        return Ok(HashSet::new());
    }
    let exists: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'indexed_ignored_paths' LIMIT 1",
            [],
            |_| Ok(true),
        )
        .unwrap_or(false);
    if !exists {
        return Ok(HashSet::new());
    }
    let mut out = HashSet::new();
    for chunk in candidate_keys.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(2, chunk.len());
        let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 1);
        binds.push(&root_id);
        for key in chunk {
            binds.push(key);
        }
        let mut stmt = conn.prepare(&format!(
            "SELECT rel_key FROM indexed_ignored_paths WHERE root_id = ?1 AND rel_key IN ({ph})"
        ))?;
        for row in stmt.query_map(binds.as_slice(), |r| r.get::<_, String>(0))? {
            out.insert(row?);
        }
    }
    Ok(out)
}

fn ensure_watch_folder_chain(
    conn: &Connection,
    segments: &[String],
    cache: &mut HashMap<(Option<String>, String), String>,
) -> MiaoResult<Option<String>> {
    let mut cur: Option<String> = None;
    for seg in segments.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let key = (cur.clone(), seg.to_lowercase());
        if let Some(id) = cache.get(&key) {
            cur = Some(id.clone());
            continue;
        }
        let existing: Option<String> = conn
            .prepare_cached(
                "SELECT id FROM folders
                 WHERE COALESCE(parent_id, '') = COALESCE(?1, '') AND LOWER(name) = LOWER(?2)
                 LIMIT 1",
            )?
            .query_row(params![cur, seg], |r| r.get(0))
            .ok();
        let next_id = match existing {
            Some(id) => id,
            None => crate::db::folders::create(conn, cur.as_deref(), seg)?.id,
        };
        cache.insert(key, next_id.clone());
        cur = Some(next_id);
    }
    Ok(cur)
}

fn escape_like_prefix(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// 优先走 `UNIQUE(root_id, rel_path)` 精确点查与范围扫描；未命中时回退 Windows 大小写不敏感匹配。
fn mark_path_offline_indexed(
    conn: &Connection,
    root_id: &str,
    rel: &str,
    now: i64,
) -> MiaoResult<usize> {
    let clean_owned = rel.replace('\\', "/");
    let clean = clean_owned.trim_matches('/');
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
    if subtree > 0 {
        return Ok(subtree);
    }

    // Windows 大小写差异回退：单文件 COLLATE NOCASE 与子树 LIKE 匹配
    let exact_ci = conn
        .prepare_cached(
            "UPDATE assets SET is_offline = 1, updated_at = ?3
             WHERE root_id = ?1 AND rel_path = ?2 COLLATE NOCASE AND is_offline = 0",
        )?
        .execute(params![root_id, clean, now])?;
    if exact_ci > 0 {
        return Ok(exact_ci);
    }
    let like_pat = format!("{}/%", escape_like_prefix(clean));
    let subtree_ci = conn
        .prepare_cached(
            "UPDATE assets SET is_offline = 1, updated_at = ?3
             WHERE root_id = ?1 AND rel_path LIKE ?2 ESCAPE '\\' AND is_offline = 0",
        )?
        .execute(params![root_id, like_pat, now])?;
    if subtree_ci > 0 || clean.chars().all(|c| !c.is_alphabetic() || c.is_ascii()) {
        return Ok(subtree_ci);
    }

    // 罕见非 ASCII 大小写字母路径兜底
    let clean_key = normalize_rel_key(clean);
    let prefix_key = format!("{clean_key}/");
    let mut matched_ids = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT id, rel_path FROM assets WHERE root_id = ?1 AND is_offline = 0",
        )?;
        for row in stmt.query_map([root_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (id, rp) = row?;
            let rk = normalize_rel_key(&rp);
            if rk == clean_key || rk.starts_with(&prefix_key) {
                matched_ids.push(id);
            }
        }
    }
    let mut updated = 0usize;
    let mut upd = conn.prepare_cached(
        "UPDATE assets SET is_offline = 1, updated_at = ?2 WHERE id = ?1 AND is_offline = 0",
    )?;
    for id in matched_ids {
        updated += upd.execute(params![id, now])?;
    }
    Ok(updated)
}

/// 若 `(root_id, rel_path)` 已入库：离线则恢复并返回 `Restored`，在线则返回 `Skipped`（兼容 Windows 大小写差异）。
fn restore_if_existing(
    conn: &Connection,
    root_id: &str,
    rel_path: &str,
    now: i64,
) -> MiaoResult<Option<IngestResult>> {
    let existing: Option<(String, i64)> = conn
        .prepare_cached("SELECT id, is_offline FROM assets WHERE root_id = ?1 AND rel_path = ?2")?
        .query_row(params![root_id, rel_path], |r| Ok((r.get(0)?, r.get(1)?)))
        .ok()
        .or_else(|| {
            conn.prepare_cached(
                "SELECT id, is_offline FROM assets WHERE root_id = ?1 AND rel_path = ?2 COLLATE NOCASE LIMIT 1",
            )
            .ok()
            .and_then(|mut s| s.query_row(params![root_id, rel_path], |r| Ok((r.get(0)?, r.get(1)?))).ok())
        });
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
    let parsed_meta = crate::ingest_meta::inspect_file_metadata(&asset_id, &item.file_path, &item.ext, &hash);

    Ok(PreparedWatchInsert {
        asset_id,
        rel_path,
        dir_segs: Vec::new(),
        file_name,
        ext: item.ext,
        file_size: effective_file_size,
        file_hash: hash,
        phash: None,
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
        fts_ocr_tok: parsed_meta
            .as_ref()
            .map(|pm| tokenize_optional_fts(&pm.ai.ocr_text))
            .unwrap_or_default(),
        fts_prompt_tok: parsed_meta
            .as_ref()
            .map(|pm| tokenize_optional_fts(&pm.ai.positive_prompt))
            .unwrap_or_default(),
        tags: item.tags,
        parsed_meta,
    })
}

fn prepare_plain_insert(
    rel_path: String,
    dir_segs: Vec<String>,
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

    let (meta, palette, phash) = if file_size <= MAX_PALETTE_READ_BYTES {
        let bytes = std::fs::read(file_path)
            .map_err(|_| MiaoError::AssetNotFound(format!("读不到源文件: {}", file_path.display())))?;
        if let Ok(an) = crate::media::Router::analyze_for_import(file_path, &bytes, None) {
            (an.meta, an.palette, an.phash)
        } else {
            let (m, pal) = crate::media::Router::probe_and_palette_from_bytes(file_path, &bytes)?;
            (m, pal, None)
        }
    } else if let Some((_, _, meta)) = crate::sync::nas_scan::stream_hash_and_probe_header(file_path) {
        (meta, Vec::new(), None)
    } else {
        (crate::media::Router::probe_metadata(file_path)?, Vec::new(), None)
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
    let parsed_meta = crate::ingest_meta::inspect_file_metadata(&asset_id, file_path, ext, &meta.hash);

    Ok(Some(PreparedWatchInsert {
        asset_id,
        rel_path,
        dir_segs,
        file_name,
        ext: ext.to_string(),
        file_size: file_size as i64,
        file_hash: meta.hash,
        phash,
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
        fts_ocr_tok: parsed_meta
            .as_ref()
            .map(|pm| tokenize_optional_fts(&pm.ai.ocr_text))
            .unwrap_or_default(),
        fts_prompt_tok: parsed_meta
            .as_ref()
            .map(|pm| tokenize_optional_fts(&pm.ai.positive_prompt))
            .unwrap_or_default(),
        tags: Vec::new(),
        parsed_meta,
    }))
}

fn prepare_plain_update(
    existing: &ExistingWatchRow,
    dir_segs: Vec<String>,
    file_path: &Path,
    ext: &str,
    resurrect_from_trash: bool,
) -> MiaoResult<Option<PreparedWatchUpdate>> {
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

    let (meta, palette, phash) = if file_size <= MAX_PALETTE_READ_BYTES {
        let bytes = std::fs::read(file_path)
            .map_err(|_| MiaoError::AssetNotFound(format!("读不到源文件: {}", file_path.display())))?;
        if let Ok(an) = crate::media::Router::analyze_for_import(file_path, &bytes, None) {
            (an.meta, an.palette, an.phash)
        } else {
            let (m, pal) = crate::media::Router::probe_and_palette_from_bytes(file_path, &bytes)?;
            (m, pal, None)
        }
    } else if let Some((_, _, meta)) = crate::sync::nas_scan::stream_hash_and_probe_header(file_path) {
        (meta, Vec::new(), None)
    } else {
        (crate::media::Router::probe_metadata(file_path)?, Vec::new(), None)
    };

    let (aspect, w, h) = normalize_dims(i64::from(meta.width), i64::from(meta.height));
    let parsed_meta =
        crate::ingest_meta::inspect_file_metadata(&existing.id, file_path, ext, &meta.hash);

    Ok(Some(PreparedWatchUpdate {
        asset_id: existing.id.clone(),
        rel_path: existing.rel_path.clone(),
        dir_segs,
        file_size: file_size as i64,
        file_hash: meta.hash,
        phash,
        width: w,
        height: h,
        aspect_ratio: aspect,
        color_mode: meta.color_mode,
        bit_depth: i64::from(meta.bit_depth),
        icc_profile: meta.icc_profile,
        hdr_type: meta.hdr_type,
        mtime_ms: mtime,
        palette,
        parsed_meta,
        resurrect_from_trash,
        was_offline: existing.is_offline,
    }))
}

fn commit_prepared_update(
    conn: &Connection,
    upd: &PreparedWatchUpdate,
    folder_id: Option<&str>,
    now: i64,
) -> MiaoResult<()> {
    with_savepoint(conn, "sp_watch_update", || {
        if upd.resurrect_from_trash {
            conn.prepare_cached(
                "UPDATE assets
                 SET file_size = ?2, file_hash = ?3, phash = COALESCE(?4, phash),
                     natural_width = ?5, natural_height = ?6, aspect_ratio = ?7,
                     color_mode = ?8, bit_depth = ?9, icc_profile = ?10, hdr_type = ?11,
                     mtime_ms = ?12, is_offline = 0, is_trashed = 0, trashed_at = NULL,
                     updated_at = ?13
                 WHERE id = ?1",
            )?
            .execute(params![
                upd.asset_id,
                upd.file_size,
                upd.file_hash,
                upd.phash,
                upd.width,
                upd.height,
                upd.aspect_ratio,
                upd.color_mode,
                upd.bit_depth,
                upd.icc_profile,
                upd.hdr_type,
                upd.mtime_ms,
                now,
            ])?;
        } else {
            conn.prepare_cached(
                "UPDATE assets
                 SET file_size = ?2, file_hash = ?3, phash = COALESCE(?4, phash),
                     natural_width = ?5, natural_height = ?6, aspect_ratio = ?7,
                     color_mode = ?8, bit_depth = ?9, icc_profile = ?10, hdr_type = ?11,
                     mtime_ms = ?12, is_offline = 0, updated_at = ?13
                 WHERE id = ?1",
            )?
            .execute(params![
                upd.asset_id,
                upd.file_size,
                upd.file_hash,
                upd.phash,
                upd.width,
                upd.height,
                upd.aspect_ratio,
                upd.color_mode,
                upd.bit_depth,
                upd.icc_profile,
                upd.hdr_type,
                upd.mtime_ms,
                now,
            ])?;
        }
        if !upd.palette.is_empty() {
            conn.execute("DELETE FROM asset_colors WHERE asset_id = ?1", [&upd.asset_id])?;
            let mut cstmt = conn.prepare_cached(
                "INSERT INTO asset_colors (asset_id, rank, hex, lab_l, lab_a, lab_b, ratio)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for (rank, c) in upd.palette.iter().enumerate() {
                cstmt.execute(params![
                    upd.asset_id,
                    rank as i64,
                    c.hex,
                    c.lab_l,
                    c.lab_a,
                    c.lab_b,
                    c.ratio
                ])?;
            }
        }
        if let Some(fid) = folder_id {
            conn.prepare_cached(
                "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)",
            )?
            .execute(params![upd.asset_id, fid, now])?;
        }
        if let Some(ref pm) = upd.parsed_meta {
            crate::ingest_meta::persist_parsed_metadata(conn, pm, false)?;
        }
        crate::db::fts::refresh_for_assets(conn, std::slice::from_ref(&upd.asset_id))?;
        Ok(())
    })
}

fn commit_prepared_insert(
    conn: &Connection,
    root_id: &str,
    ins: &PreparedWatchInsert,
    folder_id: Option<&str>,
    now: i64,
) -> MiaoResult<()> {
    let folders_slice: Vec<String> = folder_id.map(|f| vec![f.to_string()]).unwrap_or_default();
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
                phash: ins.phash,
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
                folder_ids: &folders_slice,
                palette: &ins.palette,
                fts: FtsPayload::Tokenized {
                    file_name: &ins.fts_file_name_tok,
                    note: &ins.fts_note_tok,
                    tags: &ins.fts_tags_tok,
                    ocr: &ins.fts_ocr_tok,
                    ai_prompt: &ins.fts_prompt_tok,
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
        if let Some(ref pm) = ins.parsed_meta {
            crate::ingest_meta::persist_parsed_metadata(conn, pm, false)?;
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
