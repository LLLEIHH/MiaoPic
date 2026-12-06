//! MiaoPic v3 Studio 核心分析与工具引擎：
//! - 全库精确重复（BLAKE3）与视觉相似（pHash 汉明聚类）扫描
//! - 素材库健康度与存储洞察统计（LibraryInsights）
//! - 批量转码 / 缩放 / 模板重命名导出（BatchTranscodeExport）

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use fast_image_resize::images::Image as FirImage;
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::{ColorType, ImageEncoder};
use rayon::prelude::*;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::db::asset_ctx::join_root_rel;
use crate::db::asset_similar::{compute_dhash64, decode_for_hash};
use crate::error::{MiaoError, MiaoResult};
use crate::media::cache::CacheStore;
use crate::media::decode;

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}

// ----------------------------------------------------------------------------
// 1. 全库重复与相似图聚类扫描
// ----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateItem {
    pub id: String,
    pub file_name: String,
    pub ext: String,
    pub file_hash: String,
    pub file_size: i64,
    pub natural_width: i64,
    pub natural_height: i64,
    pub rating: i64,
    pub abs_path: String,
    pub imported_at: i64,
    pub recommended_keep: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroup {
    pub group_id: String,
    pub kind: String,
    pub reclaimable_bytes: i64,
    pub items: Vec<DuplicateItem>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateScanReport {
    pub mode: String,
    pub max_distance: u32,
    pub group_count: usize,
    pub redundant_count: usize,
    pub total_reclaimable_bytes: i64,
    pub groups: Vec<DuplicateGroup>,
}

struct RawAssetRow {
    id: String,
    file_name: String,
    ext: String,
    file_hash: String,
    phash: Option<i64>,
    file_size: i64,
    natural_width: i64,
    natural_height: i64,
    rating: i64,
    abs_path: String,
    imported_at: i64,
}

fn quality_key(item: &DuplicateItem) -> (i64, i64, i64, i64) {
    let pixels = item.natural_width.saturating_mul(item.natural_height);
    (
        std::cmp::Reverse(pixels).0,
        std::cmp::Reverse(item.rating).0,
        std::cmp::Reverse(item.file_size).0,
        item.imported_at,
    )
}

fn finalize_group(group_id: String, kind: &str, mut items: Vec<DuplicateItem>) -> DuplicateGroup {
    items.sort_by(|a, b| {
        let pa = a.natural_width.saturating_mul(a.natural_height);
        let pb = b.natural_width.saturating_mul(b.natural_height);
        pb.cmp(&pa)
            .then_with(|| b.rating.cmp(&a.rating))
            .then_with(|| b.file_size.cmp(&a.file_size))
            .then_with(|| a.imported_at.cmp(&b.imported_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut reclaim = 0i64;
    for (idx, it) in items.iter_mut().enumerate() {
        it.recommended_keep = idx == 0;
        if idx > 0 {
            reclaim = reclaim.saturating_add(it.file_size.max(0));
        }
    }
    let _ = quality_key;
    DuplicateGroup {
        group_id,
        kind: kind.to_string(),
        reclaimable_bytes: reclaim,
        items,
    }
}

pub fn scan_duplicates(
    conn: &Connection,
    cache_root: &Path,
    mode: &str,
    max_distance: u32,
    max_groups: usize,
    persist_hashes: bool,
) -> MiaoResult<DuplicateScanReport> {
    let cap = if max_groups == 0 { 120 } else { max_groups.min(500) };
    let dist_limit = if max_distance == 0 { 8 } else { max_distance.min(24) };

    let mut stmt = conn
        .prepare(
            "SELECT a.id, a.file_name, a.ext, a.file_hash, a.phash, a.file_size,
                    a.natural_width, a.natural_height, a.rating, r.root_path, a.rel_path, a.imported_at
             FROM assets a
             JOIN library_roots r ON r.id = a.root_id
             WHERE a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0
             ORDER BY a.imported_at DESC
             LIMIT 10000",
        )
        .map_err(db_err)?;

    let rows: Vec<RawAssetRow> = stmt
        .query_map([], |r| {
            let rp: String = r.get(9)?;
            let rel: String = r.get(10)?;
            Ok(RawAssetRow {
                id: r.get(0)?,
                file_name: r.get(1)?,
                ext: r.get(2)?,
                file_hash: r.get(3)?,
                phash: r.get(4)?,
                file_size: r.get(5)?,
                natural_width: r.get(6)?,
                natural_height: r.get(7)?,
                rating: r.get(8)?,
                abs_path: join_root_rel(&rp, &rel).to_string_lossy().to_string(),
                imported_at: r.get(11)?,
            })
        })
        .map_err(db_err)?
        .flatten()
        .collect();
    drop(stmt);

    let to_item = |row: &RawAssetRow| DuplicateItem {
        id: row.id.clone(),
        file_name: row.file_name.clone(),
        ext: row.ext.clone(),
        file_hash: row.file_hash.clone(),
        file_size: row.file_size,
        natural_width: row.natural_width,
        natural_height: row.natural_height,
        rating: row.rating,
        abs_path: row.abs_path.clone(),
        imported_at: row.imported_at,
        recommended_keep: false,
    };

    let mut groups = Vec::new();
    let norm_mode = if mode == "similar" { "similar" } else { "exact" };

    if norm_mode == "exact" {
        let mut by_hash: HashMap<&str, Vec<&RawAssetRow>> = HashMap::new();
        for row in &rows {
            if !row.file_hash.is_empty() {
                by_hash.entry(row.file_hash.as_str()).or_default().push(row);
            }
        }
        for (hash, list) in by_hash {
            if list.len() < 2 {
                continue;
            }
            let items = list.into_iter().map(to_item).collect();
            groups.push(finalize_group(hash[..hash.len().min(12)].to_string(), "exact", items));
        }
    } else {
        let cache = CacheStore::new(cache_root);
        let mut hashed: Vec<(usize, u64)> = Vec::new();
        let mut newly_computed = 0usize;
        for (idx, row) in rows.iter().enumerate() {
            if let Some(ph) = row.phash {
                hashed.push((idx, ph as u64));
            } else if newly_computed < 600 {
                newly_computed += 1;
                if let Some(img) = decode_for_hash(&cache, &row.file_hash, Path::new(&row.abs_path))
                {
                    let h = compute_dhash64(&img);
                    if persist_hashes {
                        let _ = conn.execute(
                            "UPDATE assets SET phash = ?1 WHERE id = ?2",
                            params![h, row.id],
                        );
                    }
                    hashed.push((idx, h as u64));
                }
            }
        }

        let n = hashed.len();
        let mut parent: Vec<usize> = (0..n).collect();
        fn find(p: &mut [usize], mut x: usize) -> usize {
            while p[x] != x {
                p[x] = p[p[x]];
                x = p[x];
            }
            x
        }
        fn unite(p: &mut [usize], a: usize, b: usize) {
            let ra = find(p, a);
            let rb = find(p, b);
            if ra != rb {
                p[rb] = ra;
            }
        }

        for (i, &(_, hi)) in hashed.iter().enumerate() {
            for (j, &(_, hj)) in hashed.iter().enumerate().skip(i + 1) {
                if (hi ^ hj).count_ones() <= dist_limit {
                    unite(&mut parent, i, j);
                }
            }
        }

        let mut clusters: HashMap<usize, Vec<usize>> = HashMap::new();
        for (i, &(row_idx, _)) in hashed.iter().enumerate() {
            let root = find(&mut parent, i);
            clusters.entry(root).or_default().push(row_idx);
        }

        for (cid, indices) in clusters {
            if indices.len() < 2 {
                continue;
            }
            let items = indices.into_iter().map(|idx| to_item(&rows[idx])).collect();
            groups.push(finalize_group(format!("sim-{cid}"), "similar", items));
        }
    }

    groups.sort_by(|a, b| {
        b.reclaimable_bytes
            .cmp(&a.reclaimable_bytes)
            .then_with(|| b.items.len().cmp(&a.items.len()))
    });
    groups.truncate(cap);

    let redundant_count = groups.iter().map(|g| g.items.len().saturating_sub(1)).sum();
    let total_reclaimable_bytes = groups.iter().map(|g| g.reclaimable_bytes).sum();

    Ok(DuplicateScanReport {
        mode: norm_mode.to_string(),
        max_distance: dist_limit,
        group_count: groups.len(),
        redundant_count,
        total_reclaimable_bytes,
        groups,
    })
}

// ----------------------------------------------------------------------------
// 2. 素材库洞察与存储健康统计（LibraryInsights）
// ----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BucketCount {
    pub label: String,
    pub count: i64,
    pub bytes: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryInsights {
    pub total_assets: i64,
    pub total_bytes: i64,
    pub total_folders: i64,
    pub total_tags: i64,
    pub total_boards: i64,
    pub total_smart_folders: i64,
    pub total_annotations: i64,
    pub untagged_count: i64,
    pub orphan_count: i64,
    pub trashed_count: i64,
    pub offline_count: i64,
    pub rated_count: i64,
    pub five_star_count: i64,
    pub hdr_count: i64,
    pub cmyk_count: i64,
    pub duplicate_extra_count: i64,
    pub duplicate_reclaimable_bytes: i64,
    pub formats: Vec<BucketCount>,
    pub resolutions: Vec<BucketCount>,
    pub top_tags: Vec<BucketCount>,
}

pub fn library_insights(conn: &Connection) -> MiaoResult<LibraryInsights> {
    let (
        total_assets,
        total_bytes,
        rated_count,
        five_star_count,
        hdr_count,
        cmyk_count,
        offline_count,
    ): (i64, i64, i64, i64, i64, i64, i64) = conn
        .query_row(
            "SELECT
                COUNT(*),
                COALESCE(SUM(a.file_size), 0),
                COALESCE(SUM(CASE WHEN a.rating > 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN a.rating >= 5 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN a.hdr_type != 'none' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN UPPER(a.color_mode) = 'CMYK' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN a.is_offline = 1 OR r.is_offline = 1 THEN 1 ELSE 0 END), 0)
             FROM assets a
             JOIN library_roots r ON r.id = a.root_id
             WHERE a.is_trashed = 0",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .map_err(db_err)?;

    let trashed_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM assets WHERE is_trashed = 1",
            [],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let untagged_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM assets a
             WHERE a.is_trashed = 0
               AND NOT EXISTS (SELECT 1 FROM asset_tags at WHERE at.asset_id = a.id)",
            [],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let orphan_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM assets a
             WHERE a.is_trashed = 0
               AND NOT EXISTS (SELECT 1 FROM asset_folders af WHERE af.asset_id = a.id)",
            [],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let total_folders: i64 = conn
        .query_row("SELECT COUNT(*) FROM folders", [], |r| r.get(0))
        .map_err(db_err)?;
    let total_tags: i64 = conn
        .query_row("SELECT COUNT(*) FROM tags", [], |r| r.get(0))
        .map_err(db_err)?;
    let total_boards: i64 = conn
        .query_row("SELECT COUNT(*) FROM boards", [], |r| r.get(0))
        .map_err(db_err)?;
    let total_smart_folders: i64 = conn
        .query_row("SELECT COUNT(*) FROM smart_folders", [], |r| r.get(0))
        .map_err(db_err)?;
    let total_annotations: i64 = conn
        .query_row("SELECT COUNT(*) FROM asset_annotations", [], |r| r.get(0))
        .unwrap_or(0);

    let (duplicate_extra_count, duplicate_reclaimable_bytes): (i64, i64) = conn
        .query_row(
            "SELECT COALESCE(SUM(cnt - 1), 0), COALESCE(SUM(total_sz - max_sz), 0)
             FROM (
                SELECT file_hash, COUNT(*) AS cnt, SUM(file_size) AS total_sz, MAX(file_size) AS max_sz
                FROM assets
                WHERE is_trashed = 0 AND file_hash != ''
                GROUP BY file_hash
                HAVING COUNT(*) > 1
             )",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap_or((0, 0));

    let mut fmt_stmt = conn
        .prepare(
            "SELECT UPPER(ext), COUNT(*), COALESCE(SUM(file_size), 0)
             FROM assets
             WHERE is_trashed = 0
             GROUP BY UPPER(ext)
             ORDER BY COUNT(*) DESC
             LIMIT 10",
        )
        .map_err(db_err)?;
    let formats: Vec<BucketCount> = fmt_stmt
        .query_map([], |r| {
            Ok(BucketCount {
                label: r.get(0)?,
                count: r.get(1)?,
                bytes: r.get(2)?,
            })
        })
        .map_err(db_err)?
        .flatten()
        .collect();

    let mut res_stmt = conn
        .prepare(
            "SELECT
                CASE
                    WHEN MAX(natural_width, natural_height) >= 3840 THEN '4K+'
                    WHEN MAX(natural_width, natural_height) >= 2048 THEN '2K - 4K'
                    WHEN MAX(natural_width, natural_height) >= 1280 THEN 'HD - 2K'
                    ELSE '< HD'
                END AS tier,
                COUNT(*),
                COALESCE(SUM(file_size), 0)
             FROM assets
             WHERE is_trashed = 0
             GROUP BY tier",
        )
        .map_err(db_err)?;
    let mut res_map: HashMap<String, BucketCount> = res_stmt
        .query_map([], |r| {
            Ok(BucketCount {
                label: r.get(0)?,
                count: r.get(1)?,
                bytes: r.get(2)?,
            })
        })
        .map_err(db_err)?
        .flatten()
        .map(|b| (b.label.clone(), b))
        .collect();
    let resolutions = ["4K+", "2K - 4K", "HD - 2K", "< HD"]
        .into_iter()
        .map(|k| {
            res_map.remove(k).unwrap_or(BucketCount {
                label: k.to_string(),
                count: 0,
                bytes: 0,
            })
        })
        .collect();

    let mut tag_stmt = conn
        .prepare(
            "SELECT t.name, COUNT(at.asset_id) AS cnt
             FROM tags t
             JOIN asset_tags at ON at.tag_id = t.id
             JOIN assets a ON a.id = at.asset_id AND a.is_trashed = 0
             GROUP BY t.id
             ORDER BY cnt DESC, t.name ASC
             LIMIT 12",
        )
        .map_err(db_err)?;
    let top_tags: Vec<BucketCount> = tag_stmt
        .query_map([], |r| {
            Ok(BucketCount {
                label: r.get(0)?,
                count: r.get(1)?,
                bytes: 0,
            })
        })
        .map_err(db_err)?
        .flatten()
        .collect();

    Ok(LibraryInsights {
        total_assets,
        total_bytes,
        total_folders,
        total_tags,
        total_boards,
        total_smart_folders,
        total_annotations,
        untagged_count,
        orphan_count,
        trashed_count,
        offline_count,
        rated_count,
        five_star_count,
        hdr_count,
        cmyk_count,
        duplicate_extra_count,
        duplicate_reclaimable_bytes,
        formats,
        resolutions,
        top_tags,
    })
}

// ----------------------------------------------------------------------------
// 3. 批量转码 / 缩放 / 模板重命名导出（BatchTranscodeExport）
// ----------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchExportReq {
    pub asset_ids: Vec<String>,
    pub dest_dir: String,
    #[serde(default = "default_original")]
    pub format: String, // "original" | "png" | "jpg" | "webp"
    #[serde(default = "default_quality")]
    pub quality: u8, // 50..=100
    #[serde(default)]
    pub max_edge: u32, // 0 = 原尺寸
    #[serde(default = "default_pattern")]
    pub rename_pattern: String, // 例如 "{name}" / "{name}_{w}x{h}" / "export_{index}"
}

fn default_original() -> String {
    "original".to_string()
}
fn default_quality() -> u8 {
    90
}
fn default_pattern() -> String {
    "{name}".to_string()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchExportReport {
    pub exported: usize,
    pub failed: usize,
    pub dest_dir: String,
    pub errors: Vec<String>,
}

struct ExportJob {
    index: usize,
    abs_path: PathBuf,
    stem: String,
    orig_ext: String,
    natural_w: i64,
    natural_h: i64,
}

fn sanitize_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "asset".to_string()
    } else {
        trimmed.to_string()
    }
}

fn resize_rgba(rgba: &[u8], w: u32, h: u32, max_edge: u32) -> MiaoResult<(Vec<u8>, u32, u32)> {
    if max_edge == 0 || (w <= max_edge && h <= max_edge) {
        return Ok((rgba.to_vec(), w, h));
    }
    let scale = max_edge as f64 / w.max(h) as f64;
    let dst_w = ((w as f64 * scale).round() as u32).max(1);
    let dst_h = ((h as f64 * scale).round() as u32).max(1);

    let src = FirImage::from_vec_u8(w, h, rgba.to_vec(), PixelType::U8x4)
        .map_err(|e| MiaoError::DecodeFailed(format!("构建缩放源图失败: {e}")))?;
    let mut dst = FirImage::new(dst_w, dst_h, PixelType::U8x4);
    let mut resizer = Resizer::new();
    resizer
        .resize(
            &src,
            &mut dst,
            &ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3)),
        )
        .map_err(|e| MiaoError::DecodeFailed(format!("高质量缩放失败: {e}")))?;
    Ok((dst.into_vec(), dst_w, dst_h))
}

fn encode_and_write(
    rgba: &[u8],
    w: u32,
    h: u32,
    fmt: &str,
    quality: u8,
    dest_path: &Path,
) -> MiaoResult<()> {
    match fmt {
        "png" => {
            let mut buf = Vec::new();
            let enc = image::codecs::png::PngEncoder::new(&mut buf);
            enc.write_image(rgba, w, h, ColorType::Rgba8.into())
                .map_err(|e| MiaoError::DecodeFailed(format!("PNG 编码失败: {e}")))?;
            fs::write(dest_path, buf).map_err(MiaoError::from)
        }
        "jpg" | "jpeg" => {
            let mut rgb = Vec::with_capacity((w * h * 3) as usize);
            for px in rgba.chunks_exact(4) {
                let a = u16::from(px[3]);
                let bg = 255u16;
                let blend = |c: u8| -> u8 { ((u16::from(c) * a + bg * (255 - a)) / 255) as u8 };
                rgb.push(blend(px[0]));
                rgb.push(blend(px[1]));
                rgb.push(blend(px[2]));
            }
            let mut buf = Vec::new();
            let mut enc =
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality.clamp(50, 100));
            enc.encode(&rgb, w, h, ColorType::Rgb8.into())
                .map_err(|e| MiaoError::DecodeFailed(format!("JPEG 编码失败: {e}")))?;
            fs::write(dest_path, buf).map_err(MiaoError::from)
        }
        "webp" => {
            let enc = webp::Encoder::from_rgba(rgba, w, h);
            let mem = enc.encode(f32::from(quality.clamp(50, 100)));
            fs::write(dest_path, &*mem).map_err(MiaoError::from)
        }
        other => Err(MiaoError::InvalidArgs(format!("不支持的导出格式: {other}"))),
    }
}

pub fn batch_transcode_export(conn: &Connection, req: &BatchExportReq) -> MiaoResult<BatchExportReport> {
    if req.asset_ids.is_empty() {
        return Err(MiaoError::InvalidArgs("待导出素材列表为空".into()));
    }
    let dest_dir = PathBuf::from(req.dest_dir.trim());
    if dest_dir.as_os_str().is_empty() {
        return Err(MiaoError::InvalidArgs("导出目录不能为空".into()));
    }
    fs::create_dir_all(&dest_dir)?;

    let target_fmt = req.format.trim().to_ascii_lowercase();
    let pattern = if req.rename_pattern.trim().is_empty() {
        "{name}"
    } else {
        req.rename_pattern.trim()
    };

    let mut jobs = Vec::new();
    for (idx, aid) in req.asset_ids.iter().enumerate() {
        let row: Option<(String, String, i64, i64, String, String)> = conn
            .query_row(
                "SELECT a.file_name, a.ext, a.natural_width, a.natural_height, r.root_path, a.rel_path
                 FROM assets a JOIN library_roots r ON r.id = a.root_id
                 WHERE a.id = ?1",
                [aid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .ok();
        if let Some((file_name, ext, nw, nh, rp, rel)) = row {
            let stem = Path::new(&file_name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&file_name)
                .to_string();
            jobs.push(ExportJob {
                index: idx + 1,
                abs_path: join_root_rel(&rp, &rel),
                stem,
                orig_ext: ext.to_ascii_lowercase(),
                natural_w: nw,
                natural_h: nh,
            });
        }
    }

    // 预分配唯一目标路径避免并行写入重名冲突；非直拷转码若原格式不可写（如 PSD/TIFF），扩展名与实际编码格式保持一致（png）
    let max_edge = req.max_edge;
    let copy_direct = (target_fmt == "original" || target_fmt.is_empty()) && max_edge == 0;
    let mut used: HashSet<String> = HashSet::new();
    let mut planned: Vec<(ExportJob, PathBuf, String)> = Vec::with_capacity(jobs.len());
    for job in jobs {
        let raw_ext = if target_fmt == "original" || target_fmt.is_empty() {
            if job.orig_ext.is_empty() {
                "png".to_string()
            } else {
                job.orig_ext.clone()
            }
        } else if target_fmt == "jpeg" {
            "jpg".to_string()
        } else {
            target_fmt.clone()
        };
        let out_ext = if copy_direct || matches!(raw_ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
            raw_ext
        } else {
            "png".to_string()
        };
        let rendered = pattern
            .replace("{name}", &job.stem)
            .replace("{w}", &job.natural_w.to_string())
            .replace("{h}", &job.natural_h.to_string())
            .replace("{index}", &format!("{:03}", job.index))
            .replace("{ext}", &out_ext);
        let base_stem = sanitize_stem(&rendered);
        let mut candidate = format!("{base_stem}.{out_ext}");
        let mut seq = 2usize;
        while used.contains(&candidate.to_ascii_lowercase()) || dest_dir.join(&candidate).exists() {
            candidate = format!("{base_stem}_{seq}.{out_ext}");
            seq += 1;
        }
        used.insert(candidate.to_ascii_lowercase());
        planned.push((job, dest_dir.join(candidate), out_ext));
    }

    let quality = req.quality;
    let max_workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 4))
        .unwrap_or(2);
    let run_jobs = || -> Vec<Result<(), String>> {
        planned
            .into_par_iter()
            .map(|(job, out_path, out_ext)| {
                if !job.abs_path.is_file() {
                    return Err(format!("原文件不存在: {}", job.abs_path.display()));
                }
                if copy_direct {
                    fs::copy(&job.abs_path, &out_path)
                        .map(|_| ())
                        .map_err(|e| format!("复制 {} 失败: {e}", job.stem))
                } else {
                    let (_, decoded) = decode::decode_file(&job.abs_path)
                        .map_err(|e| format!("解码 {} 失败: {e}", job.stem))?;
                    let (pixels, w, h) =
                        resize_rgba(&decoded.rgba, decoded.width, decoded.height, max_edge)
                            .map_err(|e| format!("缩放 {} 失败: {e}", job.stem))?;
                    let enc_fmt = if matches!(out_ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
                        out_ext.as_str()
                    } else {
                        "png"
                    };
                    encode_and_write(&pixels, w, h, enc_fmt, quality, &out_path)
                        .map_err(|e| format!("导出 {} 失败: {e}", job.stem))
                }
            })
            .collect()
    };
    let results = match rayon::ThreadPoolBuilder::new().num_threads(max_workers).build() {
        Ok(pool) => pool.install(run_jobs),
        Err(_) => run_jobs(),
    };

    let mut exported = 0usize;
    let mut errors = Vec::new();
    for r in results {
        match r {
            Ok(()) => exported += 1,
            Err(e) => errors.push(e),
        }
    }

    Ok(BatchExportReport {
        exported,
        failed: errors.len(),
        dest_dir: dest_dir.to_string_lossy().to_string(),
        errors,
    })
}

#[cfg(test)]
#[path = "studio_tests.rs"]
mod tests;
