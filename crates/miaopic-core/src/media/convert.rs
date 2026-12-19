//! 内置原生图片格式转换与 HDR→SDR 管线（供右键「转换格式」与插件 `media.exportImage` 共用）。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::UNIX_EPOCH;

use parking_lot::Mutex;
use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::color::parse_hex;
use crate::db::asset_detail;
use crate::db::indexed_fs::normalize_path_key;
use crate::db::migrate::now_ms;
use crate::db::pool;
use crate::db::util::{replace_file_atomic, write_part_atomic};
use crate::error::{MiaoError, MiaoResult};
use crate::media::convert_encode::{
    decode_source_for_export, encode_export_buffer, encode_ultrahdr_export,
    resize_and_rotate_export_buf, try_zero_decode_fast_path,
};
use crate::media::format as media_format;
use crate::media::hdr::ToneMapOperator;
use crate::media::hdr_export::ExportColorSpace;
use crate::media::mem_budget::{global_transcode_budget, precheck_image_header_64k};
use crate::media::thumb_policy::recommended_worker_threads;

#[derive(Debug, Clone)]
pub struct ConvertSingleParams {
    pub src_path: PathBuf,
    pub output_path: PathBuf,
    pub asset_id: Option<String>,
    pub format: String,
    pub quality: u8,
    pub lossless: bool,
    pub max_edge: u32,
    pub hdr_to_sdr: bool,
    pub tone_map: String,
    pub exposure_ev: f32,
    pub background_hex: Option<String>,
    pub overwrite_original: bool,
    pub overwrite_confirmed: bool,
    pub color_space: String,
    pub strip_metadata: bool,
    pub rotate_degrees: i32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertSingleResult {
    pub output_path: String,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    pub format: String,
    pub hdr_converted: bool,
    pub source_hdr_kind: String,
    pub tone_map_used: Option<String>,
    pub overwritten: bool,
    pub removed_original_path: Option<String>,
    pub mutated_library: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertBatchRequest {
    pub asset_ids: Vec<String>,
    #[serde(default = "default_format")]
    pub format: String,
    #[serde(default = "default_quality")]
    pub quality: u8,
    #[serde(default)]
    pub lossless: bool,
    #[serde(default)]
    pub max_edge: u32,
    #[serde(default = "default_true")]
    pub hdr_to_sdr: bool,
    #[serde(default = "default_tone_map")]
    pub tone_map: String,
    #[serde(default)]
    pub exposure_ev: f32,
    #[serde(default)]
    pub background_hex: Option<String>,
    #[serde(default = "default_save_mode")]
    pub save_mode: String,
    #[serde(default)]
    pub output_path: Option<String>,
    #[serde(default)]
    pub overwrite_confirmed: bool,
    #[serde(default)]
    pub filename_suffix: Option<String>,
    #[serde(default)]
    pub color_space: String,
    #[serde(default = "default_true")]
    pub strip_metadata: bool,
    #[serde(default)]
    pub rotate_degrees: i32,
}

fn default_format() -> String { "webp".to_string() }
fn default_quality() -> u8 { 88 }
fn default_true() -> bool { true }
fn default_tone_map() -> String { "auto".to_string() }
fn default_save_mode() -> String { "same_dir".to_string() }

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertBatchError {
    pub asset_id: String,
    pub file_name: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertBatchReport {
    pub format: String,
    pub save_mode: String,
    pub converted: usize,
    pub failed: usize,
    pub hdr_converted: usize,
    pub total_bytes: usize,
    pub overwritten: bool,
    pub summary: String,
    pub outputs: Vec<String>,
    pub errors: Vec<ConvertBatchError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SaveMode {
    SameDir,
    SaveAs,
    Overwrite,
}

impl SaveMode {
    fn parse(raw: &str) -> MiaoResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "same_dir" | "samedir" => Ok(Self::SameDir),
            "save_as" | "saveas" => Ok(Self::SaveAs),
            "overwrite" | "replace" => Ok(Self::Overwrite),
            other => Err(MiaoError::InvalidArgs(format!(
                "不支持的保存方式: {other}（可选 same_dir / save_as / overwrite）"
            ))),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::SameDir => "same_dir",
            Self::SaveAs => "save_as",
            Self::Overwrite => "overwrite",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::SameDir => "保存到原图目录",
            Self::SaveAs => "另存为",
            Self::Overwrite => "覆盖原图",
        }
    }
}

fn check_overwrite_guard(confirmed: bool, read_only: bool) -> MiaoResult<()> {
    if !confirmed {
        return Err(MiaoError::InvalidArgs(
            "覆盖原图属于不可撤销操作，必须先完成二次确认（overwriteConfirmed=true）".into(),
        ));
    }
    if read_only {
        return Err(MiaoError::InvalidArgs("当前素材库处于只读模式，禁止覆盖原图".into()));
    }
    Ok(())
}

/// 执行批量素材格式转换。
pub fn convert_assets_batch(
    db_path: &Path,
    read_only: bool,
    req: &ConvertBatchRequest,
) -> MiaoResult<ConvertBatchReport> {
    if req.asset_ids.is_empty() {
        return Err(MiaoError::InvalidArgs("请先选择至少一张图片".into()));
    }
    let target_fmt = normalize_output_format(&req.format)?;
    let save_mode = SaveMode::parse(&req.save_mode)?;
    if save_mode == SaveMode::Overwrite {
        check_overwrite_guard(req.overwrite_confirmed, read_only)?;
    }

    let save_as_raw = req.output_path.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let save_as_trailing_sep = save_as_raw.is_some_and(|s| s.ends_with('/') || s.ends_with('\\'));
    let save_as_target = save_as_raw.map(PathBuf::from);
    if save_mode == SaveMode::SaveAs && save_as_target.is_none() {
        return Err(MiaoError::InvalidArgs("选择「另存为」时必须先选择目标文件或目标目录".into()));
    }

    let assets = pool::with_ro(db_path, |db| {
        Ok(req
            .asset_ids
            .iter()
            .filter_map(|aid| asset_detail::asset_detail(db.conn(), aid).ok().flatten())
            .collect::<Vec<_>>())
    })?;
    if assets.is_empty() {
        return Err(MiaoError::AssetNotFound("未找到待转换的素材记录".into()));
    }

    let suffix = req.filename_suffix.as_deref().map(str::trim).unwrap_or("");
    let total = assets.len();
    let disk_ext = output_disk_ext(target_fmt);
    let (mut used_targets, mut errors) = (HashSet::new(), Vec::new());

    // 预解析非冲突输出路径（顺序确保同名编号确定性）
    let mut jobs: Vec<(usize, String, String, ConvertSingleParams)> = Vec::with_capacity(total);
    for (idx, asset) in assets.iter().enumerate() {
        if asset.is_offline || asset.abs_path.trim().is_empty() {
            errors.push(ConvertBatchError {
                asset_id: asset.id.clone(),
                file_name: asset.file_name.clone(),
                error: "素材所在卷离线或原文件路径缺失".into(),
            });
            continue;
        }
        let src_path = PathBuf::from(&asset.abs_path);
        match resolve_target_path(
            &src_path,
            &asset.file_name,
            total,
            disk_ext,
            save_mode,
            save_as_target.as_deref(),
            save_as_trailing_sep,
            suffix,
            &mut used_targets,
        ) {
            Ok(target_path) => jobs.push((
                idx,
                asset.id.clone(),
                asset.file_name.clone(),
                ConvertSingleParams {
                    src_path,
                    output_path: target_path,
                    asset_id: Some(asset.id.clone()),
                    format: target_fmt.to_string(),
                    quality: req.quality.clamp(1, 100),
                    lossless: req.lossless,
                    max_edge: req.max_edge,
                    hdr_to_sdr: req.hdr_to_sdr,
                    tone_map: req.tone_map.clone(),
                    exposure_ev: req.exposure_ev,
                    background_hex: req.background_hex.clone(),
                    overwrite_original: save_mode == SaveMode::Overwrite,
                    overwrite_confirmed: save_mode == SaveMode::Overwrite && req.overwrite_confirmed,
                    color_space: req.color_space.clone(),
                    strip_metadata: req.strip_metadata,
                    rotate_degrees: req.rotate_degrees,
                },
            )),
            Err(e) => errors.push(ConvertBatchError {
                asset_id: asset.id.clone(),
                file_name: asset.file_name.clone(),
                error: e.to_string(),
            }),
        }
    }

    // 受全局 512 MiB 像素字节预算与 min(物理核数, 4) 并发上限保护的批量转码执行器
    let worker_count = if jobs.len() <= 1 || save_mode == SaveMode::Overwrite {
        1
    } else {
        recommended_worker_threads().min(jobs.len())
    };
    let mut results: Vec<(usize, String, String, MiaoResult<ConvertSingleResult>)> =
        Vec::with_capacity(jobs.len());
    if worker_count <= 1 {
        for (idx, aid, fname, single) in jobs {
            let res = convert_single_image(&single, Some(db_path), read_only);
            results.push((idx, aid, fname, res));
        }
    } else {
        let next_idx = std::sync::atomic::AtomicUsize::new(0);
        let collected = parking_lot::Mutex::new(Vec::with_capacity(jobs.len()));
        std::thread::scope(|s| {
            for _ in 0..worker_count {
                s.spawn(|| loop {
                    let i = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((orig_idx, aid, fname, single)) = jobs.get(i) else { break };
                    let res = convert_single_image(single, Some(db_path), read_only);
                    collected.lock().push((*orig_idx, aid.clone(), fname.clone(), res));
                });
            }
        });
        results = collected.into_inner();
        results.sort_by_key(|(idx, _, _, _)| *idx);
    }

    let (mut outputs, mut hdr_converted, mut total_bytes) = (Vec::new(), 0usize, 0usize);
    for (_, aid, fname, res) in results {
        match res {
            Ok(ok) => {
                hdr_converted += usize::from(ok.hdr_converted);
                total_bytes += ok.bytes;
                outputs.push(ok.output_path);
            }
            Err(err) => errors.push(ConvertBatchError {
                asset_id: aid,
                file_name: fname,
                error: err.to_string(),
            }),
        }
    }

    let (converted, failed) = (outputs.len(), errors.len());
    let fmt_upper = target_fmt.to_ascii_uppercase();
    let size_text = format_byte_size(total_bytes);
    let hdr_note = if hdr_converted > 0 { format!("，含 {hdr_converted} 张 HDR→SDR") } else { String::new() };
    let summary = if converted == 0 {
        let first = errors.first().map(|e| e.error.as_str()).unwrap_or("未知错误");
        format!("格式转换失败（{failed} 张失败）：{first}")
    } else if failed > 0 {
        format!("{}（{fmt_upper}）：成功 {converted} 张{hdr_note}，失败 {failed} 张，共 {size_text}", save_mode.label())
    } else {
        format!("{}（{fmt_upper}）：已转换 {converted} 张{hdr_note}，共 {size_text}", save_mode.label())
    };

    Ok(ConvertBatchReport {
        format: target_fmt.to_string(),
        save_mode: save_mode.as_str().to_string(),
        converted,
        failed,
        hdr_converted,
        total_bytes,
        overwritten: save_mode == SaveMode::Overwrite && converted > 0,
        summary,
        outputs,
        errors,
    })
}

/// 覆盖原图模式的素材级写协调锁：串行化同一 `asset_id` 的并发覆盖提交，避免跨批次竞态覆盖。
fn asset_overwrite_lock(asset_id: &str) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, std::sync::Weak<Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock();
    if let Some(existing) = guard.get(asset_id).and_then(|w| w.upgrade()) {
        return existing;
    }
    let lock = Arc::new(Mutex::new(()));
    guard.insert(asset_id.to_string(), Arc::downgrade(&lock));
    if guard.len() > 256 {
        guard.retain(|_, w| w.strong_count() > 0);
    }
    lock
}

#[derive(Debug, Clone)]
struct SourceVersionSnapshot {
    disk_mtime_ms: Option<i64>,
    disk_len: Option<u64>,
    db_file_hash: String,
    db_updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OverwriteJournal {
    db_path: String,
    asset_id: String,
    output_path: String,
    backup_path: Option<String>,
    expected_old_hash: String,
    new_hash: String,
}

fn overwrite_journal_path(target: &Path) -> PathBuf {
    let fname = target.file_name().and_then(|s| s.to_str()).unwrap_or("asset");
    target.with_file_name(format!(".{fname}.miaopic-overwrite.journal"))
}

fn unique_stage_path(target: &Path) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let fname = target.file_name().and_then(|s| s.to_str()).unwrap_or("asset");
    target.with_file_name(format!(".{fname}.miaopic-stage-{pid}-{n}.tmp"))
}

/// 恢复因进程在“磁盘替换后、数据库提交前”异常中断留下的覆盖原图日志，确保磁盘与索引一致。
pub fn recover_overwrite_journal(journal_path: &Path) -> MiaoResult<bool> {
    if !journal_path.is_file() {
        return Ok(false);
    }
    let raw = fs::read(journal_path)?;
    let j: OverwriteJournal = serde_json::from_slice(&raw)
        .map_err(|e| MiaoError::InvalidArgs(format!("覆盖恢复日志损坏: {e}")))?;
    let db_hash: Option<String> = pool::with_ro(Path::new(&j.db_path), |db| {
        Ok(db
            .conn()
            .query_row("SELECT file_hash FROM assets WHERE id = ?1", [&j.asset_id], |r| r.get(0))
            .ok())
    })?;
    let out = Path::new(&j.output_path);
    if db_hash.as_deref() == Some(j.new_hash.as_str()) {
        // DB 已提交成功：清理残留备份与日志即可
        if let Some(bp) = j.backup_path.as_deref() {
            let _ = fs::remove_file(bp);
        }
    } else {
        // DB 尚未提交：从备份回滚磁盘文件，或移除新创建的未登记输出文件
        if let Some(bp) = j.backup_path.as_deref().map(Path::new) {
            if bp.is_file() {
                if let Ok(orig) = fs::read(bp) {
                    let _ = write_part_atomic(out, &orig);
                }
                let _ = fs::remove_file(bp);
            }
        } else if out.is_file() {
            let _ = fs::remove_file(out);
        }
    }
    let _ = fs::remove_file(journal_path);
    Ok(true)
}

fn capture_source_snapshot(
    src_path: &Path,
    db_path: &Path,
    asset_id: &str,
) -> MiaoResult<SourceVersionSnapshot> {
    let meta = fs::metadata(src_path).ok();
    let disk_mtime_ms = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64);
    let disk_len = meta.as_ref().map(|m| m.len());
    let (db_file_hash, db_updated_at) = pool::with_ro(db_path, |db| {
        db.conn()
            .query_row(
                "SELECT file_hash, updated_at FROM assets WHERE id = ?1",
                [asset_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .map_err(|_| MiaoError::AssetNotFound(format!("待覆盖素材 {asset_id} 在数据库中不存在")))
    })?;
    Ok(SourceVersionSnapshot { disk_mtime_ms, disk_len, db_file_hash, db_updated_at })
}

/// 单张图像核心转换函数（原生内置与插件 `media.exportImage` 共享唯一实现）。
pub fn convert_single_image(
    params: &ConvertSingleParams,
    db_path: Option<&Path>,
    read_only: bool,
) -> MiaoResult<ConvertSingleResult> {
    if params.overwrite_original {
        check_overwrite_guard(params.overwrite_confirmed, read_only)?;
    }
    let target_fmt = normalize_output_format(&params.format)?;
    if params.output_path.as_os_str().is_empty() {
        return Err(MiaoError::InvalidArgs("outputPath 不能为空".into()));
    }
    if !params.overwrite_original && paths_refer_to_same_file(&params.src_path, &params.output_path) {
        return Err(MiaoError::InvalidArgs("非覆盖模式下输出路径不得与原图路径相同".into()));
    }
    if let Some(parent) = params.output_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }

    let overwrite_aid = params
        .overwrite_original
        .then(|| params.asset_id.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .flatten();
    // 覆盖原图模式在解码前即捕获源文件磁盘指纹与 DB 版本快照，用于提交前冲突校验
    let pre_snapshot = if let (Some(aid), Some(dbp)) = (overwrite_aid, db_path) {
        let _ = recover_overwrite_journal(&overwrite_journal_path(&params.output_path));
        Some(capture_source_snapshot(&params.src_path, dbp, aid)?)
    } else {
        None
    };

    let tone_map_op = parse_tone_map(&params.tone_map)?;
    let target_cs = ExportColorSpace::parse(&params.color_space)?;
    let exposure_ev = params.exposure_ev.clamp(-4.0, 4.0);
    let rot_deg = params.rotate_degrees.rem_euclid(360);
    if rot_deg % 90 != 0 {
        return Err(MiaoError::InvalidArgs(format!(
            "旋转角度仅支持 90° 倍数，实际 {}°",
            params.rotate_degrees
        )));
    }
    let bg_rgb = params
        .background_hex
        .as_deref()
        .and_then(parse_hex)
        .map(|(r, g, b)| [r, g, b])
        .unwrap_or([255, 255, 255]);

    // 64 KB 文件头预检防解压炸弹 + 全局 512 MiB 像素字节预算信号量护栏
    let src_ext = media_format::lower_ext(&params.src_path);
    let precheck = match precheck_image_header_64k(&params.src_path) {
        Ok(p) => Some(p),
        Err(err) => {
            if crate::media::l3_host::has_decode_codec(&src_ext) {
                None
            } else {
                return Err(err);
            }
        }
    };
    if let Some(ref p) = precheck {
        if p.is_progressive_jpeg_bomb() {
            return Err(MiaoError::DecodeFailed(format!(
                "已拦截超大 Progressive JPEG 解压炸弹（{}×{}），避免全量 DCT 缓冲 OOM",
                p.width, p.height
            )));
        }
    }
    let estimated_bytes = precheck.map_or(32 * 1024 * 1024, |p| p.estimated_decode_bytes);
    let _budget_permit = global_transcode_budget().acquire(estimated_bytes);

    let (w, h, encoded_bytes, hdr_converted, source_hdr_kind, tone_map_used) =
        if target_fmt == "ultrahdr" {
            encode_ultrahdr_export(
                &params.src_path,
                params,
                tone_map_op,
                exposure_ev,
                target_cs,
                rot_deg,
                bg_rgb,
            )?
        } else if let Some(fast) = precheck
            .map(|p| {
                try_zero_decode_fast_path(
                    &params.src_path,
                    p.format,
                    target_fmt,
                    target_cs,
                    params,
                    tone_map_op,
                    exposure_ev,
                    rot_deg,
                )
            })
            .transpose()?
            .flatten()
        {
            fast
        } else {
            let decoded_out = decode_source_for_export(
                &params.src_path,
                params.hdr_to_sdr,
                tone_map_op,
                exposure_ev,
                target_cs,
            )?;
            let export_buf = resize_and_rotate_export_buf(decoded_out.pixels, params.max_edge, rot_deg)?;
            let (ew, eh) = (export_buf.width, export_buf.height);
            let enc = encode_export_buffer(
                &export_buf,
                target_fmt,
                params.quality.clamp(1, 100),
                params.lossless,
                bg_rgb,
            )?;
            (ew, eh, enc, decoded_out.hdr_converted, decoded_out.source_hdr_kind, decoded_out.tone_map_used)
        };

    let file_hash = blake3::hash(&encoded_bytes).to_hex().to_string();
    let written_bytes = encoded_bytes.len();

    let mut mutated_library = false;
    let same_file = paths_refer_to_same_file(&params.src_path, &params.output_path);
    if let (Some(aid), Some(dbp)) = (overwrite_aid, db_path) {
        let snap = pre_snapshot
            .as_ref()
            .ok_or_else(|| MiaoError::InvalidArgs("缺少覆盖前源文件版本快照".into()))?;
        let asset_mutex = asset_overwrite_lock(aid);
        let _asset_guard = asset_mutex.lock();

        // 提交前校验：若转码期间原图被外部程序改写或被移除，严禁静默覆盖
        let cur_meta = fs::metadata(&params.src_path).map_err(|_| {
            MiaoError::InvalidArgs("转码期间源文件已被移除或无法访问，已中止覆盖".into())
        })?;
        let cur_mtime = cur_meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64);
        if snap.disk_len.is_some_and(|l| l != cur_meta.len())
            || (snap.disk_mtime_ms.is_some() && cur_mtime != snap.disk_mtime_ms)
        {
            return Err(MiaoError::InvalidArgs(
                "转码期间原图文件已被外部修改，已中止覆盖以防丢失外部编辑".into(),
            ));
        }

        precheck_overwrite_conflict(dbp, aid, &params.output_path, snap)?;

        // 可恢复提交序列：1) 写持久化暂存文件 -> 2) 备份原目标 -> 3) 落盘恢复日志 -> 4) 原子替换目标 -> 5) 条件更新 DB -> 6) 清理日志与备份
        let stage_path = unique_stage_path(&params.output_path);
        write_part_atomic(&stage_path, &encoded_bytes)?;

        let backup_path = if params.output_path.is_file() {
            let bp = unique_rollback_backup_path(&params.output_path);
            if let Err(e) = fs::copy(&params.output_path, &bp) {
                let _ = fs::remove_file(&stage_path);
                return Err(e.into());
            }
            Some(bp)
        } else {
            None
        };

        let journal_path = overwrite_journal_path(&params.output_path);
        let journal = OverwriteJournal {
            db_path: dbp.to_string_lossy().into_owned(),
            asset_id: aid.to_string(),
            output_path: params.output_path.to_string_lossy().into_owned(),
            backup_path: backup_path.as_ref().map(|p| p.to_string_lossy().into_owned()),
            expected_old_hash: snap.db_file_hash.clone(),
            new_hash: file_hash.clone(),
        };
        if let Ok(jbytes) = serde_json::to_vec(&journal) {
            if let Err(e) = write_part_atomic(&journal_path, &jbytes) {
                let _ = fs::remove_file(&stage_path);
                if let Some(ref bp) = backup_path {
                    let _ = fs::remove_file(bp);
                }
                return Err(e);
            }
        }

        if let Err(write_err) = replace_file_atomic(&stage_path, &params.output_path) {
            let _ = fs::remove_file(&stage_path);
            let _ = fs::remove_file(&journal_path);
            if let Some(ref bp) = backup_path {
                let _ = fs::remove_file(bp);
            }
            return Err(write_err.into());
        }

        let mtime_ms = file_mtime_ms(&params.output_path).unwrap_or_else(now_ms);
        if let Err(db_err) = sync_overwritten_asset_db(
            dbp,
            aid,
            &params.output_path,
            output_disk_ext(target_fmt),
            &file_hash,
            written_bytes as i64,
            w as i64,
            h as i64,
            mtime_ms,
            target_cs,
            target_fmt == "ultrahdr",
            snap,
        ) {
            // DB 事务失败或发生并发版本冲突：回滚磁盘文件并清理恢复日志
            if let Some(ref bp) = backup_path {
                if let Ok(orig) = fs::read(bp) {
                    let _ = write_part_atomic(&params.output_path, &orig);
                }
                let _ = fs::remove_file(bp);
            } else {
                let _ = fs::remove_file(&params.output_path);
            }
            let _ = fs::remove_file(&journal_path);
            return Err(db_err);
        }
        if let Some(ref bp) = backup_path {
            let _ = fs::remove_file(bp);
        }
        let _ = fs::remove_file(&journal_path);
        mutated_library = true;
    } else {
        write_part_atomic(&params.output_path, &encoded_bytes)?;
    }

    let removed_original_path = if params.overwrite_original && !same_file && params.src_path.is_file() {
        let mut removed = fs::remove_file(&params.src_path).is_ok();
        if !removed {
            std::thread::yield_now();
            removed = fs::remove_file(&params.src_path).is_ok();
        }
        if removed {
            Some(params.src_path.to_string_lossy().into_owned())
        } else {
            eprintln!(
                "[miaopic-convert] 新格式已覆盖落盘，但未能删除旧格式源文件（可能被外部占用）: {}",
                params.src_path.display()
            );
            None
        }
    } else {
        None
    };

    Ok(ConvertSingleResult {
        output_path: params.output_path.to_string_lossy().into_owned(),
        width: w,
        height: h,
        bytes: written_bytes,
        format: target_fmt.to_string(),
        hdr_converted,
        source_hdr_kind,
        tone_map_used,
        overwritten: params.overwrite_original,
        removed_original_path,
        mutated_library,
    })
}

pub fn normalize_output_format(raw: &str) -> MiaoResult<&'static str> {
    match raw.trim().to_ascii_lowercase().trim_start_matches('.') {
        "webp" => Ok("webp"),
        "jpg" | "jpeg" => Ok("jpg"),
        "ultrahdr" | "uhdr" => Ok("ultrahdr"),
        "png" => Ok("png"),
        "bmp" => Ok("bmp"),
        "tiff" | "tif" => Ok("tiff"),
        "gif" => Ok("gif"),
        "avif" => Ok("avif"),
        "heic" | "heif" => Ok("heic"),
        "jxl" => Ok("jxl"),
        "ico" => Ok("ico"),
        other => Err(MiaoError::InvalidArgs(format!(
            "不支持的目标格式: {other}（内置支持 webp/jpg/ultrahdr/png/bmp/tiff/gif；安装对应 L3 编解码插件后额外支持 avif/heic/jxl/ico）"
        ))),
    }
}

