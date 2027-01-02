//! 统一两阶段无锁增量扫盘引擎（复用于本地索引库 `LocalIndexed` 与 NAS 共享库 `NasShared`）。
//!
//! 架构特性：
//! - **阶段 1（短 RO 快照）**：一次性读取目录树、资产表与本地忽略名单，立刻释放读连接；
//! - **阶段 2（零锁磁盘遍历与探针）**：支持目录 `mtime` 快速跳过、取消令牌、100ms 进度流、
//!   64 KB 流式头探测 + `phash`/EXIF/AI 解析、以及基于 `(file_size, file_hash)` 的移动/改名无损追踪；
//! - **阶段 3（分块 200 条短 RW 事务）**：原子建目录、迁移/新增/更新/恢复资产、标记离线与清理外部已删空目录。

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use rayon::prelude::*;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use crate::error::MiaoResult;
use crate::import::bundle::{
    file_mtime_ms, insert_asset_bundle, stored_ext, AssetBundle, DbAccess, DirectConn, FtsPayload,
    PooledDb,
};
use crate::import::types::CancelToken;
use crate::ingest_meta::{self, ParsedAssetMetadata};
use crate::media::format::{format_from_ext, ImageFormat, MAGIC_PROBE_LEN};
use crate::media::router::MediaMetadata;
use crate::media::{PaletteColor, Router};
use crate::sync::nas_manifest::verify_nas_manifest;

const MAX_SCAN_DEPTH: usize = 24;
const STREAM_COMMIT_CHUNK_SIZE: usize = 200;
/// 常规图片全量读盘提取色板/pHash/EXIF/AI 阈值（超过则流式哈希 + 64 KB 文件头探测）。
const MAX_FULL_READ_BYTES: u64 = 16 * 1024 * 1024;
/// PSD/PSB/TIFF/RAW/EXR 等重型专业格式直接走流式哈希 + 头部探测的阈值。
const MAX_HEAVY_READ_BYTES: u64 = 4 * 1024 * 1024;
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(100);

/// 扫盘运行模式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskScanMode {
    /// 本地索引库：使用随机 ULID，遵守 `indexed_ignored_paths` 忽略名单。
    LocalIndexed,
    /// NAS 共享索引库：使用跨平台确定性 ID 并强校验 `.miaopic-sync/manifest.json`。
    NasShared { nas_library_id: String },
}

/// 扫盘新素材探测强度策略（按存储介质区分：本地盘 64 KB 头探、NAS 零打开纯目录骨架、全量对账）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiskScanIngestMode {
    /// 全量探测（算全文件哈希 + 小图解码提取主色调/dHash/EXIF/AI）。
    #[default]
    Full,
    /// 本地索引快速入库：仅读 64 KB 文件头拿真实宽高/色彩/HDR（零全文件哈希、零像素解码），后台单遍缩略图管线补齐。
    FastHeaderOnly,
    /// NAS 共享库极速骨架：纯 `read_dir` 批量枚举（零单文件 SMB 打开），先出目录与 1:1 占位图，后台按视口/当前目录优先补齐。
    FastSkeletonOnly,
}

/// 扫盘进度快照（供进度条与渐进刷新 UI 实时渲染）。
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskScanProgress {
    pub total: usize,
    pub done: usize,
    pub created: usize,
    pub folders_ready: bool,
    pub current_file: String,
}

/// 扫盘结果统计。
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskScanStats {
    pub folders_added: u32,
    pub folders_removed: u32,
    pub assets_added: u32,
    pub assets_updated: u32,
    pub assets_restored: u32,
    pub assets_relocated: u32,
    pub assets_marked_offline: u32,
    pub updated_asset_ids: Vec<String>,
    pub cancelled: bool,
    pub elapsed_ms: u64,
}

/// 跨平台统一相对路径键：POSIX `/` 分隔、去除前导斜杠并统一小写。
pub fn normalize_rel_key(rel: &str) -> String {
    rel.replace('\\', "/").trim_start_matches('/').to_lowercase()
}

/// 提取规范化相对路径键的直属父目录键（根目录直属文件返回空串 `""`）。
fn direct_parent_dir_key(rel_key: &str) -> &str {
    match rel_key.rsplit_once('/') {
        Some((parent, _)) => parent,
        None => "",
    }
}

/// 基于 `(nas_library_id, kind, canonical_key)` 生成跨平台一致的确定性 ID。
pub fn deterministic_id(nas_library_id: &str, kind: &str, key: &str) -> String {
    let canonical = key.replace('\\', "/").to_lowercase();
    let mut hasher = blake3::Hasher::new();
    hasher.update(nas_library_id.as_bytes());
    hasher.update(b":");
    hasher.update(kind.as_bytes());
    hasher.update(b":");
    hasher.update(canonical.as_bytes());
    let hex = hasher.finalize().to_hex();
    format!("{kind}_{}", &hex[..22])
}

/// 统一跳过系统隐藏目录与 MiaoPic 内部元数据目录。
pub fn should_skip_dir_name(name: &str) -> bool {
    name.is_empty()
        || name.starts_with('.')
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "@eadir"
                | "#recycle"
                | "$recycle.bin"
                | "system volume information"
                | "__macosx"
                | "thumbs.db"
        )
}

/// 统一跳过内部数据库/临时文件。
pub fn should_skip_file_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.is_empty()
        || lower.starts_with('.')
        || lower.starts_with("~$")
        || lower == "thumbs.db"
        || lower == "desktop.ini"
        || lower == "library.db"
        || lower == "miaopic.db"
        || lower.ends_with(".db-wal")
        || lower.ends_with(".db-shm")
        || lower.ends_with(".db-journal")
        || lower.ends_with(".part")
        || lower.ends_with(".tmp")
}

struct ExistingAssetEntry {
    id: String,
    rel_path: String,
    file_size: i64,
    mtime_ms: i64,
    file_hash: String,
    is_offline: bool,
    is_trashed: bool,
}

struct DiscoveredFile {
    abs_path: PathBuf,
    rel_path: String,
    dir_segs: Vec<String>,
    ext: String,
    file_size: u64,
    mtime_ms: i64,
}

struct ProbedFile {
    actual_size: i64,
    hash: String,
    meta: MediaMetadata,
    palette: Vec<PaletteColor>,
    phash: Option<i64>,
    parsed_meta: Option<ParsedAssetMetadata>,
}

enum PreparedAction {
    Restore {
        id: String,
        file_size: i64,
        mtime_ms: i64,
    },
    Relocate {
        id: String,
        old_rel_path: String,
        new_rel_path: String,
        new_file_name: String,
        dir_segs: Vec<String>,
        actual_size: i64,
        mtime_ms: i64,
    },
    Update {
        id: String,
        actual_size: i64,
        hash: String,
        meta: MediaMetadata,
        palette: Vec<PaletteColor>,
        phash: Option<i64>,
        parsed_meta: Option<ParsedAssetMetadata>,
        mtime_ms: i64,
        resurrect_trashed: bool,
    },
    Insert {
        rel_key: String,
        rel_path: String,
        dir_segs: Vec<String>,
        file_name: String,
        stored_ext: String,
        asset_id: String,
        actual_size: i64,
        hash: String,
        meta: MediaMetadata,
        palette: Vec<PaletteColor>,
        phash: Option<i64>,
        parsed_meta: Option<ParsedAssetMetadata>,
        mtime_ms: i64,
    },
}

