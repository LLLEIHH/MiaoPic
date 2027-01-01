//! Billfish SQLite (`billfish.db`) 纯只读解析实现。
//!
//! 兼容 Billfish 3.x（`bf_material_v2`、`bf_tag_v2`、`bf_folder`、`bf_file`、`bf_material_userdata`、
//! `bf_recycle`、`bf_type`）及旧版 Billfish 2.x（`bf_material`、`bf_material_color`、`bf_tag`、
//! `bf_tag_group`、`bf_tag_join_group`）数据库表结构，按 `PRAGMA table_info` 动态探测可选列，
//! 容忍不同小版本间的列漂移。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

use crate::eagle::parse::EaglePalette;
use crate::error::{MiaoError, MiaoResult};

const MAX_TREE_DEPTH: usize = 64;

/// Billfish 文件夹节点（已按先父后子拓扑展平，`parent` 指向结果列表下标）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BillfishFolder {
    pub bf_id: i64,
    pub name: String,
    pub parent: Option<usize>,
    /// 相对源库根目录的真实磁盘子路径（用于定位该文件夹下的原文件）。
    pub disk_rel_path: PathBuf,
    pub color: Option<String>,
    pub desc: String,
    pub is_hidden: bool,
}

/// Billfish 标签（保留父标签路径作为 `group_name` 以及标签颜色）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BillfishTag {
    pub name: String,
    pub group_name: String,
    pub color: Option<String>,
}

/// Billfish 单条素材记录。
#[derive(Debug, Clone, PartialEq)]
pub struct BillfishItem {
    pub bf_id: i64,
    pub name: String,
    pub file_path: PathBuf,
    pub ext: String,
    pub file_size: i64,
    pub width: i64,
    pub height: i64,
    pub rating: i64,
    pub is_deleted: bool,
    pub is_hidden: bool,
    pub source_url: String,
    pub annotation: String,
    pub tags: Vec<BillfishTag>,
    /// 归属的 Billfish 文件夹 `bf_id` 列表（未分类或已进回收站为空）。
    pub folder_bf_ids: Vec<i64>,
    pub palettes: Vec<EaglePalette>,
    pub mtime_ms: i64,
}

/// Billfish 快速只读预检结果。
#[derive(Debug, Clone)]
pub struct BillfishInspection {
    pub library_root: PathBuf,
    pub db_path: PathBuf,
    pub library_name: String,
    pub folder_count: usize,
    pub active_item_count: usize,
    pub recycled_item_count: usize,
    pub app_version: String,
}

/// 完整解析后的 Billfish 素材库结构。
#[derive(Debug, Clone)]
pub struct BillfishLibraryData {
    pub library_root: PathBuf,
    pub library_name: String,
    pub app_version: String,
    pub folders: Vec<BillfishFolder>,
    pub items: Vec<BillfishItem>,
}

/// 定位 Billfish 根目录与 `billfish.db` 路径。
///
/// 支持三种选择方式：
/// 1. 标准 Billfish 库根目录：`<dir>/.bf/billfish.db`
/// 2. 直接选中了 `.bf` 隐藏目录：自动回退其父目录作为素材库根目录
/// 3. 旧版或平铺布局：`<dir>/billfish.db`
pub fn resolve_billfish_library(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    if !dir.is_dir() {
        return None;
    }
    let nested = dir.join(".bf").join("billfish.db");
    if nested.is_file() {
        return Some((dir.to_path_buf(), nested));
    }
    let direct = dir.join("billfish.db");
    if direct.is_file() {
        let is_dot_bf = dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(".bf"));
        if is_dot_bf {
            if let Some(parent) = dir.parent().filter(|p| p.is_dir()) {
                return Some((parent.to_path_buf(), direct));
            }
        }
        return Some((dir.to_path_buf(), direct));
    }
    None
}

/// 快速判断目录是否具备 Billfish 素材库特征（即使数据库损坏/缺失也能给出针对性提示）。
pub fn looks_like_billfish_dir(dir: &Path) -> bool {
    if resolve_billfish_library(dir).is_some() || dir.join(".bf").is_dir() {
        return true;
    }
    dir.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.to_ascii_lowercase().ends_with(".billfish"))
}

/// 将 Billfish 文件夹/标签颜色枚举值映射为 MiaoPic 标准十六进制色值。
///
/// 实测 Billfish 3.1.5 颜色索引（`bf_folder.color` 与 `bf_tag_v2.color` 共用同一色板）：
/// - `0`：默认无颜色
/// - `1`：红、`2`：橙、`3`：黄、`4`：绿、`5`：青、`6`：蓝、`7`：紫、`8`：粉、`9`：灰
/// - 若遇到 `> 0xFF` 的 24 位/32 位颜色整数，按 `#RRGGBB` 兼容兜底。
pub fn map_billfish_color_index(raw: i64) -> Option<String> {
    match raw {
        v if v <= 0 => None,
        1 => Some("#E55B5B".to_string()),
        2 => Some("#E8703A".to_string()),
        3 => Some("#DCA82B".to_string()),
        4 => Some("#34A86C".to_string()),
        5 => Some("#26A6A6".to_string()),
        6 => Some("#3B82F6".to_string()),
        7 => Some("#7C5CE6".to_string()),
        8 => Some("#D9569B".to_string()),
        9 => Some("#7E8292".to_string()),
        v if v > 0xFF => Some(format!("#{:06X}", (v as u64) & 0xFF_FFFF)),
        _ => None,
    }
}

