//! 查询条件构建与执行：`QuerySpec` + `query_assets` / `count_assets`。
//!
//! 所有筛选条件以可选 `AND` 累加，查询、计数与 Omni-Bar 检索共用同一份 `QuerySpec`，
//! 保证筛选语义 100% 一致。

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, ToSql};

use crate::error::{MiaoError, MiaoResult};

use super::query::{
    map_card, prefix_upper_bound, AssetCard, AssetQuery, SortField, SortOrder, TagMatchMode,
};
use super::util::{in_placeholders, SQL_IN_CHUNK};

/// 卡片查询列清单（列序与 `query.rs::map_card` 严格一一对应）。
const CARD_COLS: &str = "a.id, a.file_name, a.ext, a.file_hash, a.natural_width,
                        a.natural_height, a.aspect_ratio, a.rating, a.note, a.source_url,
                        r.root_path, a.rel_path,
                        CASE WHEN a.is_offline = 1 OR r.is_offline = 1 THEN 1 ELSE 0 END,
                        a.hdr_type, a.color_mode, a.bit_depth, a.icc_profile,
                        a.media_kind, a.duration_ms";

/// 可复用查询规格：JOIN、WHERE 条件与绑定值（`query_assets` / `count_assets` / `search` 共用）。
#[derive(Default)]
pub(crate) struct QuerySpec {
    joins: String,
    conditions: Vec<String>,
    binds: Vec<Box<dyn ToSql>>,
    /// `true` 仅查回收站（`is_trashed = 1`），`false` 常规画廊/检索（`is_trashed = 0`）
    trashed_only: bool,
    /// `true` 时收拢素材叠：每叠仅保留封面（若封面未命中当前筛选则回退至首个命中成员），独立素材不受影响
    collapse_stacks: bool,
    /// `collapse_stacks = true` 时按叠内联展开的 `stack_id` 清单（其成员紧贴封面位就地展开）
    expanded_stack_ids: Vec<String>,
    /// `collapse_stacks = false` 时按叠内联收拢的 `stack_id` 清单（仅收拢指定叠）
    collapsed_stack_ids: Vec<String>,
    /// 可选排序覆盖（如 CIELAB 色彩检索按 ΔE 升序 `_cm.key ASC, a.id ASC`）
    order_override: Option<String>,
}

impl QuerySpec {
    /// 追加单个绑定值，返回 1-based SQL 占位符编号。
    pub(crate) fn bind(&mut self, value: Box<dyn ToSql>) -> usize {
        self.binds.push(value);
        self.binds.len()
    }

    /// 批量绑定字符串集合，返回 `?i,?i+1,...` 占位符串。
    pub(crate) fn bind_list(&mut self, values: impl IntoIterator<Item = String>) -> String {
        values
            .into_iter()
            .map(|v| format!("?{}", self.bind(Box::new(v))))
            .collect::<Vec<_>>()
            .join(",")
    }

    pub(crate) fn push_condition(&mut self, sql: impl Into<String>) {
        self.conditions.push(sql.into());
    }

    pub(crate) fn push_join(&mut self, sql: impl AsRef<str>) {
        self.joins.push_str(sql.as_ref());
    }

    pub(crate) fn set_order_override(&mut self, sql: impl Into<String>) {
        self.order_override = Some(sql.into());
    }

    fn bind_refs<'a>(&'a self, extra: &'a [Box<dyn ToSql>]) -> Vec<&'a dyn ToSql> {
        self.binds.iter().chain(extra.iter()).map(Box::as_ref).collect()
    }

