//! 主色调提取与 `asset_colors` 读写（TLS 定长 RGB 5-5-5 量化桶 + 稀疏清零）。

use std::cell::RefCell;
use std::collections::HashMap;

use rusqlite::{params, Connection};

use crate::color::rgb_to_lab;
use crate::db::util::in_placeholders;
use crate::error::MiaoResult;
use crate::media::DecodedImage;

const BUCKET_COUNT: usize = 32 * 32 * 32;
pub const MAX_PALETTE: usize = 8;
pub const SAMPLE_LIMIT: usize = 64_000;

struct PaletteScratch {
    buckets: Box<[(u32, u32, u32, u32)]>,
    touched: Vec<u16>,
}

thread_local! {
    static TLS_PALETTE_SCRATCH: RefCell<PaletteScratch> = RefCell::new(PaletteScratch {
        buckets: vec![(0, 0, 0, 0); BUCKET_COUNT].into_boxed_slice(),
        touched: Vec::with_capacity(1024),
    });
}

#[derive(Debug, Clone, PartialEq)]
pub struct PaletteColor {
    pub hex: String,
    pub lab_l: f64,
    pub lab_a: f64,
    pub lab_b: f64,
    pub ratio: f64,
}

/// 从解码图像等距抽样并提取主色调（按占比降序，最多 [`MAX_PALETTE`] 个，结果完全确定）。
pub fn extract(img: &DecodedImage) -> Vec<PaletteColor> {
    let total_px = (img.width as usize) * (img.height as usize);
    if total_px == 0 || img.rgba.len() < 4 {
        return Vec::new();
    }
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
            idx += step;
            if img.rgba[p + 3] == 0 {
                continue;
            }
            let (r, g, b) = (img.rgba[p], img.rgba[p + 1], img.rgba[p + 2]);
            let key = (usize::from(r >> 3) << 10) | (usize::from(g >> 3) << 5) | usize::from(b >> 3);
            let slot = &mut buckets[key];
            if slot.0 == 0 {
                touched.push(key as u16);
            }
            slot.0 += 1;
            slot.1 += u32::from(r);
            slot.2 += u32::from(g);
            slot.3 += u32::from(b);
            sampled += 1;
        }

        let mut entries = Vec::with_capacity(touched.len());
        for &k in touched.iter() {
            let acc = std::mem::take(&mut buckets[usize::from(k)]);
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
    sorted.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then(a.0.cmp(&b.0)));

    sorted
        .into_iter()
        .take(MAX_PALETTE)
        .map(|(_, (n, rsum, gsum, bsum))| {
            let (r, g, b) = ((rsum / n) as u8, (gsum / n) as u8, (bsum / n) as u8);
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
    conn.prepare_cached("DELETE FROM asset_colors WHERE asset_id = ?1")?
        .execute([asset_id])?;
    let written = insert_new(conn, asset_id, colors)?;
    crate::color::index::invalidate_conn(conn);
    Ok(written)
}

/// 为新导入素材直接写入 `asset_colors`（跳过冗余 `DELETE`，复用预编译语句）。
pub fn insert_new(conn: &Connection, asset_id: &str, colors: &[PaletteColor]) -> MiaoResult<usize> {
    if colors.is_empty() {
        return Ok(0);
    }
    let mut stmt = conn.prepare_cached(
        "INSERT INTO asset_colors (asset_id, rank, hex, lab_l, lab_a, lab_b, ratio)
         VALUES (?1,?2,?3,?4,?5,?6,?7)",
    )?;
    for (rank, c) in colors.iter().take(MAX_PALETTE).enumerate() {
        stmt.execute(params![asset_id, rank as i64, c.hex, c.lab_l, c.lab_a, c.lab_b, c.ratio.clamp(0.0, 1.0)])?;
    }
    crate::color::index::invalidate_conn(conn);
    Ok(colors.len().min(MAX_PALETTE))
}

/// 批量按素材 ID 列表加载每张图的 Top `max_rank` 主色调（分批 `IN (...)`）。
pub fn load_top_colors_for_assets(
    conn: &Connection,
    asset_ids: &[&str],
    max_rank: usize,
) -> HashMap<String, Vec<String>> {
    let mut color_map: HashMap<String, Vec<String>> = HashMap::with_capacity(asset_ids.len());
    if asset_ids.is_empty() || max_rank == 0 {
        return color_map;
    }
    let rank_limit = max_rank.min(MAX_PALETTE) as i64;
    for chunk in asset_ids.chunks(400) {
        let placeholders = in_placeholders(0, chunk.len());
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
            if let Ok(rows) = stmt.query_map(sql_params.as_slice(), |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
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

#[cfg(test)]
#[path = "palette_tests.rs"]
mod tests;
