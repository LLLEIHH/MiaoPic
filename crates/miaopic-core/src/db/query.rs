//! 素材查询：文件夹树、素材卡片列表、库信息与行映射。
//!
//! 列表/计数条件构造与执行见 `query_spec.rs`。

use std::collections::HashMap;

use rusqlite::Connection;

use crate::error::{MiaoError, MiaoResult};

use super::util::join_root_rel;

/// 文件夹树节点（含子节点，供左侧栏直接渲染）。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderNode {
    pub id: String,
    pub name: String,
    /// 直接包含的素材数（不含子文件夹）
    pub asset_count: i64,
    /// 该文件夹及其全部子孙的素材总数（去重）
    pub total_count: i64,
    pub color: Option<String>,
    pub icon: Option<String>,
    pub children: Vec<FolderNode>,
}

/// 一个素材的卡片级信息（供瀑布流渲染）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetCard {
    pub id: String,
    pub file_name: String,
    pub ext: String,
    pub file_hash: String,
    pub natural_width: i64,
    pub natural_height: i64,
    pub aspect_ratio: f64,
    pub rating: i64,
    pub note: String,
    pub source_url: String,
    pub abs_path: String,
    pub is_offline: bool,
    pub hdr_type: String,
    pub is_hdr: bool,
    pub media_kind: String,
    pub duration_ms: i64,
    pub color_mode: String,
    pub bit_depth: i64,
    pub icc_profile: Option<String>,
    pub top_colors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack_id: Option<String>,
    #[serde(default)]
    pub stack_count: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stack_title: String,
    #[serde(default)]
    pub provenance_type: String,
}

type FolderRow = (String, Option<String>, String, Option<String>, Option<String>);

fn query_count_map(conn: &Connection, sql: &str) -> MiaoResult<HashMap<String, i64>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
    Ok(rows.collect::<Result<HashMap<_, _>, _>>()?)
}

/// 列出全部文件夹并组装成树（含直接计数与去重递归计数）。
pub fn folder_tree(conn: &Connection) -> MiaoResult<Vec<FolderNode>> {
    let rows: Vec<FolderRow> = conn
        .prepare("SELECT id, parent_id, name, color, icon FROM folders ORDER BY sort_order ASC, id ASC")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
        .collect::<Result<Vec<_>, _>>()?;

    // 过滤回收站素材，统计每个文件夹直接素材数
    let counts = query_count_map(
        conn,
        "SELECT af.folder_id, COUNT(*)
         FROM asset_folders af
         JOIN assets a ON a.id = af.asset_id
         WHERE a.is_trashed = 0
         GROUP BY af.folder_id",
    )?;

    // 使用 UNION（非 UNION ALL）递归 CTE 天然免疫环路并去重多分组计数
    let total_counts = query_count_map(
        conn,
        "WITH RECURSIVE anc(folder_id, anc_id) AS (
             SELECT id, id FROM folders
             UNION
             SELECT anc.folder_id, f.parent_id
             FROM anc JOIN folders f ON f.id = anc.anc_id
             WHERE f.parent_id IS NOT NULL
         )
         SELECT anc.anc_id, COUNT(DISTINCT af.asset_id)
         FROM anc
         JOIN asset_folders af ON af.folder_id = anc.folder_id
         JOIN assets a ON a.id = af.asset_id
         WHERE a.is_trashed = 0
         GROUP BY anc.anc_id",
    )?;

    let mut nodes: Vec<FolderNode> = rows
        .iter()
        .map(|(id, _, name, color, icon)| FolderNode {
            id: id.clone(),
            name: name.clone(),
            asset_count: counts.get(id).copied().unwrap_or(0),
            total_count: total_counts.get(id).copied().unwrap_or(0),
            color: color.clone(),
            icon: icon.clone(),
            children: Vec::new(),
        })
        .collect();

    let index_of: HashMap<&str, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, (id, ..))| (id.as_str(), i))
        .collect();

    let mut children_of: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    let mut roots = Vec::new();
    for (i, (_, parent, ..)) in rows.iter().enumerate() {
        match parent.as_deref().and_then(|p| index_of.get(p).copied()) {
            Some(pi) => children_of[pi].push(i),
            None => roots.push(i),
        }
    }

    fn build(idx: usize, nodes: &mut [FolderNode], children_of: &[Vec<usize>]) {
        let mut built = Vec::with_capacity(children_of[idx].len());
        for &k in &children_of[idx] {
            build(k, nodes, children_of);
            built.push(std::mem::take(&mut nodes[k]));
        }
        nodes[idx].children = built;
    }

    Ok(roots
        .into_iter()
        .map(|r| {
            build(r, &mut nodes, &children_of);
            std::mem::take(&mut nodes[r])
        })
        .collect())
}

