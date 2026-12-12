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
    ffi_catch_unwind(|| {
        if png_ptr.is_null() || png_len == 0 {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "剪贴板图像字节不能为空");
        }
        if png_len > MAX_CLIPBOARD_PNG_BYTES {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("剪贴板图像过大：{png_len} 字节（上限 {MAX_CLIPBOARD_PNG_BYTES}）"),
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
        let bytes = std::slice::from_raw_parts(png_ptr, png_len).to_vec();

        dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            import_clipboard_bytes_sync(&db, &bytes, fname, folder)
        })
    })
}

pub(crate) fn import_clipboard_bytes_sync(
    db_path: &Path,
    bytes: &[u8],
    file_name: Option<String>,
    target_folder_id: Option<String>,
) -> MiaoFfiResult {
    let res = pool::with_rw(db_path, |db| {
        let (root_id, root_path, is_indexed_lib) =
            if let Some(idx_root) =
                miaopic_core::db::indexed_fs::primary_indexed_root(db.conn(), db_path)?
            {
                (idx_root.id, PathBuf::from(idx_root.root_path), true)
            } else {
                let (rid, rp) = resolve_or_create_root(db, db_path, ImportMode::Managed, None, &[])?;
                (rid, rp, false)
            };
        let out = miaopic_core::import::clipboard::import_clipboard_bytes_with_mode(
            db.conn(),
            &root_id,
            &root_path,
            bytes,
            file_name.as_deref(),
            target_folder_id.as_deref(),
            is_indexed_lib,
        )?;
        let detail = miaopic_core::db::asset_detail::asset_detail(db.conn(), &out.asset_id).ok().flatten();
        let (abs_path, file_hash) = detail
            .map(|d| (d.abs_path, d.file_hash))
            .unwrap_or_default();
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
        Ok(dto) => json_ok(&dto),
        Err(err) => MiaoFfiResult::from_core_error(&err),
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