/// 解析 Billfish 3.x `bf_material_v2.colors` 字段（形如 `"84.21,16513787|7.28,3550770|..."`）。
///
/// 经实测 Billfish 3.1.5 验证，其中的整数颜色值为 Windows `COLORREF` 字节序（`0x00BBGGRR`）：
/// `r = val & 0xFF`，`g = (val >> 8) & 0xFF`，`b = (val >> 16) & 0xFF`。
pub fn parse_billfish_colors_v2(raw: &str) -> Vec<EaglePalette> {
    let mut out = Vec::new();
    for seg in raw.split('|') {
        let s = seg.trim();
        if s.is_empty() {
            continue;
        }
        let Some((pct_s, col_s)) = s.split_once(',') else {
            continue;
        };
        let Ok(ratio) = pct_s.trim().parse::<f64>() else {
            continue;
        };
        if !ratio.is_finite() || ratio <= 0.0 {
            continue;
        }
        let Ok(color_int) = col_s.trim().parse::<i64>() else {
            continue;
        };
        if color_int < 0 {
            continue;
        }
        let v = color_int as u64;
        let r = (v & 0xFF) as u8;
        let g = ((v >> 8) & 0xFF) as u8;
        let b = ((v >> 16) & 0xFF) as u8;
        out.push(EaglePalette { r, g, b, ratio });
    }
    out
}

/// 快速只读预检 Billfish 素材库（仅查 SQLite 元数据表，不读取任何素材原图）。
pub fn inspect_billfish_library(source_dir: &Path) -> MiaoResult<BillfishInspection> {
    let (library_root, db_path) = resolve_billfish_library(source_dir).ok_or_else(|| {
        MiaoError::InvalidArgs(format!(
            "检测到 Billfish 目录特征，但未在 {} 下找到 .bf/billfish.db 数据库文件",
            source_dir.display()
        ))
    })?;

    let conn = open_billfish_db_readonly(&db_path)?;
    validate_core_tables(&conn, &db_path)?;

    let app_version = read_library_version(&conn);
    let library_name = resolve_library_name(&library_root);
    let (folders, _, recycled_folder_ids) = load_folders(&conn)?;
    let recycle_file_ids = load_recycle_file_ids(&conn);
    let recycled_by_material = load_material_recycle_flags(&conn);

    let mut active_item_count = 0usize;
    let mut recycled_item_count = 0usize;
    let mut stmt = conn.prepare("SELECT id, pid FROM bf_file")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
    for row in rows {
        let (file_id, pid) = row?;
        let is_recycled = pid < 0
            || recycled_folder_ids.contains(&pid)
            || recycle_file_ids.contains(&file_id)
            || recycled_by_material.get(&file_id).copied().unwrap_or(false);
        if is_recycled {
            recycled_item_count += 1;
        } else {
            active_item_count += 1;
        }
    }

    Ok(BillfishInspection {
        library_root,
        db_path,
        library_name,
        folder_count: folders.len(),
        active_item_count,
        recycled_item_count,
        app_version,
    })
}