/// 画廊排序字段。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SortField {
    #[default]
    ImportedAt,
    Mtime,
    FileName,
    Resolution,
    FileSize,
    Rating,
    Random,
}

impl SortField {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "mtime" | "modified" => Self::Mtime,
            "name" | "filename" | "file_name" => Self::FileName,
            "resolution" | "pixels" | "dims" => Self::Resolution,
            "size" | "filesize" | "file_size" => Self::FileSize,
            "rating" | "stars" => Self::Rating,
            "random" | "shuffle" => Self::Random,
            _ => Self::ImportedAt,
        }
    }
}

/// 排序方向。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SortOrder {
    #[default]
    Desc,
    Asc,
}

impl SortOrder {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "asc" => Self::Asc,
            _ => Self::Desc,
        }
    }
}

/// 标签组合方式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TagMatchMode {
    And,
    #[default]
    Or,
}

impl TagMatchMode {
    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s {
            "and" => Ok(Self::And),
            "or" | "" => Ok(Self::Or),
            other => Err(MiaoError::InvalidArgs(format!(
                "未知标签组合方式 {other:?}，只允许 and / or"
            ))),
        }
    }
}

/// 查询参数（多条件取 AND 交集，`tag_ids` 内部按 `tag_mode` 决定 AND / OR）。
#[derive(Debug, Clone, Default)]
pub struct AssetQuery {
    pub folder_id: Option<String>,
    pub folder_exact_id: Option<String>,
    pub only_orphans: bool,
    pub tag_ids: Vec<String>,
    pub tag_mode: TagMatchMode,
    pub untagged: bool,
    pub min_rating: i64,
    pub only_trashed: bool,
    pub extensions: Vec<String>,
    pub orientation: Option<String>,
    pub min_width: Option<i64>,
    pub only_hdr: bool,
    pub color_mode: Option<String>,
    pub collapse_stacks: bool,
    pub expanded_stack_ids: Vec<String>,
    pub collapsed_stack_ids: Vec<String>,
    pub sort_field: SortField,
    pub sort_order: SortOrder,
    pub random_seed: u64,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

impl AssetQuery {
    /// 默认分页上限。
    pub const DEFAULT_LIMIT: i64 = 10_000;
}

/// 按条件取素材卡片。
pub fn query_assets(conn: &Connection, q: &AssetQuery) -> MiaoResult<Vec<AssetCard>> {
    super::query_spec::query_assets(conn, q)
}

/// 按精确 ID 列表分片查询卡片并严格保序（默认过滤已入回收站素材）。
pub fn query_assets_by_ids(conn: &Connection, asset_ids: &[String]) -> MiaoResult<Vec<AssetCard>> {
    query_assets_by_ids_filtered(conn, asset_ids, false)
}

/// 按精确 ID 列表分片查询卡片并严格保序（支持 `only_trashed` 筛选常规或回收站素材）。
pub fn query_assets_by_ids_filtered(
    conn: &Connection,
    asset_ids: &[String],
    only_trashed: bool,
) -> MiaoResult<Vec<AssetCard>> {
    super::query_spec::query_assets_by_ids_filtered(conn, asset_ids, only_trashed)
}

/// 统计某条件下的素材总数。
pub fn count_assets(conn: &Connection, q: &AssetQuery) -> MiaoResult<i64> {
    super::query_spec::count_assets(conn, q)
}

/// 侧栏全局计数快照（单次聚合扫描替代 4 遍全表计数）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LibraryCounts {
    pub all: i64,
    pub orphans: i64,
    pub untagged: i64,
    pub trashed: i64,
}

/// 单遍聚合查询 `all` / `orphans` / `untagged` / `trashed` 四项库计数。
pub fn library_counts(conn: &Connection) -> MiaoResult<LibraryCounts> {
    let row = conn
        .prepare_cached(
            "SELECT
                COALESCE(SUM(CASE WHEN a.is_trashed = 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN a.is_trashed = 0 AND NOT EXISTS (
                    SELECT 1 FROM asset_folders af WHERE af.asset_id = a.id
                ) THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN a.is_trashed = 0 AND NOT EXISTS (
                    SELECT 1 FROM asset_tags at WHERE at.asset_id = a.id
                ) THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN a.is_trashed = 1 THEN 1 ELSE 0 END), 0)
             FROM assets a",
        )?
        .query_row([], |r| {
            Ok(LibraryCounts {
                all: r.get(0)?,
                orphans: r.get(1)?,
                untagged: r.get(2)?,
                trashed: r.get(3)?,
            })
        })?;
    Ok(row)
}