fn output_disk_ext(target_fmt: &str) -> &str {
    if target_fmt == "ultrahdr" { "jpg" } else { target_fmt }
}

fn parse_tone_map(raw: &str) -> MiaoResult<ToneMapOperator> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "auto" => Ok(ToneMapOperator::Auto),
        "agx" => Ok(ToneMapOperator::AgX),
        "bt2390" | "bt.2390" => Ok(ToneMapOperator::Bt2390),
        "aces" => Ok(ToneMapOperator::Aces),
        "reinhard" | "fast_reinhard" => Ok(ToneMapOperator::FastReinhard),
        "clamp" | "linear" | "linear_clamp" => Ok(ToneMapOperator::LinearClamp),
        other => Err(MiaoError::InvalidArgs(format!(
            "不支持的色调映射算子: {other}（可选 auto / agx / bt2390 / aces / reinhard / clamp）"
        ))),
    }
}

fn unique_rollback_backup_path(target: &Path) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let mut os = target.as_os_str().to_os_string();
    os.push(format!(".miaobak.{pid}.{seq}"));
    PathBuf::from(os)
}

fn sanitize_filename_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() { '_' } else { c })
        .collect();
    cleaned.trim().trim_end_matches(['.', ' ']).trim().to_string()
}

fn extract_original_stem(display_file_name: &str, fallback_src: &Path) -> String {
    let trimmed = display_file_name.trim();
    if !trimmed.is_empty() {
        let candidate = match trimmed.rfind('.') {
            Some(dot) if dot > 0 => &trimmed[..dot],
            _ => trimmed,
        };
        let safe = sanitize_filename_stem(candidate);
        if !safe.is_empty() {
            return safe;
        }
    }
    fallback_src
        .file_stem()
        .and_then(|s| s.to_str())
        .map(sanitize_filename_stem)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "image".to_string())
}

