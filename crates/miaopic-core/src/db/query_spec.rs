//! 查询条件构建与执行：`query_assets` / `count_assets`。
//!
//! 从 `query.rs` 拆出（红线 8：单文件 ≤ 400 行）。
//!
//! ## 为什么把所有条件拼成一条 SQL 而不是分支
//!
//! Step 1.2 时这里是三条互斥的 `if` 分支（孤儿 / 文件夹 / 全库）。
//! Step 1.3 加入标签与星级后组合爆炸：文件夹 × 标签 AND/OR × 星级
//! 会是 2×3×3 条分支，且每条都要单独写 COUNT 版本 —— 必然漏。
//!
//! 改成 [`QuerySpec`] + 条件累加：所有条件都是**可选 AND 追加**，
//! 查询与计数共用同一份条件构造，从根本上消除「改了一处漏另一处」。
//!
//! 这正是 Step 1.2 漏改 `count_assets` 那个 `\u{1}` bug 的根治办法：
//! 当时 `query_assets` 修了前缀上界，`count_assets` 还留着旧写法，
//! 表现为「文件夹里能看到 30 张，左侧数字显示 3」。

use rusqlite::Connection;

use crate::error::{MiaoError, MiaoResult};

use super::query::{
    map_card, prefix_upper_bound, AssetCard, AssetQuery, SortField, SortOrder, TagMatchMode,
};

/// 卡片查询的列清单（含离线合并表达式）。
///
/// 列顺序必须与 `query.rs::map_card` 的下标完全一致 ——
/// 这是跨文件的隐式契约。
const CARD_COLS: &str = "a.id, a.file_name, a.ext, a.file_hash, a.natural_width,
                        a.natural_height, a.aspect_ratio, a.rating, a.note, a.source_url,
                        r.root_path, a.rel_path,
                        CASE WHEN a.is_offline = 1 OR r.is_offline = 1 THEN 1 ELSE 0 END,
                        a.hdr_type";

/// 一份可复用的查询规格：JOIN、WHERE 条件与绑定值。
///
/// 查询与计数**共用**它，因此两者的筛选语义不可能走偏。
///
/// ## 为什么是 `pub(crate)` 而不是私有（Step 1.4）
///
/// Omni-Bar 指令检索（`search/sql.rs`）需要往同一份规格上**追加**
/// 条件（`W/H/R/S/F/T/*/C/D` 与 FTS 关键词）。让它复用 `QuerySpec`
/// 而不是另写一套查询器，是 TODO.md 明确的要求 —— 否则「搜索结果
/// 与搜索计数对不上」这类 bug 会以新形态复活。
///
/// 暴露的接口刻意只有三个：`new` / `bind` / `push_condition`。
/// `joins` 与 `where_clause` 不对检索层开放，因为「怎么 JOIN」
/// 属于查询引擎的职责，不该由调用方决定。
pub(crate) struct QuerySpec {
    joins: String,
    /// 每个元素是条件片段（不含 `AND` 前缀，由 `where_clause` 加）
    conditions: Vec<String>,
    binds: Vec<Box<dyn rusqlite::ToSql>>,
    /// true = 只查回收站（`is_trashed = 1`）；false = 常规画廊/检索（`is_trashed = 0`）
    trashed_only: bool,
    /// 可选排序覆盖（例如内存 CIELAB 色彩检索按 ΔE 升序 `_cm.key ASC, a.id ASC`）
    order_override: Option<String>,
}

impl QuerySpec {
    pub(crate) fn new() -> Self {
        Self {
            joins: String::new(),
            conditions: Vec::new(),
            binds: Vec::new(),
            trashed_only: false,
            order_override: None,
        }
    }

    /// 追加一个绑定值，返回它在 SQL 里的占位符编号（从 1 开始）。
    pub(crate) fn bind(&mut self, value: Box<dyn rusqlite::ToSql>) -> usize {
        self.binds.push(value);
        self.binds.len()
    }

    /// 追加一个条件（不带绑定值）。
    pub(crate) fn push_condition(&mut self, sql: impl Into<String>) {
        self.conditions.push(sql.into());
    }

    /// 追加一个 JOIN 片段（供内存色卡索引 `JOIN json_each(?n)` 驱动查询使用）。
    pub(crate) fn push_join(&mut self, sql: impl AsRef<str>) {
        self.joins.push_str(sql.as_ref());
    }

