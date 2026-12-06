//! 素材查询：文件夹树、素材卡片列表与计数。
//!
//! ## 为什么单独成模块
//!
//! `db/folders.rs` 只管 folders 表本身的 CRUD；这里负责**跨表读**
//! （folders + assets + asset_folders + tags）并投影成前端需要的形状。
//! 分开后 `db/` 保持「单表或紧邻表」的纯粹性，查询层可以自由加
//! 聚合与分页而不污染底层。
//!
//! ## 拆分成两个文件（红线 8）
//!
//! | 文件 | 职责 |
//! |---|---|
//! | `query.rs`（本文件） | 类型定义、文件夹树、库信息、行映射工具 |
//! | `query_spec.rs` | 条件构建（`QuerySpec`）与 `query_assets` / `count_assets` |
//!
//! 拆分依据是**关注点**：条件组合会随 Slice 增长（Step 1.3 加了标签
//! 与星级），而类型与树组装基本稳定。
//!
//! ## 分页策略
//!
//! 用 `LIMIT/OFFSET` 而不是游标。原因：
//! - 文件夹内素材量最大约 900（实测），OFFSET 的深分页问题不存在
//! - 排序键是 `imported_at, id` 的稳定组合，翻页不会漏项或重复
//! - 前端瀑布流是整体加载后虚拟滚动，不需要「无限加载」

use rusqlite::Connection;

use crate::error::{MiaoError, MiaoResult};

/// 文件夹树节点（含子节点，供左侧栏直接渲染）。
#[derive(Debug, Clone, PartialEq)]
pub struct FolderNode {
    pub id: String,
    pub name: String,
    /// 该文件夹**直接**包含的素材数（不含子文件夹）
    pub asset_count: i64,
    /// 该文件夹及其所有子孙的素材总数（去重）
    pub total_count: i64,
    pub color: Option<String>,
    pub icon: Option<String>,
    pub children: Vec<FolderNode>,
}

/// 一个素材的卡片级信息（足以渲染瀑布流卡片）。
#[derive(Debug, Clone, PartialEq)]
pub struct AssetCard {
    pub id: String,
    pub file_name: String,
    pub ext: String,
    /// BLAKE3 哈希，前端用它拼 `asset-thumb://` URL
    pub file_hash: String,
    pub natural_width: i64,
    pub natural_height: i64,
    /// 预计算的 宽/高，缺失时为 1.0（红线 5）
    pub aspect_ratio: f64,
    pub rating: i64,
    pub note: String,
    pub source_url: String,
    /// 原文件绝对路径，用于 `asset-raw://` 与 Lightbox（Step 1.5）
    pub abs_path: String,
    /// 所属卷离线（素材自身标记或根目录标记，任一为真）
    pub is_offline: bool,
    /// HDR 编码范式（`'none' | 'scene_linear' | 'pq' | 'hlg' | 'gain_map'`）
    pub hdr_type: String,
}

/// folders 表读出的原始行：(id, parent_id, name, color, icon)。
///
/// 单独起别名是 clippy 的要求（`type_complexity`），也确实更可读：
/// 组树用到 5 个字段，内联写元组类型会淹没在括号里。
type FolderRow = (String, Option<String>, String, Option<String>, Option<String>);