/// 扫盘执行选项。
pub struct DiskScanOptions<'a> {
    pub mode: DiskScanMode,
    pub ingest_mode: DiskScanIngestMode,
    pub cancel: Option<CancelToken>,
    pub progress: Option<&'a dyn Fn(&DiskScanProgress)>,
    /// 可选目录 `mtime` 快照缓存（供阶段 3.2 低频 NAS 扫盘跳过未变动子目录的文件 `stat`）。
    pub dir_mtime_cache: Option<&'a mut HashMap<String, i64>>,
    /// 强制跳过 `dir_mtime_cache` 读快路径执行一次全量文件 `stat`（仍会写回最新目录 `mtime`），
    /// 用于定期兜底捕获 NTFS/SMB 上原地改写文件但不更新父目录 `mtime` 的变更。
    pub force_full_stat: bool,
}

impl<'a> DiskScanOptions<'a> {
    pub fn local_indexed() -> Self {
        Self {
            mode: DiskScanMode::LocalIndexed,
            ingest_mode: DiskScanIngestMode::Full,
            cancel: None,
            progress: None,
            dir_mtime_cache: None,
            force_full_stat: false,
        }
    }

    pub fn nas_shared(nas_library_id: impl Into<String>) -> Self {
        Self {
            mode: DiskScanMode::NasShared { nas_library_id: nas_library_id.into() },
            ingest_mode: DiskScanIngestMode::Full,
            cancel: None,
            progress: None,
            dir_mtime_cache: None,
            force_full_stat: false,
        }
    }
}

/// 连接池版本统一增量扫盘（生产入口）。
pub fn scan_disk_pooled(
    db_path: &Path,
    root_id: &str,
    root_path: &Path,
    opts: &mut DiskScanOptions<'_>,
) -> MiaoResult<DiskScanStats> {
    scan_disk_inner(&mut PooledDb(db_path), root_id, root_path, opts)
}

/// 直接连接版本统一增量扫盘（供单测与工具复用）。
pub fn scan_disk(
    conn: &mut Connection,
    root_id: &str,
    root_path: &Path,
    opts: &mut DiskScanOptions<'_>,
) -> MiaoResult<DiskScanStats> {
    scan_disk_inner(&mut DirectConn(conn), root_id, root_path, opts)
}

fn is_cancelled(cancel: Option<&CancelToken>) -> bool {
    cancel.is_some_and(|c| c.load(Ordering::Relaxed))
}

fn verify_root_guard(root_path: &Path, mode: &DiskScanMode) -> bool {
    if !root_path.is_dir() {
        return false;
    }
    match mode {
        DiskScanMode::NasShared { nas_library_id } => verify_nas_manifest(root_path, nas_library_id),
        DiskScanMode::LocalIndexed => true,
    }
}