    /// WHERE 子句：`a.is_trashed` 基线恒在，防止清空筛选时回收站素材泄漏。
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

/// 把 `AssetQuery` 编译成 `QuerySpec`（常规查询、计数与检索层共用）。
pub(crate) fn build_spec_for_search(conn: &Connection, q: &AssetQuery) -> MiaoResult<QuerySpec> {
    let mut spec = QuerySpec { trashed_only: q.only_trashed, ..Default::default() };

    // 1) 文件夹子树（非关联 IN 走 idx_folders_path + idx_asset_folders_folder 索引驱动）
    if let Some(folder_id) = &q.folder_id {
        let path: String = conn
            .query_row("SELECT path FROM folders WHERE id = ?1", [folder_id], |r| r.get(0))
            .map_err(|_| MiaoError::AssetNotFound(format!("文件夹 {folder_id} 不存在")))?;
        let upper = prefix_upper_bound(&path);
        let (path_n, upper_n) = (spec.bind(Box::new(path)), spec.bind(Box::new(upper)));
        spec.push_condition(format!(
            "a.id IN (SELECT af.asset_id FROM folders f
                      JOIN asset_folders af ON af.folder_id = f.id
                      WHERE f.path >= ?{path_n} AND f.path < ?{upper_n})"
        ));
    }

    // 2) 仅当前层文件夹（`./` 作用域） / 孤儿素材
    if let Some(folder_id) = &q.folder_exact_id {
        let n = spec.bind(Box::new(folder_id.clone()));
        spec.push_condition(format!(
            "a.id IN (SELECT af.asset_id FROM asset_folders af WHERE af.folder_id = ?{n})"
        ));
    }
    if q.only_orphans {
        spec.push_condition("NOT EXISTS (SELECT 1 FROM asset_folders af WHERE af.asset_id = a.id)");
    }

    // 3) 标签筛选（非关联 IN 驱动 idx_asset_tags_tag 覆盖索引）
    if !q.tag_ids.is_empty() {
        let mut seen = HashSet::with_capacity(q.tag_ids.len());
        let unique_tags: Vec<String> =
            q.tag_ids.iter().filter(|id| seen.insert(id.as_str())).cloned().collect();
        let count = unique_tags.len() as i64;
        let ph = spec.bind_list(unique_tags);
        if q.tag_mode == TagMatchMode::And && count > 1 {
            let want = spec.bind(Box::new(count));
            // (asset_id, tag_id) 为联合主键，去重后 COUNT(*) 恒等于 COUNT(DISTINCT tag_id)
            spec.push_condition(format!(
                "a.id IN (SELECT at.asset_id FROM asset_tags at
                          WHERE at.tag_id IN ({ph})
                          GROUP BY at.asset_id HAVING COUNT(*) = ?{want})"
            ));
        } else {
            spec.push_condition(format!(
                "a.id IN (SELECT at.asset_id FROM asset_tags at WHERE at.tag_id IN ({ph}))"
            ));
        }
    }

    // 4) 未打标 / 最低星级 / 格式分面（schema 约束 ext 恒小写，命中 idx_assets_ext）
    if q.untagged {
        spec.push_condition("NOT EXISTS (SELECT 1 FROM asset_tags at WHERE at.asset_id = a.id)");
    }
    if q.min_rating > 0 {
        let n = spec.bind(Box::new(q.min_rating));
        spec.push_condition(format!("a.rating >= ?{n}"));
    }
    if !q.extensions.is_empty() {
        let expanded = expand_format_aliases(&q.extensions);
        if !expanded.is_empty() {
            let ph = spec.bind_list(expanded);
            spec.push_condition(format!("a.ext IN ({ph})"));
        }
    }

    // 5) 视觉分面：画幅 / 长边分辨率 / HDR / 色彩模式
    if let Some(orient) = q.orientation.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let cond = match orient.to_ascii_lowercase().as_str() {
            "landscape" => Some("a.aspect_ratio > 1.12"),
            "portrait" => Some("a.aspect_ratio < 0.88"),
            "square" => Some("a.aspect_ratio >= 0.88 AND a.aspect_ratio <= 1.12"),
            "ultrawide" => Some("a.aspect_ratio >= 1.9"),
            "tall" => Some("a.aspect_ratio <= 0.55"),
            _ => None,
        };
        if let Some(c) = cond {
            spec.push_condition(c);
        }
    }
    if let Some(min_w) = q.min_width.filter(|&w| w > 0) {
        let n = spec.bind(Box::new(min_w));
        spec.push_condition(format!("MAX(a.natural_width, a.natural_height) >= ?{n}"));
    }
    if q.only_hdr {
        spec.push_condition("a.hdr_type != 'none'");
    }
    if let Some(cm) = q.color_mode.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let n = spec.bind(Box::new(cm.to_ascii_uppercase()));
        spec.push_condition(format!("UPPER(a.color_mode) = ?{n}"));
    }

    // 6) 素材叠放折叠模式（支持按叠内联展开 / 按叠内联收拢覆盖）：空表 O(1) 快速跳过；
    //    实际折叠 SQL 在 `build_paged_sql` / `run_count` 统一生成，确保后续由 `search::sql::apply`
    //    追加的筛选条件与子目录/标签/检索作用域全部纳入每叠代表项选取。
    if !q.only_trashed && (q.collapse_stacks || !q.collapsed_stack_ids.is_empty()) {
        let has_stacks = conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM asset_stack_items LIMIT 1)")
            .and_then(|mut s| s.query_row([], |r| r.get::<_, i64>(0)))
            .unwrap_or(0)
            != 0;
        if has_stacks {
            spec.collapse_stacks = q.collapse_stacks;
            let mut seen = HashSet::new();
            if q.collapse_stacks {
                spec.expanded_stack_ids = q
                    .expanded_stack_ids
                    .iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty() && seen.insert(s.clone()))
                    .collect();
            } else {
                spec.collapsed_stack_ids = q
                    .collapsed_stack_ids
                    .iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty() && seen.insert(s.clone()))
                    .collect();
            }
        }
    }

    Ok(spec)
}