/// 列出**全部**文件夹并组装成树。
///
/// 一次查完再在内存里组树：519 个文件夹的量级下，
/// 递归查数据库会是 519 次往返，而全量拉取只有 1 次。
pub fn folder_tree(conn: &Connection) -> MiaoResult<Vec<FolderNode>> {
    // 1) 拉全部文件夹
    let mut stmt = conn
        .prepare(
            "SELECT id, parent_id, name, color, icon FROM folders ORDER BY sort_order ASC",
        )
        .map_err(db_err)?;
    let rows: Vec<FolderRow> = stmt
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .map_err(db_err)?
        .map(|r| r.map_err(db_err))
        .collect::<MiaoResult<Vec<_>>>()?;

    // 2) 每个文件夹的直接素材数。
    //    必须 JOIN assets 过滤 is_trashed —— 否则回收站里的素材
    //    仍会被计入左侧栏的数字，用户会看到「0 个素材的文件夹显示 5」。
    let mut counts: std::collections::HashMap<String, i64> = Default::default();
    let mut cstmt = conn
        .prepare(
            "SELECT af.folder_id, COUNT(*)
             FROM asset_folders af
             JOIN assets a ON a.id = af.asset_id
             WHERE a.is_trashed = 0
             GROUP BY af.folder_id",
        )
        .map_err(db_err)?;
    let crow = cstmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(db_err)?;
    for row in crow {
        let (fid, n) = row.map_err(db_err)?;
        counts.insert(fid, n);
    }

    // 2.5) 每个文件夹及其所有子孙的去重素材总数（同一素材同时归属父子或多个子目录时不重复计数）。
    //      使用 UNION（而非 UNION ALL）使递归 CTE 天然免疫环路并去重 (folder_id, anc_id)。
    let mut total_counts: std::collections::HashMap<String, i64> = Default::default();
    let mut tstmt = conn
        .prepare(
            "WITH RECURSIVE anc(folder_id, anc_id) AS (
                 SELECT id, id FROM folders
                 UNION
                 SELECT anc.folder_id, f.parent_id
                 FROM anc
                 JOIN folders f ON f.id = anc.anc_id
                 WHERE f.parent_id IS NOT NULL
             )
             SELECT anc.anc_id, COUNT(DISTINCT af.asset_id)
             FROM anc
             JOIN asset_folders af ON af.folder_id = anc.folder_id
             JOIN assets a ON a.id = af.asset_id
             WHERE a.is_trashed = 0
             GROUP BY anc.anc_id",
        )
        .map_err(db_err)?;
    let trow = tstmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(db_err)?;
    for row in trow {
        let (fid, n) = row.map_err(db_err)?;
        total_counts.insert(fid, n);
    }

    // 3) 组树：先建 id → 节点 的映射，再按 parent 挂接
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

    let index_of: std::collections::HashMap<&str, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, (id, _, _, _, _))| (id.as_str(), i))
        .collect();

    // 子节点收集（用下标避免借用冲突）
    let mut children_of: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    let mut roots: Vec<usize> = Vec::new();
    for (i, (_, parent, _, _, _)) in rows.iter().enumerate() {
        match parent.as_deref().and_then(|p| index_of.get(p).copied()) {
            Some(pi) => children_of[pi].push(i),
            None => roots.push(i),
        }
    }

    // 自底向上组装子树（total_count 已由去重 CTE 精确算出，不再简单累加避免多分组重复计数）。
    // 递归深度 = 文件夹树深度（实测 ≤5），不会爆栈。
    fn build(idx: usize, nodes: &mut Vec<FolderNode>, children_of: &[Vec<usize>]) {
        let kids = children_of[idx].clone();
        let mut built = Vec::with_capacity(kids.len());
        for k in kids {
            build(k, nodes, children_of);
            let child = std::mem::replace(
                &mut nodes[k],
                FolderNode {
                    id: String::new(),
                    name: String::new(),
                    asset_count: 0,
                    total_count: 0,
                    color: None,
                    icon: None,
                    children: Vec::new(),
                },
            );
            built.push(child);
        }
        nodes[idx].children = built;
    }

    let mut out = Vec::with_capacity(roots.len());
    for r in roots {
        build(r, &mut nodes, &children_of);
        out.push(std::mem::replace(
            &mut nodes[r],
            FolderNode {
                id: String::new(),
                name: String::new(),
                asset_count: 0,
                total_count: 0,
                color: None,
                icon: None,
                children: Vec::new(),
            },
        ));
    }

    Ok(out)
}

/// 查询参数。
///
/// ## 多个条件之间是 AND
///
/// `folder_id` / `folder_exact_id` / `tag_ids` / `only_orphans` / `min_rating`
/// 多类条件**同时生效**时取交集（「人像文件夹里、带 UI 标签、4 星以上」）。
/// 唯一的例外是 `tag_ids` 内部可以由 `tag_mode` 决定 AND / OR。
///
/// `folder_id` 与 `folder_exact_id` 若同时给出则取交集
/// （某素材既要落在子树内、又要直接挂在指定文件夹上）——
/// 这在语义上是「该文件夹自己有、且它也在子树内」，实际等于
/// 「仅该层」。刻意不做「自动忽略其中一个」的兜底：那会掩盖
/// 调用方的逻辑错误。
/// 画廊排序字段（MiaoPic v3：支持导入时间 / 修改时间 / 名称 / 分辨率 / 体积 / 评分 / 随机灵感）。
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

#[derive(Debug, Clone, Default)]
pub struct AssetQuery {
    /// 限定文件夹（**含子孙**）；None 表示全库
    pub folder_id: Option<String>,
    /// 限定文件夹（**仅该层，不含子孙**）——Step 1.4 的 `./` 作用域。
    pub folder_exact_id: Option<String>,
    /// 无文件夹（孤儿）素材
    pub only_orphans: bool,
    /// 标签 ID 列表（Step 1.3）。空 = 不过滤
    pub tag_ids: Vec<String>,
    /// 标签组合方式，默认 `Or`
    pub tag_mode: TagMatchMode,
    /// 只查**没有**任何标签的素材（Step 1.3）
    pub untagged: bool,
    /// 最低星级（含）；0 = 不限（Step 1.3）
    pub min_rating: i64,
    /// 只查回收站素材（Step 1.7+ TODO-TRASH）；false 时严格限定 `is_trashed = 0`
    pub only_trashed: bool,
    /// v3 视觉分面：扩展名集合（支持 'png'/'jpg'/'webp'/'psd'/'svg'/'raw'/'hdr'）
    pub extensions: Vec<String>,
    /// v3 视觉分面：画幅形态（'landscape' | 'portrait' | 'square' | 'ultrawide' | 'tall'）
    pub orientation: Option<String>,
    /// v3 视觉分面：最低长边像素（例如 3840=4K+, 2048=2K+, 1280=HD+）
    pub min_width: Option<i64>,
    /// v3 视觉分面：仅看 HDR 素材
    pub only_hdr: bool,
    /// v3 视觉分面：色彩模式筛选（例如 'CMYK'）
    pub color_mode: Option<String>,
    /// v3 排序字段
    pub sort_field: SortField,
    /// v3 排序方向
    pub sort_order: SortOrder,
    /// v3 随机漫游种子（配合 `SortField::Random` 保证分页与刷新稳定）
    pub random_seed: u64,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// 标签组合方式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TagMatchMode {
    /// 素材必须**同时**带所有这些标签
    And,
    /// 素材带**任意**一个即可（默认）
    #[default]
    Or,
}