fn scan_disk_inner(
    db: &mut impl DbAccess,
    root_id: &str,
    root_path: &Path,
    opts: &mut DiskScanOptions<'_>,
) -> MiaoResult<DiskScanStats> {
    let started = Instant::now();
    let mut stats = DiskScanStats::default();
    if !verify_root_guard(root_path, &opts.mode) || fs::read_dir(root_path).is_err() {
        stats.elapsed_ms = started.elapsed().as_millis() as u64;
        return Ok(stats);
    }

    // 阶段 1：短只读快照（池模式下立刻释放读连接）
    let (mut folder_by_parent_name, mut existing_assets, ignored_keys) = db.with_ro(|conn| {
        let ignored = if matches!(opts.mode, DiskScanMode::LocalIndexed) {
            load_ignored_rel_keys(conn, root_id)?
        } else {
            HashSet::new()
        };
        Ok((
            load_folder_parent_map(conn)?,
            load_existing_assets_map(conn, root_id)?,
            ignored,
        ))
    })?;

    // 阶段 2a：零锁递归遍历目录树（支持取消令牌与可选目录 mtime 快路径）
    let mut walk = WalkState {
        root: root_path,
        cancel: opts.cancel.as_ref(),
        prev_dir_mtimes: if opts.force_full_stat {
            None
        } else {
            opts.dir_mtime_cache.as_deref()
        },
        next_dir_mtimes: HashMap::new(),
        discovered_dirs: Vec::new(),
        discovered_files: Vec::new(),
        failed_dir_prefixes: Vec::new(),
        skipped_unchanged_direct_dirs: HashSet::new(),
        skipped_unchanged_prefixes: Vec::new(),
        root_read_failed: false,
    };
    walk_dir_tree(&mut walk, root_path, &mut Vec::new(), 0);
    let WalkState {
        next_dir_mtimes,
        mut discovered_dirs,
        discovered_files,
        failed_dir_prefixes,
        skipped_unchanged_direct_dirs,
        skipped_unchanged_prefixes,
        root_read_failed,
        ..
    } = walk;
    if root_read_failed {
        stats.elapsed_ms = started.elapsed().as_millis() as u64;
        return Ok(stats);
    }
    if is_cancelled(opts.cancel.as_ref()) {
        stats.cancelled = true;
        stats.elapsed_ms = started.elapsed().as_millis() as u64;
        return Ok(stats);
    }

    let is_skipped_unchanged = |rel_key: &str| {
        let parent = direct_parent_dir_key(rel_key);
        (!parent.is_empty() && skipped_unchanged_direct_dirs.contains(parent))
            || skipped_unchanged_prefixes.iter().any(|p| rel_key.starts_with(p.as_str()))
    };

    // 构建本次扫盘看到的路径集合，并找出失踪/离线资产作为移动/改名无损匹配的候选池
    let mut seen_rel_keys = HashSet::with_capacity(discovered_files.len());
    for f in &discovered_files {
        seen_rel_keys.insert(normalize_rel_key(&f.rel_path));
    }

    // 按 (file_size, file_hash) 索引所有本次未出现且未进回收站的候选失踪/离线资产，并构建 O(1) 体积预筛集
    let mut missing_by_sig: HashMap<(i64, String), Vec<String>> = HashMap::new();
    let mut missing_sizes: HashSet<u64> = HashSet::new();
    for (rel_key, entry) in &existing_assets {
        if entry.is_trashed || seen_rel_keys.contains(rel_key) {
            continue;
        }
        if failed_dir_prefixes.iter().any(|p| rel_key.starts_with(p.as_str()))
            || is_skipped_unchanged(rel_key.as_str())
        {
            continue;
        }
        if !entry.file_hash.is_empty() && entry.file_size > 0 {
            missing_sizes.insert(entry.file_size as u64);
            missing_by_sig
                .entry((entry.file_size, entry.file_hash.clone()))
                .or_default()
                .push(rel_key.clone());
        }
    }

    let now = crate::db::migrate::now_ms();
    discovered_dirs.sort();
    let mut folder_id_by_rel = HashMap::new();
    let total_files = discovered_files.len();

    // 阶段 2b：优先短 RW 锁建完整个目录树并第一时间通知前端，让侧边栏秒出目录层级
    if !discovered_dirs.is_empty() {
        db.with_rw(|conn| {
            let tx = conn.transaction()?;
            ensure_folders_in_tx(
                &tx,
                &discovered_dirs,
                &opts.mode,
                now,
                &mut folder_by_parent_name,
                &mut folder_id_by_rel,
                &mut stats,
            )?;
            tx.commit()?;
            Ok(())
        })?;
    }
    let folders_ready = true;
    let mut last_emit = Instant::now() - PROGRESS_EMIT_INTERVAL;
    let mut first_batch_emitted = false;
    if let Some(cb) = opts.progress {
        cb(&DiskScanProgress {
            total: total_files,
            done: 0,
            created: 0,
            folders_ready,
            current_file: String::new(),
        });
        last_emit = Instant::now();
    }

    enum ChunkProbeResult {
        Skip,
        Cancelled,
        Restore {
            id: String,
            file_size: i64,
            mtime_ms: i64,
        },
        Update {
            id: String,
            probed: ProbedFile,
            mtime_ms: i64,
            resurrect_trashed: bool,
        },
        NewCandidate {
            rel_key: String,
            rel_path: String,
            dir_segs: Vec<String>,
            file_name: String,
            ext: String,
            asset_id: String,
            probed: ProbedFile,
            mtime_ms: i64,
        },
    }

    // 阶段 2c + 3b：流式分块（200 条/批）受限 Rayon 并发探测 + 短 RW 事务即时落库，首屏秒出占位图
    let mut claimed_relocated_keys: HashSet<String> = HashSet::new();
    let mut processed_files = 0usize;
    let cancel_ref = opts.cancel.as_ref();
    let scan_mode = &opts.mode;
    let ingest_mode = opts.ingest_mode;

    for chunk in discovered_files.chunks(STREAM_COMMIT_CHUNK_SIZE) {
        if is_cancelled(cancel_ref) {
            stats.cancelled = true;
            break;
        }

        let probed_batch: Vec<ChunkProbeResult> =
            crate::import::run::import_thread_pool().install(|| {
                chunk
                    .par_iter()
                    .map(|f| {
                        if is_cancelled(cancel_ref) {
                            return ChunkProbeResult::Cancelled;
                        }
                        let rel_key = normalize_rel_key(&f.rel_path);
                        if ignored_keys.contains(&rel_key) {
                            return ChunkProbeResult::Skip;
                        }

                        if let Some(existing) = existing_assets.get(&rel_key) {
                            if existing.is_trashed {
                                if existing.file_size != f.file_size as i64
                                    || existing.mtime_ms != f.mtime_ms
                                {
                                    if let Some(p) = probe_modified_file(
                                        &f.abs_path,
                                        f.file_size,
                                        &f.ext,
                                        &existing.id,
                                        ingest_mode,
                                    ) {
                                        if p.hash != existing.file_hash {
                                            return ChunkProbeResult::Update {
                                                id: existing.id.clone(),
                                                probed: p,
                                                mtime_ms: f.mtime_ms,
                                                resurrect_trashed: true,
                                            };
                                        }
                                    }
                                }
                                return ChunkProbeResult::Skip;
                            }
                            if existing.is_offline {
                                if existing.file_size != f.file_size as i64
                                    || existing.mtime_ms != f.mtime_ms
                                {
                                    if let Some(p) = probe_modified_file(
                                        &f.abs_path,
                                        f.file_size,
                                        &f.ext,
                                        &existing.id,
                                        ingest_mode,
                                    ) {
                                        return ChunkProbeResult::Update {
                                            id: existing.id.clone(),
                                            probed: p,
                                            mtime_ms: f.mtime_ms,
                                            resurrect_trashed: false,
                                        };
                                    }
                                }
                                return ChunkProbeResult::Restore {
                                    id: existing.id.clone(),
                                    file_size: f.file_size as i64,
                                    mtime_ms: f.mtime_ms,
                                };
                            }
                            if existing.file_size != f.file_size as i64
                                || existing.mtime_ms != f.mtime_ms
                            {
                                if let Some(p) = probe_modified_file(
                                    &f.abs_path,
                                    f.file_size,
                                    &f.ext,
                                    &existing.id,
                                    ingest_mode,
                                ) {
                                    return ChunkProbeResult::Update {
                                        id: existing.id.clone(),
                                        probed: p,
                                        mtime_ms: f.mtime_ms,
                                        resurrect_trashed: false,
                                    };
                                }
                            }
                            return ChunkProbeResult::Skip;
                        }

                        let new_asset_id = match scan_mode {
                            DiskScanMode::NasShared { nas_library_id } => {
                                deterministic_id(nas_library_id, "nasa", &f.rel_path)
                            }
                            DiskScanMode::LocalIndexed => crate::db::ids::new_id(),
                        };
                        let may_relocate = missing_sizes.contains(&f.file_size);
                        let Some(p) = probe_new_file(
                            &f.abs_path,
                            f.file_size,
                            &f.ext,
                            &new_asset_id,
                            ingest_mode,
                            may_relocate,
                        ) else {
                            return ChunkProbeResult::Skip;
                        };
                        let file_name = f
                            .abs_path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| format!("unnamed.{}", f.ext));
                        ChunkProbeResult::NewCandidate {
                            rel_key,
                            rel_path: f.rel_path.clone(),
                            dir_segs: f.dir_segs.clone(),
                            file_name,
                            ext: f.ext.clone(),
                            asset_id: new_asset_id,
                            probed: p,
                            mtime_ms: f.mtime_ms,
                        }
                    })
                    .collect()
            });

        let mut chunk_cancelled = false;
        let mut actions = Vec::with_capacity(chunk.len());
        for item in probed_batch {
            match item {
                ChunkProbeResult::Skip => {}
                ChunkProbeResult::Cancelled => chunk_cancelled = true,
                ChunkProbeResult::Restore { id, file_size, mtime_ms } => {
                    actions.push(PreparedAction::Restore { id, file_size, mtime_ms });
                }
                ChunkProbeResult::Update { id, probed, mtime_ms, resurrect_trashed } => {
                    actions.push(PreparedAction::Update {
                        id,
                        actual_size: probed.actual_size,
                        hash: probed.hash,
                        meta: probed.meta,
                        palette: probed.palette,
                        phash: probed.phash,
                        parsed_meta: probed.parsed_meta,
                        mtime_ms,
                        resurrect_trashed,
                    });
                }
                ChunkProbeResult::NewCandidate {
                    rel_key,
                    rel_path,
                    dir_segs,
                    file_name,
                    ext,
                    asset_id,
                    probed,
                    mtime_ms,
                } => {
                    let unique_missing_key = if !probed.hash.is_empty() {
                        let sig = (probed.actual_size, probed.hash.clone());
                        missing_by_sig.get(&sig).and_then(|keys| {
                            let mut avail =
                                keys.iter().filter(|k| !claimed_relocated_keys.contains(*k));
                            let first = avail.next()?;
                            avail.next().is_none().then(|| first.clone())
                        })
                    } else {
                        None
                    };
                    if let Some(old_key) = unique_missing_key {
                        if let Some(old_entry) = existing_assets.get(&old_key) {
                            claimed_relocated_keys.insert(old_key);
                            actions.push(PreparedAction::Relocate {
                                id: old_entry.id.clone(),
                                old_rel_path: old_entry.rel_path.clone(),
                                new_rel_path: rel_path,
                                new_file_name: file_name,
                                dir_segs,
                                actual_size: probed.actual_size,
                                mtime_ms,
                            });
                            continue;
                        }
                    }

                    let stored = stored_ext(probed.meta.format, &ext);
                    actions.push(PreparedAction::Insert {
                        rel_key,
                        rel_path,
                        dir_segs,
                        file_name,
                        stored_ext: stored,
                        asset_id,
                        actual_size: probed.actual_size,
                        hash: probed.hash,
                        meta: probed.meta,
                        palette: probed.palette,
                        phash: probed.phash,
                        parsed_meta: probed.parsed_meta,
                        mtime_ms,
                    });
                }
            }
        }

        if !actions.is_empty() {
            db.with_rw(|conn| {
                let tx = conn.transaction()?;
                for act in &actions {
                    match act {
                        PreparedAction::Restore { id, file_size, mtime_ms } => {
                            tx.prepare_cached(
                                "UPDATE assets SET is_offline = 0, file_size = ?2, mtime_ms = ?3, updated_at = ?4
                                 WHERE id = ?1",
                            )?
                            .execute(params![id, file_size, mtime_ms, now])?;
                            stats.assets_restored += 1;
                        }
                        PreparedAction::Relocate {
                            id,
                            old_rel_path,
                            new_rel_path,
                            new_file_name,
                            dir_segs,
                            actual_size,
                            mtime_ms,
                        } => {
                            // 更新路径、文件名并清除离线状态，完整保留标签/星标/备注/批注/叠放/白板引用
                            tx.prepare_cached(
                                "UPDATE assets
                                 SET rel_path = ?2, file_name = ?3, file_size = ?4, mtime_ms = ?5,
                                     is_offline = 0, updated_at = ?6
                                 WHERE id = ?1",
                            )?
                            .execute(params![id, new_rel_path, new_file_name, actual_size, mtime_ms, now])?;

                            let old_dir_key = old_rel_path
                                .replace('\\', "/")
                                .rsplit_once('/')
                                .map(|(dir, _)| format!("/{dir}"))
                                .unwrap_or_default();
                            let new_dir_key = if dir_segs.is_empty() {
                                String::new()
                            } else {
                                format!("/{}", dir_segs.join("/"))
                            };
                            if !old_dir_key.eq_ignore_ascii_case(&new_dir_key) {
                                if let Some(old_fid) = resolve_folder_id_by_rel_path(
                                    &tx,
                                    &old_dir_key,
                                    &folder_id_by_rel,
                                    &folder_by_parent_name,
                                ) {
                                    let _ = tx.execute(
                                        "DELETE FROM asset_folders WHERE asset_id = ?1 AND folder_id = ?2",
                                        params![id, old_fid],
                                    );
                                }
                                if let Some(new_fid) = folder_id_by_rel.get(&new_dir_key) {
                                    let _ = tx.execute(
                                        "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at)
                                         VALUES (?1, ?2, ?3)",
                                        params![id, new_fid, now],
                                    );
                                }
                            }
                            let _ = crate::db::fts::refresh_for_assets(&tx, std::slice::from_ref(id));
                            stats.assets_relocated += 1;
                        }
                        PreparedAction::Update {
                            id,
                            actual_size,
                            hash,
                            meta,
                            palette,
                            phash,
                            parsed_meta,
                            mtime_ms,
                            resurrect_trashed,
                        } => {
                            if *resurrect_trashed {
                                tx.prepare_cached(
                                    "UPDATE assets
                                     SET file_size = ?2, file_hash = ?3, phash = COALESCE(?4, phash),
                                         natural_width = ?5, natural_height = ?6,
                                         aspect_ratio = ?7, color_mode = ?8, bit_depth = ?9,
                                         icc_profile = ?10, hdr_type = ?11, mtime_ms = ?12,
                                         is_offline = 0, is_trashed = 0, trashed_at = NULL, updated_at = ?13
                                     WHERE id = ?1",
                                )?
                                .execute(params![
                                    id,
                                    actual_size,
                                    hash,
                                    phash,
                                    i64::from(meta.width),
                                    i64::from(meta.height),
                                    meta.aspect_ratio(),
                                    meta.color_mode,
                                    i64::from(meta.bit_depth),
                                    meta.icc_profile,
                                    meta.hdr_type,
                                    mtime_ms,
                                    now,
                                ])?;
                                crate::vector::index::invalidate_conn(&tx);
                                stats.assets_restored += 1;
                            } else {
                                tx.prepare_cached(
                                    "UPDATE assets
                                     SET file_size = ?2, file_hash = ?3, phash = COALESCE(?4, phash),
                                         natural_width = ?5, natural_height = ?6,
                                         aspect_ratio = ?7, color_mode = ?8, bit_depth = ?9,
                                         icc_profile = ?10, hdr_type = ?11, mtime_ms = ?12,
                                         is_offline = 0, updated_at = ?13
                                     WHERE id = ?1",
                                )?
                                .execute(params![
                                    id,
                                    actual_size,
                                    hash,
                                    phash,
                                    i64::from(meta.width),
                                    i64::from(meta.height),
                                    meta.aspect_ratio(),
                                    meta.color_mode,
                                    i64::from(meta.bit_depth),
                                    meta.icc_profile,
                                    meta.hdr_type,
                                    mtime_ms,
                                    now,
                                ])?;
                                stats.assets_updated += 1;
                            }
                            if !palette.is_empty() {
                                let _ = crate::media::palette::store(&tx, id, palette);
                            }
                            if let Some(pm) = parsed_meta {
                                let _ = ingest_meta::persist_parsed_metadata(&tx, pm, true);
                            } else if *resurrect_trashed {
                                let _ = crate::db::fts::refresh_for_assets(&tx, std::slice::from_ref(id));
                            }
                            stats.updated_asset_ids.push(id.clone());
                        }
                        PreparedAction::Insert {
                            rel_key,
                            rel_path,
                            dir_segs,
                            file_name,
                            stored_ext,
                            asset_id,
                            actual_size,
                            hash,
                            meta,
                            palette,
                            phash,
                            parsed_meta,
                            mtime_ms,
                        } => {
                            let folder_id = (!dir_segs.is_empty())
                                .then(|| folder_id_by_rel.get(&format!("/{}", dir_segs.join("/"))).cloned())
                                .flatten();
                            let (fts_ocr, fts_prompt) = match parsed_meta.as_ref() {
                                Some(pm) => (pm.ai.ocr_text.as_str(), pm.ai.positive_prompt.as_str()),
                                None => ("", ""),
                            };
                            let (inserted, _) = insert_asset_bundle(
                                &tx,
                                &AssetBundle {
                                    id: asset_id,
                                    root_id,
                                    rel_path,
                                    file_name,
                                    ext: stored_ext,
                                    file_size: *actual_size,
                                    file_hash: hash,
                                    phash: *phash,
                                    width: i64::from(meta.width),
                                    height: i64::from(meta.height),
                                    aspect_ratio: meta.aspect_ratio(),
                                    color_mode: &meta.color_mode,
                                    bit_depth: i64::from(meta.bit_depth),
                                    icc_profile: meta.icc_profile.as_deref(),
                                    hdr_type: &meta.hdr_type,
                                    rating: 0,
                                    note: "",
                                    source_url: "",
                                    mtime_ms: *mtime_ms,
                                    now_ms: now,
                                    folder_ids: folder_id.as_slice(),
                                    palette,
                                    fts: FtsPayload::Raw {
                                        file_name,
                                        note: "",
                                        tags: "",
                                        ocr: fts_ocr,
                                        ai_prompt: fts_prompt,
                                    },
                                    ignore_conflict: true,
                                    best_effort_extras: true,
                                },
                            )?;
                            if inserted {
                                if let Some(pm) = parsed_meta {
                                    let _ = ingest_meta::persist_parsed_metadata(&tx, pm, false);
                                }
                                existing_assets.insert(
                                    rel_key.clone(),
                                    ExistingAssetEntry {
                                        id: asset_id.clone(),
                                        rel_path: rel_path.clone(),
                                        file_size: *actual_size,
                                        mtime_ms: *mtime_ms,
                                        file_hash: hash.clone(),
                                        is_offline: false,
                                        is_trashed: false,
                                    },
                                );
                                stats.assets_added += 1;
                            }
                        }
                    }
                }
                tx.commit()?;
                Ok(())
            })?;
        }

        processed_files += chunk.len();
        let should_emit_first = !first_batch_emitted && stats.assets_added > 0;
        if let Some(cb) = opts.progress {
            if should_emit_first || last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
                if should_emit_first {
                    first_batch_emitted = true;
                }
                let name = chunk
                    .last()
                    .and_then(|f| f.abs_path.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                cb(&DiskScanProgress {
                    total: total_files,
                    done: processed_files,
                    created: stats.assets_added as usize,
                    folders_ready,
                    current_file: name,
                });
                last_emit = Instant::now();
            }
        }
        if chunk_cancelled || is_cancelled(cancel_ref) {
            stats.cancelled = true;
            break;
        }
    }

    // 阶段 3c & 3d：仅在未取消且根目录守卫依然完好时，执行离线标记与外部已删空目录清理
    if !stats.cancelled && verify_root_guard(root_path, &opts.mode) {
        let offline_ids: Vec<String> = existing_assets
            .iter()
            .filter(|(rel_key, e)| {
                !e.is_offline
                    && !e.is_trashed
                    && !seen_rel_keys.contains(*rel_key)
                    && !claimed_relocated_keys.contains(*rel_key)
                    && !failed_dir_prefixes.iter().any(|p| rel_key.starts_with(p.as_str()))
                    && !is_skipped_unchanged(rel_key.as_str())
            })
            .map(|(_, e)| e.id.clone())
            .collect();
        if !offline_ids.is_empty() {
            db.with_rw(|conn| {
                let tx = conn.transaction()?;
                {
                    let mut upd = tx.prepare_cached(
                        "UPDATE assets SET is_offline = 1, updated_at = ?2 WHERE id = ?1",
                    )?;
                    for aid in &offline_ids {
                        upd.execute(params![aid, now])?;
                        stats.assets_marked_offline += 1;
                    }
                }
                tx.commit()?;
                Ok(())
            })?;
        }

        // 清理磁盘已不存在且无在线/引用素材且无挂靠画板的空文件夹（由深到浅）：
        // `walk_dir_tree` 始终枚举全部子目录（仅跳过未变目录的直属文件 stat），与 `skipped_unchanged_prefixes` 解耦。
        if failed_dir_prefixes.is_empty() {
            let seen_dir_keys: HashSet<String> = discovered_dirs
                .iter()
                .map(|segs| normalize_rel_key(&segs.join("/")))
                .collect();
            stats.folders_removed = cleanup_deleted_empty_folders(db, root_path, &seen_dir_keys)?;
        }

        // 更新目录 mtime 缓存供下次低频扫盘跳过未变动子树
        if let Some(cache) = opts.dir_mtime_cache.as_deref_mut() {
            *cache = next_dir_mtimes;
        }
    }

    if let Some(cb) = opts.progress {
        cb(&DiskScanProgress {
            total: total_files,
            done: total_files,
            created: stats.assets_added as usize,
            folders_ready,
            current_file: String::new(),
        });
    }
    stats.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(stats)
}

