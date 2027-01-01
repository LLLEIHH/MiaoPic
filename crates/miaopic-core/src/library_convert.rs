//! 外部素材库转换引擎（Eagle / Billfish → MiaoPic 托管库 / 索引库）。
//!
//! 设计目标：
//! - 100% 保留源库完整多级文件夹层级、顺序、图标与颜色；
//! - 100% 保留「一张图同时归属多个文件夹」的 N:M 引用关系（Eagle）以及标签分组/颜色、评分、备注/批注、来源 URL 与主色调色卡（Eagle / Billfish）：
//!   - 转换为 **托管库（Managed）**：图片单遍流式拷贝至 `<目标库>/images/<h0:2>/<hash>.<ext>`，
//!     `assets` 单行 + `asset_folders` 多行，零磁盘冗余；
//!   - 转换为 **索引库（LocalIndexed）**：按原库层级在磁盘物化真实目录树，每张图片仅在其主归属文件夹
//!     （未分类则位于库根目录）保存 1 份实体文件，同时在 `asset_folders` 完整写入全部归属文件夹引用，
//!     且记录目标副本真实 `mtime_ms`，确保后续索引扫盘零冗余重扫、完整保留多文件夹引用。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, UNIX_EPOCH};

use parking_lot::Mutex;
use rayon::prelude::*;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::billfish::{
    inspect_billfish_library, load_billfish_library, looks_like_billfish_dir,
    resolve_billfish_library, BillfishFolder, BillfishItem,
};
use crate::db::indexed_fs::{self, LibraryKind};
use crate::db::migrate::now_ms;
use crate::db::roots::{self, NewLibraryRoot, RootMode};
use crate::db::util::with_savepoint;
use crate::db::Db;
use crate::eagle::parse::{EagleFolder, EagleItem, EaglePalette};
use crate::eagle::parse_scan::{parse_root_and_list_info_dirs, scan_single_info_dir};
use crate::error::{MiaoError, MiaoResult};
use crate::import::bundle::{eagle_palettes_to_colors, insert_asset_bundle, normalize_dims, AssetBundle, FtsPayload};
use crate::import::copy::{
    finalize_staged_in_library, managed_path, sanitize_ext, stage_file_in_library_single_pass,
};
use crate::import::ensure_images_dir;
use crate::media::mem_budget::HEADER_PRECHECK_BYTES;
use crate::media::PaletteColor;
use crate::sync::disk_scan::{probe_header_from_slice, should_skip_dir_name};

const CONVERT_BATCH_SIZE: usize = 200;

/// 可识别的外部素材库格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExternalLibraryFormat {
    Eagle,
    Billfish,
}

impl ExternalLibraryFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Eagle => "eagle",
            Self::Billfish => "billfish",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Eagle => "Eagle",
            Self::Billfish => "Billfish",
        }
    }
}

/// 转换目标的 MiaoPic 素材库模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetLibraryKind {
    Managed,
    Indexed,
}

impl TargetLibraryKind {
    pub fn parse(raw: &str) -> MiaoResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "managed" | "托管" | "托管库" => Ok(Self::Managed),
            "indexed" | "local_indexed" | "索引" | "索引库" => Ok(Self::Indexed),
            other => Err(MiaoError::InvalidArgs(format!(
                "不支持的目标素材库类型: {other:?}（仅支持 managed 托管库 或 indexed 索引库）"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Managed => "managed",
            Self::Indexed => "indexed",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Managed => "托管库",
            Self::Indexed => "索引库",
        }
    }
}

/// 外部素材库只读预检结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalLibraryInspection {
    pub format: ExternalLibraryFormat,
    pub supported: bool,
    pub library_name: String,
    pub folder_count: usize,
    pub estimated_item_count: usize,
    pub app_version: String,
    pub message: String,
}

/// 素材库转换配置。
#[derive(Debug, Clone)]
pub struct LibraryConvertOptions {
    pub source_dir: PathBuf,
    pub target_kind: TargetLibraryKind,
    pub output_parent_dir: PathBuf,
    pub library_name: Option<String>,
    pub include_deleted: bool,
}

/// 素材库转换完成统计报告。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryConvertOutcome {
    pub source_format: String,
    pub target_kind: String,
    pub library_name: String,
    pub output_dir: String,
    pub output_db_path: String,
    pub root_id: String,
    pub folders_created: usize,
    pub assets_converted: usize,
    pub multi_folder_assets: usize,
    pub multi_folder_links: usize,
    pub orphan_assets: usize,
    pub tags_created: usize,
    pub colors_created: usize,
    pub assets_skipped_deleted: usize,
    pub assets_skipped_invalid: usize,
    pub elapsed_ms: u64,
}

/// 转换进度回调：`(percent_0_to_100, message)`。
pub type ConvertProgressFn<'a> = &'a dyn Fn(Option<f64>, String);