    /// 指定优先排序子句（如 ΔE 色差升序）。
    pub(crate) fn set_order_override(&mut self, sql: impl Into<String>) {
        self.order_override = Some(sql.into());
    }

    /// WHERE 子句（含 `WHERE` 关键字）。
    ///
    /// **`a.is_trashed = 0` 恒在**，不是可选条件 —— 它是所有查询的
    /// 基线（回收站素材永不进画廊）。早期版本把它写在
    /// `if !conditions.is_empty()` 里面，导致「无筛选条件时回收站
    /// 素材全部泄漏到全库视图」。这类 bug 很隐蔽：只在用户
    /// 清空筛选后才出现。
    fn where_clause(&self) -> String {
        let mut out = String::from(if self.trashed_only {
            "\n  WHERE a.is_trashed = 1"
        } else {
            "\n  WHERE a.is_trashed = 0"
        });
        for c in &self.conditions {
            out.push_str("\n  AND ");
            out.push_str(c);
        }
        out
    }
}

/// 把 `AssetQuery` 编译成 `QuerySpec`。
fn build_spec(conn: &Connection, q: &AssetQuery) -> MiaoResult<QuerySpec> {
    let mut spec = QuerySpec::new();
    spec.trashed_only = q.only_trashed;

    // ---- 1) 文件夹子树（含子孙）----
    if let Some(folder_id) = &q.folder_id {
        let path: String = conn
            .query_row("SELECT path FROM folders WHERE id = ?1", [folder_id], |r| {
                r.get(0)
            })
            .map_err(|_| MiaoError::AssetNotFound(format!("文件夹 {folder_id} 不存在")))?;

        // 非关联 IN 子查询：让 SQLite 优先走 idx_folders_path + idx_asset_folders_folder
        // 仅取出目标子树内的 asset_id 集合，再按主键回表 assets（复杂度 O(文件夹素材数)，避免大库全表扫描）。
        let path_n = spec.bind(Box::new(path.clone()));
        let upper_n = spec.bind(Box::new(prefix_upper_bound(&path)));
        spec.push_condition(format!(
            "a.id IN (SELECT af.asset_id FROM folders f
                      JOIN asset_folders af ON af.folder_id = f.id
                      WHERE f.path >= ?{path_n} AND f.path < ?{upper_n})"
        ));
    }

    // ---- 2) 文件夹「仅当前层」（Step 1.4 的 `./` 作用域，不含子孙）----
    if let Some(folder_id) = &q.folder_exact_id {
        // 非关联 IN 走 idx_asset_folders_folder(folder_id, asset_id) 索引驱动，避免全表扫描 assets。
        let n = spec.bind(Box::new(folder_id.clone()));
        spec.push_condition(format!(
            "a.id IN (SELECT af.asset_id FROM asset_folders af
                      WHERE af.folder_id = ?{n})"
        ));
    }

    // ---- 3) 孤儿（无任何文件夹归属）----
    if q.only_orphans {
        spec.push_condition(
            "NOT EXISTS (SELECT 1 FROM asset_folders af WHERE af.asset_id = a.id)",
        );
    }

    // ---- 4) 标签筛选（非关联 IN 子查询，驱动 idx_asset_tags_tag(tag_id, asset_id) 覆盖索引）----
    if !q.tag_ids.is_empty() {
        let mut unique_tags: Vec<&String> = Vec::with_capacity(q.tag_ids.len());
        let mut seen = std::collections::HashSet::with_capacity(q.tag_ids.len());
        for id in &q.tag_ids {
            if seen.insert(id.as_str()) {
                unique_tags.push(id);
            }
        }
        match q.tag_mode {
            TagMatchMode::Or => {
                let placeholders = unique_tags
                    .iter()
                    .map(|id| format!("?{}", spec.bind(Box::new((*id).clone()))))
                    .collect::<Vec<_>>()
                    .join(",");
                spec.push_condition(format!(
                    "a.id IN (SELECT at.asset_id FROM asset_tags at
                              WHERE at.tag_id IN ({placeholders}))"
                ));
            }
            TagMatchMode::And => {
                if unique_tags.len() == 1 {
                    let n = spec.bind(Box::new(unique_tags[0].clone()));
                    spec.push_condition(format!(
                        "a.id IN (SELECT at.asset_id FROM asset_tags at
                                  WHERE at.tag_id = ?{n})"
                    ));
                } else {
                    let placeholders = unique_tags
                        .iter()
                        .map(|id| format!("?{}", spec.bind(Box::new((*id).clone()))))
                        .collect::<Vec<_>>()
                        .join(",");
                    let want = spec.bind(Box::new(unique_tags.len() as i64));
                    // (asset_id, tag_id) 为 asset_tags 联合主键，去重后的 tag_ids 集合内 COUNT(*) 恒等于 COUNT(DISTINCT tag_id)
                    spec.push_condition(format!(
                        "a.id IN (SELECT at.asset_id FROM asset_tags at
                                  WHERE at.tag_id IN ({placeholders})
                                  GROUP BY at.asset_id
                                  HAVING COUNT(*) = ?{want})"
                    ));
                }
            }
        }
    }

    // ---- 5) 未打标 ----
    if q.untagged {
        spec.push_condition("NOT EXISTS (SELECT 1 FROM asset_tags at WHERE at.asset_id = a.id)");
    }

    // ---- 6) 最低星级 ----
    if q.min_rating > 0 {
        let n = spec.bind(Box::new(q.min_rating));
        spec.push_condition(format!("a.rating >= ?{n}"));
    }

    // ---- 7) v3 视觉分面：扩展名 / 格式分组 ----
    if !q.extensions.is_empty() {
        let expanded = expand_format_aliases(&q.extensions);
        if !expanded.is_empty() {
            let placeholders = expanded
                .into_iter()
                .map(|e| format!("?{}", spec.bind(Box::new(e))))
                .collect::<Vec<_>>()
                .join(",");
            // schema 约束 assets.ext 恒存小写（迁移 v6 已规范历史数据），直接等值 IN 命中 idx_assets_ext 索引
            spec.push_condition(format!("a.ext IN ({placeholders})"));
        }
    }

    // ---- 8) v3 视觉分面：画幅形态 ----
    if let Some(orient) = q.orientation.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        match orient.to_ascii_lowercase().as_str() {
            "landscape" => spec.push_condition("a.aspect_ratio > 1.12"),
            "portrait" => spec.push_condition("a.aspect_ratio < 0.88"),
            "square" => spec.push_condition("a.aspect_ratio >= 0.88 AND a.aspect_ratio <= 1.12"),
            "ultrawide" => spec.push_condition("a.aspect_ratio >= 1.9"),
            "tall" => spec.push_condition("a.aspect_ratio <= 0.55"),
            _ => {}
        }
    }

    // ---- 9) v3 视觉分面：最低分辨率（长边） ----
    if let Some(min_w) = q.min_width {
        if min_w > 0 {
            let n = spec.bind(Box::new(min_w));
            spec.push_condition(format!("MAX(a.natural_width, a.natural_height) >= ?{n}"));
        }
    }

    // ---- 10) v3 视觉分面：仅 HDR / 色彩模式 ----
    if q.only_hdr {
        spec.push_condition("a.hdr_type != 'none'");
    }
    if let Some(cm) = q.color_mode.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let n = spec.bind(Box::new(cm.to_ascii_uppercase()));
        spec.push_condition(format!("UPPER(a.color_mode) = ?{n}"));
    }

    Ok(spec)
}