fn probe_modified_file(
    path: &Path,
    known_size: u64,
    ext: &str,
    asset_id: &str,
    ingest_mode: DiskScanIngestMode,
) -> Option<ProbedFile> {
    match ingest_mode {
        DiskScanIngestMode::Full => read_and_probe(path, known_size, ext, asset_id),
        DiskScanIngestMode::FastHeaderOnly | DiskScanIngestMode::FastSkeletonOnly => {
            let (actual_size, hash, meta) = stream_hash_and_probe_header(path)?;
            Some(ProbedFile {
                actual_size,
                hash,
                meta,
                palette: Vec::new(),
                phash: None,
                parsed_meta: None,
            })
        }
    }
}

fn probe_new_file(
    path: &Path,
    known_size: u64,
    ext: &str,
    asset_id: &str,
    ingest_mode: DiskScanIngestMode,
    may_relocate: bool,
) -> Option<ProbedFile> {
    if may_relocate && ingest_mode != DiskScanIngestMode::Full {
        let (actual_size, hash, meta) = stream_hash_and_probe_header(path)?;
        return Some(ProbedFile {
            actual_size,
            hash,
            meta,
            palette: Vec::new(),
            phash: None,
            parsed_meta: None,
        });
    }
    match ingest_mode {
        DiskScanIngestMode::Full => read_and_probe(path, known_size, ext, asset_id),
        DiskScanIngestMode::FastHeaderOnly => {
            let meta = probe_header_meta_fast(path)?;
            Some(ProbedFile {
                actual_size: known_size as i64,
                hash: String::new(),
                meta,
                palette: Vec::new(),
                phash: None,
                parsed_meta: None,
            })
        }
        DiskScanIngestMode::FastSkeletonOnly => {
            let fmt = format_from_ext(ext)?;
            Some(ProbedFile {
                actual_size: known_size as i64,
                hash: String::new(),
                meta: MediaMetadata {
                    hash: String::new(),
                    format: fmt,
                    width: 0,
                    height: 0,
                    color_mode: "RGB".to_string(),
                    bit_depth: 8,
                    hdr_type: "none".to_string(),
                    icc_profile: None,
                },
                palette: Vec::new(),
                phash: None,
                parsed_meta: None,
            })
        }
    }
}