/// 快速识别外部素材库类型并读取基础统计（不复制任何文件、不创建数据库）。
pub fn inspect_external_library(source_dir: &Path) -> MiaoResult<ExternalLibraryInspection> {
    if !source_dir.is_dir() {
        return Err(MiaoError::AssetNotFound(format!(
            "所选素材库目录不存在：{}",
            source_dir.display()
        )));
    }

    // 1. 检测 Eagle 素材库（metadata.json + images/）
    if source_dir.join("metadata.json").is_file() && source_dir.join("images").is_dir() {
        let (folders, app_version, info_dirs) = parse_root_and_list_info_dirs(source_dir)?;
        let library_name = derive_default_library_name(source_dir);
        return Ok(ExternalLibraryInspection {
            format: ExternalLibraryFormat::Eagle,
            supported: true,
            library_name,
            folder_count: folders.len(),
            estimated_item_count: info_dirs.len(),
            app_version,
            message: format!(
                "已识别 Eagle 素材库：{} 个文件夹，约 {} 项素材",
                folders.len(),
                info_dirs.len()
            ),
        });
    }

    // 2. 检测 Billfish 素材库（.bf/billfish.db 或 billfish.db）
    if looks_like_billfish_dir(source_dir) {
        let info = inspect_billfish_library(source_dir)?;
        let recycle_note = if info.recycled_item_count > 0 {
            format!("（另含 {} 项回收站素材默认跳过）", info.recycled_item_count)
        } else {
            String::new()
        };
        return Ok(ExternalLibraryInspection {
            format: ExternalLibraryFormat::Billfish,
            supported: true,
            library_name: info.library_name,
            folder_count: info.folder_count,
            estimated_item_count: info.active_item_count,
            app_version: info.app_version,
            message: format!(
                "已识别 Billfish 素材库：{} 个文件夹，约 {} 项素材{}",
                info.folder_count, info.active_item_count, recycle_note
            ),
        });
    }

    Err(MiaoError::InvalidArgs(format!(
        "无法识别所选目录为 Eagle 或 Billfish 素材库（{} 下未找到 Eagle 的 metadata.json + images 目录，也未找到 Billfish 的 .bf/billfish.db）",
        source_dir.display()
    )))
}

/// 将外部素材库（Eagle / Billfish）转换为全新的 MiaoPic 托管库或索引库。
pub fn convert_external_library(
    opts: &LibraryConvertOptions,
    cancel: Option<&AtomicBool>,
    progress: Option<ConvertProgressFn<'_>>,
) -> MiaoResult<LibraryConvertOutcome> {
    let started = Instant::now();
    check_cancelled(cancel)?;

    let inspection = inspect_external_library(&opts.source_dir)?;
    if !inspection.supported {
        return Err(MiaoError::InvalidArgs(inspection.message));
    }

    let raw_name = opts
        .library_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&inspection.library_name);
    let library_name = indexed_fs::sanitize_name_component(raw_name, "转换素材库");

    if opts.output_parent_dir.as_os_str().is_empty() {
        return Err(MiaoError::InvalidArgs("请先选择转换后的素材库保存路径".into()));
    }

    // 若用户直接选择了 Billfish 的 .bf 目录，重叠校验以真实素材库根目录为准
    let effective_source_root = match inspection.format {
        ExternalLibraryFormat::Billfish => resolve_billfish_library(&opts.source_dir)
            .map(|(root, _)| root)
            .unwrap_or_else(|| opts.source_dir.clone()),
        ExternalLibraryFormat::Eagle => opts.source_dir.clone(),
    };

    let output_dir =
        resolve_safe_output_dir(&effective_source_root, &opts.output_parent_dir, &library_name)?;
    fs::create_dir_all(&output_dir)
        .map_err(|e| MiaoError::IoPermission(format!("创建目标素材库目录失败: {e}")))?;

    if opts.target_kind == TargetLibraryKind::Managed {
        ensure_images_dir(&output_dir)?;
    }

    match inspection.format {
        ExternalLibraryFormat::Eagle => convert_eagle_library(
            &opts.source_dir,
            &output_dir,
            &library_name,
            opts.target_kind,
            opts.include_deleted,
            cancel,
            progress,
            started,
        ),
        ExternalLibraryFormat::Billfish => convert_billfish_library(
            &opts.source_dir,
            &output_dir,
            &library_name,
            opts.target_kind,
            opts.include_deleted,
            cancel,
            progress,
            started,
        ),
    }
}

fn derive_default_library_name(source_dir: &Path) -> String {
    let raw = source_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Eagle素材库".to_string());
    let stripped = strip_suffix_ci(raw.trim(), ".library")
        .or_else(|| strip_suffix_ci(raw.trim(), ".billfish"))
        .unwrap_or(raw.trim());
    let cleaned = indexed_fs::sanitize_name_component(stripped, "转换素材库");
    if cleaned.is_empty() {
        "转换素材库".to_string()
    } else {
        cleaned
    }
}

fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let split = s.len().checked_sub(suffix.len())?;
    if s.is_char_boundary(split) && s[split..].eq_ignore_ascii_case(suffix) {
        Some(&s[..split])
    } else {
        None
    }
}

fn normalize_cmp_path(p: &Path) -> String {
    let resolved = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = resolved.to_string_lossy().replace('\\', "/");
    let stripped = s.strip_prefix("//?/").unwrap_or(&s);
    stripped.trim_end_matches('/').to_lowercase()
}

fn paths_overlap(a: &Path, b: &Path) -> bool {
    let ka = normalize_cmp_path(a);
    let kb = normalize_cmp_path(b);
    if ka.is_empty() || kb.is_empty() {
        return false;
    }
    ka == kb || ka.starts_with(&format!("{kb}/")) || kb.starts_with(&format!("{ka}/"))
}