/// 完整读取 Billfish 素材库的文件夹树、标签与素材元数据（纯只读）。
pub fn load_billfish_library(source_dir: &Path) -> MiaoResult<BillfishLibraryData> {
    let (library_root, db_path) = resolve_billfish_library(source_dir).ok_or_else(|| {
        MiaoError::InvalidArgs(format!(
            "未在 {} 下找到有效的 Billfish 数据库 (.bf/billfish.db)",
            source_dir.display()
        ))
    })?;

    let conn = open_billfish_db_readonly(&db_path)?;
    validate_core_tables(&conn, &db_path)?;

    let app_version = read_library_version(&conn);
    let library_name = resolve_library_name(&library_root);

    // 1. 加载并拓扑展平文件夹层级
    let (folders, folder_by_id, recycled_folder_ids) = load_folders(&conn)?;

    // 2. 加载辅助元数据表
    let types_by_tid = load_types(&conn);
    let materials_by_file = load_materials(&conn);
    let userdata_by_file = load_userdata(&conn);
    let tags_by_file = load_file_tags(&conn);
    let recycle_by_file = load_recycle_entries(&conn);

    // 3. 加载全部 bf_file 并解析磁盘原文件路径
    let file_cols = table_columns(&conn, "bf_file");
    let has_is_hide = file_cols.contains("is_hide");
    let has_is_link = file_cols.contains("is_link");
    let has_file_size = file_cols.contains("file_size");
    let has_ctime = file_cols.contains("ctime");
    let has_mtime = file_cols.contains("mtime");
    let has_tid = file_cols.contains("tid");
    let has_born = file_cols.contains("born");
    let has_file_note = file_cols.contains("note");

    let sql = format!(
        "SELECT id, name, pid, {}, {}, {}, {}, {}, {}, {}, {} FROM bf_file ORDER BY id ASC",
        if has_is_hide { "COALESCE(is_hide, 0)" } else { "0" },
        if has_is_link { "COALESCE(is_link, 0)" } else { "0" },
        if has_file_size { "COALESCE(file_size, 0)" } else { "0" },
        if has_ctime { "COALESCE(ctime, 0)" } else { "0" },
        if has_mtime { "COALESCE(mtime, 0)" } else { "0" },
        if has_tid { "COALESCE(tid, 0)" } else { "0" },
        if has_born { "COALESCE(born, 0)" } else { "0" },
        if has_file_note { "COALESCE(note, '')" } else { "''" },
    );

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        Ok(RawBfFile {
            id: r.get(0)?,
            name: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            pid: r.get(2)?,
            is_hide: r.get::<_, i64>(3)? != 0,
            is_link: r.get::<_, i64>(4)? != 0,
            file_size: r.get(5)?,
            ctime: r.get(6)?,
            mtime: r.get(7)?,
            tid: r.get(8)?,
            born: r.get(9)?,
            legacy_note: r.get::<_, Option<String>>(10)?.unwrap_or_default(),
        })
    })?;

    let mut items = Vec::new();
    for row in rows {
        let f = row?;
        let trimmed_name = f.name.trim();
        if trimmed_name.is_empty() {
            continue;
        }

        let mat = materials_by_file.get(&f.id);
        let ud = userdata_by_file.get(&f.id);
        let recycle_entry = recycle_by_file.get(&f.id);

        let is_deleted = f.pid < 0
            || recycled_folder_ids.contains(&f.pid)
            || recycle_entry.is_some()
            || mat.is_some_and(|m| m.is_recycle);

        let (file_path, folder_bf_ids) = if is_deleted {
            let p = resolve_recycled_file_path(&library_root, &f.name, recycle_entry);
            (p, Vec::new())
        } else if f.pid > 0 {
            if let Some(&fidx) = folder_by_id.get(&f.pid) {
                let cand = library_root.join(&folders[fidx].disk_rel_path).join(&f.name);
                let resolved = resolve_maybe_linked_path(cand, &f.name, f.is_link);
                (resolved, vec![f.pid])
            } else {
                // 孤立 pid 兜底：若库根目录存在同名文件则作为未分类资产保留
                let cand = library_root.join(&f.name);
                let resolved = resolve_maybe_linked_path(cand, &f.name, f.is_link);
                (resolved, Vec::new())
            }
        } else {
            let cand = library_root.join(&f.name);
            let resolved = resolve_maybe_linked_path(cand, &f.name, f.is_link);
            (resolved, Vec::new())
        };

        let ext = Path::new(&f.name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| !e.is_empty())
            .or_else(|| types_by_tid.get(&f.tid).cloned())
            .unwrap_or_default();

        let (width, height, palettes) = match mat {
            Some(m) => (m.width, m.height, m.palettes.clone()),
            None => (0, 0, Vec::new()),
        };

        let (rating, source_url, annotation) = match ud {
            Some(u) => {
                let base_note = if u.note.trim().is_empty() {
                    f.legacy_note.as_str()
                } else {
                    u.note.as_str()
                };
                let merged_note = merge_billfish_note(base_note, &u.comments_summary, &u.comments_detail);
                (u.score.clamp(0, 5), u.origin.trim().to_string(), merged_note)
            }
            None => (0, String::new(), f.legacy_note.trim().to_string()),
        };

        let mtime_ms = normalize_unix_ms(f.mtime)
            .or_else(|| normalize_unix_ms(f.ctime))
            .or_else(|| normalize_unix_ms(f.born))
            .unwrap_or(0);

        let tags = tags_by_file.get(&f.id).cloned().unwrap_or_default();

        items.push(BillfishItem {
            bf_id: f.id,
            name: f.name,
            file_path,
            ext,
            file_size: f.file_size,
            width,
            height,
            rating,
            is_deleted,
            is_hidden: f.is_hide,
            source_url,
            annotation,
            tags,
            folder_bf_ids,
            palettes,
            mtime_ms,
        });
    }

    Ok(BillfishLibraryData {
        library_root,
        library_name,
        app_version,
        folders,
        items,
    })
}

