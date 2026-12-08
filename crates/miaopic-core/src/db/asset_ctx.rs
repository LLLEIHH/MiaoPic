//! 素材右键菜单高频扩展核心实现（单图/批量重命名、缩略图/元数据重建、任意白板追加）。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use rusqlite::{params, Connection};

use crate::board::{self, BoardNodeType, BoardNodeUpsert, BoardPatch};
use crate::db::asset_similar::compute_dhash64;
use crate::db::{fractional, fts, ids, migrate::now_ms};
use crate::error::{MiaoError, MiaoResult};
use crate::media::cache::{content_hash_file, CacheKind, CacheStore};
use crate::media::decode::DecodedImage;
use crate::media::format::{self, MAGIC_PROBE_LEN};
use crate::media::hdr;
use crate::media::palette;
use crate::media::thumb_engine::{ThumbEngine, ThumbEngineConfig, ThumbRequest};
use crate::media::thumb_scheduler::ThumbPriority;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenamedAssetItem {
    pub id: String,
    pub file_name: String,
    pub ext: String,
    pub abs_path: String,
}

#[derive(Debug, Clone)]
pub struct RenameReport {
    pub renamed: usize,
    pub errors: Vec<String>,
    pub items: Vec<RenamedAssetItem>,
}

#[derive(Debug, Clone)]
pub struct RefreshThumbsReport {
    pub refreshed: usize,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct AppendBoardReport {
    pub board_id: String,
    pub board_name: String,
    pub added: usize,
}

pub(crate) fn join_root_rel(root: &str, rel: &str) -> PathBuf {
    if rel.is_empty() {
        PathBuf::from(root)
    } else {
        PathBuf::from(format!("{}/{}", root.trim_end_matches(['/', '\\']), rel))
    }
}

fn sanitize_file_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("文件名不能为空".to_string());
    }
    if trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || trimmed == "."
        || trimmed == ".."
    {
        return Err("文件名不得包含路径分隔符或保留名".to_string());
    }
    const BAD: [char; 7] = ['<', '>', ':', '"', '|', '?', '*'];
    if trimmed.chars().any(|c| BAD.contains(&c)) {
        return Err("文件名包含系统非法字符".to_string());
    }
    Ok(trimmed.to_string())
}

fn apply_batch_pattern(pattern: &str, stem: &str, ext: &str, index: usize) -> String {
    let mut out = if pattern.trim().is_empty() {
        "{name}_{nn}".to_string()
    } else {
        pattern.trim().to_string()
    };
    let n1 = index.to_string();
    let n2 = format!("{index:02}");
    let n3 = format!("{index:03}");
    let has_num = out.contains("{nnn}") || out.contains("{nn}") || out.contains("{n}");
    out = out
        .replace("{nnn}", &n3)
        .replace("{nn}", &n2)
        .replace("{n}", &n1)
        .replace("{name}", stem);
    if !has_num {
        out.push('_');
        out.push_str(&n2);
    }
    if !ext.is_empty()
        && !out
            .to_ascii_lowercase()
            .ends_with(&format!(".{}", ext.to_ascii_lowercase()))
    {
        out.push('.');
        out.push_str(ext);
    }
    out
}

