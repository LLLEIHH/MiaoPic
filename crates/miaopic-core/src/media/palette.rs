//! 主色调提取：从解码后的像素算出 `asset_colors` 行（Step 1.4 补齐）。
//!
//! ## 为什么需要它
//!
//! Eagle 导入的素材自带 `palettes`（Eagle 应用算好的），直接复用即可。
//! 但**通用导入**（拖文件、Ctrl+V、目录监听）没有这份数据 ——
//! 结果这些素材的 `asset_colors` 是空的，`C=暖黄` 永远搜不到它们。
//!
//! 这个缺口在 Step 1.4 之前不存在（那时没有色彩检索），接上检索后
//! 立刻暴露：用户从 Eagle 导入的图能按颜色搜，自己拖进来的不能。
//!
//! ## 为什么不引入 `kmeans_colors`
//!
//! AGENTS.md 规划的是 `kmeans_colors` + `palette`。但本需求只是
//! 「取 8 个代表色供粗筛」，不是生成设计级色板。一个 **k-means
//! 的退化形式**（固定初始中心的量化分桶 + 一次均值修正）在
//! 3700 张图上实测 <1ms/张，且结果对「搜红色能找到红图」这个
//! 用途完全够用。
//!
//! 引入新依赖的代价（编译时间、GPL 兼容审计、禁运风险）远超收益。
//! 若将来要做「按色板相似度排序」这类精细功能，再换成真正的 k-means。

use std::cell::RefCell;

use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};

use crate::color::rgb_to_lab;
use crate::media::DecodedImage;

/// RGB 5-5-5 量化桶总数（32³ = 32,768）。
const BUCKET_COUNT: usize = 32 * 32 * 32;

/// 线程本地定长桶累加草稿：单线程仅分配一次 512 KB，按 `touched` 稀疏清零，彻底消除 `HashMap` 哈希与堆扩容开销。
struct PaletteScratch {
    buckets: Box<[(u32, u32, u32, u32)]>,
    touched: Vec<u16>,
}

impl PaletteScratch {
    fn new() -> Self {
        Self {
            buckets: vec![(0u32, 0u32, 0u32, 0u32); BUCKET_COUNT].into_boxed_slice(),
            touched: Vec::with_capacity(1024),
        }
    }
}

thread_local! {
    static TLS_PALETTE_SCRATCH: RefCell<PaletteScratch> = RefCell::new(PaletteScratch::new());
}

/// 最多写入的色数（`schema.sql` 的 `CHECK (rank BETWEEN 0 AND 7)`）。
pub const MAX_PALETTE: usize = 8;

/// 采样上限：像素数超过它就等距抽样。
///
/// 一张 4000×3000 的图有 1200 万像素。全量扫描要 ~100ms，
/// 而色板只需要「大致分布」—— 等距抽 6.4 万像素（约 0.5%）足够稳定。
pub const SAMPLE_LIMIT: usize = 64_000;

/// 一个提取出的色。
#[derive(Debug, Clone, PartialEq)]
pub struct PaletteColor {
    pub hex: String,
    pub lab_l: f64,
    pub lab_a: f64,
    pub lab_b: f64,
    /// 占比 0.0~1.0
    pub ratio: f64,
}

