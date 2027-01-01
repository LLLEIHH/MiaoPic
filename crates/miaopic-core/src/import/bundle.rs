//! 跨 `import/`、`eagle/`、`watcher/`、`sync/nas_scan` 共享的素材入库与 DB 访问原语。

use std::path::Path;
use std::time::UNIX_EPOCH;

use rusqlite::{params, Connection};

use crate::error::MiaoResult;
use crate::media::{ImageFormat, PaletteColor};

/// 统一直接连接与 `db::pool` 两种访问方式，让并行预处理阶段在池模式下零持有 RW 锁。
pub(crate) trait DbAccess {
    fn with_ro<T>(&mut self, f: impl FnOnce(&Connection) -> MiaoResult<T>) -> MiaoResult<T>;
    fn with_rw<T>(&mut self, f: impl FnOnce(&mut Connection) -> MiaoResult<T>) -> MiaoResult<T>;
}

pub(crate) struct DirectConn<'a>(pub &'a mut Connection);

impl DbAccess for DirectConn<'_> {
    fn with_ro<T>(&mut self, f: impl FnOnce(&Connection) -> MiaoResult<T>) -> MiaoResult<T> {
        f(self.0)
    }

    fn with_rw<T>(&mut self, f: impl FnOnce(&mut Connection) -> MiaoResult<T>) -> MiaoResult<T> {
        f(self.0)
    }
}

pub(crate) struct PooledDb<'a>(pub &'a Path);

impl DbAccess for PooledDb<'_> {
    fn with_ro<T>(&mut self, f: impl FnOnce(&Connection) -> MiaoResult<T>) -> MiaoResult<T> {
        crate::db::pool::with_ro(self.0, |db| f(db.conn()))
    }

    fn with_rw<T>(&mut self, f: impl FnOnce(&mut Connection) -> MiaoResult<T>) -> MiaoResult<T> {
        crate::db::pool::with_rw(self.0, |db| f(db.conn_mut()))
    }
}

/// 对可选长文本（OCR / AI Prompt）执行与 `db::fts` 一致的按需分词，空串零开销返回。
pub(crate) fn tokenize_optional_fts(raw: &str) -> String {
    if raw.trim().is_empty() {
        String::new()
    } else {
        crate::search::fts::tokenize_for_index(raw).unwrap_or_default()
    }
}

/// FTS 写入载荷：支持原始文本（现场分词）与 Stage 1 预分词直插两种零冗余路径（一步含 OCR / AI Prompt）。
pub(crate) enum FtsPayload<'a> {
    Raw {
        file_name: &'a str,
        note: &'a str,
        tags: &'a str,
        ocr: &'a str,
        ai_prompt: &'a str,
    },
    Tokenized {
        file_name: &'a str,
        note: &'a str,
        tags: &'a str,
        ocr: &'a str,
        ai_prompt: &'a str,
    },
}

/// 新素材落库统一参数（覆盖导入 / 剪贴板 / Eagle / 目录监听 / NAS 扫盘五条路径）。
pub(crate) struct AssetBundle<'a> {
    pub id: &'a str,
    pub root_id: &'a str,
    pub rel_path: &'a str,
    pub file_name: &'a str,
    pub ext: &'a str,
    pub file_size: i64,
    pub file_hash: &'a str,
    pub phash: Option<i64>,
    pub width: i64,
    pub height: i64,
    pub aspect_ratio: f64,
    pub color_mode: &'a str,
    pub bit_depth: i64,
    pub icc_profile: Option<&'a str>,
    pub hdr_type: &'a str,
    pub rating: i64,
    pub note: &'a str,
    pub source_url: &'a str,
    pub mtime_ms: i64,
    pub now_ms: i64,
    pub folder_ids: &'a [String],
    pub palette: &'a [PaletteColor],
    pub fts: FtsPayload<'a>,
    /// `true` 时使用 `INSERT OR IGNORE`（NAS 确定性 ID 幂等扫盘）。
    pub ignore_conflict: bool,
    /// `true` 时忽略主色调写入错误（监听/NAS 扫盘容错模式）。
    pub best_effort_extras: bool,
}