/// 无额外筛选条件（全库视图）下的快速素材叠折叠谓词：
/// 保留未入叠素材与每个叠的活跃封面；若历史遗留叠封面为 NULL 或已入回收站，则自动回退到首个活跃成员，绝不丢失素材。
const UNFILTERED_COLLAPSE_PREDICATE: &str = "(NOT EXISTS (SELECT 1 FROM asset_stack_items si WHERE si.asset_id = a.id) \
     OR EXISTS (SELECT 1 FROM asset_stack_items si \
                JOIN asset_stacks st ON st.id = si.stack_id \
                WHERE si.asset_id = a.id \
                  AND (st.cover_asset_id = a.id \
                       OR (NOT EXISTS (SELECT 1 FROM asset_stack_items si2 \
                                       JOIN assets a2 ON a2.id = si2.asset_id \
                                       WHERE si2.stack_id = st.id \
                                         AND si2.asset_id = st.cover_asset_id \
                                         AND a2.is_trashed = 0) \
                           AND a.id = (SELECT si3.asset_id FROM asset_stack_items si3 \
                                       JOIN assets a3 ON a3.id = si3.asset_id \
                                       WHERE si3.stack_id = st.id AND a3.is_trashed = 0 \
                                       ORDER BY si3.sort_order ASC, si3.asset_id ASC \
                                       LIMIT 1)))))";

fn order_by_clause(field: SortField, order: SortOrder, tbl: &str) -> String {
    match (field, order == SortOrder::Asc) {
        (SortField::ImportedAt, true) => format!("{tbl}.imported_at ASC, {tbl}.id ASC"),
        (SortField::ImportedAt | SortField::Random, _) => {
            format!("{tbl}.imported_at DESC, {tbl}.id ASC")
        }
        (SortField::Mtime, true) => format!("{tbl}.mtime_ms ASC, {tbl}.id ASC"),
        (SortField::Mtime, false) => format!("{tbl}.mtime_ms DESC, {tbl}.id ASC"),
        (SortField::FileName, true) => format!("LOWER({tbl}.file_name) ASC, {tbl}.id ASC"),
        (SortField::FileName, false) => format!("LOWER({tbl}.file_name) DESC, {tbl}.id ASC"),
        (SortField::Resolution, true) => {
            format!("({tbl}.natural_width * {tbl}.natural_height) ASC, {tbl}.id ASC")
        }
        (SortField::Resolution, false) => {
            format!("({tbl}.natural_width * {tbl}.natural_height) DESC, {tbl}.id ASC")
        }
        (SortField::FileSize, true) => format!("{tbl}.file_size ASC, {tbl}.id ASC"),
        (SortField::FileSize, false) => format!("{tbl}.file_size DESC, {tbl}.id ASC"),
        (SortField::Rating, true) => {
            format!("{tbl}.rating ASC, {tbl}.imported_at DESC, {tbl}.id ASC")
        }
        (SortField::Rating, false) => {
            format!("{tbl}.rating DESC, {tbl}.imported_at DESC, {tbl}.id ASC")
        }
    }
}

