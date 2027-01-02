//! 后台单遍元数据富化回写（与缩略图解码共享同一遍原图读取，避免二次读盘与二次解码）。
//!
//! 职责：
//! - 从刚解码完成的缩略图 sRGB RGBA8 缓冲中顺手提取 8 色主色调与 64-bit dHash；
//! - 按需解析 EXIF / AI 生成参数并刷新 FTS；
//! - 幂等、防覆盖回写 `assets`（补齐 `file_hash`、自然宽高/宽高比、色彩/HDR、dHash、主色调与 EXIF/AI），
//!   绝不覆盖用户已编辑的评分、备注、标签、分组与回收站状态。

use std::collections::HashSet;
use std::path::Path;

use rusqlite::{params, OptionalExtension};

use crate::db::migrate::now_ms;
use crate::db::pool;
use crate::db::video_meta::{self, AssetVideoMetadata};
use crate::error::MiaoResult;
use crate::import::bundle::stored_ext;
use crate::ingest_meta::{self, ParsedAssetMetadata};

use super::decode::DecodedImage;
use super::format::{self, ImageFormat};
use super::palette::{self, PaletteColor};

/// 单遍缩略图解码附带的待回写资产富化载荷。
#[derive(Debug, Clone)]
pub struct AssetEnrichPayload {
    pub file_hash: String,
    pub natural_width: u32,
    pub natural_height: u32,
    pub color_mode: String,
    pub bit_depth: u8,
    pub icc_profile: Option<String>,
    pub hdr_type: String,
    pub palette: Vec<PaletteColor>,
    pub phash: Option<i64>,
    pub parsed_meta: Option<ParsedAssetMetadata>,
    pub video_meta: Option<AssetVideoMetadata>,
}

/// 富化回写结果（供前端决定是否单卡增量更新宽高比与文件哈希）。
#[derive(Debug, Clone, Default)]
pub struct AssetEnrichPersistOutcome {
    pub updated: bool,
    pub dims_changed: bool,
    pub hash_filled: bool,
    pub natural_width: u32,
    pub natural_height: u32,
    pub file_hash: String,
}

/// 去掉 `asset/` 前缀以还原主库 `assets.id`。
#[inline]
pub fn strip_asset_key_prefix(key: &str) -> &str {
    key.strip_prefix("asset/").unwrap_or(key)
}

/// 从已解码并完成 sRGB ICC 转换的缩略图像素中提取主色调、dHash 及可选 EXIF/AI 元数据。
#[allow(clippy::too_many_arguments)]
pub fn build_enrichment_from_decoded(
    asset_id: &str,
    source_path: &Path,
    raw_bytes: Option<&[u8]>,
    fmt: ImageFormat,
    decoded_srgb: &DecodedImage,
    nat_w: u32,
    nat_h: u32,
    source_hash: &str,
    color_mode: String,
    bit_depth: u8,
    icc_profile: Option<String>,
    hdr_type: String,
) -> AssetEnrichPayload {
    let bare_id = strip_asset_key_prefix(asset_id);
    let palette = palette::extract(decoded_srgb);
    let phash = Some(crate::db::asset_similar::compute_dhash64(decoded_srgb));
    let fallback_ext = format::lower_ext(source_path);
    let ext = stored_ext(fmt, &fallback_ext);
    let parsed_meta = match raw_bytes {
        Some(bytes) => ingest_meta::inspect_bytes_metadata(bare_id, bytes, &ext, source_hash),
        None => ingest_meta::inspect_file_metadata(bare_id, source_path, &ext, source_hash),
    };
    AssetEnrichPayload {
        file_hash: source_hash.to_string(),
        natural_width: nat_w,
        natural_height: nat_h,
        color_mode,
        bit_depth,
        icc_profile,
        hdr_type,
        palette,
        phash,
        parsed_meta,
        video_meta: None,
    }
}