fn open_billfish_db_readonly(db_path: &Path) -> MiaoResult<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    if let Ok(conn) = Connection::open_with_flags(db_path, flags) {
        let _ = conn.busy_timeout(Duration::from_millis(3000));
        let _ = conn.execute_batch("PRAGMA query_only = ON;");
        if conn
            .query_row("SELECT 1 FROM sqlite_master LIMIT 1", [], |r| r.get::<_, i64>(0))
            .is_ok()
        {
            return Ok(conn);
        }
    }

    // 兜底：当目录为只读介质或 Billfish 独占锁时，使用 SQLite immutable URI 严格只读打开
    let uri = build_sqlite_ro_immutable_uri(db_path);
    let uri_flags =
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(&uri, uri_flags).map_err(|e| {
        MiaoError::DecodeFailed(format!(
            "无法只读打开 Billfish 数据库 {}：{e}",
            db_path.display()
        ))
    })?;
    let _ = conn.execute_batch("PRAGMA query_only = ON;");
    conn.query_row("SELECT 1 FROM sqlite_master LIMIT 1", [], |r| r.get::<_, i64>(0))
        .map_err(|e| {
            MiaoError::DecodeFailed(format!(
                "读取 Billfish 数据库 {} 失败（文件可能不是有效的 SQLite 库或正被占用）：{e}",
                db_path.display()
            ))
        })?;
    Ok(conn)
}

fn build_sqlite_ro_immutable_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let stripped = raw.strip_prefix("//?/").unwrap_or(&raw);
    let mut encoded = String::with_capacity(stripped.len() + 32);
    for ch in stripped.chars() {
        match ch {
            '%' => encoded.push_str("%25"),
            '?' => encoded.push_str("%3F"),
            '#' => encoded.push_str("%23"),
            _ => encoded.push(ch),
        }
    }
    if encoded.starts_with('/') {
        format!("file://{encoded}?mode=ro&immutable=1")
    } else {
        format!("file:///{encoded}?mode=ro&immutable=1")
    }
}

fn validate_core_tables(conn: &Connection, db_path: &Path) -> MiaoResult<()> {
    if !table_exists(conn, "bf_file") || !table_exists(conn, "bf_folder") {
        return Err(MiaoError::InvalidArgs(format!(
            "{} 缺少 bf_file 或 bf_folder 表，不是有效的 Billfish 数据库",
            db_path.display()
        )));
    }
    Ok(())
}

fn table_exists(conn: &Connection, table: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
        [table],
        |r| r.get::<_, i64>(0),
    )
    .is_ok()
}

fn table_columns(conn: &Connection, table: &str) -> HashSet<String> {
    let mut cols = HashSet::new();
    let sql = format!("PRAGMA table_info(\"{table}\")");
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return cols;
    };
    let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) else {
        return cols;
    };
    for col in rows.flatten() {
        cols.insert(col.to_ascii_lowercase());
    }
    cols
}

fn read_library_version(conn: &Connection) -> String {
    if !table_exists(conn, "library") {
        return String::new();
    }
    let cols = table_columns(conn, "library");
    if !cols.contains("version") {
        return String::new();
    }
    let sql = if cols.contains("platform") {
        "SELECT COALESCE(version, 0), COALESCE(platform, '') FROM library LIMIT 1"
    } else {
        "SELECT COALESCE(version, 0), '' FROM library LIMIT 1"
    };
    match conn.query_row(sql, [], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
        Ok((ver, plat)) if ver > 0 => {
            let p = plat.trim();
            if p.is_empty() {
                format!("db v{ver}")
            } else {
                format!("db v{ver} ({p})")
            }
        }
        _ => String::new(),
    }
}

fn resolve_library_name(library_root: &Path) -> String {
    // 优先使用目录名（去除 .billfish 后缀），与 Eagle 逻辑一致；目录名不可用时回退 .bf/.ui_config/lib_info.json
    if let Some(raw) = library_root.file_name().and_then(|n| n.to_str()) {
        let trimmed = raw.trim();
        let stripped = strip_suffix_ci(trimmed, ".billfish").unwrap_or(trimmed);
        if !stripped.is_empty() {
            return stripped.to_string();
        }
    }
    let info_json = library_root.join(".bf").join(".ui_config").join("lib_info.json");
    if let Ok(raw) = fs::read_to_string(&info_json) {
        if let Ok(val) = serde_json::from_str::<Value>(&raw) {
            if let Some(name) = val.get("libraryName").and_then(Value::as_str) {
                let t = name.trim();
                if !t.is_empty() {
                    return t.to_string();
                }
            }
        }
    }
    "Billfish素材库".to_string()
}

fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let split = s.len().checked_sub(suffix.len())?;
    if s.is_char_boundary(split) && s[split..].eq_ignore_ascii_case(suffix) {
        Some(&s[..split])
    } else {
        None
    }
}

struct RawBfFolder {
    id: i64,
    pid: i64,
    name: String,
    desc: String,
    hide: bool,
    seq: f64,
    color: i64,
    is_recycle: bool,
}