fn is_dir_empty(dir: &Path) -> bool {
    fs::read_dir(dir)
        .ok()
        .map(|mut rd| rd.next().is_none())
        .unwrap_or(false)
}

/// 计算不覆盖已有数据的安全目标素材库根目录，并拒绝与源库互为父子目录。
fn resolve_safe_output_dir(
    source_dir: &Path,
    output_parent_dir: &Path,
    library_name: &str,
) -> MiaoResult<PathBuf> {
    let parent_is_empty = output_parent_dir.is_dir() && is_dir_empty(output_parent_dir);
    let parent_matches_name = output_parent_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case(library_name));

    let chosen = if parent_is_empty && parent_matches_name {
        output_parent_dir.to_path_buf()
    } else {
        let direct = output_parent_dir.join(library_name);
        if !direct.exists() || (direct.is_dir() && is_dir_empty(&direct)) {
            direct
        } else {
            let mut picked = None;
            for idx in 2..10_000 {
                let cand = output_parent_dir.join(format!("{library_name} ({idx})"));
                if !cand.exists() || (cand.is_dir() && is_dir_empty(&cand)) {
                    picked = Some(cand);
                    break;
                }
            }
            picked.ok_or_else(|| {
                MiaoError::IoPermission(format!(
                    "无法在 {} 下分配可用的目标素材库目录名",
                    output_parent_dir.display()
                ))
            })?
        }
    };

    if paths_overlap(source_dir, &chosen) {
        return Err(MiaoError::InvalidArgs(
            "保存路径不能与源素材库相同，也不能位于源素材库目录内部或包含源素材库".into(),
        ));
    }

    Ok(chosen)
}

fn check_cancelled(cancel: Option<&AtomicBool>) -> MiaoResult<()> {
    if cancel.is_some_and(|t| t.load(Ordering::Relaxed)) {
        return Err(MiaoError::Cancelled("已中止素材库转换".into()));
    }
    Ok(())
}

fn report_progress(progress: Option<ConvertProgressFn<'_>>, pct: Option<f64>, msg: impl Into<String>) {
    if let Some(cb) = progress {
        cb(pct, msg.into());
    }
}

struct ConvertFolder {
    source_id: String,
    name: String,
    parent: Option<usize>,
    icon: Option<String>,
    icon_color: Option<String>,
}

impl From<&EagleFolder> for ConvertFolder {
    fn from(f: &EagleFolder) -> Self {
        Self {
            source_id: f.eagle_id.clone(),
            name: f.name.clone(),
            parent: f.parent,
            icon: f.icon.clone(),
            icon_color: f.icon_color.clone(),
        }
    }
}

impl From<&BillfishFolder> for ConvertFolder {
    fn from(f: &BillfishFolder) -> Self {
        Self {
            source_id: f.bf_id.to_string(),
            name: f.name.clone(),
            parent: f.parent,
            icon: None,
            icon_color: f.color.clone(),
        }
    }
}

#[derive(Clone)]
struct ConvertTag {
    name: String,
    group_name: String,
    color: Option<String>,
}

struct ConvertItem {
    source_id: String,
    name: String,
    file_path: PathBuf,
    ext: String,
    width: i64,
    height: i64,
    rating: i64,
    source_url: String,
    annotation: String,
    tags: Vec<ConvertTag>,
    folder_ids: Vec<String>,
    palettes: Vec<EaglePalette>,
    mtime_ms: i64,
}

impl From<EagleItem> for ConvertItem {
    fn from(item: EagleItem) -> Self {
        Self {
            source_id: item.eagle_id,
            name: item.name,
            file_path: item.file_path,
            ext: item.ext,
            width: item.width,
            height: item.height,
            rating: item.rating,
            source_url: item.source_url,
            annotation: item.annotation,
            tags: item
                .tags
                .into_iter()
                .map(|name| ConvertTag { name, group_name: String::new(), color: None })
                .collect(),
            folder_ids: item.folder_ids,
            palettes: item.palettes,
            mtime_ms: item.mtime_ms,
        }
    }
}

impl From<&BillfishItem> for ConvertItem {
    fn from(item: &BillfishItem) -> Self {
        Self {
            source_id: item.bf_id.to_string(),
            name: item.name.clone(),
            file_path: item.file_path.clone(),
            ext: item.ext.clone(),
            width: item.width,
            height: item.height,
            rating: item.rating,
            source_url: item.source_url.clone(),
            annotation: item.annotation.clone(),
            tags: item
                .tags
                .iter()
                .map(|t| ConvertTag {
                    name: t.name.clone(),
                    group_name: t.group_name.clone(),
                    color: t.color.clone(),
                })
                .collect(),
            folder_ids: item.folder_bf_ids.iter().map(ToString::to_string).collect(),
            palettes: item.palettes.clone(),
            mtime_ms: item.mtime_ms,
        }
    }
}

struct PreparedConvertItem {
    asset_id: String,
    rel_path: String,
    file_name: String,
    ext: String,
    file_size: i64,
    hash: String,
    width: i64,
    height: i64,
    aspect_ratio: f64,
    color_mode: String,
    bit_depth: i64,
    icc_profile: Option<String>,
    hdr_type: String,
    rating: i64,
    annotation: String,
    source_url: String,
    mtime_ms: i64,
    folder_ids: Vec<String>,
    tags: Vec<ConvertTag>,
    colors: Vec<PaletteColor>,
    fts_fn_tok: String,
    fts_note_tok: String,
    fts_tags_tok: String,
}

