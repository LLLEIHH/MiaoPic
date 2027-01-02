//! 剪贴板位图入库与导入根目录解析辅助模块（从 `import_ops.rs` 拆出，严守单文件 ≤ 400 行）。

use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};

use miaopic_core::db::conn::Db;
use miaopic_core::db::pool;
use miaopic_core::db::roots::{self, NewLibraryRoot, RootMode};
use miaopic_core::db::sync_safety;
use miaopic_core::error::{MiaoError, MiaoResult};
use miaopic_core::import::ImportMode;
use serde::Serialize;

use crate::error::{ffi_catch_unwind, MiaoFfiErrorCode, MiaoFfiResult};
use crate::library::{json_ok, opt_cstr, req_cstr};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ClipboardImportResultDto {
    asset_id: String,
    root_id: String,
    file_name: String,
    abs_path: String,
    file_hash: String,
    width: u32,
    height: u32,
    duplicate: bool,
}

/// 合并客户端声明与后端权威会话锁只读态（任一为真即视为只读，禁止跨锁越权写入）。
#[inline]
pub(crate) fn effective_read_only(db_path: &Path, client_read_only: bool) -> bool {
    client_read_only || sync_safety::is_read_only_for(db_path)
}

/// 按目标 `db_path` 精确检查是否允许写入（防止切库窗口全局只读布尔错判跨库请求）。
pub(crate) fn guard_writable_for(db_path: &Path) -> Option<MiaoFfiResult> {
    if sync_safety::is_read_only_for(db_path) {
        Some(MiaoFfiResult::err(
            MiaoFfiErrorCode::DbLocked,
            "当前素材库处于只读模式，禁止导入或修改数据",
        ))
    } else {
        None
    }
}

const MAX_CLIPBOARD_PNG_BYTES: usize = 128 * 1024 * 1024;

/// 将剪贴板位图（PNG 字节流）异步写入托管库。
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn import_clipboard_async_impl(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    png_ptr: *const u8,
    png_len: usize,
    file_name: *const c_char,
    target_folder_id: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    import_video_frame_async_impl(
        handle,
        request_id,
        db_path,
        png_ptr,
        png_len,
        file_name,
        target_folder_id,
        std::ptr::null(),
        -1,
        -1,
        callback,
        user_data,
    )
}

/// 将视频截取帧（支持 UltraHDR JPEG / OpenEXR / PNG 字节流）异步入库至指定文件夹，并在 `source_asset_id` 非空时原子记录 `asset_lineage(relation_type = "video_frame")` 血缘。
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn import_video_frame_async_impl(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    png_ptr: *const u8,
    png_len: usize,
    file_name: *const c_char,
    target_folder_id: *const c_char,
    source_asset_id: *const c_char,
    pts_ms: i64,
    frame_index: i64,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        if png_ptr.is_null() || png_len == 0 {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "图像字节不能为空");
        }
        if png_len > MAX_CLIPBOARD_PNG_BYTES {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("图像过大：{png_len} 字节（上限 {MAX_CLIPBOARD_PNG_BYTES}）"),
            );
        }
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(e) => return e,
        };
        if let Some(ro_err) = guard_writable_for(&db) {
            return ro_err;
        }
        let fname = match opt_cstr(file_name, "file_name") {
            Ok(v) => v,
            Err(e) => return e,
        };
        let folder = match opt_cstr(target_folder_id, "target_folder_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        let parent_id = match opt_cstr(source_asset_id, "source_asset_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        let bytes = std::slice::from_raw_parts(png_ptr, png_len).to_vec();

        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            import_bytes_with_optional_lineage_sync(
                &db,
                &bytes,
                fname,
                folder,
                parent_id,
                pts_ms,
                frame_index,
            )
        })
    })
}

#[cfg(test)]
pub(crate) fn import_clipboard_bytes_sync(
    db_path: &Path,
    bytes: &[u8],
    file_name: Option<String>,
    target_folder_id: Option<String>,
) -> MiaoFfiResult {
    import_bytes_with_optional_lineage_sync(db_path, bytes, file_name, target_folder_id, None, -1, -1)
}

#[cfg(test)]
pub(crate) fn import_video_frame_bytes_sync(
    db_path: &Path,
    bytes: &[u8],
    file_name: Option<String>,
    target_folder_id: Option<String>,
    source_asset_id: Option<String>,
    pts_ms: i64,
    frame_index: i64,
) -> MiaoFfiResult {
    import_bytes_with_optional_lineage_sync(
        db_path,
        bytes,
        file_name,
        target_folder_id,
        source_asset_id,
        pts_ms,
        frame_index,
    )
}