fn load_folders(
    conn: &Connection,
) -> MiaoResult<(Vec<BillfishFolder>, HashMap<i64, usize>, HashSet<i64>)> {
    let cols = table_columns(conn, "bf_folder");
    let sql = format!(
        "SELECT id, pid, COALESCE(name, ''), {}, {}, {}, {}, {} FROM bf_folder",
        if cols.contains("desc") { "COALESCE(desc, '')" } else { "''" },
        if cols.contains("hide") { "COALESCE(hide, 0)" } else { "0" },
        if cols.contains("seq") { "COALESCE(seq, 0.0)" } else { "0.0" },
        if cols.contains("color") { "COALESCE(color, 0)" } else { "0" },
        if cols.contains("is_recycle") { "COALESCE(is_recycle, 0)" } else { "0" },
    );

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        Ok(RawBfFolder {
            id: r.get(0)?,
            pid: r.get(1)?,
            name: r.get(2)?,
            desc: r.get(3)?,
            hide: r.get::<_, i64>(4)? != 0,
            seq: r.get(5)?,
            color: r.get(6)?,
            is_recycle: r.get::<_, i64>(7)? != 0,
        })
    })?;

    let mut raw_all = Vec::new();
    for row in rows {
        raw_all.push(row?);
    }

    let mut recycled_ids: HashSet<i64> = HashSet::new();
    let mut children_by_pid: HashMap<i64, Vec<RawBfFolder>> = HashMap::new();
    for f in raw_all {
        if f.is_recycle || f.pid < 0 {
            recycled_ids.insert(f.id);
        } else {
            children_by_pid.entry(f.pid).or_default().push(f);
        }
    }

    for list in children_by_pid.values_mut() {
        list.sort_by(|a, b| {
            let sa = if a.seq.is_finite() { a.seq } else { f64::INFINITY };
            let sb = if b.seq.is_finite() { b.seq } else { f64::INFINITY };
            sa.total_cmp(&sb).then_with(|| a.id.cmp(&b.id))
        });
    }

    let mut out = Vec::new();
    let mut by_id = HashMap::new();
    let mut visited = HashSet::new();
    dfs_folders(
        0,
        None,
        &PathBuf::new(),
        0,
        &children_by_pid,
        &mut visited,
        &mut out,
        &mut by_id,
    );

    // 任何挂在回收站目录下面的子目录也归入 recycled_ids，确保其下文件一并按回收站处理
    for list in children_by_pid.values() {
        for f in list {
            if !by_id.contains_key(&f.id) {
                recycled_ids.insert(f.id);
            }
        }
    }

    Ok((out, by_id, recycled_ids))
}

#[allow(clippy::too_many_arguments)]
fn dfs_folders(
    pid: i64,
    parent_idx: Option<usize>,
    parent_rel: &Path,
    depth: usize,
    children_by_pid: &HashMap<i64, Vec<RawBfFolder>>,
    visited: &mut HashSet<i64>,
    out: &mut Vec<BillfishFolder>,
    by_id: &mut HashMap<i64, usize>,
) {
    if depth > MAX_TREE_DEPTH {
        return;
    }
    let Some(children) = children_by_pid.get(&pid) else {
        return;
    };
    for child in children {
        if !visited.insert(child.id) {
            continue;
        }
        let disk_rel_path = parent_rel.join(&child.name);
        let display_name = if child.name.trim().is_empty() {
            "未命名".to_string()
        } else {
            child.name.clone()
        };
        let my_idx = out.len();
        out.push(BillfishFolder {
            bf_id: child.id,
            name: display_name,
            parent: parent_idx,
            disk_rel_path: disk_rel_path.clone(),
            color: map_billfish_color_index(child.color),
            desc: child.desc.trim().to_string(),
            is_hidden: child.hide,
        });
        by_id.insert(child.id, my_idx);
        dfs_folders(
            child.id,
            Some(my_idx),
            &disk_rel_path,
            depth + 1,
            children_by_pid,
            visited,
            out,
            by_id,
        );
    }
}

fn load_types(conn: &Connection) -> HashMap<i64, String> {
    let mut map = HashMap::new();
    if !table_exists(conn, "bf_type") {
        return map;
    }
    let cols = table_columns(conn, "bf_type");
    if !cols.contains("tid") || !cols.contains("name") {
        return map;
    }
    let Ok(mut stmt) = conn.prepare("SELECT tid, COALESCE(name, '') FROM bf_type") else {
        return map;
    };
    let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) else {
        return map;
    };
    for (tid, name) in rows.flatten() {
        let clean = name.trim().trim_start_matches('.').to_ascii_lowercase();
        if !clean.is_empty() {
            map.insert(tid, clean);
        }
    }
    map
}

#[derive(Default)]
struct MaterialMeta {
    width: i64,
    height: i64,
    is_recycle: bool,
    palettes: Vec<EaglePalette>,
}

fn load_material_recycle_flags(conn: &Connection) -> HashMap<i64, bool> {
    let mut map = HashMap::new();
    for table in ["bf_material_v2", "bf_material"] {
        if !table_exists(conn, table) {
            continue;
        }
        let cols = table_columns(conn, table);
        if !cols.contains("file_id") || !cols.contains("is_recycle") {
            continue;
        }
        let sql = format!("SELECT file_id, COALESCE(is_recycle, 0) FROM {table}");
        if let Ok(mut stmt) = conn.prepare(&sql) {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)? != 0))) {
                for (fid, rec) in rows.flatten() {
                    map.entry(fid).and_modify(|v| *v = *v || rec).or_insert(rec);
                }
            }
        }
    }
    map
}