enum ConvertStageItem {
    Ready(Box<PreparedConvertItem>),
    SkippedDeleted,
    SkippedInvalid,
    Cancelled,
}

#[allow(clippy::too_many_arguments)]
fn convert_eagle_library(
    eagle_dir: &Path,
    output_dir: &Path,
    library_name: &str,
    target_kind: TargetLibraryKind,
    include_deleted: bool,
    cancel: Option<&AtomicBool>,
    progress: Option<ConvertProgressFn<'_>>,
    started: Instant,
) -> MiaoResult<LibraryConvertOutcome> {
    report_progress(progress, Some(2.0), "正在解析 Eagle 目录结构与素材清单...");
    let (folders, _app_version, info_dirs) = parse_root_and_list_info_dirs(eagle_dir)?;
    let total_items = info_dirs.len();
    check_cancelled(cancel)?;

    let output_db_path = output_dir.join("library.db");
    let mut db = Db::open(&output_db_path, crate::db::OpenMode::ReadWrite)?;
    crate::db::migrate::migrate(db.conn_mut())?;
    let now = now_ms();
    let root_path_str = output_dir.to_string_lossy().replace('\\', "/");

    let mut outcome = LibraryConvertOutcome {
        source_format: ExternalLibraryFormat::Eagle.as_str().to_string(),
        target_kind: target_kind.as_str().to_string(),
        library_name: library_name.to_string(),
        output_dir: root_path_str.clone(),
        output_db_path: output_db_path.to_string_lossy().replace('\\', "/"),
        ..Default::default()
    };

    let convert_folders: Vec<ConvertFolder> = folders.iter().map(ConvertFolder::from).collect();

    // 1. 初始化 library_roots、library_kind 与全部 Eagle 文件夹层级（索引库同步物化磁盘目录树）
    let (root_id, folder_by_source, folder_disk_dirs) = init_target_root_and_folders(
        db.conn_mut(),
        output_dir,
        &root_path_str,
        library_name,
        target_kind,
        &convert_folders,
        now,
        &mut outcome,
    )?;
    outcome.root_id = root_id.clone();

    report_progress(
        progress,
        Some(if total_items == 0 { 100.0 } else { 8.0 }),
        format!(
            "已创建 {} 个文件夹层级，开始转换 {} 项素材...",
            outcome.folders_created, total_items
        ),
    );

    // 2. 分块并发单遍流式拷贝 + 元数据准备 + 短事务落库
    let claimed_managed_targets: Mutex<HashSet<PathBuf>> = Mutex::new(HashSet::new());
    let mut tag_cache: HashMap<String, String> = HashMap::new();
    let mut tag_meta_applied: HashSet<String> = HashSet::new();
    let mut processed = 0usize;

    for chunk in info_dirs.chunks(CONVERT_BATCH_SIZE) {
        check_cancelled(cancel)?;

        let prepared: Vec<ConvertStageItem> = crate::import::run::import_thread_pool().install(|| {
            chunk
                .par_iter()
                .map(|dir| {
                    if cancel.is_some_and(|t| t.load(Ordering::Relaxed)) {
                        return ConvertStageItem::Cancelled;
                    }
                    match scan_single_info_dir(dir) {
                        Ok(item) => {
                            if item.is_deleted && !include_deleted {
                                ConvertStageItem::SkippedDeleted
                            } else {
                                let ci = ConvertItem::from(item);
                                prepare_convert_item(
                                    &ci,
                                    output_dir,
                                    target_kind,
                                    &folder_by_source,
                                    &folder_disk_dirs,
                                    &claimed_managed_targets,
                                    now,
                                )
                            }
                        }
                        Err(_) => ConvertStageItem::SkippedInvalid,
                    }
                })
                .collect()
        });

        let mut chunk_cancelled = false;
        let mut ready_items = Vec::with_capacity(chunk.len());
        for st in prepared {
            match st {
                ConvertStageItem::Ready(p) => {
                    processed += 1;
                    ready_items.push(*p);
                }
                ConvertStageItem::SkippedDeleted => {
                    processed += 1;
                    outcome.assets_skipped_deleted += 1;
                }
                ConvertStageItem::SkippedInvalid => {
                    processed += 1;
                    outcome.assets_skipped_invalid += 1;
                }
                ConvertStageItem::Cancelled => chunk_cancelled = true,
            }
        }

        commit_converted_chunk(
            db.conn_mut(),
            &ready_items,
            now,
            &mut tag_cache,
            &mut tag_meta_applied,
            &mut outcome,
        )?;

        let pct = 8.0 + (processed as f64 / total_items.max(1) as f64) * 90.0;
        report_progress(
            progress,
            Some(pct.min(98.0)),
            format!(
                "正在转换为{}：{}/{}（已转换 {}，多文件夹引用 {}）",
                target_kind.display_name(),
                processed,
                total_items,
                outcome.assets_converted,
                outcome.multi_folder_assets
            ),
        );

        if chunk_cancelled || cancel.is_some_and(|t| t.load(Ordering::Relaxed)) {
            let _ = db.conn().execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
            return Err(MiaoError::Cancelled("已中止素材库转换".into()));
        }
    }

    // 3. 刷盘 WAL，确保产物库干净、自包含、立即可打开
    let _ = db.conn().execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    drop(db);

    outcome.elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    report_progress(
        progress,
        Some(100.0),
        format!(
            "转换完成：{} 个文件夹、{} 项素材（{} 项多文件夹引用）",
            outcome.folders_created, outcome.assets_converted, outcome.multi_folder_assets
        ),
    );
    Ok(outcome)
}