/// 单图或批量重命名：同步磁盘原文件、SQLite `assets` 记录与 `assets_fts` 分词索引。
pub fn rename_assets(
    conn: &Connection,
    asset_ids: &[String],
    batch: bool,
    new_name: &str,
    pattern: &str,
    start_index: usize,
) -> MiaoResult<RenameReport> {
    if asset_ids.is_empty() {
        return Ok(RenameReport {
            renamed: 0,
            errors: Vec::new(),
            items: Vec::new(),
        });
    }
    let is_batch = batch || asset_ids.len() > 1;
    let start = if start_index == 0 { 1 } else { start_index };
    let now = now_ms();
    let mut renamed = 0usize;
    let mut updated_ids = Vec::new();
    let mut renamed_items = Vec::new();
    let mut errors = Vec::new();

    for (idx, aid) in asset_ids.iter().enumerate() {
        let row: rusqlite::Result<(String, String, String, String, i64)> = conn.query_row(
            "SELECT r.root_path, a.rel_path, a.file_name, a.ext, (a.is_offline OR r.is_offline)
             FROM assets a JOIN library_roots r ON r.id = a.root_id WHERE a.id = ?1",
            [aid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        );
        let Ok((root_path, rel_path, old_name, old_ext, offline)) = row else {
            errors.push(format!("{aid}: 素材不存在"));
            continue;
        };
        let old_stem = Path::new(&old_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&old_name);
        let candidate = if is_batch {
            apply_batch_pattern(pattern, old_stem, &old_ext, start + idx)
        } else {
            let mut n = new_name.trim().to_string();
            if !old_ext.is_empty() && Path::new(&n).extension().is_none() {
                n.push('.');
                n.push_str(&old_ext);
            }
            n
        };
        let clean_name = match sanitize_file_name(&candidate) {
            Ok(v) => v,
            Err(msg) => {
                errors.push(format!("{old_name}: {msg}"));
                continue;
            }
        };
        if clean_name == old_name {
            continue;
        }
        let new_ext = Path::new(&clean_name)
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_else(|| old_ext.clone());
        let new_rel = match rel_path.rsplit_once('/') {
            Some((dir, _)) => format!("{dir}/{clean_name}"),
            None => clean_name.clone(),
        };

        let old_abs = join_root_rel(&root_path, &rel_path);
        let new_abs = join_root_rel(&root_path, &new_rel);
        if offline == 0 && old_abs.is_file() {
            let same_ci = old_abs.to_string_lossy().to_ascii_lowercase()
                == new_abs.to_string_lossy().to_ascii_lowercase();
            if new_abs.exists() && !same_ci {
                errors.push(format!("{clean_name}: 目标文件已存在"));
                continue;
            }
            if let Err(e) = fs::rename(&old_abs, &new_abs) {
                errors.push(format!("{old_name} 磁盘重命名失败: {e}"));
                continue;
            }
        }
        if let Err(e) = conn.execute(
            "UPDATE assets SET file_name = ?1, ext = ?2, rel_path = ?3, updated_at = ?4 WHERE id = ?5",
            params![clean_name, new_ext, new_rel, now, aid],
        ) {
            errors.push(format!("{old_name} 数据库更新失败: {e}"));
            continue;
        }
        renamed += 1;
        updated_ids.push(aid.clone());
        renamed_items.push(RenamedAssetItem {
            id: aid.clone(),
            file_name: clean_name,
            ext: new_ext,
            abs_path: new_abs.to_string_lossy().into_owned(),
        });
    }
    if !updated_ids.is_empty() {
        fts::refresh_for_assets(conn, &updated_ids)?;
    }
    Ok(RenameReport {
        renamed,
        errors,
        items: renamed_items,
    })
}

/// 强制重新读取磁盘原图，失效旧缓存并通过统一 `ThumbEngine` 单遍重建缩略图、尺寸、主色调与 64-bit dHash。
pub fn refresh_asset_thumbs(
    conn: &Connection,
    cache_root: &Path,
    asset_ids: &[String],
) -> MiaoResult<RefreshThumbsReport> {
    refresh_asset_thumbs_with_engine(conn, cache_root, None, asset_ids)
}

/// 强制重建缩略图并复用已有 [`ThumbEngine`]（零重复解码、流式哈希，避免落盘旧式非分桶缩略图）。
pub fn refresh_asset_thumbs_with_engine(
    conn: &Connection,
    cache_root: &Path,
    existing_engine: Option<&Arc<ThumbEngine>>,
    asset_ids: &[String],
) -> MiaoResult<RefreshThumbsReport> {
    if asset_ids.is_empty() {
        return Ok(RefreshThumbsReport {
            refreshed: 0,
            errors: Vec::new(),
        });
    }

    let (engine, owned_temp_engine) = match existing_engine {
        Some(eng) => (Arc::clone(eng), false),
        None => (ThumbEngine::new(cache_root, ThumbEngineConfig::default())?, true),
    };
    let cache = CacheStore::new(cache_root);
    let cfg = engine.config_snapshot();
    let active_bucket = engine.active_bucket();
    let cancel = AtomicBool::new(false);
    let now = now_ms();
    let mut refreshed = 0usize;
    let mut errors = Vec::new();

    for aid in asset_ids {
        let row: rusqlite::Result<(String, String, String)> = conn.query_row(
            "SELECT r.root_path, a.rel_path, a.file_hash
             FROM assets a JOIN library_roots r ON r.id = a.root_id WHERE a.id = ?1",
            [aid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        );
        let Ok((root_path, rel_path, old_hash)) = row else {
            continue;
        };
        let abs = join_root_rel(&root_path, &rel_path);
        // 64 KB 流式哈希 + 魔数探针（零整文件 Vec<u8> 读入，百 MB PSD/PSB 峰值仅 64 KB）
        let Ok((new_hash, file_size, probe_buf)) = content_hash_file(&abs, MAGIC_PROBE_LEN) else {
            errors.push(format!("{}: 文件不可读或已离线", abs.display()));
            continue;
        };
        if file_size == 0 {
            errors.push(format!("{}: 文件为空", abs.display()));
            continue;
        }

        // 先失效内存 LRU、SQLite 索引及旧/新哈希对应全部磁盘桶缓存与预览缓存
        engine.invalidate_asset(aid);
        if !old_hash.is_empty() {
            let _ = cache.remove_all_thumbs_for_hash(&old_hash);
            let _ = cache.remove(CacheKind::Preview, &old_hash);
        }
        let _ = cache.remove_all_thumbs_for_hash(&new_hash);
        let _ = cache.remove(CacheKind::Preview, &new_hash);

        let req = ThumbRequest {
            asset_id: aid.clone(),
            source_path: abs.clone(),
            known_file_hash: None,
            bucket: active_bucket,
            tier: cfg.tier,
            display_tier: cfg.display_tier,
            priority: ThumbPriority::High,
            lod_max_edge: 0,
            requested_edge: 0,
            cache_only: false,
        };
        let Ok(out) = engine.resolve_blocking(&req, &cancel) else {
            errors.push(format!("{}: 缩略图重建失败", abs.display()));
            continue;
        };
        let px = &out.pixels;

        let mtime_ms = fs::metadata(&abs)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(now);
        let nw = px.natural_width as i64;
        let nh = px.natural_height as i64;
        let aspect = if nw > 0 && nh > 0 {
            nw as f64 / nh as f64
        } else {
            1.0
        };

        // 直接从刚生成的缩略图像素还原直通 RGBA 计算 dHash 与主色调（单遍解码，消除二次/三次重解原图）
        let mut phash: Option<i64> = None;
        if let Ok(decoded) = unpremultiply_thumb_pixels(px.width, px.height, &px.rgba_premul) {
            phash = Some(compute_dhash64(&decoded));
            let colors = palette::extract(&decoded);
            if !colors.is_empty() {
                let _ = palette::store(conn, aid, &colors);
            }
        }

        let ext = abs
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let hdr_meta = format::detect_format(&abs, &probe_buf)
            .ok()
            .and_then(|fmt| hdr::probe_hdr_metadata(fmt, &ext, &probe_buf));
        let hdr_type = if let Some(ref hm) = hdr_meta {
            hm.kind.as_db_str().to_string()
        } else if px.color_mode == "HDR" {
            "pq".to_string()
        } else {
            "sdr".to_string()
        };
        let icc_profile = hdr_meta.and_then(|hm| {
            let trimmed = hm.profile_label.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        });

        conn.execute(
            "UPDATE assets SET file_hash=?1, file_size=?2, mtime_ms=?3, natural_width=?4,
             natural_height=?5, aspect_ratio=?6, color_mode=?7, bit_depth=?8, icc_profile=?9,
             hdr_type=?10, phash=?11, is_offline=0, updated_at=?12 WHERE id=?13",
            params![
                new_hash,
                file_size as i64,
                mtime_ms,
                nw,
                nh,
                aspect,
                px.color_mode,
                i64::from(px.bit_depth),
                icc_profile,
                hdr_type,
                phash,
                now,
                aid
            ],
        )
        .map_err(|e| MiaoError::DbMigration(e.to_string()))?;
        refreshed += 1;
    }

    if owned_temp_engine {
        engine.shutdown();
    }
    Ok(RefreshThumbsReport { refreshed, errors })
}

fn unpremultiply_thumb_pixels(
    width: u32,
    height: u32,
    rgba_premul: &[u8],
) -> MiaoResult<DecodedImage> {
    let mut straight = rgba_premul.to_vec();
    let mut has_alpha = false;
    for px in straight.chunks_exact_mut(4) {
        let a = px[3];
        if a < 255 {
            has_alpha = true;
            if a == 0 {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
            } else {
                let a_u16 = u16::from(a);
                px[0] = ((u16::from(px[0]) * 255 + a_u16 / 2) / a_u16).min(255) as u8;
                px[1] = ((u16::from(px[1]) * 255 + a_u16 / 2) / a_u16).min(255) as u8;
                px[2] = ((u16::from(px[2]) * 255 + a_u16 / 2) / a_u16).min(255) as u8;
            }
        }
    }
    DecodedImage::new_with_alpha(width, height, straight, has_alpha)
}

/// 将素材直接追加到指定自由白板（自动去重并排布到现有节点右侧，原子落库）。
pub fn append_assets_to_board(
    conn: &mut Connection,
    board_id: &str,
    asset_ids: &[String],
) -> MiaoResult<AppendBoardReport> {
    let (meta, nodes) = board::load_board(conn, board_id)?;
    if asset_ids.is_empty() {
        return Ok(AppendBoardReport {
            board_id: board_id.to_string(),
            board_name: meta.name,
            added: 0,
        });
    }
    let mut max_right = 80.0_f64;
    let mut top_z = String::new();
    let existing_assets: HashSet<String> =
        nodes.iter().filter_map(|n| n.asset_id.clone()).collect();
    for n in &nodes {
        if n.parent_id.is_none() {
            max_right = max_right.max(n.x + n.width + 32.0);
            if n.z_index > top_z {
                top_z = n.z_index.clone();
            }
        }
    }
    let mut aspects: HashMap<String, f64> = HashMap::new();
    for aid in asset_ids {
        let ar: f64 = conn
            .query_row("SELECT aspect_ratio FROM assets WHERE id = ?1", [aid], |r| {
                r.get(0)
            })
            .unwrap_or(1.0);
        aspects.insert(aid.clone(), if ar > 0.05 { ar } else { 1.0 });
    }

    let mut upserts = Vec::new();
    let mut col = 0usize;
    let mut row = 0usize;
    for aid in asset_ids {
        if existing_assets.contains(aid) {
            continue;
        }
        let ar = aspects.get(aid).copied().unwrap_or(1.0);
        let w = 280.0_f64;
        let h = (w / ar).clamp(120.0, 420.0);
        top_z = fractional::between(
            if top_z.is_empty() { None } else { Some(top_z.as_str()) },
            None,
        )?;
        upserts.push(BoardNodeUpsert {
            id: ids::new_id(),
            parent_id: Some(None),
            node_type: Some(BoardNodeType::Image),
            asset_id: Some(Some(aid.clone())),
            x: Some(max_right + (col as f64) * 304.0),
            y: Some(80.0 + (row as f64) * 320.0),
            width: Some(w),
            height: Some(h),
            rotation: Some(0.0),
            z_index: Some(top_z.clone()),
            props_json: Some("{}".to_string()),
        });
        col += 1;
        if col >= 4 {
            col = 0;
            row += 1;
        }
    }
    let added = upserts.len();
    if added > 0 {
        board::commit_patch(
            conn,
            board_id,
            &BoardPatch {
                viewport: None,
                bg_style: None,
                upserts,
                delete_ids: Vec::new(),
            },
        )?;
    }
    Ok(AppendBoardReport {
        board_id: board_id.to_string(),
        board_name: meta.name,
        added,
    })
}