/// 为 `SortField::Random` 派生 SQLite 安全的双素数同余全局洗牌参数（中间值 < i64::MAX，跨页确定）。
fn random_order_params(raw_seed: u64) -> (i64, i64, i64, i64) {
    const M1: u64 = 2_147_483_647;
    const M2: u64 = 2_147_483_629;
    let mut s = (if raw_seed == 0 { 42 } else { raw_seed }) ^ 0x9E37_79B9_7F4A_7C15;
    let mut next_u64 = || -> u64 {
        s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = s;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    (
        (next_u64() % (M1 - 1) + 1) as i64,
        (next_u64() % M1) as i64,
        (next_u64() % (M2 - 1) + 1) as i64,
        (next_u64() % M2) as i64,
    )
}

/// 统一展开格式别名（画廊分面筛选与 Omni-Bar `F=` 指令共用）。
pub(crate) fn expand_format_aliases(raw_exts: &[String]) -> Vec<String> {
    const RAW_EXTS: &[&str] = &[
        "dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf", "rw2", "pef",
        "srw", "3fr", "fff", "iiq", "rwl", "erf", "dcr", "kdc", "mrw", "x3f", "raw",
    ];
    const HDR_EXTS: &[&str] = &["hdr", "exr", "jxr", "avif", "heic", "heif", "hif"];

    let mut expanded = Vec::with_capacity(raw_exts.len());
    for raw in raw_exts {
        let ext = raw.trim().trim_start_matches('.').to_ascii_lowercase();
        let group: Option<&[&str]> = match ext.as_str() {
            "" => continue,
            "jpg" | "jpeg" | "jfif" => Some(&["jpg", "jpeg", "jfif"]),
            "tif" | "tiff" => Some(&["tif", "tiff"]),
            "heif" | "heic" | "hif" => Some(&["heif", "heic", "hif"]),
            "psd" | "psb" => Some(&["psd", "psb"]),
            "raw" => Some(RAW_EXTS),
            "hdr" => Some(HDR_EXTS),
            "video" => Some(crate::media::format::video_extensions()),
            _ => None,
        };
        match group {
            Some(list) => expanded.extend(list.iter().map(|s| (*s).to_string())),
            None => expanded.push(ext),
        }
    }
    let mut seen = HashSet::with_capacity(expanded.len());
    expanded.retain(|e| seen.insert(e.clone()));
    expanded
}

fn push_extra_id_list(
    base: usize,
    extra: &mut Vec<Box<dyn ToSql>>,
    values: &[String],
) -> String {
    values
        .iter()
        .map(|v| {
            extra.push(Box::new(v.clone()));
            format!("?{}", base + extra.len())
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// 组装分页查询 SQL 与附加排序/分页绑定值。
fn build_paged_sql(
    spec: &QuerySpec,
    q: &AssetQuery,
    select_cols: &str,
) -> (String, Vec<Box<dyn ToSql>>) {
    let limit = q.limit.unwrap_or(AssetQuery::DEFAULT_LIMIT).clamp(1, 100_000);
    let offset = q.offset.unwrap_or(0).max(0);
    let base = spec.binds.len();
    let has_expanded = spec.collapse_stacks && !spec.trashed_only && !spec.expanded_stack_ids.is_empty();
    let has_selective_collapse =
        !spec.collapse_stacks && !spec.trashed_only && !spec.collapsed_stack_ids.is_empty();
    let sort_tbl = if has_expanded { "_sa" } else { "a" };
    let mut extra: Vec<Box<dyn ToSql>> = Vec::with_capacity(
        6 + spec.expanded_stack_ids.len() + spec.collapsed_stack_ids.len(),
    );

    let order_sql = if let Some(ref custom) = spec.order_override {
        custom.clone()
    } else if q.sort_field == SortField::Random {
        let (a1, b1, a2, b2) = random_order_params(q.random_seed);
        extra.extend([Box::new(a1) as Box<dyn ToSql>, Box::new(b1), Box::new(a2), Box::new(b2)]);
        let dir = if q.sort_order == SortOrder::Asc { "ASC" } else { "DESC" };
        format!(
            "(((((ABS({sort_tbl}.rowid) % 2147483647) * ?{} + ?{}) % 2147483647) * ?{} + ?{}) % 2147483629) {dir}, {sort_tbl}.id ASC",
            base + 1, base + 2, base + 3, base + 4
        )
    } else {
        order_by_clause(q.sort_field, q.sort_order, sort_tbl)
    };

    let has_cm = spec.joins.contains("AS _cm");
    let matched_cm_col = if has_cm { ", _cm.key AS _cm_key" } else { "" };
    let kept_cm_col = if has_cm { ", _cm_key" } else { "" };
    let rn_order = if has_cm {
        "_is_non_cover ASC, _cm_key ASC, _sord ASC, _id ASC"
    } else {
        "_is_non_cover ASC, _sord ASC, _id ASC"
    };

    let sql = if has_expanded {
        // 全局收拢 + 指定叠内联展开：被展开叠的全部命中成员保留，并跟随其代表项（封面）的排序位置紧邻展开
        let exp_ph = push_extra_id_list(base, &mut extra, &spec.expanded_stack_ids);
        let p_limit = base + extra.len() + 1;
        let p_offset = p_limit + 1;
        extra.push(Box::new(limit));
        extra.push(Box::new(offset));

        let rep_cm_col = if has_cm {
            format!(", FIRST_VALUE(_cm_key) OVER (PARTITION BY _sid ORDER BY {rn_order}) AS _rep_cm_key")
        } else {
            String::new()
        };
        let standalone_cm_col = if has_cm { ", _cm_key AS _sort_cm_key" } else { "" };
        let stacked_cm_col = if has_cm { ", _rep_cm_key AS _sort_cm_key" } else { "" };
        let outer_order_sql = if has_cm {
            order_sql
                .replace("_cm.key", "_k._sort_cm_key")
                .replace("a.id", "_sa.id")
        } else {
            order_sql
        };
        format!(
            "WITH _matched AS (
                 SELECT a.rowid AS _rowid,
                        a.id AS _id,
                        si.stack_id AS _sid,
                        CASE WHEN st.cover_asset_id = a.id THEN 0 ELSE 1 END AS _is_non_cover,
                        si.sort_order AS _sord{matched_cm_col}
                 FROM assets a{}
                 LEFT JOIN asset_stack_items si ON si.asset_id = a.id
                 LEFT JOIN asset_stacks st ON st.id = si.stack_id{}
             ),
             _ranked AS (
                 SELECT _rowid, _id, _sid{kept_cm_col},
                        ROW_NUMBER() OVER (PARTITION BY _sid ORDER BY {rn_order}) AS _rn,
                        FIRST_VALUE(_rowid) OVER (PARTITION BY _sid ORDER BY {rn_order}) AS _rep_rowid{rep_cm_col}
                 FROM _matched
                 WHERE _sid IS NOT NULL
             ),
             _kept AS (
                 SELECT _rowid, _rowid AS _sort_rowid, 0 AS _member_rank{standalone_cm_col}
                 FROM _matched WHERE _sid IS NULL
                 UNION ALL
                 SELECT _rowid, _rep_rowid AS _sort_rowid, _rn AS _member_rank{stacked_cm_col}
                 FROM _ranked
                 WHERE _rn = 1 OR _sid IN ({exp_ph})
             )
             SELECT {select_cols}
             FROM _kept _k
             JOIN assets a ON a.rowid = _k._rowid
             JOIN assets _sa ON _sa.rowid = _k._sort_rowid
             JOIN library_roots r ON r.id = a.root_id
             ORDER BY {outer_order_sql}, _k._member_rank ASC, a.id ASC
             LIMIT ?{p_limit} OFFSET ?{p_offset}",
            spec.joins,
            spec.where_clause(),
        )
    } else if spec.collapse_stacks && !spec.trashed_only {
        let p_limit = base + extra.len() + 1;
        let p_offset = p_limit + 1;
        extra.push(Box::new(limit));
        extra.push(Box::new(offset));

        if spec.conditions.is_empty() && spec.joins.is_empty() {
            format!(
                "SELECT {select_cols}
                 FROM assets a
                 JOIN library_roots r ON r.id = a.root_id
                 {}
                 AND {UNFILTERED_COLLAPSE_PREDICATE}
                 ORDER BY {order_sql}
                 LIMIT ?{p_limit} OFFSET ?{p_offset}",
                spec.where_clause(),
            )
        } else {
            let outer_order_sql = if has_cm {
                order_sql.replace("_cm.key", "_k._cm_key")
            } else {
                order_sql
            };
            format!(
                "WITH _matched AS (
                     SELECT a.rowid AS _rowid,
                            a.id AS _id,
                            si.stack_id AS _sid,
                            CASE WHEN st.cover_asset_id = a.id THEN 0 ELSE 1 END AS _is_non_cover,
                            si.sort_order AS _sord{matched_cm_col}
                     FROM assets a{}
                     LEFT JOIN asset_stack_items si ON si.asset_id = a.id
                     LEFT JOIN asset_stacks st ON st.id = si.stack_id{}
                 ),
                 _kept AS (
                     SELECT _rowid, _id{kept_cm_col} FROM _matched WHERE _sid IS NULL
                     UNION ALL
                     SELECT _rowid, _id{kept_cm_col} FROM (
                         SELECT _rowid, _id{kept_cm_col},
                                ROW_NUMBER() OVER (PARTITION BY _sid ORDER BY {rn_order}) AS _rn
                         FROM _matched
                         WHERE _sid IS NOT NULL
                     ) WHERE _rn = 1
                 )
                 SELECT {select_cols}
                 FROM _kept _k
                 JOIN assets a ON a.rowid = _k._rowid
                 JOIN library_roots r ON r.id = a.root_id
                 ORDER BY {outer_order_sql}
                 LIMIT ?{p_limit} OFFSET ?{p_offset}",
                spec.joins,
                spec.where_clause(),
            )
        }
    } else if has_selective_collapse {
        // 全局平铺 + 指定叠按需收拢：仅将 collapsed_stack_ids 中的叠收拢为封面，其余全部保持原序平铺
        let col_ph = push_extra_id_list(base, &mut extra, &spec.collapsed_stack_ids);
        let p_limit = base + extra.len() + 1;
        let p_offset = p_limit + 1;
        extra.push(Box::new(limit));
        extra.push(Box::new(offset));

        let outer_order_sql = if has_cm {
            order_sql.replace("_cm.key", "_k._cm_key")
        } else {
            order_sql
        };
        format!(
            "WITH _matched AS (
                 SELECT a.rowid AS _rowid,
                        a.id AS _id,
                        si.stack_id AS _sid,
                        CASE WHEN st.cover_asset_id = a.id THEN 0 ELSE 1 END AS _is_non_cover,
                        si.sort_order AS _sord{matched_cm_col}
                 FROM assets a{}
                 LEFT JOIN asset_stack_items si ON si.asset_id = a.id
                 LEFT JOIN asset_stacks st ON st.id = si.stack_id{}
             ),
             _kept AS (
                 SELECT _rowid, _id{kept_cm_col}
                 FROM _matched
                 WHERE _sid IS NULL OR _sid NOT IN ({col_ph})
                 UNION ALL
                 SELECT _rowid, _id{kept_cm_col} FROM (
                     SELECT _rowid, _id{kept_cm_col},
                            ROW_NUMBER() OVER (PARTITION BY _sid ORDER BY {rn_order}) AS _rn
                     FROM _matched
                     WHERE _sid IN ({col_ph})
                 ) WHERE _rn = 1
             )
             SELECT {select_cols}
             FROM _kept _k
             JOIN assets a ON a.rowid = _k._rowid
             JOIN library_roots r ON r.id = a.root_id
             ORDER BY {outer_order_sql}
             LIMIT ?{p_limit} OFFSET ?{p_offset}",
            spec.joins,
            spec.where_clause(),
        )
    } else {
        let p_limit = base + extra.len() + 1;
        let p_offset = p_limit + 1;
        extra.push(Box::new(limit));
        extra.push(Box::new(offset));

        format!(
            "SELECT {select_cols}
             FROM assets a
             JOIN library_roots r ON r.id = a.root_id
             {}{}
             ORDER BY {order_sql}
             LIMIT ?{p_limit} OFFSET ?{p_offset}",
            spec.joins,
            spec.where_clause(),
        )
    };
    (sql, extra)
}

/// 按条件取素材卡片。
pub fn query_assets(conn: &Connection, q: &AssetQuery) -> MiaoResult<Vec<AssetCard>> {
    let spec = build_spec_for_search(conn, q)?;
    run_query(conn, &spec, q)
}

/// 在已完成条件构建的规格上执行取卡片。
pub(crate) fn run_query(
    conn: &Connection,
    spec: &QuerySpec,
    q: &AssetQuery,
) -> MiaoResult<Vec<AssetCard>> {
    let (sql, extra) = build_paged_sql(spec, q, CARD_COLS);
    let binds = spec.bind_refs(&extra);
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(binds.as_slice(), map_card)?;
    let mut cards = rows.collect::<Result<Vec<_>, _>>()?;
    super::stacks::enrich_cards_meta(conn, &mut cards)?;
    Ok(cards)
}

/// 先执行分页 `LIMIT`/`OFFSET` 查询（避免 `COUNT(*) OVER()` 迫使 SQLite 提前物化全集破坏索引短路）；
/// 若未满页则直接算出精确总数，零额外计数查询，否则执行无 `ORDER BY` 的轻量 `SELECT COUNT(*)`。
pub(crate) fn run_query_with_total(
    conn: &Connection,
    spec: &QuerySpec,
    q: &AssetQuery,
) -> MiaoResult<(Vec<AssetCard>, i64)> {
    let limit = q.limit.unwrap_or(AssetQuery::DEFAULT_LIMIT).clamp(1, 100_000);
    let offset = q.offset.unwrap_or(0).max(0);
    let out = run_query(conn, spec, q)?;
    let len = out.len() as i64;
    let resolved_total = if offset == 0 && len < limit {
        len
    } else if offset > 0 && len > 0 && len < limit {
        offset.saturating_add(len)
    } else {
        run_count(conn, spec)?
    };
    Ok((out, resolved_total))
}

/// 按指定素材 ID 列表精确查询卡片（分片 `IN (...)` 并严格保持输入顺序，自动过滤回收站）。
pub fn query_assets_by_ids(conn: &Connection, asset_ids: &[String]) -> MiaoResult<Vec<AssetCard>> {
    query_assets_by_ids_filtered(conn, asset_ids, false)
}

/// 按指定素材 ID 列表精确查询卡片（分片 `IN (...)` 并严格保持输入顺序，按 `only_trashed` 筛选常规或回收站素材）。
pub fn query_assets_by_ids_filtered(
    conn: &Connection,
    asset_ids: &[String],
    only_trashed: bool,
) -> MiaoResult<Vec<AssetCard>> {
    if asset_ids.is_empty() {
        return Ok(Vec::new());
    }
    let trash_flag = if only_trashed { 1 } else { 0 };
    let mut by_id = HashMap::with_capacity(asset_ids.len());
    for chunk in asset_ids.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(1, chunk.len());
        let binds: Vec<&dyn ToSql> = chunk.iter().map(|id| id as &dyn ToSql).collect();
        let mut stmt = conn.prepare(&format!(
            "SELECT {CARD_COLS}
             FROM assets a JOIN library_roots r ON r.id = a.root_id
             WHERE a.is_trashed = {trash_flag} AND a.id IN ({ph})"
        ))?;
        for row in stmt.query_map(binds.as_slice(), map_card)? {
            let card = row?;
            by_id.insert(card.id.clone(), card);
        }
    }
    let mut out: Vec<AssetCard> = asset_ids.iter().filter_map(|id| by_id.remove(id)).collect();
    super::stacks::enrich_cards_meta(conn, &mut out)?;
    Ok(out)
}