fn is_known_image_ext(ext: &str) -> bool {
    let e = ext.to_ascii_lowercase();
    e == "ico" || media_format::format_from_ext(&e).is_some()
}

#[allow(clippy::too_many_arguments)]
fn resolve_target_path(
    src: &Path,
    display_file_name: &str,
    total: usize,
    target_fmt: &str,
    save_mode: SaveMode,
    save_as_target: Option<&Path>,
    save_as_trailing_sep: bool,
    suffix: &str,
    used_targets: &mut HashSet<String>,
) -> MiaoResult<PathBuf> {
    let src_dir = src
        .parent()
        .ok_or_else(|| MiaoError::InvalidArgs(format!("无法解析原图目录: {}", src.display())))?;
    let original_stem = extract_original_stem(display_file_name, src);
    let disk_stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&original_stem);

    let path = match save_mode {
        SaveMode::Overwrite => src_dir.join(format!("{disk_stem}.{target_fmt}")),
        SaveMode::SameDir => {
            let direct = src_dir.join(format!("{original_stem}.{target_fmt}"));
            let k = normalize_path_key(&direct);
            if !direct.exists() && k != normalize_path_key(src) && !used_targets.contains(&k) {
                direct
            } else {
                pick_non_colliding_path(src_dir, &original_stem, suffix, target_fmt, used_targets)
            }
        }
        SaveMode::SaveAs => {
            let chosen = save_as_target.ok_or_else(|| MiaoError::InvalidArgs("未提供另存为目标路径".into()))?;
            let chosen_ext = media_format::lower_ext(chosen);
            if total == 1 && !chosen.is_dir() && !save_as_trailing_sep {
                if !chosen_ext.is_empty() && is_known_image_ext(&chosen_ext) {
                    let norm = match chosen_ext.as_str() {
                        "jpeg" => "jpg",
                        "tif" => "tiff",
                        "heif" => "heic",
                        other => other,
                    };
                    if norm == target_fmt { chosen.to_path_buf() } else { chosen.with_extension(target_fmt) }
                } else {
                    let mut os = chosen.as_os_str().to_os_string();
                    os.push(".");
                    os.push(target_fmt);
                    PathBuf::from(os)
                }
            } else {
                let target_dir = if chosen.is_dir() || save_as_trailing_sep || !is_known_image_ext(&chosen_ext) {
                    chosen
                } else {
                    chosen.parent().unwrap_or(chosen)
                };
                let direct = target_dir.join(format!("{original_stem}.{target_fmt}"));
                if !direct.exists() && !used_targets.contains(&normalize_path_key(&direct)) {
                    direct
                } else {
                    pick_non_colliding_path(target_dir, &original_stem, "", target_fmt, used_targets)
                }
            }
        }
    };
    used_targets.insert(normalize_path_key(&path));
    Ok(path)
}