fn import_bytes_with_optional_lineage_sync(
    db_path: &Path,
    bytes: &[u8],
    file_name: Option<String>,
    target_folder_id: Option<String>,
    source_asset_id: Option<String>,
    pts_ms: i64,
    frame_index: i64,
) -> MiaoFfiResult {
    if let Some(ro_err) = guard_writable_for(db_path) {
        return ro_err;
    }

    // Stage 1（完全零 DB 锁）：解码位图、计算 BLAKE3、8 色主色调与 64-bit dHash
    let prep = match miaopic_core::import::clipboard::prepare_clipboard_media(bytes, file_name.as_deref()) {
        Ok(p) => p,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };

    // Stage 2（短 RO 预检，仅首次空库需极短 RW 创建默认托管根）
    let resolved = pool::with_ro(db_path, |db| {
        let root_opt = if let Some(idx_root) =
            miaopic_core::db::indexed_fs::primary_indexed_root(db.conn(), db_path)?
        {
            Some((idx_root.id, PathBuf::from(idx_root.root_path), true))
        } else {
            roots::list(db.conn())?
                .into_iter()
                .find(|r| r.mode == RootMode::Managed)
                .map(|r| (r.id, PathBuf::from(r.root_path), false))
        };
        match root_opt {
            Some((rid, rp, is_idx)) => {
                let precheck = miaopic_core::import::clipboard::precheck_clipboard_target(
                    db.conn(),
                    &rid,
                    &rp,
                    is_idx,
                    target_folder_id.as_deref(),
                    &prep,
                )?;
                Ok(Some((rid, rp, precheck)))
            }
            None => Ok(None),
        }
    });

    let (root_id, root_path, precheck) = match resolved {
        Ok(Some(v)) => v,
        Ok(None) => match pool::with_rw(db_path, |db| {
            let (rid, rp) = resolve_or_create_root(db, db_path, ImportMode::Managed, None, &[])?;
            let precheck = miaopic_core::import::clipboard::precheck_clipboard_target(
                db.conn(),
                &rid,
                &rp,
                false,
                target_folder_id.as_deref(),
                &prep,
            )?;
            Ok((rid, rp, precheck))
        }) {
            Ok(v) => v,
            Err(err) => return MiaoFfiResult::from_core_error(&err),
        },
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };

    if let Some((dup_id, dup_abs, dup_hash)) = precheck.existing_dup {
        let _ = pool::with_rw(db_path, |db| {
            if let Some(fid) = target_folder_id.as_deref().filter(|s| !s.is_empty()) {
                let _ = miaopic_core::import::clipboard::attach_existing_asset_to_folder(
                    db.conn(),
                    &dup_id,
                    fid,
                    prep.now_ms,
                );
            }
            if let Some(parent_id) = source_asset_id.as_deref().filter(|s| !s.is_empty() && *s != dup_id) {
                let params_val = serde_json::json!({
                    "ptsMs": pts_ms.max(0),
                    "frameIndex": frame_index.max(0),
                });
                let _ = miaopic_core::db::lineage::upsert_lineage(
                    db.conn(),
                    &dup_id,
                    parent_id,
                    "video_frame",
                    "miaopic_video",
                    "",
                    "",
                    "",
                    &params_val,
                );
            }
            Ok(())
        });
        return json_ok(&ClipboardImportResultDto {
            asset_id: dup_id,
            root_id,
            file_name: prep.final_name,
            abs_path: dup_abs,
            file_hash: dup_hash,
            width: prep.analysis.meta.width,
            height: prep.analysis.meta.height,
            duplicate: true,
        });
    }

    // Stage 3（完全零 DB 锁）：落盘原图文件并预分词 FTS
    let asset_id = miaopic_core::db::ids::new_id();
    let written = match miaopic_core::import::clipboard::write_clipboard_file_to_disk(
        &root_path,
        precheck.indexed_target_dir.as_deref(),
        precheck.managed_rel_occupied,
        &asset_id,
        &prep,
        bytes,
    ) {
        Ok(w) => w,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };

    // Stage 4（极短 RW 事务）：仅执行元数据落库；若失败或并发去重命中则清理新写文件
    let res = pool::with_rw(db_path, |db| {
        let out = miaopic_core::import::clipboard::commit_prepared_clipboard_asset(
            db.conn(),
            &root_id,
            &asset_id,
            target_folder_id.as_deref(),
            &prep,
            &written,
            bytes.len(),
        )?;
        if let Some(parent_id) =
            source_asset_id.as_deref().filter(|s| !s.is_empty() && *s != out.asset_id)
        {
            let params_val = serde_json::json!({
                "ptsMs": pts_ms.max(0),
                "frameIndex": frame_index.max(0),
            });
            let _ = miaopic_core::db::lineage::upsert_lineage(
                db.conn(),
                &out.asset_id,
                parent_id,
                "video_frame",
                "miaopic_video",
                "",
                "",
                "",
                &params_val,
            );
        }
        let (abs_path, file_hash) = if out.duplicate {
            miaopic_core::db::asset_detail::asset_detail(db.conn(), &out.asset_id)
                .ok()
                .flatten()
                .map(|d| (d.abs_path, d.file_hash))
                .unwrap_or_else(|| (written.abs_path.clone(), prep.hash.clone()))
        } else {
            (written.abs_path.clone(), prep.hash.clone())
        };
        Ok(ClipboardImportResultDto {
            asset_id: out.asset_id,
            root_id: out.root_id,
            file_name: out.file_name,
            abs_path,
            file_hash,
            width: out.width,
            height: out.height,
            duplicate: out.duplicate,
        })
    });

    match res {
        Ok(dto) => {
            if let Some(p) = written.cleanup_path.filter(|_| dto.duplicate) {
                let _ = std::fs::remove_file(p);
            }
            json_ok(&dto)
        }
        Err(err) => {
            if let Some(p) = written.cleanup_path {
                let _ = std::fs::remove_file(p);
            }
            MiaoFfiResult::from_core_error(&err)
        }
    }
}