fn load_materials(conn: &Connection) -> HashMap<i64, MaterialMeta> {
    let mut map: HashMap<i64, MaterialMeta> = HashMap::new();

    // 1. Billfish 3.x: bf_material_v2（优先）
    if table_exists(conn, "bf_material_v2") {
        let cols = table_columns(conn, "bf_material_v2");
        if cols.contains("file_id") {
            let sql = format!(
                "SELECT file_id, {}, {}, {}, {} FROM bf_material_v2",
                if cols.contains("w") { "COALESCE(w, 0)" } else { "0" },
                if cols.contains("h") { "COALESCE(h, 0)" } else { "0" },
                if cols.contains("is_recycle") { "COALESCE(is_recycle, 0)" } else { "0" },
                if cols.contains("colors") { "COALESCE(colors, '')" } else { "''" },
            );
            if let Ok(mut stmt) = conn.prepare(&sql) {
                if let Ok(rows) = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)? != 0,
                        r.get::<_, String>(4)?,
                    ))
                }) {
                    for (fid, w, h, rec, colors_str) in rows.flatten() {
                        map.insert(
                            fid,
                            MaterialMeta {
                                width: w,
                                height: h,
                                is_recycle: rec,
                                palettes: parse_billfish_colors_v2(&colors_str),
                            },
                        );
                    }
                }
            }
        }
    }

    // 2. Billfish 2.x 兼容补充: bf_material
    if table_exists(conn, "bf_material") {
        let cols = table_columns(conn, "bf_material");
        if cols.contains("file_id") {
            let sql = format!(
                "SELECT file_id, {}, {}, {} FROM bf_material",
                if cols.contains("w") { "COALESCE(w, 0)" } else { "0" },
                if cols.contains("h") { "COALESCE(h, 0)" } else { "0" },
                if cols.contains("is_recycle") { "COALESCE(is_recycle, 0)" } else { "0" },
            );
            if let Ok(mut stmt) = conn.prepare(&sql) {
                if let Ok(rows) = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)? != 0,
                    ))
                }) {
                    for (fid, w, h, rec) in rows.flatten() {
                        let entry = map.entry(fid).or_default();
                        if entry.width <= 0 && w > 0 {
                            entry.width = w;
                        }
                        if entry.height <= 0 && h > 0 {
                            entry.height = h;
                        }
                        entry.is_recycle = entry.is_recycle || rec;
                    }
                }
            }
        }
    }

    // 3. Billfish 2.x 兼容补充: bf_material_color（当 bf_material_v2 未提供色卡时补齐）
    if table_exists(conn, "bf_material_color") {
        let cols = table_columns(conn, "bf_material_color");
        if cols.contains("file_id") {
            let has_rgb = cols.contains("r") && cols.contains("g") && cols.contains("b");
            let order_clause = if cols.contains("idx") { "ORDER BY file_id, idx ASC" } else { "" };
            let sql = format!(
                "SELECT file_id, {}, {}, {}, {}, {} FROM bf_material_color {order_clause}",
                if cols.contains("percent") { "COALESCE(percent, 0)" } else { "0" },
                if cols.contains("color") { "COALESCE(color, -1)" } else { "-1" },
                if has_rgb { "COALESCE(r, -1)" } else { "-1" },
                if has_rgb { "COALESCE(g, -1)" } else { "-1" },
                if has_rgb { "COALESCE(b, -1)" } else { "-1" },
            );
            let mut legacy_colors: HashMap<i64, Vec<EaglePalette>> = HashMap::new();
            if let Ok(mut stmt) = conn.prepare(&sql) {
                if let Ok(rows) = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, f64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                }) {
                    for (fid, pct, col_int, r, g, b) in rows.flatten() {
                        let ratio = if pct.is_finite() && pct > 0.0 { pct } else { 1.0 };
                        let rgb = if (0..=255).contains(&r)
                            && (0..=255).contains(&g)
                            && (0..=255).contains(&b)
                        {
                            Some((r as u8, g as u8, b as u8))
                        } else if col_int >= 0 {
                            let v = col_int as u64;
                            Some(((v & 0xFF) as u8, ((v >> 8) & 0xFF) as u8, ((v >> 16) & 0xFF) as u8))
                        } else {
                            None
                        };
                        if let Some((rr, gg, bb)) = rgb {
                            legacy_colors.entry(fid).or_default().push(EaglePalette {
                                r: rr,
                                g: gg,
                                b: bb,
                                ratio,
                            });
                        }
                    }
                }
            }
            for (fid, pals) in legacy_colors {
                let entry = map.entry(fid).or_default();
                if entry.palettes.is_empty() {
                    entry.palettes = pals;
                }
            }
        }
    }

    map
}

struct UserDataMeta {
    note: String,
    origin: String,
    score: i64,
    comments_summary: String,
    comments_detail: String,
}