/// 清理磁盘目录已不存在、且没有任何非回收站素材引用/子目录/挂靠画板的空文件夹。
fn cleanup_deleted_empty_folders(
    db: &mut impl DbAccess,
    root_path: &Path,
    seen_dir_keys: &HashSet<String>,
) -> MiaoResult<u32> {
    let candidates: Vec<(String, PathBuf)> = db.with_ro(|conn| {
        let mut stmt = conn.prepare_cached("SELECT id, parent_id, name, path FROM folders")?;
        let mut rows: Vec<(String, Option<String>, String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<_, _>>()?;
        // 深度降序（子文件夹优先于父文件夹）
        rows.sort_by_key(|r| std::cmp::Reverse(r.3.matches('/').count()));
        let mut out = Vec::new();
        for (fid, _, _, _) in rows {
            if let Ok(disk_dir) = crate::db::indexed_fs::folder_disk_dir(conn, root_path, Some(&fid)) {
                out.push((fid, disk_dir));
            }
        }
        Ok(out)
    })?;

    // 在锁外检查目录是否存在于磁盘（本轮遍历已发现的目录直接跳过额外 stat）
    let missing_ids: Vec<String> = candidates
        .into_iter()
        .filter(|(_, p)| {
            let rel_key = p
                .strip_prefix(root_path)
                .ok()
                .map(|r| normalize_rel_key(&r.to_string_lossy()))
                .unwrap_or_default();
            if !rel_key.is_empty() && seen_dir_keys.contains(&rel_key) {
                return false;
            }
            !p.is_dir()
        })
        .map(|(id, _)| id)
        .collect();
    if missing_ids.is_empty() {
        return Ok(0);
    }

    db.with_rw(|conn| {
        let tx = conn.transaction()?;
        let mut removed = 0u32;
        for fid in &missing_ids {
            let child_cnt: i64 = tx
                .prepare_cached("SELECT COUNT(*) FROM folders WHERE parent_id = ?1")?
                .query_row([fid], |r| r.get(0))
                .unwrap_or(1);
            if child_cnt > 0 {
                continue;
            }
            let asset_cnt: i64 = tx
                .prepare_cached(
                    "SELECT COUNT(*) FROM asset_folders af
                     JOIN assets a ON a.id = af.asset_id
                     WHERE af.folder_id = ?1 AND a.is_trashed = 0",
                )?
                .query_row([fid], |r| r.get(0))
                .unwrap_or(1);
            if asset_cnt > 0 {
                continue;
            }
            let board_cnt: i64 = tx
                .prepare_cached("SELECT COUNT(*) FROM boards WHERE folder_id = ?1")?
                .query_row([fid], |r| r.get(0))
                .unwrap_or(1);
            if board_cnt > 0 {
                continue;
            }
            if tx.execute("DELETE FROM folders WHERE id = ?1", [fid])? > 0 {
                removed += 1;
            }
        }
        tx.commit()?;
        Ok(removed)
    })
}

/// 从已截取的文件首部切片（最高 64 KB）轻量探测格式、宽高与色彩/HDR 元信息（零额外磁盘打开，供单遍流式复制与快速入库共用）。
pub(crate) fn probe_header_from_slice(
    path: &Path,
    header: &[u8],
    known_hash: &str,
) -> Option<MediaMetadata> {
    if header.is_empty() {
        return None;
    }
    let probe_slice = &header[..header.len().min(MAGIC_PROBE_LEN)];
    let fmt = crate::media::format::detect_format(path, probe_slice).ok()?;
    if fmt == ImageFormat::Video {
        let probe_opt = crate::media::video::probe_video(path).ok();
        let (width, height) = probe_opt
            .as_ref()
            .filter(|p| p.width > 0 && p.height > 0)
            .map(|p| (p.width, p.height))
            .unwrap_or((0, 0));
        let (color_mode, bit_depth, hdr_type) = match probe_opt.as_ref() {
            Some(p) => (
                if p.is_hdr() { "HDR".to_string() } else { "RGB".to_string() },
                p.inferred_bit_depth(),
                p.hdr_type_str().to_string(),
            ),
            None => ("RGB".to_string(), 8, "none".to_string()),
        };
        return Some(MediaMetadata {
            hash: known_hash.to_string(),
            format: fmt,
            width,
            height,
            color_mode,
            bit_depth,
            hdr_type,
            icc_profile: None,
        });
    }
    let (width, height) = probe_dimensions_lightweight(path, fmt, header).unwrap_or((0, 0));
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let hdr_meta = crate::media::hdr::probe_hdr_metadata(fmt, &ext, header);
    let (color_mode, bit_depth, hdr_type, icc_profile) =
        crate::media::router::color_meta(fmt, header, hdr_meta.as_ref());
    Some(MediaMetadata {
        hash: known_hash.to_string(),
        format: fmt,
        width,
        height,
        color_mode,
        bit_depth,
        hdr_type,
        icc_profile,
    })
}

/// 仅读取文件首部（最高 64 KB）轻量探测格式、宽高与色彩/HDR 元信息（用于已校验完哈希的大文件或快速索引入库，零整文件读盘）。
pub(crate) fn probe_header_meta_only(path: &Path, known_hash: &str) -> Option<MediaMetadata> {
    let mut file = File::open(path).ok()?;
    let mut header =
        Vec::with_capacity(crate::media::mem_budget::HEADER_PRECHECK_BYTES.min(8192));
    (&mut file)
        .take(crate::media::mem_budget::HEADER_PRECHECK_BYTES as u64)
        .read_to_end(&mut header)
        .ok()?;
    probe_header_from_slice(path, &header, known_hash)
}

/// 快速索引专用：仅读前 64 KB 探测格式、宽高与色彩/HDR，`file_hash` 留空由后台单遍富化补齐。
pub(crate) fn probe_header_meta_fast(path: &Path) -> Option<MediaMetadata> {
    probe_header_meta_only(path, "")
}

/// 64 KB 流式哈希 + 文件头轻探测（绝不整文件读入百 MB PSD/PSB/TIFF/RAW）。
pub(crate) fn stream_hash_and_probe_header(path: &Path) -> Option<(i64, String, MediaMetadata)> {
    let (hash, file_size, header) = crate::media::cache::content_hash_file(
        path,
        crate::media::mem_budget::HEADER_PRECHECK_BYTES,
    )
    .ok()?;
    if file_size == 0 || header.is_empty() {
        return None;
    }
    let meta = probe_header_from_slice(path, &header, &hash)?;
    Some((file_size as i64, hash, meta))
}

fn probe_dimensions_lightweight(path: &Path, fmt: ImageFormat, header: &[u8]) -> Option<(u32, u32)> {
    if let Some(dims) = crate::media::decode::probe_fast_dimensions(fmt, header)
        .filter(|&(w, h)| w > 0 && h > 0)
    {
        return Some(dims);
    }
    match fmt {
        ImageFormat::Video => crate::media::video::probe_video(path)
            .ok()
            .filter(|p| p.width > 0 && p.height > 0)
            .map(|p| (p.width, p.height)),
        ImageFormat::PsdRgb8 => crate::media::psd::header::parse_header_bytes(header)
            .ok()
            .filter(|h| h.width > 0 && h.height > 0)
            .map(|h| (h.width, h.height)),
        ImageFormat::Tiff => {
            let file = File::open(path).ok()?;
            let mut dec = tiff::decoder::Decoder::new(BufReader::new(file)).ok()?;
            let (w, h) = dec.dimensions().ok()?;
            if w == 0 || h == 0 {
                return None;
            }
            if matches!(
                crate::media::decode::extract_exif_orientation(ImageFormat::Tiff, header),
                5..=8
            ) {
                Some((h, w))
            } else {
                Some((w, h))
            }
        }
        _ => {
            let pre = crate::media::mem_budget::precheck_image_header_bytes(fmt, header);
            (pre.width > 0 && pre.height > 0).then_some((pre.width, pre.height))
        }
    }
}

fn read_and_probe(path: &Path, known_size: u64, ext: &str, asset_id: &str) -> Option<ProbedFile> {
    let is_video = matches!(format_from_ext(ext), Some(ImageFormat::Video));
    let is_heavy = matches!(
        format_from_ext(ext),
        Some(ImageFormat::PsdRgb8 | ImageFormat::Tiff | ImageFormat::CameraRaw | ImageFormat::Exr)
    );
    let threshold = if is_heavy { MAX_HEAVY_READ_BYTES } else { MAX_FULL_READ_BYTES };
    if is_video || known_size > threshold {
        let (actual_size, hash, meta) = stream_hash_and_probe_header(path)?;
        let stored = stored_ext(meta.format, ext);
        let parsed_meta = ingest_meta::inspect_file_metadata(asset_id, path, &stored, &hash);
        return Some(ProbedFile {
            actual_size,
            hash,
            meta,
            palette: Vec::new(),
            phash: None,
            parsed_meta,
        });
    }
    let bytes = fs::read(path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let hash = blake3::hash(&bytes).to_hex().to_string();
    let analyzed = Router::analyze_for_import(path, &bytes, Some(hash.clone())).ok()?;
    let stored = stored_ext(analyzed.meta.format, ext);
    let parsed_meta = ingest_meta::inspect_bytes_metadata(asset_id, &bytes, &stored, &hash);
    Some(ProbedFile {
        actual_size: bytes.len() as i64,
        hash,
        meta: analyzed.meta,
        palette: analyzed.palette,
        phash: analyzed.phash,
        parsed_meta,
    })
}

type FolderParentMap = HashMap<(Option<String>, String), (String, String)>;

fn load_folder_parent_map(conn: &Connection) -> MiaoResult<FolderParentMap> {
    let mut stmt = conn.prepare_cached("SELECT id, parent_id, name, path FROM folders")?;
    let rows = stmt
        .query_map([], |r| {
            let name: String = r.get(2)?;
            Ok(((r.get(1)?, normalize_rel_key(&name)), (r.get(0)?, r.get(3)?)))
        })?
        .collect::<Result<FolderParentMap, _>>()?;
    Ok(rows)
}

fn load_existing_assets_map(
    conn: &Connection,
    root_id: &str,
) -> MiaoResult<HashMap<String, ExistingAssetEntry>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, rel_path, file_size, mtime_ms, file_hash, is_offline, is_trashed
         FROM assets WHERE root_id = ?1",
    )?;
    let rows = stmt
        .query_map(params![root_id], |r| {
            let rel: String = r.get(1)?;
            Ok((
                normalize_rel_key(&rel),
                ExistingAssetEntry {
                    id: r.get(0)?,
                    rel_path: rel,
                    file_size: r.get(2)?,
                    mtime_ms: r.get(3)?,
                    file_hash: r.get(4)?,
                    is_offline: r.get::<_, i64>(5)? != 0,
                    is_trashed: r.get::<_, i64>(6)? != 0,
                },
            ))
        })?
        .collect::<Result<HashMap<_, _>, _>>()?;
    Ok(rows)
}

