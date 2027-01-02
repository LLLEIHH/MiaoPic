//! 剪贴板位图字节入库（锁外解码/取色/BLAKE3/dHash/落盘 + 短事务原子入库，失败自动清理新文件）。

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};

use crate::db::util::with_savepoint;
use crate::error::{MiaoError, MiaoResult};
use crate::media::cache::content_hash;
use crate::media::router::ImportMediaAnalysis;
use crate::media::Router;

use super::bundle::{insert_asset_bundle, tokenize_optional_fts, AssetBundle, FtsPayload};
use super::copy::{copy_into_library, copy_into_library_unique, managed_path};
use super::run::{ensure_images_dir, rel_path_of};

/// 剪贴板位图入库结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardImportOutcome {
    pub asset_id: String,
    pub root_id: String,
    pub file_name: String,
    pub width: u32,
    pub height: u32,
    pub duplicate: bool,
}

/// 阶段 1（零 DB 锁）：剪贴板图像解码、BLAKE3、8 色主色调与 64-bit dHash 预处理结果。
pub struct PreparedClipboardMedia {
    pub final_name: String,
    pub resolved_ext: String,
    pub hash: String,
    pub analysis: ImportMediaAnalysis,
    pub now_ms: i64,
}

/// 阶段 2（零 DB 锁）：落盘后的相对路径、最终文件名、绝对路径与回滚清理路径。
pub struct WrittenClipboardFile {
    pub rel_path: String,
    pub stored_name: String,
    pub abs_path: String,
    /// 仅当本次调用实际新建了磁盘文件时为 `Some`，供 DB 失败或并发去重时清理。
    pub cleanup_path: Option<PathBuf>,
    pub fts_name_tok: String,
    pub parsed_meta: Option<crate::ingest_meta::ParsedAssetMetadata>,
}

/// 剪贴板入库前的短 RO 预检结果（无磁盘写、无图像解码）。
pub struct ClipboardPrecheck {
    /// 若同哈希未回收素材已存在，则返回 `(asset_id, abs_path, file_hash)`。
    pub existing_dup: Option<(String, String, String)>,
    /// 索引库模式下目标文件夹对应的真实磁盘目录。
    pub indexed_target_dir: Option<PathBuf>,
    /// 托管库模式下默认相对路径是否已被（含回收站）记录占用。
    pub managed_rel_occupied: bool,
}

/// 短 RO 预检：检查同哈希是否已存在、解析索引目标目录或托管默认路径占用情况。
pub fn precheck_clipboard_target(
    conn: &Connection,
    root_id: &str,
    root_path: &Path,
    is_indexed_lib: bool,
    target_folder_id: Option<&str>,
    prep: &PreparedClipboardMedia,
) -> MiaoResult<ClipboardPrecheck> {
    let existing_dup: Option<(String, String, String)> = conn
        .query_row(
            "SELECT a.id, r.root_path, a.rel_path, a.file_hash
             FROM assets a JOIN library_roots r ON r.id = a.root_id
             WHERE a.root_id = ?1 AND a.file_hash = ?2 AND a.is_trashed = 0 LIMIT 1",
            params![root_id, prep.hash],
            |r| {
                let (rp, rel): (String, String) = (r.get(1)?, r.get(2)?);
                Ok((r.get(0)?, crate::db::util::join_root_rel(&rp, &rel), r.get(3)?))
            },
        )
        .ok();
    if existing_dup.is_some() {
        return Ok(ClipboardPrecheck {
            existing_dup,
            indexed_target_dir: None,
            managed_rel_occupied: false,
        });
    }
    let indexed_target_dir = if is_indexed_lib {
        Some(crate::db::indexed_fs::folder_disk_dir(conn, root_path, target_folder_id)?)
    } else {
        None
    };
    let managed_rel_occupied = if !is_indexed_lib {
        let ext = &prep.resolved_ext;
        let default_target = managed_path(root_path, &prep.hash, ext)?;
        let default_rel = rel_path_of(root_path, &default_target);
        conn.query_row(
            "SELECT 1 FROM assets WHERE root_id = ?1 AND rel_path = ?2 LIMIT 1",
            params![root_id, &default_rel],
            |_| Ok(true),
        )
        .unwrap_or(false)
    } else {
        false
    };
    Ok(ClipboardPrecheck { existing_dup: None, indexed_target_dir, managed_rel_occupied })
}