fn pick_non_colliding_path(
    dir: &Path,
    stem: &str,
    suffix: &str,
    ext: &str,
    used_targets: &HashSet<String>,
) -> PathBuf {
    let available = |p: &Path| !p.exists() && !used_targets.contains(&normalize_path_key(p));
    if !suffix.is_empty() {
        let first = dir.join(format!("{stem}{suffix}.{ext}"));
        if available(&first) {
            return first;
        }
    }
    for n in 2..=9999 {
        let cand = dir.join(format!("{stem}{suffix}_{n}.{ext}"));
        if available(&cand) {
            return cand;
        }
    }
    dir.join(format!("{stem}_out.{ext}"))
}

pub(crate) fn paths_refer_to_same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return ca == cb;
    }
    cfg!(windows) && normalize_path_key(a) == normalize_path_key(b)
}

fn file_mtime_ms(path: &Path) -> Option<i64> {
    fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as i64)
}

fn compute_rel_path(root_path: &str, abs_path: &Path) -> Option<String> {
    if let Ok(rel) = abs_path.strip_prefix(Path::new(root_path)) {
        let norm = rel.to_string_lossy().replace('\\', "/");
        if !norm.is_empty() {
            return Some(norm);
        }
    }
    let norm_root = root_path.replace('\\', "/");
    let norm_root = norm_root.trim_end_matches('/');
    let norm_abs = abs_path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        if norm_abs.len() > norm_root.len()
            && norm_abs.is_char_boundary(norm_root.len())
            && norm_abs[..norm_root.len()].eq_ignore_ascii_case(norm_root)
            && norm_abs.as_bytes().get(norm_root.len()) == Some(&b'/')
        {
            return Some(norm_abs[norm_root.len() + 1..].to_string());
        }
    } else if let Some(trimmed) = norm_abs.strip_prefix(norm_root).and_then(|r| r.strip_prefix('/')) {
        return Some(trimmed.to_string());
    }
    None
}