fn order_by_clause(field: SortField, order: SortOrder) -> &'static str {
    let dir = match order {
        SortOrder::Asc => "ASC",
        SortOrder::Desc => "DESC",
    };
    match (field, dir) {
        (SortField::ImportedAt, "ASC") => "a.imported_at ASC, a.id ASC",
        (SortField::ImportedAt, _) => "a.imported_at DESC, a.id ASC",
        (SortField::Mtime, "ASC") => "a.mtime_ms ASC, a.id ASC",
        (SortField::Mtime, _) => "a.mtime_ms DESC, a.id ASC",
        (SortField::FileName, "ASC") => "LOWER(a.file_name) ASC, a.id ASC",
        (SortField::FileName, _) => "LOWER(a.file_name) DESC, a.id ASC",
        (SortField::Resolution, "ASC") => "(a.natural_width * a.natural_height) ASC, a.id ASC",
        (SortField::Resolution, _) => "(a.natural_width * a.natural_height) DESC, a.id ASC",
        (SortField::FileSize, "ASC") => "a.file_size ASC, a.id ASC",
        (SortField::FileSize, _) => "a.file_size DESC, a.id ASC",
        (SortField::Rating, "ASC") => "a.rating ASC, a.imported_at DESC, a.id ASC",
        (SortField::Rating, _) => "a.rating DESC, a.imported_at DESC, a.id ASC",
        (SortField::Random, _) => "a.imported_at DESC, a.id ASC",
    }
}