fn load_ignored_rel_keys(conn: &Connection, root_id: &str) -> MiaoResult<HashSet<String>> {
    let has_table = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'indexed_ignored_paths' LIMIT 1",
            [],
            |_| Ok(true),
        )
        .unwrap_or(false);
    if !has_table {
        return Ok(HashSet::new());
    }
    let mut stmt = conn.prepare_cached(
        "SELECT rel_key FROM indexed_ignored_paths WHERE root_id = ?1",
    )?;
    let rows = stmt
        .query_map([root_id], |r| r.get::<_, String>(0))?
        .collect::<Result<HashSet<_>, _>>()?;
    Ok(rows)
}

fn resolve_folder_id_by_rel_path(
    _tx: &Connection,
    rel_dir_with_leading_slash: &str,
    folder_id_by_rel: &HashMap<String, String>,
    folder_by_parent_name: &FolderParentMap,
) -> Option<String> {
    if rel_dir_with_leading_slash.is_empty() || rel_dir_with_leading_slash == "/" {
        return None;
    }
    if let Some(id) = folder_id_by_rel.get(rel_dir_with_leading_slash) {
        return Some(id.clone());
    }
    let mut cur_parent: Option<String> = None;
    for seg in rel_dir_with_leading_slash.trim_matches('/').split('/') {
        if seg.is_empty() {
            continue;
        }
        let (id, _) = folder_by_parent_name.get(&(cur_parent.clone(), normalize_rel_key(seg)))?;
        cur_parent = Some(id.clone());
    }
    cur_parent
}