/// 将已存在素材关联到指定文件夹（剪贴板命中同哈希去重时的极短写操作）。
pub fn attach_existing_asset_to_folder(
    conn: &Connection,
    asset_id: &str,
    folder_id: &str,
    now_ms: i64,
) -> MiaoResult<()> {
    let _ = conn.execute(
        "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1,?2,?3)",
        params![asset_id, folder_id, now_ms],
    );
    Ok(())
}

/// 在任何 DB 锁外解码剪贴板/视频帧字节流（支持 PNG / UltraHDR JPEG / OpenEXR 等）并单遍计算 BLAKE3、主色调与 64-bit dHash。
pub fn prepare_clipboard_media(
    bytes: &[u8],
    file_name: Option<&str>,
) -> MiaoResult<PreparedClipboardMedia> {
    if bytes.is_empty() {
        return Err(MiaoError::InvalidArgs("剪贴板图像字节不能为空".into()));
    }
    let now_ms = crate::db::migrate::now_ms();
    let requested_name = file_name.map(str::trim).filter(|s| !s.is_empty());
    let probe_path = requested_name.map(PathBuf::from).unwrap_or_default();
    let hash = content_hash(bytes);
    let analysis = Router::analyze_for_import(&probe_path, bytes, Some(hash.clone()))?;
    let orig_ext = requested_name
        .and_then(|n| Path::new(n).extension())
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let resolved_ext = super::bundle::stored_ext(analysis.meta.format, orig_ext);
    let final_name = match requested_name {
        Some(raw) => {
            if orig_ext.is_empty() {
                let stem = raw.trim_end_matches('.');
                if stem.is_empty() {
                    format!("clipboard-{now_ms}.{resolved_ext}")
                } else {
                    format!("{stem}.{resolved_ext}")
                }
            } else if crate::media::format::format_from_ext(orig_ext) != Some(analysis.meta.format) {
                let stem = Path::new(raw)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("clipboard");
                format!("{stem}.{resolved_ext}")
            } else {
                raw.to_string()
            }
        }
        None => format!("clipboard-{now_ms}.{resolved_ext}"),
    };
    Ok(PreparedClipboardMedia { final_name, resolved_ext, hash, analysis, now_ms })
}

/// 在任何 DB 锁外将剪贴板原图写入目标磁盘路径并完成 FTS 预分词。
pub fn write_clipboard_file_to_disk(
    root_path: &Path,
    indexed_target_dir: Option<&Path>,
    managed_rel_occupied: bool,
    asset_id: &str,
    prep: &PreparedClipboardMedia,
    bytes: &[u8],
) -> MiaoResult<WrittenClipboardFile> {
    let ext = &prep.resolved_ext;
    let (rel_path, stored_name, abs_path, cleanup_path) = if let Some(target_dir) = indexed_target_dir {
        crate::watcher::suppress_path(target_dir);
        std::fs::create_dir_all(target_dir)
            .map_err(|e| MiaoError::IoPermission(format!("创建目标目录失败: {e}")))?;
        let dest = crate::db::indexed_fs::unique_dest_path(target_dir, &prep.final_name);
        crate::watcher::suppress_path(&dest);
        crate::db::util::write_part_atomic(&dest, bytes)
            .map_err(|e| MiaoError::IoPermission(format!("写入剪贴板图片失败: {e}")))?;
        let actual_name = dest
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| prep.final_name.clone());
        let rel = crate::db::indexed_fs::rel_path_from_root(root_path, &dest);
        let abs = dest.to_string_lossy().into_owned();
        (rel, actual_name, abs, Some(dest))
    } else {
        ensure_images_dir(root_path)?;
        let (target, newly_created) = if managed_rel_occupied {
            let suffix = &asset_id[asset_id.len().saturating_sub(8)..];
            let p = copy_into_library_unique(root_path, &prep.hash, ext, suffix, bytes)?;
            (p, true)
        } else {
            let default_target = managed_path(root_path, &prep.hash, ext)?;
            let existed_before = default_target.exists();
            let p = copy_into_library(root_path, &prep.hash, ext, bytes)?;
            (p, !existed_before)
        };
        crate::watcher::suppress_path(&target);
        let rel = rel_path_of(root_path, &target);
        let abs = crate::db::util::join_root_rel(&root_path.to_string_lossy(), &rel);
        let cleanup = newly_created.then_some(target);
        (rel, prep.final_name.clone(), abs, cleanup)
    };

    let fts_name_tok = crate::search::fts::tokenize_for_index(&stored_name).unwrap_or_default();
    let parsed_meta = crate::ingest_meta::inspect_bytes_metadata(asset_id, bytes, ext, &prep.hash);
    Ok(WrittenClipboardFile { rel_path, stored_name, abs_path, cleanup_path, fts_name_tok, parsed_meta })
}