/// 按存储模式解析或自动创建目标 `library_roots` 记录。
pub(crate) fn resolve_or_create_root(
    db: &Db,
    db_path: &Path,
    mode: ImportMode,
    requested_root_id: Option<&str>,
    paths: &[String],
) -> MiaoResult<(String, PathBuf)> {
    let conn = db.conn();
    if let Some(rid) = requested_root_id.filter(|s| !s.is_empty()) {
        let root = roots::get(conn, rid)?
            .ok_or_else(|| MiaoError::AssetNotFound(format!("根目录 {rid} 不存在")))?;
        return Ok((root.id, PathBuf::from(root.root_path)));
    }

    let wanted_mode = match mode {
        ImportMode::Managed => RootMode::Managed,
        ImportMode::Indexed => RootMode::Indexed,
    };

    let all = roots::list(conn)?;
    if mode == ImportMode::Managed {
        if let Some(r) = all.iter().find(|r| r.mode == RootMode::Managed) {
            return Ok((r.id.clone(), PathBuf::from(&r.root_path)));
        }
        let lib_dir = db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| MiaoError::InvalidArgs("db_path 缺少父目录".into()))?;
        let name = lib_dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "默认托管库".to_string());
        let root_str = lib_dir.to_string_lossy().replace('\\', "/");
        let created = roots::create(
            conn,
            NewLibraryRoot {
                name: &name,
                root_path: &root_str,
                volume_id: None,
                mode: RootMode::Managed,
            },
        )?;
        return Ok((created.id, PathBuf::from(created.root_path)));
    }

    let inferred = infer_indexed_root(paths, db_path);
    let inferred_norm = inferred.to_string_lossy().replace('\\', "/");
    if let Some(r) = all.iter().find(|r| {
        r.mode == wanted_mode
            && r.root_path.replace('\\', "/").eq_ignore_ascii_case(&inferred_norm)
    }) {
        return Ok((r.id.clone(), PathBuf::from(&r.root_path)));
    }

    let name = inferred
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "本地索引目录".to_string());
    let created = roots::create(
        conn,
        NewLibraryRoot {
            name: &name,
            root_path: &inferred_norm,
            volume_id: None,
            mode: RootMode::Indexed,
        },
    )?;
    Ok((created.id, PathBuf::from(created.root_path)))
}

fn infer_indexed_root(paths: &[String], db_path: &Path) -> PathBuf {
    if let Some(first) = paths.first() {
        let p = Path::new(first);
        if p.is_dir() {
            return p.to_path_buf();
        }
        if let Some(parent) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
            return parent.to_path_buf();
        }
    }
    db_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}
