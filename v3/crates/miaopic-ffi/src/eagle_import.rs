//! Eagle 索引导入作业（从 `import_ops.rs` 拆出，严守单文件 ≤ 400 行）。

use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use miaopic_core::db::conn::{Db, OpenMode};
use miaopic_core::eagle::{self, ImportOptions as EagleImportOptions};
use miaopic_core::import::types::ProgressSink;
use serde::Serialize;

use crate::clipboard_import::guard_writable;
use crate::error::{ffi_catch_unwind, MiaoFfiErrorCode, MiaoFfiResult};
use crate::import_ops::{FfiProgressSink, SendPtr, TaskGuard};
use crate::library::{json_ok, opt_cstr, req_cstr};
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::{MiaoEngineHandle, MiaoFfiEventCallback};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EagleImportResultDto {
    task_id: String,
    root_id: String,
    folders_created: usize,
    assets_created: usize,
    assets_skipped_deleted: usize,
    assets_skipped_invalid: usize,
    colors_created: usize,
    orphan_assets: usize,
    cancelled: bool,
    elapsed_ms: u64,
}

/// 异步导入 Eagle 素材库（索引模式，支持 100ms 进度与取消保留已提交批次）。
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn import_eagle_async_impl(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    eagle_dir: *const c_char,
    display_name: *const c_char,
    include_deleted: bool,
    event_cb: MiaoFfiEventCallback,
    event_user_data: *mut c_void,
    done_cb: MiaoFfiAsyncCallback,
    done_user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        if let Some(ro_err) = guard_writable() {
            return ro_err;
        }
        if handle.is_null() {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "engine handle 不能为空");
        }
        let Some(done) = done_cb else {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "done_cb 不能为空");
        };
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(e) => return e,
        };
        let dir = match req_cstr(eagle_dir, "eagle_dir") {
            Ok(v) => PathBuf::from(v),
            Err(e) => return e,
        };
        let name_opt = match opt_cstr(display_name, "display_name") {
            Ok(v) => v,
            Err(e) => return e,
        };

        let engine = &*handle;
        let registry = engine.import_tasks();
        let (task_id, cancel_token) = registry.register();
        let task_id_ret = task_id.clone();
        let shutting_down = engine.shutting_down_flag();
        let ev_ud = SendPtr::new(event_user_data);
        let done_ud = SendPtr::new(done_user_data);

        let spawn_res = engine.spawn_blocking_task(move || {
            let _guard = TaskGuard::new(registry, task_id.clone());
            let sink = FfiProgressSink::new(event_cb, ev_ud, Arc::clone(&shutting_down));
            let res = ffi_catch_unwind(|| {
                run_eagle_import_job(
                    &db,
                    &dir,
                    name_opt,
                    include_deleted,
                    &task_id,
                    cancel_token,
                    &sink,
                )
            });
            if !shutting_down.load(Ordering::SeqCst) {
                done(request_id, res, done_ud.as_ptr());
            } else {
                crate::error::free_ffi_result(res);
            }
        });

        match spawn_res {
            Ok(()) => json_ok(&serde_json::json!({ "taskId": task_id_ret })),
            Err(e) => {
                engine.import_tasks().finish(&task_id_ret);
                e
            }
        }
    })
}

fn run_eagle_import_job(
    db_path: &Path,
    eagle_dir: &Path,
    display_name: Option<String>,
    include_deleted: bool,
    task_id: &str,
    cancel_token: Arc<AtomicBool>,
    sink: &dyn ProgressSink,
) -> MiaoFfiResult {
    let scan = match eagle::scan_library(eagle_dir) {
        Ok(s) => s,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let name = display_name.unwrap_or_else(|| {
        eagle_dir
            .file_name()
            .map(|n| {
                let s = n.to_string_lossy();
                s.strip_suffix(".library").unwrap_or(&s).to_string()
            })
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Eagle 素材库".to_string())
    });

    let mut opts = EagleImportOptions::new(name);
    opts.include_deleted = include_deleted;

    let mut db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = eagle::import_library_with_progress(
        db.conn_mut(),
        &scan,
        &opts,
        Some(cancel_token),
        sink,
        task_id,
    );
    let _ = db.close();

    match res {
        Ok(o) => json_ok(&EagleImportResultDto {
            task_id: task_id.to_string(),
            root_id: o.root_id,
            folders_created: o.folders_created,
            assets_created: o.assets_created,
            assets_skipped_deleted: o.assets_skipped_deleted,
            assets_skipped_invalid: o.assets_skipped_invalid,
            colors_created: o.colors_created,
            orphan_assets: o.orphan_assets,
            cancelled: o.cancelled,
            elapsed_ms: o.elapsed_ms as u64,
        }),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}