/// 在短写事务中落库已预处理的剪贴板素材（若命中同哈希未回收重复项则关联文件夹并回报 `duplicate = true`）。
pub fn commit_prepared_clipboard_asset(
    conn: &Connection,
    root_id: &str,
    asset_id: &str,
    target_folder_id: Option<&str>,
    prep: &PreparedClipboardMedia,
    written: &WrittenClipboardFile,
    bytes_len: usize,
) -> MiaoResult<ClipboardImportOutcome> {
    let folder_ids: Vec<String> = target_folder_id
        .filter(|s| !s.is_empty())
        .map(|s| vec![s.to_string()])
        .unwrap_or_default();

    if let Ok(existing_id) = conn.query_row(
        "SELECT id FROM assets WHERE root_id = ?1 AND file_hash = ?2 AND is_trashed = 0 LIMIT 1",
        params![root_id, prep.hash],
        |r| r.get::<_, String>(0),
    ) {
        if let Some(fid) = folder_ids.first() {
            let _ = conn.execute(
                "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1,?2,?3)",
                params![existing_id, fid, prep.now_ms],
            );
        }
        return Ok(ClipboardImportOutcome {
            asset_id: existing_id,
            root_id: root_id.to_string(),
            file_name: prep.final_name.clone(),
            width: prep.analysis.meta.width,
            height: prep.analysis.meta.height,
            duplicate: true,
        });
    }

    let meta = &prep.analysis.meta;
    let ext = &prep.resolved_ext;
    let (fts_ocr_tok, fts_prompt_tok) = match written.parsed_meta.as_ref() {
        Some(pm) => (
            tokenize_optional_fts(&pm.ai.ocr_text),
            tokenize_optional_fts(&pm.ai.positive_prompt),
        ),
        None => (String::new(), String::new()),
    };
    with_savepoint(conn, "sp_clipboard_import", || {
        insert_asset_bundle(
            conn,
            &AssetBundle {
                id: asset_id,
                root_id,
                rel_path: &written.rel_path,
                file_name: &written.stored_name,
                ext,
                file_size: bytes_len as i64,
                file_hash: &prep.hash,
                phash: prep.analysis.phash,
                width: i64::from(meta.width),
                height: i64::from(meta.height),
                aspect_ratio: meta.aspect_ratio(),
                color_mode: &meta.color_mode,
                bit_depth: i64::from(meta.bit_depth),
                icc_profile: meta.icc_profile.as_deref(),
                hdr_type: &meta.hdr_type,
                rating: 0,
                note: "",
                source_url: "",
                mtime_ms: prep.now_ms,
                now_ms: prep.now_ms,
                folder_ids: &folder_ids,
                palette: &prep.analysis.palette,
                fts: FtsPayload::Tokenized {
                    file_name: &written.fts_name_tok,
                    note: "",
                    tags: "",
                    ocr: &fts_ocr_tok,
                    ai_prompt: &fts_prompt_tok,
                },
                ignore_conflict: false,
                best_effort_extras: false,
            },
        )?;
        if let Some(ref pm) = written.parsed_meta {
            crate::ingest_meta::persist_parsed_metadata(conn, pm, false)?;
        }
        Ok(())
    })?;

    Ok(ClipboardImportOutcome {
        asset_id: asset_id.to_string(),
        root_id: root_id.to_string(),
        file_name: written.stored_name.clone(),
        width: meta.width,
        height: meta.height,
        duplicate: false,
    })
}

/// 将内存位图写入托管库根目录。
pub fn import_clipboard_bytes(
    conn: &Connection,
    root_id: &str,
    root_path: &Path,
    bytes: &[u8],
    file_name: Option<&str>,
    target_folder_id: Option<&str>,
) -> MiaoResult<ClipboardImportOutcome> {
    import_clipboard_bytes_with_mode(conn, root_id, root_path, bytes, file_name, target_folder_id, false)
}