fn load_userdata(conn: &Connection) -> HashMap<i64, UserDataMeta> {
    let mut map = HashMap::new();
    if !table_exists(conn, "bf_material_userdata") {
        return map;
    }
    let cols = table_columns(conn, "bf_material_userdata");
    if !cols.contains("file_id") {
        return map;
    }
    let sql = format!(
        "SELECT file_id, {}, {}, {}, {}, {} FROM bf_material_userdata",
        if cols.contains("note") { "COALESCE(note, '')" } else { "''" },
        if cols.contains("origin") { "COALESCE(origin, '')" } else { "''" },
        if cols.contains("score") { "COALESCE(score, 0)" } else { "0" },
        if cols.contains("comments_summary") { "COALESCE(comments_summary, '')" } else { "''" },
        if cols.contains("comments_detail") { "COALESCE(comments_detail, '')" } else { "''" },
    );
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return map;
    };
    let Ok(rows) = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            UserDataMeta {
                note: r.get(1)?,
                origin: r.get(2)?,
                score: r.get(3)?,
                comments_summary: r.get(4)?,
                comments_detail: r.get(5)?,
            },
        ))
    }) else {
        return map;
    };
    for (fid, ud) in rows.flatten() {
        map.insert(fid, ud);
    }
    map
}

fn load_file_tags(conn: &Connection) -> HashMap<i64, Vec<BillfishTag>> {
    let mut result: HashMap<i64, Vec<BillfishTag>> = HashMap::new();
    if !table_exists(conn, "bf_tag_join_file") {
        return result;
    }
    let join_cols = table_columns(conn, "bf_tag_join_file");
    if !join_cols.contains("file_id") || !join_cols.contains("tag_id") {
        return result;
    }

    // 优先使用 Billfish 3.x 的 bf_tag_v2（支持多级父子标签与颜色），无数据时回退旧版 bf_tag
    let tag_defs = {
        let v2 = load_tag_defs_v2(conn);
        if !v2.is_empty() {
            v2
        } else {
            load_tag_defs_v1(conn)
        }
    };
    if tag_defs.is_empty() {
        return result;
    }

    let order_clause = if join_cols.contains("id") { "ORDER BY id ASC" } else { "" };
    let sql = format!("SELECT file_id, tag_id FROM bf_tag_join_file {order_clause}");
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return result;
    };
    let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))) else {
        return result;
    };

    let mut seen_per_file: HashMap<i64, HashSet<String>> = HashMap::new();
    for (file_id, tag_id) in rows.flatten() {
        let Some(tag) = tag_defs.get(&tag_id) else {
            continue;
        };
        let key = tag.name.to_lowercase();
        if seen_per_file.entry(file_id).or_default().insert(key) {
            result.entry(file_id).or_default().push(tag.clone());
        }
    }
    result
}

fn load_tag_defs_v2(conn: &Connection) -> HashMap<i64, BillfishTag> {
    let mut map = HashMap::new();
    if !table_exists(conn, "bf_tag_v2") {
        return map;
    }
    let cols = table_columns(conn, "bf_tag_v2");
    if !cols.contains("id") || !cols.contains("name") {
        return map;
    }
    let sql = format!(
        "SELECT id, COALESCE(name, ''), {}, {} FROM bf_tag_v2",
        if cols.contains("pid") { "COALESCE(pid, 0)" } else { "0" },
        if cols.contains("color") { "COALESCE(color, 0)" } else { "0" },
    );
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return map;
    };
    let Ok(rows) = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
        ))
    }) else {
        return map;
    };

    let mut raw: HashMap<i64, (String, i64, i64)> = HashMap::new();
    for (id, name, pid, color) in rows.flatten() {
        let trimmed = name.trim().to_string();
        if !trimmed.is_empty() {
            raw.insert(id, (trimmed, pid, color));
        }
    }

    for (&id, (name, pid, color)) in &raw {
        // 将多级父标签链拼为 group_name（例如 "黑丝" 或 "风格/赛博"），并防循环引用
        let mut ancestors = Vec::new();
        let mut cur_pid = *pid;
        let mut guard = HashSet::new();
        guard.insert(id);
        while cur_pid > 0 && ancestors.len() < 16 && guard.insert(cur_pid) {
            if let Some((pname, next_pid, _)) = raw.get(&cur_pid) {
                ancestors.push(pname.clone());
                cur_pid = *next_pid;
            } else {
                break;
            }
        }
        ancestors.reverse();
        let group_name = ancestors.join("/");
        map.insert(
            id,
            BillfishTag {
                name: name.clone(),
                group_name,
                color: map_billfish_color_index(*color),
            },
        );
    }
    map
}