impl TagMatchMode {
    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s {
            "and" => Ok(TagMatchMode::And),
            "or" | "" => Ok(TagMatchMode::Or),
            other => Err(MiaoError::InvalidArgs(format!(
                "未知标签组合方式 {other:?}，只允许 and / or"
            ))),
        }
    }
}

impl AssetQuery {
    /// 默认分页上限。1 万张是瀑布流的设计上限（Step 0.4 的验收规模）。
    pub const DEFAULT_LIMIT: i64 = 10_000;
}

/// 按条件取素材卡片。
///
/// 实现见 `query_spec.rs`（与 `count_assets` 共用条件构造）。
pub fn query_assets(conn: &Connection, q: &AssetQuery) -> MiaoResult<Vec<AssetCard>> {
    super::query_spec::query_assets(conn, q)
}

/// 按精确 ID 列表分片查询卡片并严格保序（供相似图反查等按 ID 集合渲染场景）。
pub fn query_assets_by_ids(conn: &Connection, asset_ids: &[String]) -> MiaoResult<Vec<AssetCard>> {
    super::query_spec::query_assets_by_ids(conn, asset_ids)
}

/// 统计某条件下的素材总数。
///
/// 实现见 `query_spec.rs` —— 与 `query_assets` 共用条件构造，
/// 因此两边的筛选语义**不可能走偏**。
///
/// 这个不变量正是 Step 1.2 漏改 `count_assets` 那个 `\u{1}` bug 的根治办法。
pub fn count_assets(conn: &Connection, q: &AssetQuery) -> MiaoResult<i64> {
    super::query_spec::count_assets(conn, q)
}

/// 当前库的根目录信息（前端显示库名）。
#[derive(Debug, Clone, PartialEq)]
pub struct LibraryInfo {
    pub root_id: String,
    pub name: String,
    pub root_path: String,
    pub mode: String,
    pub asset_count: i64,
}

/// 取第一个（当前仅支持单库）根目录信息。
pub fn library_info(conn: &Connection) -> MiaoResult<Option<LibraryInfo>> {
    conn.query_row(
        "SELECT r.id, r.name, r.root_path, r.mode,
                (SELECT COUNT(*) FROM assets a WHERE a.root_id = r.id AND a.is_trashed = 0)
         FROM library_roots r ORDER BY r.created_at ASC LIMIT 1",
        [],
        |r| {
            Ok(LibraryInfo {
                root_id: r.get(0)?,
                name: r.get(1)?,
                root_path: r.get(2)?,
                mode: r.get(3)?,
                asset_count: r.get(4)?,
            })
        },
    )
    .ok()
    .map_or(Ok(None), |v| Ok(Some(v)))
}

/// 物化路径的前缀上界（不含），用于 `path >= p AND path < upper` 范围查询。
///
/// ## 为什么不能用 `p + '\u{1}'`
///
/// 直觉上「在路径后加一个极小字符」能得到最小后继，但这是**错的**：
/// `"/id1/" < "/id1/id2/"` 成立，而 `"/id1/\u{1}" < "/id1/id2/"` **不成立** ——
/// 因为 `\u{1}` 的码位（1）远小于 `i`（105），加上它反而把上界拉到了
/// 子路径**下方**，导致所有子孙都被排除。
///
/// 实测就是这个 bug：查根文件夹只返回根自己的素材，孙辈全丢。
///
/// ## 正确做法
///
/// 用 Unicode 最大码位 `U+10FFFF` 作后缀 —— 任何合法路径字符都小于它，
/// 因此所有以 p 为前缀的串都 < 该上界。
pub fn prefix_upper_bound(path: &str) -> String {
    format!("{path}\u{10FFFF}")
}

/// 从行映射出卡片。
///
/// 列顺序必须与 `query_spec.rs` 的 `CARD_COLS` 完全一致 ——
/// 这是跨文件的隐式契约，改任一边都要同步。
pub fn map_card(r: &rusqlite::Row<'_>) -> rusqlite::Result<AssetCard> {
    let root_path: String = r.get(10)?;
    let rel_path: String = r.get(11)?;
    // 用 POSIX 拼接：rel_path 是 POSIX 风格，Windows 上也能被系统 API 识别
    let abs_path = if rel_path.is_empty() {
        root_path
    } else {
        format!("{}/{}", root_path.trim_end_matches(['/', '\\']), rel_path)
    };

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
        abs_path,
        is_offline: r.get::<_, i64>(12)? == 1,
        hdr_type: r.get::<_, String>(13).unwrap_or_else(|_| "none".to_string()),
    })
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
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