/// 支持托管/索引双模式的剪贴板位图入库。
pub fn import_clipboard_bytes_with_mode(
    conn: &Connection,
    root_id: &str,
    root_path: &Path,
    bytes: &[u8],
    file_name: Option<&str>,
    target_folder_id: Option<&str>,
    write_to_folder_dir: bool,
) -> MiaoResult<ClipboardImportOutcome> {
    let prep = prepare_clipboard_media(bytes, file_name)?;

    if let Ok(existing_id) = conn.query_row(
        "SELECT id FROM assets WHERE root_id = ?1 AND file_hash = ?2 AND is_trashed = 0 LIMIT 1",
        params![root_id, prep.hash],
        |r| r.get::<_, String>(0),
    ) {
        if let Some(fid) = target_folder_id.filter(|s| !s.is_empty()) {
            let _ = conn.execute(
                "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1,?2,?3)",
                params![existing_id, fid, prep.now_ms],
            );
        }
        return Ok(ClipboardImportOutcome {
            asset_id: existing_id,
            root_id: root_id.to_string(),
            file_name: prep.final_name,
            width: prep.analysis.meta.width,
            height: prep.analysis.meta.height,
            duplicate: true,
        });
    }

    let asset_id = crate::db::ids::new_id();
    let indexed_target_dir = if write_to_folder_dir {
        Some(crate::db::indexed_fs::folder_disk_dir(conn, root_path, target_folder_id)?)
    } else {
        None
    };
    let managed_rel_occupied = if !write_to_folder_dir {
        let ext = &prep.resolved_ext;
        let default_target = managed_path(root_path, &prep.hash, ext)?;
        let default_rel = rel_path_of(root_path, &default_target);
        conn.query_row(
            "SELECT 1 FROM assets WHERE root_id = ?1 AND rel_path = ?2 LIMIT 1",
            params![root_id, &default_rel],
            |_| Ok(true),
        )
        .unwrap_or(false)
    } else {
        false
    };

    let written = write_clipboard_file_to_disk(
        root_path,
        indexed_target_dir.as_deref(),
        managed_rel_occupied,
        &asset_id,
        &prep,
        bytes,
    )?;

    match commit_prepared_clipboard_asset(
        conn,
        root_id,
        &asset_id,
        target_folder_id,
        &prep,
        &written,
        bytes.len(),
    ) {
        Ok(out) => {
            if let Some(p) = written.cleanup_path.filter(|_| out.duplicate) {
                let _ = std::fs::remove_file(p);
            }
            Ok(out)
        }
        Err(e) => {
            if let Some(p) = written.cleanup_path {
                let _ = std::fs::remove_file(p);
            }
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::roots::{self, NewLibraryRoot, RootMode};
    use crate::db::{Db, OpenMode};

    #[test]
    fn clipboard_reimport_after_trash_avoids_unique_rel_path_collision() {
        let tmp = tempfile::TempDir::new().unwrap();
        let mut db = Db::open(tmp.path().join("clip.db"), OpenMode::ReadWrite).unwrap();
        crate::db::migrate::migrate(db.conn_mut()).unwrap();
        let root = roots::create(
            db.conn(),
            NewLibraryRoot {
                name: "托管库",
                root_path: &tmp.path().to_string_lossy().replace('\\', "/"),
                volume_id: None,
                mode: RootMode::Managed,
            },
        )
        .unwrap();

        let png = crate::media::testdata::solid_png(12, 12, [40, 120, 200, 255]);
        let first = import_clipboard_bytes(db.conn(), &root.id, tmp.path(), &png, Some("clip.png"), None).unwrap();
        assert!(!first.duplicate);

        // 模拟将该素材移入回收站（行仍占用 (root_id, rel_path)）
        db.conn()
            .execute("UPDATE assets SET is_trashed = 1 WHERE id = ?1", [&first.asset_id])
            .unwrap();

        // 再次粘贴同一位图不得因 UNIQUE(root_id, rel_path) 报错
        let second = import_clipboard_bytes(db.conn(), &root.id, tmp.path(), &png, Some("clip2.png"), None).unwrap();
        assert!(!second.duplicate);
        assert_ne!(second.asset_id, first.asset_id);
    }

    #[test]
    fn video_frame_import_preserves_ultrahdr_jpg_openexr_and_sdr_png_without_reencoding() {
        use crate::db::asset_detail::asset_detail;
        use crate::media::hdr::frame_encode::{encode_hdr_frame_bytes, HdrFrameEncodeFormat};
        use half::f16;

        let tmp = tempfile::TempDir::new().unwrap();
        let mut db = Db::open(tmp.path().join("hdr_frames.db"), OpenMode::ReadWrite).unwrap();
        crate::db::migrate::migrate(db.conn_mut()).unwrap();
        let root = roots::create(
            db.conn(),
            NewLibraryRoot {
                name: "托管库",
                root_path: &tmp.path().to_string_lossy().replace('\\', "/"),
                volume_id: None,
                mode: RootMode::Managed,
            },
        )
        .unwrap();

        // 插入父视频素材以验证 video_frame 血缘记录
        db.conn()
            .execute(
                "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                                     natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                                     hdr_type, media_kind, duration_ms, rating, note, source_url,
                                     is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
                 VALUES ('parent_vid', ?1, 'videos/src.mp4', 'src.mp4', 'mp4', 4096, 'vidhash',
                         3840, 2160, 1.777, 'HDR', 10, 'pq', 'video', 12000, 0, '', '', 0, 0, 1, 1, 1, '')",
                params![&root.id],
            )
            .unwrap();

        let (w, h) = (32u32, 24u32);
        let mid = f16::from_f32(0.5).to_bits();
        let peak = f16::from_f32(4.0).to_bits();
        let one = f16::from_f32(1.0).to_bits();
        let mut rgba16f = Vec::with_capacity((w * h * 4) as usize);
        for _y in 0..h {
            for x in 0..w {
                let v = if x < w / 2 { mid } else { peak };
                rgba16f.extend_from_slice(&[v, v, v, one]);
            }
        }

        // 1) UltraHDR JPEG（即使 file_name 为 None 或误带 .png 后缀也须识别为 .jpg 且保留字节原样）
        let uhdr_bytes = encode_hdr_frame_bytes(
            &rgba16f,
            w,
            h,
            1000.0,
            HdrFrameEncodeFormat::UltraHdrJpeg,
            95,
            0.0,
            0,
        )
        .unwrap();
        let uhdr_out = import_clipboard_bytes(
            db.conn(),
            &root.id,
            tmp.path(),
            &uhdr_bytes,
            Some("frame_001.png"),
            None,
        )
        .unwrap();
        assert!(!uhdr_out.duplicate);
        assert_eq!(uhdr_out.file_name, "frame_001.jpg");
        crate::db::lineage::upsert_lineage(
            db.conn(),
            &uhdr_out.asset_id,
            "parent_vid",
            "video_frame",
            "miaopic_video",
            "",
            "",
            "",
            &serde_json::json!({"ptsMs": 1500, "frameIndex": 45}),
        )
        .unwrap();

        let uhdr_detail = asset_detail(db.conn(), &uhdr_out.asset_id).unwrap().unwrap();
        assert_eq!(uhdr_detail.ext, "jpg");
        assert_eq!(uhdr_detail.hdr_type, "gain_map");
        assert!(uhdr_detail.is_hdr);
        assert_eq!(uhdr_detail.bit_depth, 10);
        assert_eq!(std::fs::read(&uhdr_detail.abs_path).unwrap(), uhdr_bytes);

        let parents = crate::db::lineage::list_parents(db.conn(), &uhdr_out.asset_id).unwrap();
        assert_eq!(parents.len(), 1);
        assert_eq!(parents[0].parent_asset_id, "parent_vid");
        assert_eq!(parents[0].relation_type, "video_frame");

        // 2) OpenEXR（file_name 为 None 时自动推导出 .exr）
        let exr_bytes = encode_hdr_frame_bytes(
            &rgba16f,
            w,
            h,
            1000.0,
            HdrFrameEncodeFormat::OpenExr,
            95,
            0.0,
            0,
        )
        .unwrap();
        let exr_out = import_clipboard_bytes(
            db.conn(),
            &root.id,
            tmp.path(),
            &exr_bytes,
            None,
            None,
        )
        .unwrap();
        assert!(exr_out.file_name.ends_with(".exr"), "file_name={}", exr_out.file_name);
        let exr_detail = asset_detail(db.conn(), &exr_out.asset_id).unwrap().unwrap();
        assert_eq!(exr_detail.ext, "exr");
        assert_eq!(exr_detail.hdr_type, "scene_linear");
        assert!(exr_detail.is_hdr);
        assert_eq!(exr_detail.bit_depth, 16);
        assert_eq!(std::fs::read(&exr_detail.abs_path).unwrap(), exr_bytes);

        // 3) SDR PNG
        let png_bytes = encode_hdr_frame_bytes(
            &rgba16f,
            w,
            h,
            1000.0,
            HdrFrameEncodeFormat::SdrPng,
            95,
            0.0,
            0,
        )
        .unwrap();
        let png_out = import_clipboard_bytes(
            db.conn(),
            &root.id,
            tmp.path(),
            &png_bytes,
            Some("frame_sdr.png"),
            None,
        )
        .unwrap();
        let png_detail = asset_detail(db.conn(), &png_out.asset_id).unwrap().unwrap();
        assert_eq!(png_detail.ext, "png");
        assert_eq!(png_detail.hdr_type, "none");
        assert!(!png_detail.is_hdr);
        assert_eq!(png_detail.bit_depth, 8);
    }
}