/// 当前库的根目录信息。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryInfo {
    pub root_id: String,
    pub name: String,
    pub root_path: String,
    pub mode: String,
    pub library_kind: String,
    pub asset_count: i64,
}

/// 取当前库主根目录信息（结合 `LibraryKind` 单一事实源解析主根）。
pub fn library_info(conn: &Connection) -> MiaoResult<Option<LibraryInfo>> {
    let kind = super::indexed_fs::detect_library_kind(conn)?;
    let primary_root_id: Option<String> = match kind {
        super::indexed_fs::LibraryKind::NasShared => {
            super::indexed_fs::nas_shared_root(conn)?.map(|(r, _)| r.id)
        }
        super::indexed_fs::LibraryKind::LocalIndexed => {
            super::plugin_store::kv_get(
                conn,
                super::indexed_fs::LIB_KV_PLUGIN_ID,
                super::indexed_fs::LIB_KV_PRIMARY_INDEXED_ROOT,
            )?
            .and_then(|raw| {
                let s = serde_json::from_str::<String>(&raw).unwrap_or(raw);
                let t = s.trim().to_string();
                (!t.is_empty()).then_some(t)
            })
        }
        super::indexed_fs::LibraryKind::Managed => conn
            .query_row(
                "SELECT id FROM library_roots WHERE mode = 'managed' ORDER BY created_at ASC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .ok(),
    };

    let sql_by_id = "SELECT r.id, r.name, r.root_path, r.mode,
                            (SELECT COUNT(*) FROM assets a WHERE a.root_id = r.id AND a.is_trashed = 0)
                     FROM library_roots r WHERE r.id = ?1 LIMIT 1";
    let sql_first = "SELECT r.id, r.name, r.root_path, r.mode,
                            (SELECT COUNT(*) FROM assets a WHERE a.root_id = r.id AND a.is_trashed = 0)
                     FROM library_roots r ORDER BY r.created_at ASC LIMIT 1";
    let kind_str = kind.as_str().to_string();
    let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<LibraryInfo> {
        Ok(LibraryInfo {
            root_id: r.get(0)?,
            name: r.get(1)?,
            root_path: r.get(2)?,
            mode: r.get(3)?,
            library_kind: kind_str.clone(),
            asset_count: r.get(4)?,
        })
    };

    if let Some(rid) = primary_root_id {
        if let Ok(info) = conn.query_row(sql_by_id, [rid], map_row) {
            return Ok(Some(info));
        }
    }
    Ok(conn.query_row(sql_first, [], map_row).ok())
}

/// 物化路径的前缀排他上界（用于 `path >= p AND path < upper` 范围索引扫描）。
pub fn prefix_upper_bound(path: &str) -> String {
    super::util::prefix_upper_bound(path)
}

/// 从行映射出卡片（列序须与 `query_spec.rs::CARD_COLS` 一致）。
pub fn map_card(r: &rusqlite::Row<'_>) -> rusqlite::Result<AssetCard> {
    let (root_path, rel_path): (String, String) = (r.get(10)?, r.get(11)?);
    let hdr_type = r.get::<_, String>(13).unwrap_or_else(|_| "none".to_string());
    let is_hdr = !hdr_type.is_empty() && hdr_type != "none";
    Ok(AssetCard {
        id: r.get(0)?,
        file_name: r.get(1)?,
        ext: r.get(2)?,
        file_hash: r.get(3)?,
        natural_width: r.get(4)?,
        natural_height: r.get(5)?,
        aspect_ratio: r.get(6)?,
        rating: r.get(7)?,
        note: r.get(8)?,
        source_url: r.get(9)?,
        abs_path: join_root_rel(&root_path, &rel_path),
        is_offline: r.get::<_, i64>(12)? == 1,
        hdr_type,
        is_hdr,
        color_mode: r.get::<_, String>(14).unwrap_or_else(|_| "RGB".to_string()),
        bit_depth: r.get::<_, i64>(15).unwrap_or(8),
        icc_profile: r.get::<_, Option<String>>(16).unwrap_or(None),
        media_kind: r.get::<_, String>(17).unwrap_or_else(|_| "image".to_string()),
        duration_ms: r.get::<_, i64>(18).unwrap_or(0),
        top_colors: Vec::new(),
        stack_id: None,
        stack_count: 0,
        stack_title: String::new(),
        provenance_type: String::new(),
    })
}

#[cfg(test)]
#[path = "query_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "query_tests2.rs"]
mod tests2;

#[cfg(test)]
#[path = "tag_query_tests.rs"]
mod tag_tests;

#[cfg(test)]
#[path = "tag_combo_tests.rs"]
mod tag_combo_tests;