fn load_tag_defs_v1(conn: &Connection) -> HashMap<i64, BillfishTag> {
    let mut map = HashMap::new();
    if !table_exists(conn, "bf_tag") {
        return map;
    }
    let cols = table_columns(conn, "bf_tag");
    if !cols.contains("id") || !cols.contains("name") {
        return map;
    }

    // 加载旧版标签分组映射 tag_id -> group_name
    let mut group_by_tag: HashMap<i64, String> = HashMap::new();
    if table_exists(conn, "bf_tag_group") && table_exists(conn, "bf_tag_join_group") {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT j.tag_id, COALESCE(g.name, '')
             FROM bf_tag_join_group j
             JOIN bf_tag_group g ON g.id = j.gid",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
                for (tid, gname) in rows.flatten() {
                    let t = gname.trim();
                    if !t.is_empty() {
                        group_by_tag.entry(tid).or_insert_with(|| t.to_string());
                    }
                }
            }
        }
    }

    let sql = format!(
        "SELECT id, COALESCE(name, ''), {} FROM bf_tag",
        if cols.contains("color") { "COALESCE(color, 0)" } else { "0" },
    );
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return map;
    };
    let Ok(rows) = stmt.query_map([], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
    }) else {
        return map;
    };
    for (id, name, color) in rows.flatten() {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            continue;
        }
        map.insert(
            id,
            BillfishTag {
                name: trimmed.to_string(),
                group_name: group_by_tag.remove(&id).unwrap_or_default(),
                color: map_billfish_color_index(color),
            },
        );
    }
    map
}

struct RecycleEntry {
    recycle_name: String,
}

fn load_recycle_entries(conn: &Connection) -> HashMap<i64, RecycleEntry> {
    let mut map = HashMap::new();
    if !table_exists(conn, "bf_recycle") {
        return map;
    }
    let cols = table_columns(conn, "bf_recycle");
    if !cols.contains("file_id") {
        return map;
    }
    let sql = format!(
        "SELECT file_id, {} FROM bf_recycle WHERE file_id > 0",
        if cols.contains("recycle_name") { "COALESCE(recycle_name, '')" } else { "''" },
    );
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return map;
    };
    let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) else {
        return map;
    };
    for (fid, recycle_name) in rows.flatten() {
        map.insert(fid, RecycleEntry { recycle_name });
    }
    map
}

fn load_recycle_file_ids(conn: &Connection) -> HashSet<i64> {
    load_recycle_entries(conn).into_keys().collect()
}

struct RawBfFile {
    id: i64,
    name: String,
    pid: i64,
    is_hide: bool,
    is_link: bool,
    file_size: i64,
    ctime: i64,
    mtime: i64,
    tid: i64,
    born: i64,
    legacy_note: String,
}

fn resolve_maybe_linked_path(default_path: PathBuf, raw_name: &str, is_link: bool) -> PathBuf {
    if default_path.is_file() || !is_link {
        return default_path;
    }
    let direct = PathBuf::from(raw_name);
    if direct.is_absolute() && direct.is_file() {
        return direct;
    }
    default_path
}

fn resolve_recycled_file_path(
    library_root: &Path,
    file_name: &str,
    entry: Option<&RecycleEntry>,
) -> PathBuf {
    let recycle_dir = library_root.join(".bf").join(".recycle");
    if let Some(r) = entry {
        let rn = r.recycle_name.trim();
        if !rn.is_empty() {
            let cand = recycle_dir.join(rn);
            if cand.is_file() {
                return cand;
            }
        }
    }
    recycle_dir.join(file_name)
}

fn normalize_unix_ms(ts: i64) -> Option<i64> {
    if ts <= 0 {
        return None;
    }
    // Billfish 存储秒级 Unix 时间戳（如 1798807597）；若已为毫秒级则直接保留
    if ts < 10_000_000_000 {
        ts.checked_mul(1000)
    } else {
        Some(ts)
    }
}

fn merge_billfish_note(note: &str, comments_summary: &str, comments_detail: &str) -> String {
    let base = note.trim();
    let comment = extract_comment_text(comments_summary, comments_detail);
    match (base.is_empty(), comment.is_empty()) {
        (true, true) => String::new(),
        (false, true) => base.to_string(),
        (true, false) => comment,
        (false, false) => {
            if base.contains(&comment) {
                base.to_string()
            } else {
                format!("{base}\n\n{comment}")
            }
        }
    }
}

fn extract_comment_text(summary: &str, detail: &str) -> String {
    let s = summary.trim();
    if !s.is_empty() {
        return s.to_string();
    }
    let d = detail.trim();
    if d.is_empty() {
        return String::new();
    }
    if d.starts_with('[') || d.starts_with('{') {
        if let Ok(val) = serde_json::from_str::<Value>(d) {
            let mut parts = Vec::new();
            collect_json_comment_texts(&val, &mut parts);
            if !parts.is_empty() {
                return parts.join("\n");
            }
        }
    }
    d.to_string()
}

fn collect_json_comment_texts(val: &Value, out: &mut Vec<String>) {
    match val {
        Value::Array(arr) => {
            for v in arr {
                collect_json_comment_texts(v, out);
            }
        }
        Value::Object(map) => {
            for key in ["content", "text", "comment", "body", "note"] {
                if let Some(s) = map.get(key).and_then(Value::as_str) {
                    let t = s.trim();
                    if !t.is_empty() {
                        out.push(t.to_string());
                    }
                }
            }
        }
        Value::String(s) => {
            let t = s.trim();
            if !t.is_empty() {
                out.push(t.to_string());
            }
        }
        _ => {}
    }
}
