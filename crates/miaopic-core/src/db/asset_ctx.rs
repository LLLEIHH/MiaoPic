//! 素材右键菜单高频扩展核心实现（单图/批量重命名、缩略图/元数据重建、任意白板追加）。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use rusqlite::{params, Connection};

use crate::board::{self, BoardNodeType, BoardNodeUpsert, BoardPatch};
use crate::db::asset_similar::compute_dhash64;
use crate::db::util::{self, with_savepoint};
use crate::db::{fractional, fts, ids, migrate::now_ms, pool};
use crate::error::MiaoResult;
use crate::media::cache::{content_hash_file, CacheKind, CacheStore};
use crate::media::decode::DecodedImage;
use crate::media::format::{self, MAGIC_PROBE_LEN};
use crate::media::hdr;
use crate::media::palette::{self, PaletteColor};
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
    PathBuf::from(util::join_root_rel(root, rel))
}

fn sanitize_file_name(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("文件名不能为空");
    }
    if raw.ends_with(['.', ' ']) || trimmed.ends_with('.') {
        return Err("文件名不能以点号或空格结尾");
    }
    if trimmed.contains(['/', '\\', '\0']) || matches!(trimmed, "." | "..") {
        return Err("文件名不得包含路径分隔符或保留名");
    }
    if trimmed.contains(['<', '>', ':', '"', '|', '?', '*']) || trimmed.chars().any(char::is_control) {
        return Err("文件名包含系统非法字符");
    }
    if util::is_windows_reserved_name(trimmed) {
        return Err("文件名不得使用系统保留设备名");
    }
    Ok(trimmed.to_string())
}

fn apply_batch_pattern(pattern: &str, stem: &str, ext: &str, index: usize) -> String {
    let base = match pattern.trim() {
        "" => "{name}_{nn}",
        p => p,
    };
    let n2 = format!("{index:02}");
    let has_num = base.contains("{nnn}") || base.contains("{nn}") || base.contains("{n}");
    let mut out = base
        .replace("{nnn}", &format!("{index:03}"))
        .replace("{nn}", &n2)
        .replace("{n}", &index.to_string())
        .replace("{name}", stem);
    if !has_num {
        out.push('_');
        out.push_str(&n2);
    }
    if !ext.is_empty() && !out.to_ascii_lowercase().ends_with(&format!(".{}", ext.to_ascii_lowercase())) {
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
        return Ok(RenameReport { renamed: 0, errors: Vec::new(), items: Vec::new() });
    }
    let is_batch = batch || asset_ids.len() > 1;
    let start = start_index.max(1);
    let now = now_ms();
    let mut items = Vec::new();
    let mut errors = Vec::new();

    for (idx, aid) in asset_ids.iter().enumerate() {
        let Ok((root_mode, root_path, rel_path, old_name, old_ext, offline)): rusqlite::Result<(
            String, String, String, String, String, i64,
        )> = conn
            .prepare_cached(
                "SELECT r.mode, r.root_path, a.rel_path, a.file_name, a.ext, (a.is_offline OR r.is_offline)
                 FROM assets a JOIN library_roots r ON r.id = a.root_id WHERE a.id = ?1",
            )?
            .query_row([aid], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
            })
        else {
            errors.push(format!("{aid}: 素材不存在"));
            continue;
        };
        if offline != 0 {
            errors.push(format!("{old_name}: 素材已离线，无法重命名"));
            continue;
        }
        let dot_old_ext = (!old_ext.is_empty()).then(|| format!(".{old_ext}"));
        let old_stem = match dot_old_ext.as_deref() {
            Some(sfx)
                if old_name.len() > sfx.len()
                    && old_name.is_char_boundary(old_name.len() - sfx.len())
                    && old_name.as_bytes()[old_name.len() - sfx.len()..]
                        .eq_ignore_ascii_case(sfx.as_bytes()) =>
            {
                &old_name[..old_name.len() - sfx.len()]
            }
            _ => Path::new(&old_name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&old_name),
        };
        let candidate = if is_batch {
            apply_batch_pattern(pattern, old_stem, &old_ext, start + idx)
        } else {
            let trimmed = new_name.trim();
            if let Some(ref sfx) = dot_old_ext {
                if trimmed.eq_ignore_ascii_case(sfx) {
                    errors.push(format!("{old_name}: 文件名不能为空"));
                    continue;
                }
                let has_matching_ext = trimmed.len() > sfx.len()
                    && trimmed.is_char_boundary(trimmed.len() - sfx.len())
                    && trimmed.as_bytes()[trimmed.len() - sfx.len()..]
                        .eq_ignore_ascii_case(sfx.as_bytes());
                if has_matching_ext {
                    trimmed.to_string()
                } else {
                    format!("{trimmed}.{old_ext}")
                }
            } else {
                trimmed.to_string()
            }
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
        let kept_ext = old_ext.clone();
        let is_managed = root_mode.eq_ignore_ascii_case("managed");

        if is_managed {
            // 托管库保持 CAS 哈希桶物理路径不变，仅更新逻辑 file_name、FTS 与同步变更触发器日志
            let cur_abs = join_root_rel(&root_path, &rel_path);
            let sp_res = with_savepoint(conn, "asset_rename_one", || {
                conn.prepare_cached(
                    "UPDATE assets SET file_name = ?1, updated_at = ?2 WHERE id = ?3",
                )?
                .execute(params![clean_name, now, aid])?;
                fts::refresh_for_assets(conn, std::slice::from_ref(aid))
            });
            if let Err(e) = sp_res {
                errors.push(format!("{old_name} 数据库更新失败: {e}"));
                continue;
            }
            items.push(RenamedAssetItem {
                id: aid.clone(),
                file_name: clean_name,
                ext: kept_ext,
                abs_path: cur_abs.to_string_lossy().into_owned(),
            });
            continue;
        }

        let new_rel = match rel_path.rsplit_once('/') {
            Some((dir, _)) => format!("{dir}/{clean_name}"),
            None => clean_name.clone(),
        };

        let (old_abs, new_abs) = (join_root_rel(&root_path, &rel_path), join_root_rel(&root_path, &new_rel));
        let mut disk_renamed = false;
        if old_abs.is_file() {
            let same_ci = old_abs.to_string_lossy().eq_ignore_ascii_case(&new_abs.to_string_lossy());
            if new_abs.exists() && !same_ci {
                errors.push(format!("{clean_name}: 目标文件已存在"));
                continue;
            }
            crate::watcher::suppress_path(&old_abs);
            crate::watcher::suppress_path(&new_abs);
            if let Err(e) = fs::rename(&old_abs, &new_abs) {
                errors.push(format!("{old_name} 磁盘重命名失败: {e}"));
                continue;
            }
            disk_renamed = true;
        }
        // DB UPDATE 与 FTS 同步置于同一 SAVEPOINT；任一步失败立即补偿回滚磁盘重命名
        let sp_res = with_savepoint(conn, "asset_rename_one", || {
            conn.prepare_cached(
                "UPDATE assets SET file_name = ?1, ext = ?2, rel_path = ?3, updated_at = ?4 WHERE id = ?5",
            )?
            .execute(params![clean_name, kept_ext, new_rel, now, aid])?;
            fts::refresh_for_assets(conn, std::slice::from_ref(aid))
        });
        if let Err(e) = sp_res {
            if disk_renamed {
                let _ = fs::rename(&new_abs, &old_abs);
            }
            errors.push(format!("{old_name} 数据库更新失败: {e}"));
            continue;
        }
        items.push(RenamedAssetItem {
            id: aid.clone(),
            file_name: clean_name,
            ext: kept_ext,
            abs_path: new_abs.to_string_lossy().into_owned(),
        });
    }
    Ok(RenameReport { renamed: items.len(), errors, items })
}