#[allow(clippy::too_many_arguments)]
fn convert_billfish_library(
    billfish_dir: &Path,
    output_dir: &Path,
    library_name: &str,
    target_kind: TargetLibraryKind,
    include_deleted: bool,
    cancel: Option<&AtomicBool>,
    progress: Option<ConvertProgressFn<'_>>,
    started: Instant,
) -> MiaoResult<LibraryConvertOutcome> {
    report_progress(progress, Some(2.0), "正在只读解析 Billfish 数据库与目录结构...");
    let bf = load_billfish_library(billfish_dir)?;
    let total_items = bf.items.len();
    check_cancelled(cancel)?;

    let output_db_path = output_dir.join("library.db");
    let mut db = Db::open(&output_db_path, crate::db::OpenMode::ReadWrite)?;
    crate::db::migrate::migrate(db.conn_mut())?;
    let now = now_ms();
    let root_path_str = output_dir.to_string_lossy().replace('\\', "/");

    let mut outcome = LibraryConvertOutcome {
        source_format: ExternalLibraryFormat::Billfish.as_str().to_string(),
        target_kind: target_kind.as_str().to_string(),
        library_name: library_name.to_string(),
        output_dir: root_path_str.clone(),
        output_db_path: output_db_path.to_string_lossy().replace('\\', "/"),
        ..Default::default()
    };

    let convert_folders: Vec<ConvertFolder> = bf.folders.iter().map(ConvertFolder::from).collect();

    // 1. 初始化 library_roots、library_kind 与全部 Billfish 文件夹层级（含颜色与排序）
    let (root_id, folder_by_source, folder_disk_dirs) = init_target_root_and_folders(
        db.conn_mut(),
        output_dir,
        &root_path_str,
        library_name,
        target_kind,
        &convert_folders,
        now,
        &mut outcome,
    )?;
    outcome.root_id = root_id.clone();

    report_progress(
        progress,
        Some(if total_items == 0 { 100.0 } else { 8.0 }),
        format!(
            "已创建 {} 个文件夹层级，开始转换 {} 项 Billfish 素材...",
            outcome.folders_created, total_items
        ),
    );

    // 2. 分块并发单遍流式拷贝 + 元数据准备 + 短事务落库
    let claimed_managed_targets: Mutex<HashSet<PathBuf>> = Mutex::new(HashSet::new());
    let mut tag_cache: HashMap<String, String> = HashMap::new();
    let mut tag_meta_applied: HashSet<String> = HashSet::new();
    let mut processed = 0usize;

    for chunk in bf.items.chunks(CONVERT_BATCH_SIZE) {
        check_cancelled(cancel)?;

        let prepared: Vec<ConvertStageItem> = crate::import::run::import_thread_pool().install(|| {
            chunk
                .par_iter()
                .map(|item| {
                    if cancel.is_some_and(|t| t.load(Ordering::Relaxed)) {
                        return ConvertStageItem::Cancelled;
                    }
                    if item.is_deleted && !include_deleted {
                        ConvertStageItem::SkippedDeleted
                    } else {
                        let ci = ConvertItem::from(item);
                        prepare_convert_item(
                            &ci,
                            output_dir,
                            target_kind,
                            &folder_by_source,
                            &folder_disk_dirs,
                            &claimed_managed_targets,
                            now,
                        )
                    }
                })
                .collect()
        });

        let mut chunk_cancelled = false;
        let mut ready_items = Vec::with_capacity(chunk.len());
        for st in prepared {
            match st {
                ConvertStageItem::Ready(p) => {
                    processed += 1;
                    ready_items.push(*p);
                }
                ConvertStageItem::SkippedDeleted => {
                    processed += 1;
                    outcome.assets_skipped_deleted += 1;
                }
                ConvertStageItem::SkippedInvalid => {
                    processed += 1;
                    outcome.assets_skipped_invalid += 1;
                }
                ConvertStageItem::Cancelled => chunk_cancelled = true,
            }
        }

        commit_converted_chunk(
            db.conn_mut(),
            &ready_items,
            now,
            &mut tag_cache,
            &mut tag_meta_applied,
            &mut outcome,
        )?;

        let pct = 8.0 + (processed as f64 / total_items.max(1) as f64) * 90.0;
        report_progress(
            progress,
            Some(pct.min(98.0)),
            format!(
                "正在转换为{}：{}/{}（已转换 {}，标签 {}）",
                target_kind.display_name(),
                processed,
                total_items,
                outcome.assets_converted,
                outcome.tags_created
            ),
        );

        if chunk_cancelled || cancel.is_some_and(|t| t.load(Ordering::Relaxed)) {
            let _ = db.conn().execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
            return Err(MiaoError::Cancelled("已中止素材库转换".into()));
        }
    }

    // 3. 刷盘 WAL，确保产物库干净、自包含、立即可打开
    let _ = db.conn().execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    drop(db);

    outcome.elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    report_progress(
        progress,
        Some(100.0),
        format!(
            "转换完成：{} 个文件夹、{} 项素材、{} 个标签",
            outcome.folders_created, outcome.assets_converted, outcome.tags_created
        ),
    );
    Ok(outcome)
}