/// 查询库内所有尚待后台富化的在线非回收站素材 ID（用于缩略图引擎 O(1) 内存命中判断，零热路径 SQL 开销）。
pub fn load_unenriched_asset_ids(db_path: &Path) -> HashSet<String> {
    if !db_path.is_file() {
        return HashSet::new();
    }
    pool::with_ro(db_path, |db| {
        let mut stmt = db.conn().prepare_cached(
            "SELECT a.id FROM assets a
             WHERE a.is_trashed = 0 AND a.is_offline = 0
               AND (a.file_hash = '' OR a.natural_width = 0 OR a.natural_height = 0
                    OR a.phash IS NULL
                    OR NOT EXISTS (SELECT 1 FROM asset_colors c WHERE c.asset_id = a.id))",
        )?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<HashSet<_>, _>>()?;
        Ok(rows)
    })
    .unwrap_or_default()
}

/// 将单遍解码产出的富化元数据幂等写回主库 `library.db`（短 RW 事务，不破坏任何用户编辑字段）。
pub fn persist_asset_enrichment(
    db_path: &Path,
    asset_key_or_id: &str,
    observed_mtime_ms: i64,
    payload: &AssetEnrichPayload,
) -> MiaoResult<AssetEnrichPersistOutcome> {
    let asset_id = strip_asset_key_prefix(asset_key_or_id);
    if asset_id.is_empty() || !db_path.is_file() {
        return Ok(AssetEnrichPersistOutcome::default());
    }

    let now = now_ms();
    pool::with_rw(db_path, |db| {
        let tx = db.conn_mut().transaction()?;
        type CurRow = (
            String,
            i64,
            i64,
            Option<i64>,
            String,
            i64,
            Option<String>,
            String,
            i64,
            i64,
        );
        let cur_opt: Option<CurRow> = tx
            .prepare_cached(
                "SELECT file_hash, natural_width, natural_height, phash,
                        color_mode, bit_depth, icc_profile, hdr_type, mtime_ms, is_trashed
                 FROM assets WHERE id = ?1",
            )?
            .query_row([asset_id], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                ))
            })
            .optional()?;
        let Some((
            cur_hash,
            cur_w,
            cur_h,
            cur_phash,
            cur_cm,
            cur_bd,
            cur_icc,
            cur_hdr,
            cur_mtime,
            is_trashed,
        )) = cur_opt
        else {
            return Ok(AssetEnrichPersistOutcome::default());
        };
        if is_trashed != 0 {
            return Ok(AssetEnrichPersistOutcome::default());
        }

        // 若磁盘文件 mtime 已与观测值发生显著漂移（被并发修改），放弃写入避免陈旧覆盖
        let mtime_compatible = observed_mtime_ms <= 0
            || cur_mtime <= 0
            || (observed_mtime_ms - cur_mtime).abs() <= 2000;
        if !mtime_compatible && !cur_hash.is_empty() {
            return Ok(AssetEnrichPersistOutcome::default());
        }

        let new_hash = if !payload.file_hash.is_empty() && cur_hash.is_empty() {
            payload.file_hash.as_str()
        } else {
            cur_hash.as_str()
        };
        let hash_filled = cur_hash.is_empty() && !new_hash.is_empty();

        let (new_w, new_h, dims_changed) =
            if payload.natural_width > 0 && payload.natural_height > 0 {
                let pw = i64::from(payload.natural_width);
                let ph = i64::from(payload.natural_height);
                if cur_w == 0 || cur_h == 0 || cur_w != pw || cur_h != ph {
                    (pw, ph, true)
                } else {
                    (cur_w, cur_h, false)
                }
            } else {
                (cur_w, cur_h, false)
            };
        let new_ratio = if new_h > 0 { (new_w as f64) / (new_h as f64) } else { 1.0 };

        let new_phash = cur_phash.or(payload.phash);
        let phash_changed = cur_phash.is_none() && new_phash.is_some();

        let new_cm = if cur_cm == "RGB" && !payload.color_mode.is_empty() && payload.color_mode != "RGB" {
            payload.color_mode.as_str()
        } else {
            cur_cm.as_str()
        };
        let new_bd = if cur_bd <= 8 && i64::from(payload.bit_depth) > cur_bd {
            i64::from(payload.bit_depth)
        } else {
            cur_bd
        };
        let new_icc = cur_icc.as_deref().or(payload.icc_profile.as_deref());
        let new_hdr = if cur_hdr == "none" && !payload.hdr_type.is_empty() && payload.hdr_type != "none" {
            payload.hdr_type.as_str()
        } else {
            cur_hdr.as_str()
        };
        let color_meta_changed = new_cm != cur_cm
            || new_bd != cur_bd
            || new_icc != cur_icc.as_deref()
            || new_hdr != cur_hdr;

        let mut updated = false;
        if hash_filled || dims_changed || phash_changed || color_meta_changed {
            tx.prepare_cached(
                "UPDATE assets
                 SET file_hash = ?2, natural_width = ?3, natural_height = ?4, aspect_ratio = ?5,
                     phash = ?6, color_mode = ?7, bit_depth = ?8, icc_profile = ?9, hdr_type = ?10,
                     updated_at = ?11
                 WHERE id = ?1",
            )?
            .execute(params![
                asset_id,
                new_hash,
                new_w,
                new_h,
                new_ratio,
                new_phash,
                new_cm,
                new_bd,
                new_icc,
                new_hdr,
                now,
            ])?;
            updated = true;
        }

        if !payload.palette.is_empty() {
            let has_colors: bool = tx
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM asset_colors WHERE asset_id = ?1)")?
                .query_row([asset_id], |r| r.get::<_, i64>(0))
                .unwrap_or(0)
                != 0;
            if !has_colors {
                let _ = palette::store(&tx, asset_id, &payload.palette);
                updated = true;
            }
        }

        if let Some(ref pm) = payload.parsed_meta {
            let need_exif = !pm.exif.parsed_hash.is_empty()
                && tx
                    .prepare_cached(
                        "SELECT parsed_hash FROM asset_exif_metadata WHERE asset_id = ?1",
                    )?
                    .query_row([asset_id], |r| r.get::<_, String>(0))
                    .optional()?
                    .is_none_or(|h| h != pm.exif.parsed_hash);
            let need_ai = !pm.ai.parsed_hash.is_empty()
                && tx
                    .prepare_cached(
                        "SELECT parsed_hash FROM asset_ai_metadata WHERE asset_id = ?1",
                    )?
                    .query_row([asset_id], |r| r.get::<_, String>(0))
                    .optional()?
                    .is_none_or(|h| h != pm.ai.parsed_hash);
            if need_exif || need_ai {
                let _ = ingest_meta::persist_parsed_metadata(&tx, pm, true);
                updated = true;
            }
        }

        if let Some(ref vm) = payload.video_meta {
            let mut owned = vm.clone();
            if owned.asset_id.is_empty() {
                owned.asset_id = asset_id.to_string();
            }
            if owned.parsed_hash.is_empty() {
                owned.parsed_hash = new_hash.to_string();
            }
            let _ = video_meta::upsert_video_metadata(&tx, &owned);
            updated = true;
        }

        tx.commit()?;
        Ok(AssetEnrichPersistOutcome {
            updated,
            dims_changed,
            hash_filled,
            natural_width: new_w.max(0) as u32,
            natural_height: new_h.max(0) as u32,
            file_hash: new_hash.to_string(),
        })
    })
}