struct RefreshTarget {
    id: String,
    abs_path: PathBuf,
    old_hash: String,
}

struct ComputedRefreshUpdate {
    id: String,
    new_hash: String,
    file_size: i64,
    mtime_ms: i64,
    nw: i64,
    nh: i64,
    aspect: f64,
    color_mode: String,
    bit_depth: i64,
    icc_profile: Option<String>,
    hdr_type: &'static str,
    phash: Option<i64>,
    colors: Vec<PaletteColor>,
    parsed_meta: Option<crate::ingest_meta::ParsedAssetMetadata>,
}

fn load_refresh_targets(conn: &Connection, asset_ids: &[String]) -> MiaoResult<Vec<RefreshTarget>> {
    let mut targets = Vec::with_capacity(asset_ids.len());
    let mut stmt = conn.prepare_cached(
        "SELECT r.root_path, a.rel_path, a.file_hash
         FROM assets a JOIN library_roots r ON r.id = a.root_id WHERE a.id = ?1",
    )?;
    for aid in asset_ids {
        let Ok((root_path, rel_path, old_hash)): rusqlite::Result<(String, String, String)> =
            stmt.query_row([aid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        else {
            continue;
        };
        targets.push(RefreshTarget {
            id: aid.clone(),
            abs_path: join_root_rel(&root_path, &rel_path),
            old_hash,
        });
    }
    Ok(targets)
}

fn compute_refresh_updates(
    targets: &[RefreshTarget],
    cache_root: &Path,
    existing_engine: Option<&Arc<ThumbEngine>>,
) -> MiaoResult<(Vec<ComputedRefreshUpdate>, Vec<String>)> {
    if targets.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }

    let (engine, owned_temp_engine) = match existing_engine {
        Some(eng) => (Arc::clone(eng), false),
        None => (ThumbEngine::new(cache_root, ThumbEngineConfig::default())?, true),
    };
    let cache = CacheStore::new(cache_root);
    let cfg = engine.config_snapshot();
    let active_bucket = engine.active_bucket();
    let cancel = AtomicBool::new(false);
    let fallback_now = now_ms();
    let mut updates = Vec::with_capacity(targets.len());
    let mut errors = Vec::new();

    for target in targets {
        let abs = &target.abs_path;
        // 64 KB 流式哈希 + 魔数探针（零整文件读入，百 MB PSD/PSB 峰值仅 64 KB）
        let Ok((new_hash, file_size, probe_buf)) = content_hash_file(abs, MAGIC_PROBE_LEN) else {
            errors.push(format!("{}: 文件不可读或已离线", abs.display()));
            continue;
        };
        if file_size == 0 {
            errors.push(format!("{}: 文件为空", abs.display()));
            continue;
        }

        engine.invalidate_asset(&target.id);
        for h in [target.old_hash.as_str(), new_hash.as_str()]
            .into_iter()
            .filter(|h| !h.is_empty())
        {
            engine.invalidate_source_hash(h);
            let _ = cache.remove_all_thumbs_for_hash(h);
            let _ = cache.remove(CacheKind::Preview, h);
        }

        let req = ThumbRequest {
            asset_id: target.id.clone(),
            source_path: abs.clone(),
            known_file_hash: Some(new_hash.clone()),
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

        let mtime_ms = fs::metadata(abs)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(fallback_now, |d| d.as_millis() as i64);
        let (nw, nh) = (px.natural_width as i64, px.natural_height as i64);
        let aspect = if nw > 0 && nh > 0 { nw as f64 / nh as f64 } else { 1.0 };

        // 直接从刚生成的缩略图像素还原直通 RGBA 计算 dHash 与主色调（单遍解码，零 DB 锁）
        let (phash, colors) = match unpremultiply_thumb_pixels(px.width, px.height, &px.rgba_premul) {
            Ok(decoded) => {
                let colors = palette::extract(&decoded);
                let ph = compute_dhash64(&decoded);
                (Some(ph), colors)
            }
            Err(_) => (None, Vec::new()),
        };

        let ext = abs.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let hdr_meta = format::detect_format(abs, &probe_buf)
            .ok()
            .and_then(|fmt| hdr::probe_hdr_metadata(fmt, &ext, &probe_buf));
        let hdr_type = if format::is_video_ext(&ext) {
            crate::media::video::probe_video(abs)
                .ok()
                .map(|p| p.hdr_type_str())
                .unwrap_or_else(|| if px.color_mode == "HDR" { "pq" } else { "none" })
        } else {
            match &hdr_meta {
                Some(hm) => hm.kind.as_db_str(),
                None if px.color_mode == "HDR" => "pq",
                None => "none",
            }
        };
        let icc_profile = hdr_meta
            .map(|hm| hm.profile_label.trim().to_string())
            .filter(|s| !s.is_empty());
        let parsed_meta = crate::ingest_meta::inspect_file_metadata(&target.id, abs, &ext, &new_hash);

        updates.push(ComputedRefreshUpdate {
            id: target.id.clone(),
            new_hash,
            file_size: file_size as i64,
            mtime_ms,
            nw,
            nh,
            aspect,
            color_mode: px.color_mode.clone(),
            bit_depth: i64::from(px.bit_depth),
            icc_profile,
            hdr_type,
            phash,
            colors,
            parsed_meta,
        });
    }

    if owned_temp_engine {
        engine.shutdown();
    }
    Ok((updates, errors))
}

fn apply_refresh_updates(conn: &Connection, updates: &[ComputedRefreshUpdate]) -> MiaoResult<usize> {
    let now = now_ms();
    let mut stmt = conn.prepare_cached(
        "UPDATE assets SET file_hash=?1, file_size=?2, mtime_ms=?3, natural_width=?4,
         natural_height=?5, aspect_ratio=?6, color_mode=?7, bit_depth=?8,
         icc_profile=COALESCE(?9, icc_profile),
         hdr_type=?10, phash=?11, is_offline=0, updated_at=?12 WHERE id=?13",
    )?;
    for u in updates {
        if !u.colors.is_empty() {
            let _ = palette::store(conn, &u.id, &u.colors);
        }
        stmt.execute(params![
            u.new_hash,
            u.file_size,
            u.mtime_ms,
            u.nw,
            u.nh,
            u.aspect,
            u.color_mode,
            u.bit_depth,
            u.icc_profile,
            u.hdr_type,
            u.phash,
            now,
            u.id
        ])?;
        if let Some(ref pm) = u.parsed_meta {
            let _ = crate::ingest_meta::persist_parsed_metadata(conn, pm, true);
        }
    }
    Ok(updates.len())
}

/// 强制重建缩略图并复用已有 [`ThumbEngine`]（零重复解码、流式哈希、单事务批量写库）。
pub fn refresh_asset_thumbs_with_engine(
    conn: &Connection,
    cache_root: &Path,
    existing_engine: Option<&Arc<ThumbEngine>>,
    asset_ids: &[String],
) -> MiaoResult<RefreshThumbsReport> {
    if asset_ids.is_empty() {
        return Ok(RefreshThumbsReport { refreshed: 0, errors: Vec::new() });
    }
    let targets = load_refresh_targets(conn, asset_ids)?;
    let (updates, errors) = compute_refresh_updates(&targets, cache_root, existing_engine)?;
    let refreshed = if updates.is_empty() {
        0
    } else {
        with_savepoint(conn, "sp_refresh_thumbs", || apply_refresh_updates(conn, &updates))?
    };
    Ok(RefreshThumbsReport { refreshed, errors })
}

/// 连接池版本：短 RO 读取路径 → 零 DB 锁哈希/解码/缩放/取色/dHash → 单次短 RW 事务批量落库。
pub fn refresh_asset_thumbs_pooled(
    db_path: &Path,
    cache_root: &Path,
    existing_engine: Option<&Arc<ThumbEngine>>,
    asset_ids: &[String],
) -> MiaoResult<RefreshThumbsReport> {
    if asset_ids.is_empty() {
        return Ok(RefreshThumbsReport { refreshed: 0, errors: Vec::new() });
    }
    let targets = pool::with_ro(db_path, |db| load_refresh_targets(db.conn(), asset_ids))?;
    let (updates, errors) = compute_refresh_updates(&targets, cache_root, existing_engine)?;
    let refreshed = if updates.is_empty() {
        0
    } else {
        pool::with_rw(db_path, |db| {
            let tx = db.conn_mut().transaction()?;
            let n = apply_refresh_updates(&tx, &updates)?;
            tx.commit()?;
            Ok(n)
        })?
    };
    Ok(RefreshThumbsReport { refreshed, errors })
}

fn unpremultiply_thumb_pixels(width: u32, height: u32, rgba_premul: &[u8]) -> MiaoResult<DecodedImage> {
    let mut straight = rgba_premul.to_vec();
    let mut has_alpha = false;
    for px in straight.chunks_exact_mut(4) {
        let a = px[3];
        if a < 255 {
            has_alpha = true;
            if a == 0 {
                px[..3].fill(0);
            } else {
                let a_u16 = u16::from(a);
                for ch in &mut px[..3] {
                    *ch = ((u16::from(*ch) * 255 + a_u16 / 2) / a_u16).min(255) as u8;
                }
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
    let mut seen: HashSet<&str> = nodes.iter().filter_map(|n| n.asset_id.as_deref()).collect();
    let mut max_right = 80.0_f64;
    let mut top_z = String::new();
    for n in &nodes {
        if n.parent_id.is_none() {
            max_right = max_right.max(n.x + n.width + 32.0);
        }
        if n.z_index > top_z {
            top_z = n.z_index.clone();
        }
    }

    let mut upserts = Vec::new();
    for (i, aid) in asset_ids.iter().filter(|a| seen.insert(a.as_str())).enumerate() {
        let raw_ar: f64 = conn
            .prepare_cached("SELECT aspect_ratio FROM assets WHERE id = ?1")?
            .query_row([aid], |r| r.get(0))
            .unwrap_or(1.0);
        let ar = if raw_ar > 0.05 { raw_ar } else { 1.0 };
        let w = 280.0_f64;
        top_z = fractional::between((!top_z.is_empty()).then_some(top_z.as_str()), None)?;
        upserts.push(BoardNodeUpsert {
            id: ids::new_id(),
            parent_id: Some(None),
            node_type: Some(BoardNodeType::Image),
            asset_id: Some(Some(aid.clone())),
            x: Some(max_right + ((i % 4) as f64) * 304.0),
            y: Some(80.0 + ((i / 4) as f64) * 320.0),
            width: Some(w),
            height: Some((w / ar).clamp(120.0, 420.0)),
            rotation: Some(0.0),
            z_index: Some(top_z.clone()),
            props_json: Some("{}".to_string()),
        });
    }
    let added = upserts.len();
    if added > 0 {
        board::commit_patch(
            conn,
            board_id,
            &BoardPatch { viewport: None, bg_style: None, upserts, delete_ids: Vec::new() },
        )?;
    }
    Ok(AppendBoardReport { board_id: board_id.to_string(), board_name: meta.name, added })
}