fn ensure_folders_in_tx(
    tx: &Connection,
    discovered_dirs: &[Vec<String>],
    mode: &DiskScanMode,
    now: i64,
    folder_by_parent_name: &mut FolderParentMap,
    folder_id_by_rel: &mut HashMap<String, String>,
    stats: &mut DiskScanStats,
) -> MiaoResult<()> {
    for segs in discovered_dirs {
        let mut cur_parent: Option<String> = None;
        let mut cur_parent_mat_path = String::from("/");
        let mut cur_rel_key = String::new();
        for seg in segs {
            cur_rel_key.push('/');
            cur_rel_key.push_str(seg);
            let lookup_key = (cur_parent.clone(), normalize_rel_key(seg));
            if let Some((existing_id, existing_path)) = folder_by_parent_name.get(&lookup_key) {
                let mat = if existing_path.ends_with('/') {
                    existing_path.clone()
                } else {
                    format!("{existing_path}/")
                };
                folder_id_by_rel.insert(cur_rel_key.clone(), existing_id.clone());
                cur_parent = Some(existing_id.clone());
                cur_parent_mat_path = mat;
                continue;
            }

            let fid = match mode {
                DiskScanMode::NasShared { nas_library_id } => {
                    let mut cand = deterministic_id(nas_library_id, "nasf", &cur_rel_key);
                    let target_norm = normalize_rel_key(seg);
                    for salt in 1..=64u32 {
                        let clash: Option<(Option<String>, String)> = tx
                            .prepare_cached("SELECT parent_id, name FROM folders WHERE id = ?1")?
                            .query_row(params![&cand], |r| Ok((r.get(0)?, r.get(1)?)))
                            .optional()?;
                        match clash {
                            None => break,
                            Some((p, n)) if p == cur_parent && normalize_rel_key(&n) == target_norm => {
                                break;
                            }
                            Some(_) => {
                                let salted = format!("{cur_rel_key}#c{salt}");
                                cand = deterministic_id(nas_library_id, "nasf", &salted);
                            }
                        }
                    }
                    cand
                }
                DiskScanMode::LocalIndexed => crate::db::ids::new_id(),
            };

            let mat_path = format!("{cur_parent_mat_path}{fid}/");
            let last_sort: Option<String> = tx
                .query_row(
                    "SELECT MAX(sort_order) FROM folders WHERE parent_id IS ?1",
                    params![cur_parent],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten();
            let sort_order = crate::db::fractional::between(last_sort.as_deref(), None)
                .unwrap_or_else(|_| "V".to_string());
            let inserted = tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO folders
                       (id, parent_id, name, path, sort_order, color, icon, created_at, updated_at, hlc_ts)
                     VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, ?6, ?6, '')",
                )?
                .execute(params![fid, cur_parent, seg, mat_path, sort_order, now])?;
            let (actual_id, actual_path) = if inserted > 0 {
                stats.folders_added += 1;
                (fid, mat_path)
            } else {
                tx.prepare_cached("SELECT id, path FROM folders WHERE id = ?1 OR path = ?2 LIMIT 1")?
                    .query_row(params![&fid, &mat_path], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })
                    .optional()?
                    .unwrap_or((fid, mat_path))
            };
            let actual_mat = if actual_path.ends_with('/') {
                actual_path
            } else {
                format!("{actual_path}/")
            };
            folder_by_parent_name.insert(lookup_key, (actual_id.clone(), actual_mat.clone()));
            folder_id_by_rel.insert(cur_rel_key.clone(), actual_id.clone());
            cur_parent = Some(actual_id);
            cur_parent_mat_path = actual_mat;
        }
    }
    Ok(())
}