#[allow(clippy::too_many_arguments)]
fn init_target_root_and_folders(
    conn: &mut Connection,
    output_dir: &Path,
    root_path_str: &str,
    library_name: &str,
    target_kind: TargetLibraryKind,
    folders: &[ConvertFolder],
    now: i64,
    outcome: &mut LibraryConvertOutcome,
) -> MiaoResult<(String, HashMap<String, String>, HashMap<String, PathBuf>)> {
    let tx = conn.transaction()?;
    let root_mode = match target_kind {
        TargetLibraryKind::Managed => RootMode::Managed,
        TargetLibraryKind::Indexed => RootMode::Indexed,
    };
    let root = roots::create(
        &tx,
        NewLibraryRoot {
            name: library_name,
            root_path: root_path_str,
            volume_id: None,
            mode: root_mode,
        },
    )?;
    match target_kind {
        TargetLibraryKind::Managed => {
            indexed_fs::persist_library_kind(&tx, LibraryKind::Managed, None)?;
        }
        TargetLibraryKind::Indexed => {
            indexed_fs::persist_library_kind(&tx, LibraryKind::LocalIndexed, Some(&root.id))?;
        }
    }

    let mut folder_by_index: Vec<(String, String, PathBuf)> = Vec::with_capacity(folders.len());
    let mut by_source: HashMap<String, String> = HashMap::with_capacity(folders.len());
    let mut disk_dirs: HashMap<String, PathBuf> = HashMap::with_capacity(folders.len());
    let mut last_sort_by_parent: HashMap<Option<usize>, String> = HashMap::new();
    let mut used_indexed_names_by_parent: HashMap<Option<usize>, HashSet<String>> = HashMap::new();

    for f in folders {
        let id = crate::db::ids::new_id();
        let sort_order = crate::db::fractional::between(
            last_sort_by_parent.get(&f.parent).map(String::as_str),
            None,
        )?;
        last_sort_by_parent.insert(f.parent, sort_order.clone());

        let (parent_id, parent_path, parent_disk_dir) = f
            .parent
            .and_then(|pidx| folder_by_index.get(pidx))
            .map_or((None, "/", output_dir), |(pid, ppath, pdir)| {
                (Some(pid.as_str()), ppath.as_str(), pdir.as_path())
            });
        let full_path = format!("{parent_path}{id}/");

        let (db_folder_name, my_disk_dir) = match target_kind {
            TargetLibraryKind::Managed => {
                let name = if f.name.trim().is_empty() {
                    "未命名".to_string()
                } else {
                    f.name.clone()
                };
                (name, output_dir.to_path_buf())
            }
            TargetLibraryKind::Indexed => {
                let safe_name = allocate_unique_indexed_folder_name(
                    &f.name,
                    &id,
                    used_indexed_names_by_parent.entry(f.parent).or_default(),
                );
                let disk_path = parent_disk_dir.join(&safe_name);
                fs::create_dir_all(&disk_path).map_err(|e| {
                    MiaoError::IoPermission(format!(
                        "创建索引库文件夹目录 {} 失败: {e}",
                        disk_path.display()
                    ))
                })?;
                (safe_name, disk_path)
            }
        };

        tx.prepare_cached(
            "INSERT INTO folders
             (id, parent_id, name, path, sort_order, color, icon, created_at, updated_at, hlc_ts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, '')",
        )?
        .execute(params![
            id,
            parent_id,
            db_folder_name,
            full_path,
            sort_order,
            f.icon_color,
            f.icon,
            now
        ])?;

        if target_kind == TargetLibraryKind::Indexed {
            disk_dirs.insert(id.clone(), my_disk_dir.clone());
        }
        folder_by_index.push((id.clone(), full_path, my_disk_dir));
        by_source.insert(f.source_id.clone(), id);
        outcome.folders_created += 1;
    }

    tx.commit()?;
    Ok((root.id, by_source, disk_dirs))
}

/// 为索引库生成文件系统安全、不被扫盘跳目录规则忽略、且同级大小写不敏感唯一的目录名。
fn allocate_unique_indexed_folder_name(
    raw_name: &str,
    fallback_id: &str,
    used_lower: &mut HashSet<String>,
) -> String {
    let mut base = indexed_fs::sanitize_name_component(raw_name, fallback_id);
    if should_skip_dir_name(&base) {
        base = format!("_{}", base.trim_start_matches('.'));
        if base == "_" {
            base = format!("folder_{fallback_id}");
        }
    }
    if used_lower.insert(base.to_lowercase()) {
        return base;
    }
    for idx in 2..10_000 {
        let cand = format!("{base} ({idx})");
        if used_lower.insert(cand.to_lowercase()) {
            return cand;
        }
    }
    let fallback = format!("{base}_{fallback_id}");
    used_lower.insert(fallback.to_lowercase());
    fallback
}

fn preferred_item_file_name(item: &ConvertItem) -> String {
    let trimmed = item.name.trim();
    if trimmed.is_empty() {
        return item
            .file_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| {
                if item.ext.is_empty() {
                    item.source_id.clone()
                } else {
                    format!("{}.{}", item.source_id, item.ext)
                }
            });
    }
    if item.ext.is_empty() {
        return trimmed.to_string();
    }
    let suffix = format!(".{}", item.ext);
    if strip_suffix_ci(trimmed, &suffix).is_some() {
        trimmed.to_string()
    } else {
        format!("{trimmed}{suffix}")
    }
}