/// 统计某条件下的素材总数（与 [`query_assets`] 共用 [`build_spec_for_search`]）。
pub fn count_assets(conn: &Connection, q: &AssetQuery) -> MiaoResult<i64> {
    let spec = build_spec_for_search(conn, q)?;
    run_count(conn, &spec)
}

/// 在已构建好的规格上计数（检索层复用）。
pub(crate) fn run_count(conn: &Connection, spec: &QuerySpec) -> MiaoResult<i64> {
    let base = spec.binds.len();
    let mut extra: Vec<Box<dyn ToSql>> = Vec::new();
    let sql = if spec.collapse_stacks && !spec.trashed_only {
        if !spec.expanded_stack_ids.is_empty() {
            let exp_ph = push_extra_id_list(base, &mut extra, &spec.expanded_stack_ids);
            format!(
                "WITH _matched AS (
                     SELECT a.id AS _id, si.stack_id AS _sid
                     FROM assets a{}
                     LEFT JOIN asset_stack_items si ON si.asset_id = a.id{}
                 )
                 SELECT (SELECT COUNT(*) FROM _matched WHERE _sid IS NULL OR _sid IN ({exp_ph}))
                      + (SELECT COUNT(DISTINCT _sid) FROM _matched WHERE _sid IS NOT NULL AND _sid NOT IN ({exp_ph}))",
                spec.joins,
                spec.where_clause(),
            )
        } else if spec.conditions.is_empty() && spec.joins.is_empty() {
            format!(
                "SELECT COUNT(*) FROM assets a {} AND {UNFILTERED_COLLAPSE_PREDICATE}",
                spec.where_clause(),
            )
        } else {
            format!(
                "WITH _matched AS (
                     SELECT a.id AS _id, si.stack_id AS _sid
                     FROM assets a{}
                     LEFT JOIN asset_stack_items si ON si.asset_id = a.id{}
                 )
                 SELECT (SELECT COUNT(*) FROM _matched WHERE _sid IS NULL)
                      + (SELECT COUNT(DISTINCT _sid) FROM _matched WHERE _sid IS NOT NULL)",
                spec.joins,
                spec.where_clause(),
            )
        }
    } else if !spec.collapse_stacks && !spec.collapsed_stack_ids.is_empty() && !spec.trashed_only {
        let col_ph = push_extra_id_list(base, &mut extra, &spec.collapsed_stack_ids);
        format!(
            "WITH _matched AS (
                 SELECT a.id AS _id, si.stack_id AS _sid
                 FROM assets a{}
                 LEFT JOIN asset_stack_items si ON si.asset_id = a.id{}
             )
             SELECT (SELECT COUNT(*) FROM _matched WHERE _sid IS NULL OR _sid NOT IN ({col_ph}))
                  + (SELECT COUNT(DISTINCT _sid) FROM _matched WHERE _sid IN ({col_ph}))",
            spec.joins,
            spec.where_clause(),
        )
    } else {
        format!("SELECT COUNT(*) FROM assets a{} {}", spec.joins, spec.where_clause())
    };
    let binds = spec.bind_refs(&extra);
    Ok(conn.query_row(&sql, binds.as_slice(), |r| r.get(0))?)
}