fn precheck_overwrite_conflict(
    db_path: &Path,
    asset_id: &str,
    out_path: &Path,
    snap: &SourceVersionSnapshot,
) -> MiaoResult<()> {
    pool::with_ro(db_path, |db| {
        let row: Option<(String, String, String, i64)> = db
            .conn()
            .query_row(
                "SELECT a.root_id, r.root_path, a.file_hash, a.updated_at
                 FROM assets a JOIN library_roots r ON r.id = a.root_id
                 WHERE a.id = ?1",
                [asset_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .ok();
        let Some((root_id, root_path, cur_hash, cur_updated_at)) = row else {
            return Err(MiaoError::AssetNotFound(format!(
                "转码期间素材 {asset_id} 已被移除，已中止覆盖"
            )));
        };
        if cur_hash != snap.db_file_hash || cur_updated_at != snap.db_updated_at {
            return Err(MiaoError::InvalidArgs(
                "转码期间素材索引记录已被并发修改，已中止覆盖以防冲突".into(),
            ));
        }
        if let Some(new_rel) = compute_rel_path(&root_path, out_path) {
            let conflict: i64 = db
                .conn()
                .query_row(
                    "SELECT COUNT(*) FROM assets WHERE root_id = ?1 AND rel_path = ?2 AND id != ?3",
                    params![root_id, new_rel, asset_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if conflict > 0 {
                return Err(MiaoError::InvalidArgs(format!(
                    "目标路径 {new_rel} 在素材库中已存在其他素材，已中止覆盖以防冲突"
                )));
            }
        }
        Ok(())
    })
}

#[allow(clippy::too_many_arguments)]
fn sync_overwritten_asset_db(
    db_path: &Path,
    asset_id: &str,
    out_path: &Path,
    target_fmt: &str,
    file_hash: &str,
    file_size: i64,
    width: i64,
    height: i64,
    mtime_ms: i64,
    target_cs: ExportColorSpace,
    is_ultrahdr: bool,
    snap: &SourceVersionSnapshot,
) -> MiaoResult<()> {
    pool::with_rw(db_path, |db| {
        let tx = db.conn_mut().transaction()?;
        let row: Option<(String, String, String, String, i64)> = tx
            .query_row(
                "SELECT a.rel_path, r.root_path, a.file_name, a.file_hash, a.updated_at
                 FROM assets a JOIN library_roots r ON r.id = a.root_id
                 WHERE a.id = ?1",
                [asset_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .ok();
        let Some((old_rel, root_path, old_file_name, cur_hash, cur_updated_at)) = row else {
            return Err(MiaoError::AssetNotFound(format!(
                "提交覆盖时素材 {asset_id} 已不存在，正在回滚原文件"
            )));
        };
        if cur_hash != snap.db_file_hash || cur_updated_at != snap.db_updated_at {
            return Err(MiaoError::InvalidArgs(
                "提交覆盖时检测到素材记录版本已变化，已中止并回滚原文件".into(),
            ));
        }
        let new_rel = compute_rel_path(&root_path, out_path).unwrap_or(old_rel);
        let file_name = format!("{}.{target_fmt}", extract_original_stem(&old_file_name, out_path));
        let aspect_ratio = if height > 0 { width as f64 / height as f64 } else { 1.0 };
        let color_mode = if is_ultrahdr {
            "HDR"
        } else if target_cs == ExportColorSpace::Cmyk {
            "CMYK"
        } else {
            "RGB"
        };
        let icc_label = target_cs.as_db_label();
        let hdr_type = if is_ultrahdr { "gain_map" } else { "none" };
        let bit_depth: i64 = if is_ultrahdr { 10 } else { 8 };

        let affected = tx.execute(
            "UPDATE assets
             SET rel_path = ?1, file_name = ?2, ext = ?3, file_size = ?4, file_hash = ?5,
                 natural_width = ?6, natural_height = ?7, aspect_ratio = ?8,
                 color_mode = ?9, bit_depth = ?10, icc_profile = ?11, hdr_type = ?12,
                 mtime_ms = ?13, updated_at = ?14
             WHERE id = ?15 AND file_hash = ?16 AND updated_at = ?17",
            params![
                new_rel, file_name, target_fmt, file_size, file_hash, width, height, aspect_ratio,
                color_mode, bit_depth, icc_label, hdr_type, mtime_ms, now_ms(),
                asset_id, snap.db_file_hash, snap.db_updated_at
            ],
        )?;
        if affected != 1 {
            return Err(MiaoError::InvalidArgs(
                "数据库条件更新未命中预期素材行，已中止并回滚原文件".into(),
            ));
        }
        tx.commit()?;
        Ok(())
    })
}

fn format_byte_size(bytes: usize) -> String {
    let b = bytes as f64;
    if b >= 1024.0 * 1024.0 {
        format!("{:.2} MB", b / (1024.0 * 1024.0))
    } else if b >= 1024.0 {
        format!("{:.1} KB", b / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_stem_and_managed_hash_target_resolution() {
        let tmp = tempfile::TempDir::new().unwrap();
        let managed_dir = tmp.path().join("images").join("01");
        let export_dir = tmp.path().join("exports");
        fs::create_dir_all(&managed_dir).unwrap();
        fs::create_dir_all(&export_dir).unwrap();

        let src = managed_dir.join("01877e0215419b01.png");
        fs::write(&src, b"dummy").unwrap();
        let display_name = "角色原画_v1.2.png";

        let mut used = HashSet::new();
        let same = resolve_target_path(&src, display_name, 1, "webp", SaveMode::SameDir, None, false, "", &mut used).unwrap();
        assert_eq!(same.file_name().and_then(|n| n.to_str()), Some("角色原画_v1.2.webp"));

        let mut used2 = HashSet::new();
        let to_dir = resolve_target_path(&src, display_name, 1, "jpg", SaveMode::SaveAs, Some(&export_dir), false, "", &mut used2).unwrap();
        assert_eq!(to_dir.file_name().and_then(|n| n.to_str()), Some("角色原画_v1.2.jpg"));

        let custom_no_ext = export_dir.join("自定义封面 v2.0");
        let mut used3 = HashSet::new();
        let out_custom = resolve_target_path(&src, display_name, 1, "jpg", SaveMode::SaveAs, Some(&custom_no_ext), false, "", &mut used3).unwrap();
        assert_eq!(out_custom.file_name().and_then(|n| n.to_str()), Some("自定义封面 v2.0.jpg"));

        let custom_with_ext = export_dir.join("我的作品.jpg");
        let mut used4 = HashSet::new();
        let out_exact = resolve_target_path(&src, display_name, 1, "jpg", SaveMode::SaveAs, Some(&custom_with_ext), false, "", &mut used4).unwrap();
        assert_eq!(out_exact.file_name().and_then(|n| n.to_str()), Some("我的作品.jpg"));

        let mut used5 = HashSet::new();
        let out_ow = resolve_target_path(&src, display_name, 1, "jpg", SaveMode::Overwrite, None, false, "", &mut used5).unwrap();
        assert_eq!(out_ow.file_name().and_then(|n| n.to_str()), Some("01877e0215419b01.jpg"));
    }

    #[test]
    fn sanitize_illegal_chars_in_original_stem() {
        let fb = Path::new("fallback.png");
        assert_eq!(extract_original_stem("概念图:01/草稿?.png", fb), "概念图_01_草稿_");
        assert_eq!(extract_original_stem("   ", fb), "fallback");
    }

    #[test]
    fn overwrite_journal_recovery_restores_backup_when_db_uncommitted() {
        let tmp = tempfile::TempDir::new().unwrap();
        let db_path = tmp.path().join("lib.db");
        let orig = tmp.path().join("hero.png");
        let backup = tmp.path().join(".miaopic-bak-hero.png");
        fs::write(&orig, b"partial-new-data").unwrap();
        fs::write(&backup, b"original-good-data").unwrap();

        let mut db = crate::db::Db::open(&db_path, crate::db::OpenMode::ReadWrite).unwrap();
        crate::db::migrate(db.conn_mut()).unwrap();
        let root = crate::db::roots::create(
            db.conn(),
            crate::db::roots::NewLibraryRoot {
                name: "r",
                root_path: &tmp.path().to_string_lossy().replace('\\', "/"),
                volume_id: None,
                mode: crate::db::roots::RootMode::Managed,
            },
        )
        .unwrap();
        db.conn()
            .execute(
                "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                                     natural_width, natural_height, aspect_ratio, mtime_ms, imported_at, updated_at)
                 VALUES ('a1', ?1, 'hero.png', 'hero.png', 'png', 18, 'old_hash', 2, 2, 1.0, 100, 100, 100)",
                params![root.id],
            )
            .unwrap();
        drop(db);

        let journal = OverwriteJournal {
            db_path: db_path.to_string_lossy().into_owned(),
            asset_id: "a1".into(),
            output_path: orig.to_string_lossy().into_owned(),
            backup_path: Some(backup.to_string_lossy().into_owned()),
            expected_old_hash: "old_hash".into(),
            new_hash: "new_hash_not_committed".into(),
        };
        let jp = overwrite_journal_path(&orig);
        write_part_atomic(&jp, &serde_json::to_vec(&journal).unwrap()).unwrap();

        assert!(recover_overwrite_journal(&jp).unwrap());
        assert_eq!(fs::read(&orig).unwrap(), b"original-good-data");
        assert!(!backup.exists());
        assert!(!jp.exists());
    }

    #[test]
    fn overwrite_aborts_when_db_updated_concurrently_before_commit() {
        let tmp = tempfile::TempDir::new().unwrap();
        let db_path = tmp.path().join("lib.db");
        let src = tmp.path().join("photo.webp");
        let img = crate::media::DecodedImage::new_opaque(2, 2, vec![200u8; 2 * 2 * 4]).unwrap();
        let webp_bytes = crate::media::resize::encode_webp(&img, 85);
        fs::write(&src, &webp_bytes).unwrap();
        let hash = blake3::hash(&webp_bytes).to_hex().to_string();

        let mut db = crate::db::Db::open(&db_path, crate::db::OpenMode::ReadWrite).unwrap();
        crate::db::migrate(db.conn_mut()).unwrap();
        let root = crate::db::roots::create(
            db.conn(),
            crate::db::roots::NewLibraryRoot {
                name: "r",
                root_path: &tmp.path().to_string_lossy().replace('\\', "/"),
                volume_id: None,
                mode: crate::db::roots::RootMode::Managed,
            },
        )
        .unwrap();
        db.conn()
            .execute(
                "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                                     natural_width, natural_height, aspect_ratio, mtime_ms, imported_at, updated_at)
                 VALUES ('a1', ?1, 'photo.webp', 'photo.webp', 'webp', ?2, ?3, 2, 2, 1.0, 100, 100, 100)",
                params![root.id, webp_bytes.len() as i64, hash],
            )
            .unwrap();
        drop(db);

        let snap = capture_source_snapshot(&src, &db_path, "a1").unwrap();
        // 模拟另一任务并发更新了资产索引记录
        pool::with_rw(&db_path, |db| {
            db.conn().execute("UPDATE assets SET updated_at = 999 WHERE id = 'a1'", [])?;
            Ok(())
        })
        .unwrap();
        let err = precheck_overwrite_conflict(&db_path, "a1", &src, &snap).unwrap_err();
        assert!(err.to_string().contains("并发修改"), "unexpected error: {err}");
    }
}