fn file_mtime_ms(path: &Path, fallback: i64) -> i64 {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
        .filter(|&v| v > 0)
        .unwrap_or(fallback)
}

fn prepare_convert_item(
    item: &ConvertItem,
    output_dir: &Path,
    target_kind: TargetLibraryKind,
    folder_by_source: &HashMap<String, String>,
    folder_disk_dirs: &HashMap<String, PathBuf>,
    claimed_managed_targets: &Mutex<HashSet<PathBuf>>,
    now: i64,
) -> ConvertStageItem {
    if !item.file_path.is_file() {
        return ConvertStageItem::SkippedInvalid;
    }

    let asset_id = crate::db::ids::new_id();
    // 保留全部源库归属文件夹并按出现顺序去重，完整维持 N:M 引用关系
    let mut mapped_folder_ids: Vec<String> = Vec::with_capacity(item.folder_ids.len());
    let mut seen_folders: HashSet<&str> = HashSet::new();
    for sid in &item.folder_ids {
        if let Some(mfid) = folder_by_source.get(sid.as_str()) {
            if seen_folders.insert(mfid.as_str()) {
                mapped_folder_ids.push(mfid.clone());
            }
        }
    }

    let preferred_name = preferred_item_file_name(item);
    let raw_ext = if item.ext.is_empty() {
        item.file_path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
    } else {
        item.ext.to_ascii_lowercase()
    };

    let (dest_path, rel_path, final_file_name, actual_len, hash, header, mtime_ms) = match target_kind {
        TargetLibraryKind::Managed => {
            let safe_ext = sanitize_ext(&raw_ext).unwrap_or_else(|_| "bin".to_string());
            let Ok((stage_part, len, hash, header)) =
                stage_file_in_library_single_pass(output_dir, &item.file_path, HEADER_PRECHECK_BYTES)
            else {
                return ConvertStageItem::SkippedInvalid;
            };
            if len == 0 {
                let _ = fs::remove_file(&stage_part);
                return ConvertStageItem::SkippedInvalid;
            }
            let unique_suffix = match managed_path(output_dir, &hash, &safe_ext) {
                Ok(canonical) => {
                    let mut claimed = claimed_managed_targets.lock();
                    if claimed.insert(canonical) {
                        None
                    } else {
                        Some(asset_id.as_str())
                    }
                }
                Err(_) => Some(asset_id.as_str()),
            };
            let dest = match finalize_staged_in_library(
                output_dir,
                &stage_part,
                &hash,
                &safe_ext,
                unique_suffix,
                len,
            ) {
                Ok((p, _)) => p,
                Err(_) => {
                    let _ = fs::remove_file(&stage_part);
                    return ConvertStageItem::SkippedInvalid;
                }
            };
            let rel = indexed_fs::rel_path_from_root(output_dir, &dest);
            let mtime = if item.mtime_ms > 0 { item.mtime_ms } else { now };
            (dest, rel, preferred_name.clone(), len, hash, header, mtime)
        }
        TargetLibraryKind::Indexed => {
            // 主物理存放目录：首个归属文件夹；无归属（未分类）则放于索引库根目录
            let target_dir = mapped_folder_ids
                .first()
                .and_then(|fid| folder_disk_dirs.get(fid))
                .map(PathBuf::as_path)
                .unwrap_or(output_dir);
            let Ok((dest, len, hash, header)) = indexed_fs::copy_file_to_dir_single_pass(
                &item.file_path,
                target_dir,
                &preferred_name,
                HEADER_PRECHECK_BYTES,
            ) else {
                return ConvertStageItem::SkippedInvalid;
            };
            if len == 0 {
                let _ = fs::remove_file(&dest);
                return ConvertStageItem::SkippedInvalid;
            }
            let rel = indexed_fs::rel_path_from_root(output_dir, &dest);
            let disk_name = dest
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| preferred_name.clone());
            // 索引库记录目标副本的真实 OS mtime_ms，避免首次重扫误判为外部修改
            let mtime = file_mtime_ms(&dest, now);
            (dest, rel, disk_name, len, hash, header, mtime)
        }
    };

    let probed = probe_header_from_slice(&dest_path, &header, &hash);
    let raw_w = if item.width > 0 {
        item.width
    } else {
        probed.as_ref().map_or(0, |m| i64::from(m.width))
    };
    let raw_h = if item.height > 0 {
        item.height
    } else {
        probed.as_ref().map_or(0, |m| i64::from(m.height))
    };
    let (aspect_ratio, width, height) = normalize_dims(raw_w, raw_h);
    let (color_mode, bit_depth, icc_profile, hdr_type) = match probed {
        Some(m) => (m.color_mode, i64::from(m.bit_depth), m.icc_profile, m.hdr_type),
        None => ("RGB".to_string(), 8, None, "none".to_string()),
    };

    let tags: Vec<ConvertTag> = item
        .tags
        .iter()
        .filter_map(|t| {
            let name = t.name.trim();
            if name.is_empty() {
                None
            } else {
                Some(ConvertTag {
                    name: name.to_string(),
                    group_name: t.group_name.trim().to_string(),
                    color: t.color.clone(),
                })
            }
        })
        .collect();
    let tag_names_joined = tags
        .iter()
        .map(|t| t.name.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let fts_name_source = if item.name.trim().is_empty() || final_file_name.contains(item.name.trim()) {
        final_file_name.clone()
    } else {
        format!("{final_file_name} {}", item.name.trim())
    };

    ConvertStageItem::Ready(Box::new(PreparedConvertItem {
        asset_id,
        rel_path,
        file_name: final_file_name,
        ext: raw_ext,
        file_size: actual_len as i64,
        hash,
        width,
        height,
        aspect_ratio,
        color_mode,
        bit_depth,
        icc_profile,
        hdr_type,
        rating: item.rating.clamp(0, 5),
        annotation: item.annotation.clone(),
        source_url: item.source_url.clone(),
        mtime_ms,
        folder_ids: mapped_folder_ids,
        tags,
        colors: eagle_palettes_to_colors(&item.palettes),
        fts_fn_tok: crate::search::fts::tokenize_for_index(&fts_name_source).unwrap_or_default(),
        fts_note_tok: crate::search::fts::tokenize_for_index(&item.annotation).unwrap_or_default(),
        fts_tags_tok: crate::search::fts::tokenize_for_index(&tag_names_joined).unwrap_or_default(),
    }))
}