struct WalkState<'a> {
    root: &'a Path,
    cancel: Option<&'a CancelToken>,
    prev_dir_mtimes: Option<&'a HashMap<String, i64>>,
    next_dir_mtimes: HashMap<String, i64>,
    discovered_dirs: Vec<Vec<String>>,
    discovered_files: Vec<DiscoveredFile>,
    failed_dir_prefixes: Vec<String>,
    /// 所有 `mtime` 未变且跳过了直属文件 `stat` 的目录键（不论是否包含子目录，按精确直属父目录匹配保活）。
    skipped_unchanged_direct_dirs: HashSet<String>,
    /// 叶子目录（`!has_child_dir`）且 `mtime` 未变的前缀列表。
    skipped_unchanged_prefixes: Vec<String>,
    root_read_failed: bool,
}

fn walk_dir_tree(state: &mut WalkState<'_>, dir: &Path, segs: &mut Vec<String>, depth: usize) {
    if depth > MAX_SCAN_DEPTH || is_cancelled(state.cancel) {
        return;
    }

    let dir_rel_key = if segs.is_empty() {
        String::new()
    } else {
        normalize_rel_key(&segs.join("/"))
    };
    let dir_mtime = fs::metadata(dir).ok().map(|m| file_mtime_ms(&m)).unwrap_or(0);
    if dir_mtime > 0 {
        state.next_dir_mtimes.insert(dir_rel_key.clone(), dir_mtime);
    }

    // 目录 mtime 缓存快路径（仅在调用方启用 dir_mtime_cache 且本目录非根目录时允许检查）：
    // 注意：由于目录内子目录增删不一定改变祖先目录 mtime，仍需枚举本层条目并递归全部子目录，
    // 仅对未变目录跳过其直属文件的 metadata stat，并无条件登记到 `skipped_unchanged_direct_dirs`。
    let dir_unchanged = state
        .prev_dir_mtimes
        .and_then(|m| m.get(&dir_rel_key).copied())
        .is_some_and(|prev| prev > 0 && prev == dir_mtime);

    let Ok(entries) = fs::read_dir(dir) else {
        if segs.is_empty() {
            state.root_read_failed = true;
        } else {
            state.failed_dir_prefixes.push(format!("{dir_rel_key}/"));
        }
        return;
    };

    let mut items: Vec<_> = entries.filter_map(Result::ok).collect();
    items.sort_by_key(|e| e.file_name());

    let mut has_child_dir = false;
    for entry in items {
        if is_cancelled(state.cancel) {
            return;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            if should_skip_dir_name(&name) {
                continue;
            }
            has_child_dir = true;
            segs.push(name);
            state.discovered_dirs.push(segs.clone());
            walk_dir_tree(state, &path, segs, depth + 1);
            segs.pop();
        } else if ft.is_file() && !should_skip_file_name(&name) {
            if dir_unchanged && !dir_rel_key.is_empty() {
                continue;
            }
            let Some(ext) = path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .filter(|e| !e.is_empty() && format_from_ext(e).is_some())
            else {
                continue;
            };
            let Ok(meta) = entry.metadata() else { continue };
            if meta.len() == 0 {
                continue;
            }
            let rel = path
                .strip_prefix(state.root)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or(name);
            state.discovered_files.push(DiscoveredFile {
                abs_path: path,
                rel_path: rel,
                dir_segs: segs.clone(),
                ext,
                file_size: meta.len(),
                mtime_ms: file_mtime_ms(&meta),
            });
        }
    }

    if dir_unchanged && !dir_rel_key.is_empty() {
        state.skipped_unchanged_direct_dirs.insert(dir_rel_key.clone());
        if !has_child_dir {
            state.skipped_unchanged_prefixes.push(format!("{dir_rel_key}/"));
        }
    }
}