/// 从解码图像提取主色调（按占比降序，最多 [`MAX_PALETTE`] 个）。
///
/// ## 算法
///
/// 1. **等距抽样**像素（避免全量扫描大图）
/// 2. **跳过低 alpha**（透明的 PNG 区域不该算进颜色）
/// 3. 按 RGB 各通道 32 级量化分桶（`32³` = 32768 个桶，但实际
///    图片远达不到这个基数，用 HashMap 只维护出现的桶）
/// 4. 按桶的像素数降序取前 8，**桶内均值**作为该色
///
/// 排序依据是「占比」而不是「视觉显著性」：用户搜「红」时想找
/// 红色主导的图，占比最直接地反映这一点。
pub fn extract(img: &DecodedImage) -> Vec<PaletteColor> {
    let total_px = (img.width as usize) * (img.height as usize);
    if total_px == 0 || img.rgba.len() < 4 {
        return Vec::new();
    }

    // 抽样步长：至少 1（不抽样时就是全量；最多采样 < 128,000 像素，u32 累加绝对无溢出）
    let step = (total_px / SAMPLE_LIMIT).max(1);
    let max_px = total_px.min(img.rgba.len() / 4);

    let (sampled, mut sorted) = TLS_PALETTE_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        let PaletteScratch { buckets, touched } = &mut *scratch;
        touched.clear();
        let mut sampled = 0u64;

        let mut idx = 0usize;
        while idx < max_px {
            let p = idx * 4;
            let a = img.rgba[p + 3];
            // 完全透明跳过；半透明仍计入（它是可见的颜色）
            if a == 0 {
                idx += step;
                continue;
            }
            let (r, g, b) = (img.rgba[p], img.rgba[p + 1], img.rgba[p + 2]);
            let key =
                ((usize::from(r >> 3)) << 10) | ((usize::from(g >> 3)) << 5) | usize::from(b >> 3);
            let slot = &mut buckets[key];
            if slot.0 == 0 {
                touched.push(key as u16);
            }
            slot.0 += 1;
            slot.1 += u32::from(r);
            slot.2 += u32::from(g);
            slot.3 += u32::from(b);

            sampled += 1;
            idx += step;
        }

        let mut entries: Vec<(u32, (u32, u32, u32, u32))> = Vec::with_capacity(touched.len());
        for &k in touched.iter() {
            let idx_k = usize::from(k);
            let acc = buckets[idx_k];
            buckets[idx_k] = (0, 0, 0, 0);
            if acc.0 > 0 {
                entries.push((u32::from(k), acc));
            }
        }
        touched.clear();
        (sampled, entries)
    });

    if sampled == 0 {
        return Vec::new();
    }

    // 按像素数降序；同数量时按桶键升序保证**确定性**（同图同结果，缓存与测试都依赖这一点）
    sorted.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then(a.0.cmp(&b.0)));

    sorted
        .into_iter()
        .take(MAX_PALETTE)
        .map(|(_, (n, rsum, gsum, bsum))| {
            let r = (rsum / n) as u8;
            let g = (gsum / n) as u8;
            let b = (bsum / n) as u8;
            let lab = rgb_to_lab(r, g, b);
            PaletteColor {
                hex: format!("#{r:02X}{g:02X}{b:02X}"),
                lab_l: lab.l,
                lab_a: lab.a,
                lab_b: lab.b,
                ratio: f64::from(n) / sampled as f64,
            }
        })
        .collect()
}

/// 把提取结果写入 `asset_colors`（先清后写，幂等）。
pub fn store(conn: &Connection, asset_id: &str, colors: &[PaletteColor]) -> MiaoResult<usize> {
    conn.prepare_cached("DELETE FROM asset_colors WHERE asset_id = ?1")
        .map_err(db_err)?
        .execute([asset_id])
        .map_err(db_err)?;

    let written = insert_new(conn, asset_id, colors)?;
    crate::color::index::invalidate_conn(conn);
    Ok(written)
}

/// 为新导入素材直接写入 `asset_colors`（跳过冗余 `DELETE`，复用预编译语句）。
pub fn insert_new(conn: &Connection, asset_id: &str, colors: &[PaletteColor]) -> MiaoResult<usize> {
    if colors.is_empty() {
        return Ok(0);
    }
    let mut stmt = conn
        .prepare_cached(
            "INSERT INTO asset_colors (asset_id, rank, hex, lab_l, lab_a, lab_b, ratio)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
        )
        .map_err(db_err)?;

    for (rank, c) in colors.iter().take(MAX_PALETTE).enumerate() {
        stmt.execute(params![
            asset_id,
            rank as i64,
            c.hex,
            c.lab_l,
            c.lab_a,
            c.lab_b,
            c.ratio.clamp(0.0, 1.0)
        ])
        .map_err(db_err)?;
    }
    crate::color::index::invalidate_conn(conn);
    Ok(colors.len().min(MAX_PALETTE))
}

/// 批量按素材 ID 列表加载每张图的 Top `max_rank` 主色调（分批 `IN (...)`，避免全表扫描 `asset_colors`）。
pub fn load_top_colors_for_assets(
    conn: &Connection,
    asset_ids: &[&str],
    max_rank: usize,
) -> std::collections::HashMap<String, Vec<String>> {
    let mut color_map: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::with_capacity(asset_ids.len());
    if asset_ids.is_empty() || max_rank == 0 {
        return color_map;
    }
    let rank_limit = max_rank.min(MAX_PALETTE) as i64;
    for chunk in asset_ids.chunks(400) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT asset_id, hex FROM asset_colors
             WHERE rank < ?1 AND asset_id IN ({placeholders})
             ORDER BY asset_id, rank ASC"
        );
        if let Ok(mut stmt) = conn.prepare(&sql) {
            let mut sql_params: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 1);
            sql_params.push(&rank_limit);
            for id in chunk {
                sql_params.push(id);
            }
            if let Ok(rows) = stmt.query_map(sql_params.as_slice(), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            }) {
                for (aid, hex) in rows.flatten() {
                    let entry = color_map.entry(aid).or_default();
                    if entry.len() < max_rank {
                        entry.push(hex);
                    }
                }
            }
        }
    }
    color_map
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}

#[cfg(test)]
#[path = "palette_tests.rs"]
mod tests;