/// 当缩略图 WebP 已在本地 SSD 就绪、且资产已有 `file_hash` 与自然宽高时，仅靠本地 WebP 补齐主色调与 dHash（免读原图）。
pub fn enrich_palette_and_phash_from_webp(
    db_path: &Path,
    asset_key_or_id: &str,
    file_hash: &str,
    observed_mtime_ms: i64,
    webp_bytes: &[u8],
) -> MiaoResult<AssetEnrichPersistOutcome> {
    let decoded = super::decode::decode(ImageFormat::WebP, webp_bytes)?;
    let payload = AssetEnrichPayload {
        file_hash: file_hash.to_string(),
        natural_width: 0,
        natural_height: 0,
        color_mode: "RGB".to_string(),
        bit_depth: 8,
        icc_profile: None,
        hdr_type: "none".to_string(),
        palette: palette::extract(&decoded),
        phash: Some(crate::db::asset_similar::compute_dhash64(&decoded)),
        parsed_meta: None,
        video_meta: None,
    };
    persist_asset_enrichment(db_path, asset_key_or_id, observed_mtime_ms, &payload)
}

/// 检查器单图按需快速富化（仅对在线且 ≤64 MiB 的普通文件执行一次轻量 384px 解码，让未轮到后台预生成的卡片点开即可看到主色调、宽高与 EXIF/AI）。
pub fn enrich_single_asset_on_demand(
    db_path: &Path,
    asset_id: &str,
    abs_path: &Path,
    existing_hash: &str,
) -> MiaoResult<bool> {
    const MAX_ON_DEMAND_BYTES: u64 = 64 * 1024 * 1024;
    if asset_id.is_empty() || !abs_path.is_file() {
        return Ok(false);
    }
    let meta = match std::fs::metadata(abs_path) {
        Ok(m) if m.is_file() && m.len() > 0 => m,
        _ => return Ok(false),
    };
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0);
    let ext = format::lower_ext(abs_path);
    if format::is_video_ext(&ext) {
        let source_hash = if existing_hash.trim().len() >= 8 {
            existing_hash.trim().to_string()
        } else {
            super::cache::content_hash_file(abs_path, 0)
                .map(|(h, _, _)| h)
                .unwrap_or_default()
        };
        let Ok((decoded, probe)) = super::video::extract_video_frame_rgba(abs_path, -1, 384) else {
            return Ok(false);
        };
        let video_color_mode = if probe.is_hdr() { "HDR".to_string() } else { "RGB".to_string() };
        let video_bit_depth = probe.inferred_bit_depth();
        let video_hdr_type = probe.hdr_type_str().to_string();
        let mut payload = build_enrichment_from_decoded(
            asset_id,
            abs_path,
            None,
            ImageFormat::Video,
            &decoded,
            probe.width,
            probe.height,
            &source_hash,
            video_color_mode,
            video_bit_depth,
            None,
            video_hdr_type,
        );
        payload.video_meta = Some(AssetVideoMetadata::from_probe(
            strip_asset_key_prefix(asset_id),
            &source_hash,
            &probe,
        ));
        let outcome = persist_asset_enrichment(db_path, asset_id, mtime_ms, &payload)?;
        return Ok(outcome.updated);
    }
    if meta.len() > MAX_ON_DEMAND_BYTES {
        return Ok(false);
    }
    let bytes = match std::fs::read(abs_path) {
        Ok(b) if !b.is_empty() => b,
        _ => return Ok(false),
    };
    let Ok(fmt) = format::detect_format(abs_path, &bytes) else {
        return Ok(false);
    };
    let source_hash = if existing_hash.trim().len() >= 8 {
        existing_hash.trim().to_string()
    } else {
        super::cache::content_hash(&bytes)
    };
    let hdr_meta = super::hdr::probe_hdr_metadata(fmt, &ext, &bytes);
    let (color_mode, bit_depth, hdr_type, icc_profile) =
        super::router::color_meta(fmt, &bytes, hdr_meta.as_ref());
    let Ok((mut decoded, nat_w, nat_h, deferred_icc)) =
        super::decode::decode_raw_with_icc(fmt, &bytes, super::thumb_policy::ThumbTier::Speed, Some(384))
    else {
        return Ok(false);
    };
    if let Some(icc_bytes) = deferred_icc.as_deref() {
        if !icc_bytes.is_empty() && !super::decode::is_identity_srgb_icc(icc_bytes) {
            super::decode::apply_rgb_icc_to_srgb_rgba8(&mut decoded.rgba, icc_bytes);
        }
    }
    let payload = build_enrichment_from_decoded(
        asset_id,
        abs_path,
        Some(&bytes),
        fmt,
        &decoded,
        nat_w,
        nat_h,
        &source_hash,
        color_mode,
        bit_depth,
        icc_profile,
        hdr_type,
    );
    let outcome = persist_asset_enrichment(db_path, asset_id, mtime_ms, &payload)?;
    Ok(outcome.updated)
}