/// 统一执行 `assets` + `asset_folders` + `assets_fts` + `asset_colors` 四件套原子入库。
///
/// 返回 `(是否实际插入, 写入主色调条数)`；`ignore_conflict = true` 且冲突跳过时返回 `(false, 0)`。
pub(crate) fn insert_asset_bundle(
    conn: &Connection,
    b: &AssetBundle<'_>,
) -> MiaoResult<(bool, usize)> {
    let media_kind = if crate::media::format::is_video_ext(b.ext) { "video" } else { "image" };
    let sql = if b.ignore_conflict {
        "INSERT OR IGNORE INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash, phash,
          natural_width, natural_height, aspect_ratio,
          color_mode, bit_depth, icc_profile, hdr_type, media_kind, duration_ms,
          rating, note, source_url,
          is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?21,0,?16,?17,?18,0,0,?19,?20,?20,'')"
    } else {
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash, phash,
          natural_width, natural_height, aspect_ratio,
          color_mode, bit_depth, icc_profile, hdr_type, media_kind, duration_ms,
          rating, note, source_url,
          is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?21,0,?16,?17,?18,0,0,?19,?20,?20,'')"
    };

    let inserted = conn.prepare_cached(sql)?.execute(params![
        b.id,
        b.root_id,
        b.rel_path,
        b.file_name,
        b.ext,
        b.file_size,
        b.file_hash,
        b.phash,
        b.width,
        b.height,
        b.aspect_ratio,
        b.color_mode,
        b.bit_depth,
        b.icc_profile,
        b.hdr_type,
        b.rating,
        b.note,
        b.source_url,
        b.mtime_ms,
        b.now_ms,
        media_kind,
    ])?;

    if inserted == 0 {
        return Ok((false, 0));
    }
    let asset_rowid = conn.last_insert_rowid();

    if !b.folder_ids.is_empty() {
        let mut af_stmt = conn.prepare_cached(
            "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1,?2,?3)",
        )?;
        for fid in b.folder_ids {
            if fid.is_empty() {
                continue;
            }
            if b.best_effort_extras {
                let _ = af_stmt.execute(params![b.id, fid, b.now_ms]);
            } else {
                af_stmt.execute(params![b.id, fid, b.now_ms])?;
            }
        }
    }

    let fts_res = match b.fts {
        FtsPayload::Raw { file_name, note, tags, ocr, ai_prompt } => {
            crate::db::fts::insert_new_row_extended(
                conn,
                asset_rowid,
                b.id,
                file_name,
                note,
                tags,
                ocr,
                ai_prompt,
            )
        }
        FtsPayload::Tokenized { file_name, note, tags, ocr, ai_prompt } => {
            crate::db::fts::insert_new_row_tokenized_extended(
                conn,
                asset_rowid,
                b.id,
                file_name,
                note,
                tags,
                ocr,
                ai_prompt,
            )
        }
    };
    if b.best_effort_extras {
        let _ = fts_res;
    } else {
        fts_res?;
    }

    let colors_written = if b.palette.is_empty() {
        0
    } else if b.best_effort_extras {
        crate::media::palette::insert_new(conn, b.id, b.palette).unwrap_or(0)
    } else {
        crate::media::palette::insert_new(conn, b.id, b.palette)?
    };

    Ok((true, colors_written))
}

/// 将 Eagle `palettes`（占比降序、取前 8）统一换算为 CIELAB [`PaletteColor`]。
pub(crate) fn eagle_palettes_to_colors(palettes: &[crate::eagle::EaglePalette]) -> Vec<PaletteColor> {
    if palettes.is_empty() {
        return Vec::new();
    }
    let mut sorted: Vec<&crate::eagle::EaglePalette> = palettes.iter().collect();
    sorted.sort_by(|a, b| b.ratio.total_cmp(&a.ratio));
    sorted
        .into_iter()
        .take(crate::media::palette::MAX_PALETTE)
        .map(|p| {
            let lab = crate::color::rgb_to_lab(p.r, p.g, p.b);
            PaletteColor {
                hex: format!("#{:02X}{:02X}{:02X}", p.r, p.g, p.b),
                lab_l: lab.l,
                lab_a: lab.a,
                lab_b: lab.b,
                ratio: (p.ratio / 100.0).clamp(0.0, 1.0),
            }
        })
        .collect()
}

/// 提取文件修改时间（Unix 毫秒），不可用时返回 `0`。
pub(crate) fn file_mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 归一化宽高与宽高比；任意边 <= 0 时按红线 5 锁死 `(1.0, 0, 0)`。
pub(crate) fn normalize_dims(w: i64, h: i64) -> (f64, i64, i64) {
    if w <= 0 || h <= 0 { (1.0, 0, 0) } else { (w as f64 / h as f64, w, h) }
}

/// 根据解码识别格式与原文件扩展名计算入库扩展名（相机 RAW、设计工程容器及 PSB 保留原具体后缀）。
pub(crate) fn stored_ext(format: ImageFormat, orig_ext: &str) -> String {
    let clean = orig_ext.trim().trim_start_matches('.').to_ascii_lowercase();
    if !clean.is_empty()
        && (format.is_camera_raw()
            || format.is_video()
            || matches!(format, ImageFormat::DesignContainer)
            || (matches!(format, ImageFormat::PsdRgb8) && clean == "psb"))
    {
        clean
    } else {
        format.ext().to_ascii_lowercase()
    }
}