fn find_or_create_tag_with_meta(
    conn: &Connection,
    tag: &ConvertTag,
    now: i64,
) -> MiaoResult<(String, bool)> {
    let trimmed = tag.name.trim();
    if let Ok((existing_id, existing_group, existing_color)) = conn.query_row(
        "SELECT id, COALESCE(group_name, ''), color FROM tags WHERE name = ?1 COLLATE NOCASE",
        [trimmed],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)),
    ) {
        let need_group = existing_group.trim().is_empty() && !tag.group_name.is_empty();
        let need_color = existing_color.is_none() && tag.color.is_some();
        if need_group || need_color {
            let next_group = if need_group { &tag.group_name } else { &existing_group };
            let next_color = if need_color { tag.color.as_deref() } else { existing_color.as_deref() };
            conn.prepare_cached(
                "UPDATE tags SET group_name = ?2, color = ?3, updated_at = ?4 WHERE id = ?1",
            )?
            .execute(params![existing_id, next_group, next_color, now])?;
        }
        return Ok((existing_id, false));
    }

    let id = crate::db::ids::new_id();
    conn.prepare_cached(
        "INSERT INTO tags (id, group_name, name, color, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
    )?
    .execute(params![id, tag.group_name, trimmed, tag.color.as_deref(), now])?;
    Ok((id, true))
}

fn commit_converted_chunk(
    conn: &mut Connection,
    ready_items: &[PreparedConvertItem],
    now: i64,
    tag_cache: &mut HashMap<String, String>,
    tag_meta_applied: &mut HashSet<String>,
    outcome: &mut LibraryConvertOutcome,
) -> MiaoResult<()> {
    if ready_items.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction()?;
    for item in ready_items {
        let res = with_savepoint(&tx, "sp_convert_item", || {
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
                    color_mode: &item.color_mode,
                    bit_depth: item.bit_depth,
                    icc_profile: item.icc_profile.as_deref(),
                    hdr_type: &item.hdr_type,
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
                        ocr: "",
                        ai_prompt: "",
                    },
                    ignore_conflict: false,
                    best_effort_extras: false,
                },
            )?;
            let mut newly_created_tags = Vec::new();
            let mut newly_applied_meta = Vec::new();
            if !item.tags.is_empty() {
                let mut at_stmt = tx.prepare_cached(
                    "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1,?2,?3)",
                )?;
                for tag in &item.tags {
                    let key = tag.name.to_lowercase();
                    let has_meta = !tag.group_name.is_empty() || tag.color.is_some();
                    let tag_id = match tag_cache.get(&key) {
                        Some(id) if !has_meta || tag_meta_applied.contains(&key) => id.clone(),
                        _ => {
                            let (id, created) = find_or_create_tag_with_meta(&tx, tag, now)?;
                            if created {
                                newly_created_tags.push((key.clone(), id.clone()));
                            } else if !tag_cache.contains_key(&key) {
                                newly_created_tags.push((key.clone(), id.clone()));
                            }
                            if has_meta {
                                newly_applied_meta.push(key);
                            }
                            id
                        }
                    };
                    at_stmt.execute(params![item.asset_id, tag_id, now])?;
                }
            }
            Ok((colors_n, newly_created_tags, newly_applied_meta))
        });

        match res {
            Ok((colors_n, newly_created_tags, newly_applied_meta)) => {
                for (k, v) in newly_created_tags {
                    if tag_cache.insert(k, v).is_none() {
                        outcome.tags_created += 1;
                    }
                }
                tag_meta_applied.extend(newly_applied_meta);
                outcome.assets_converted += 1;
                outcome.colors_created += colors_n;
                if item.folder_ids.is_empty() {
                    outcome.orphan_assets += 1;
                } else if item.folder_ids.len() >= 2 {
                    outcome.multi_folder_assets += 1;
                    outcome.multi_folder_links += item.folder_ids.len();
                }
            }
            Err(e) => {
                eprintln!("[library_convert] 落库跳过 {}: {e}", item.file_name);
                outcome.assets_skipped_invalid += 1;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
#[path = "library_convert_tests.rs"]
mod tests;