/// 为 `SortField::Random` 派生 SQLite 安全的双素数同余全局洗牌参数。
///
/// 模数 `M1 = 2_147_483_647`（$2^{31}-1$）与 `M2 = 2_147_483_629` 均小于 $2^{31}$，
/// 中间乘加最大值约 $4.61 \times 10^{18} < \text{i64::MAX}$，绝不触发 SQLite 整数溢出转 REAL，
/// 且同一 `random_seed` 在任意 `LIMIT / OFFSET` 分页下全局顺序 100% 一致、无重复无遗漏。
fn random_order_params(raw_seed: u64) -> (i64, i64, i64, i64) {
    const M1: u64 = 2_147_483_647;
    const M2: u64 = 2_147_483_629;
    let seed = if raw_seed == 0 { 42 } else { raw_seed };
    let mut s = seed ^ 0x9E37_79B9_7F4A_7C15;
    let mut next_u64 = || -> u64 {
        s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = s;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let a1 = (next_u64() % (M1 - 1) + 1) as i64;
    let b1 = (next_u64() % M1) as i64;
    let a2 = (next_u64() % (M2 - 1) + 1) as i64;
    let b2 = (next_u64() % M2) as i64;
    (a1, b1, a2, b2)
}

/// 统一展开格式别名（画廊分面筛选与 Omni-Bar `F=` 指令共用，保证语义 100% 一致）。
pub(crate) fn expand_format_aliases(raw_exts: &[String]) -> Vec<String> {
    let mut expanded: Vec<String> = Vec::with_capacity(raw_exts.len());
    for raw in raw_exts {
        let ext = raw.trim().trim_start_matches('.').to_ascii_lowercase();
        match ext.as_str() {
            "" => {}
            "jpg" | "jpeg" | "jfif" => {
                expanded.push("jpg".into());
                expanded.push("jpeg".into());
                expanded.push("jfif".into());
            }
            "tif" | "tiff" => {
                expanded.push("tif".into());
                expanded.push("tiff".into());
            }
            "heif" | "heic" | "hif" => {
                expanded.push("heif".into());
                expanded.push("heic".into());
                expanded.push("hif".into());
            }
            "psd" | "psb" => {
                expanded.push("psd".into());
                expanded.push("psb".into());
            }
            "raw" => {
                for r in [
                    "dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf",
                    "rw2", "pef", "srw", "3fr", "fff", "iiq", "rwl", "erf", "dcr", "kdc", "mrw",
                    "x3f", "raw",
                ] {
                    expanded.push(r.into());
                }
            }
            "hdr" => {
                for h in ["hdr", "exr", "jxr", "avif", "heic", "heif", "hif"] {
                    expanded.push(h.into());
                }
            }
            other => expanded.push(other.to_string()),
        }
    }
    let mut seen = std::collections::HashSet::with_capacity(expanded.len());
    expanded.retain(|e| seen.insert(e.clone()));
    expanded
}

/// 按条件取素材卡片。
pub fn query_assets(conn: &Connection, q: &AssetQuery) -> MiaoResult<Vec<AssetCard>> {
    let spec = build_spec(conn, q)?;
    run_query(conn, &spec, q)
}

/// 在**已完成条件构建**的规格上执行取卡片（只借用 `&QuerySpec`，不消费规格）。
pub(crate) fn run_query(
    conn: &Connection,
    spec: &QuerySpec,
    q: &AssetQuery,
) -> MiaoResult<Vec<AssetCard>> {
    let limit = q.limit.unwrap_or(AssetQuery::DEFAULT_LIMIT).clamp(1, 100_000);
    let offset = q.offset.unwrap_or(0).max(0);
    let base_binds = spec.binds.len();

    let mut extra_binds: Vec<Box<dyn rusqlite::ToSql>> = Vec::with_capacity(6);
    let order_sql: String = if let Some(ref custom) = spec.order_override {
        custom.clone()
    } else if q.sort_field == SortField::Random {
        let (a1, b1, a2, b2) = random_order_params(q.random_seed);
        let p_a1 = base_binds + 1;
        let p_b1 = base_binds + 2;
        let p_a2 = base_binds + 3;
        let p_b2 = base_binds + 4;
        extra_binds.push(Box::new(a1));
        extra_binds.push(Box::new(b1));
        extra_binds.push(Box::new(a2));
        extra_binds.push(Box::new(b2));
        let dir = match q.sort_order {
            SortOrder::Asc => "ASC",
            SortOrder::Desc => "DESC",
        };
        format!(
            "(((((ABS(a.rowid) % 2147483647) * ?{p_a1} + ?{p_b1}) % 2147483647) * ?{p_a2} + ?{p_b2}) % 2147483629) {dir}, a.id ASC"
        )
    } else {
        order_by_clause(q.sort_field, q.sort_order).to_string()
    };

    let p_limit = base_binds + extra_binds.len() + 1;
    let p_offset = p_limit + 1;
    extra_binds.push(Box::new(limit));
    extra_binds.push(Box::new(offset));

    let sql = format!(
        "SELECT {CARD_COLS}
         FROM assets a
         JOIN library_roots r ON r.id = a.root_id
         {}{}
         ORDER BY {order_sql}
         LIMIT ?{p_limit} OFFSET ?{p_offset}",
        spec.joins,
        spec.where_clause(),
    );

    let mut stmt = conn.prepare(&sql).map_err(db_err)?;
    let mut binds: Vec<&dyn rusqlite::ToSql> =
        Vec::with_capacity(spec.binds.len() + extra_binds.len());
    binds.extend(spec.binds.iter().map(|b| b.as_ref()));
    binds.extend(extra_binds.iter().map(|b| b.as_ref()));

    let rows = stmt.query_map(binds.as_slice(), map_card).map_err(db_err)?;

    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(db_err)?);
    }
    Ok(out)
}

/// 单次 SQL 编译与单遍执行同时获取分页卡片与全量命中总数（`COUNT(*) OVER()`），
/// 彻底消除 `search_ast` 的双重构建与双重 FTS5/JOIN 执行开销。
pub(crate) fn run_query_with_total(
    conn: &Connection,
    spec: &QuerySpec,
    q: &AssetQuery,
) -> MiaoResult<(Vec<AssetCard>, i64)> {
    let limit = q.limit.unwrap_or(AssetQuery::DEFAULT_LIMIT).clamp(1, 100_000);
    let offset = q.offset.unwrap_or(0).max(0);
    let base_binds = spec.binds.len();

    let mut extra_binds: Vec<Box<dyn rusqlite::ToSql>> = Vec::with_capacity(6);
    let order_sql: String = if let Some(ref custom) = spec.order_override {
        custom.clone()
    } else if q.sort_field == SortField::Random {
        let (a1, b1, a2, b2) = random_order_params(q.random_seed);
        let p_a1 = base_binds + 1;
        let p_b1 = base_binds + 2;
        let p_a2 = base_binds + 3;
        let p_b2 = base_binds + 4;
        extra_binds.push(Box::new(a1));
        extra_binds.push(Box::new(b1));
        extra_binds.push(Box::new(a2));
        extra_binds.push(Box::new(b2));
        let dir = match q.sort_order {
            SortOrder::Asc => "ASC",
            SortOrder::Desc => "DESC",
        };
        format!(
            "(((((ABS(a.rowid) % 2147483647) * ?{p_a1} + ?{p_b1}) % 2147483647) * ?{p_a2} + ?{p_b2}) % 2147483629) {dir}, a.id ASC"
        )
    } else {
        order_by_clause(q.sort_field, q.sort_order).to_string()
    };

    let p_limit = base_binds + extra_binds.len() + 1;
    let p_offset = p_limit + 1;
    extra_binds.push(Box::new(limit));
    extra_binds.push(Box::new(offset));

    let sql = format!(
        "SELECT {CARD_COLS}, COUNT(*) OVER() AS _total_cnt
         FROM assets a
         JOIN library_roots r ON r.id = a.root_id
         {}{}
         ORDER BY {order_sql}
         LIMIT ?{p_limit} OFFSET ?{p_offset}",
        spec.joins,
        spec.where_clause(),
    );

    let mut stmt = conn.prepare(&sql).map_err(db_err)?;
    let mut binds: Vec<&dyn rusqlite::ToSql> =
        Vec::with_capacity(spec.binds.len() + extra_binds.len());
    binds.extend(spec.binds.iter().map(|b| b.as_ref()));
    binds.extend(extra_binds.iter().map(|b| b.as_ref()));

    let rows = stmt
        .query_map(binds.as_slice(), |r| {
            let card = map_card(r)?;
            let total: i64 = r.get(14)?;
            Ok((card, total))
        })
        .map_err(db_err)?;

    let mut out = Vec::new();
    let mut total: Option<i64> = None;
    for row in rows {
        let (card, t) = row.map_err(db_err)?;
        if total.is_none() {
            total = Some(t);
        }
        out.push(card);
    }

    let resolved_total = match total {
        Some(t) => t,
        None if offset == 0 => 0,
        // 仅当翻页偏移越过末页导致空结果时，复用同一份 QuerySpec 补一次轻量 COUNT
        None => run_count(conn, spec)?,
    };
    Ok((out, resolved_total))
}

/// 按指定素材 ID 列表精确查询卡片（分片 `IN (...)` 避开参数上限并严格保持输入顺序，自动过滤回收站）。
pub fn query_assets_by_ids(conn: &Connection, asset_ids: &[String]) -> MiaoResult<Vec<AssetCard>> {
    if asset_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut by_id = std::collections::HashMap::with_capacity(asset_ids.len());
    for chunk in asset_ids.chunks(400) {
        let placeholders = (1..=chunk.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT {CARD_COLS}
             FROM assets a
             JOIN library_roots r ON r.id = a.root_id
             WHERE a.is_trashed = 0 AND a.id IN ({placeholders})"
        );
        let binds: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        let mut stmt = conn.prepare(&sql).map_err(db_err)?;
        let rows = stmt.query_map(binds.as_slice(), map_card).map_err(db_err)?;
        for row in rows {
            let card = row.map_err(db_err)?;
            by_id.insert(card.id.clone(), card);
        }
    }
    let mut ordered = Vec::with_capacity(asset_ids.len());
    for id in asset_ids {
        if let Some(card) = by_id.remove(id) {
            ordered.push(card);
        }
    }
    Ok(ordered)
}

/// 统计某条件下的素材总数（前端显示「全部素材 10,000」）。
///
/// 与 [`query_assets`] 共用 [`build_spec`]，因此两边的筛选语义
/// **不可能走偏**。测试 `count_matches_list_for_every_filter_shape`
/// 守这条不变量。
pub fn count_assets(conn: &Connection, q: &AssetQuery) -> MiaoResult<i64> {
    let spec = build_spec(conn, q)?;
    run_count(conn, &spec)
}

/// 在已构建好的规格上计数（检索层复用，保证与 [`run_query`] 同语义）。
pub(crate) fn run_count(conn: &Connection, spec: &QuerySpec) -> MiaoResult<i64> {
    // `where_clause()` 恒带 `is_trashed = 0` 基线，因此不需要再写
    // 一条「全库」特例 SQL —— Step 1.2 时那是两条独立 SQL，
    // 收拢成一条后消除了一整类「改了一条忘了另一条」的风险。
    let sql = format!(
        "SELECT COUNT(*) FROM assets a{} {}",
        spec.joins,
        spec.where_clause()
    );

    let binds: Vec<&dyn rusqlite::ToSql> = spec.binds.iter().map(|b| b.as_ref()).collect();
    conn.query_row(&sql, binds.as_slice(), |r| r.get(0))
        .map_err(db_err)
}

/// 把 `AssetQuery` 编译成 `QuerySpec`（检索层需要先构建再加条件）。
pub(crate) fn build_spec_for_search(
    conn: &Connection,
    q: &AssetQuery,
) -> MiaoResult<QuerySpec> {
    build_spec(conn, q)
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}
