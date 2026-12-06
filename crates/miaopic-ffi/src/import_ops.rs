//! 通用文件/文件夹双模式批量导入、100ms 节流进度与取消 FFI 桥接（Step 1.2）。

use std::ffi::{c_char, c_void, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use miaopic_core::db::conn::{Db, OpenMode};
use miaopic_core::import::types::{DuplicatePolicy, ImportProgress, ProgressSink};
use miaopic_core::import::{
    ensure_images_dir, plan_import, run_import, ImportMode, ImportOptions, TaskRegistry,
};
use serde::{Deserialize, Serialize};

use crate::clipboard_import::{guard_writable, resolve_or_create_root};
use crate::error::{ffi_catch_unwind, MiaoFfiErrorCode, MiaoFfiResult};
use crate::library::{json_ok, req_cstr};
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::{MiaoEngineHandle, MiaoFfiEventCallback};

pub(crate) struct SendPtr(*mut c_void);
unsafe impl Send for SendPtr {}
unsafe impl Sync for SendPtr {}

impl SendPtr {
    pub(crate) fn new(p: *mut c_void) -> Self {
        Self(p)
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

pub(crate) struct TaskGuard {
    registry: Arc<TaskRegistry>,
    task_id: String,
}

impl TaskGuard {
    pub(crate) fn new(registry: Arc<TaskRegistry>, task_id: String) -> Self {
        Self { registry, task_id }
    }
}

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.registry.finish(&self.task_id);
    }
}

pub(crate) struct FfiProgressSink {
    event_cb: MiaoFfiEventCallback,
    user_data: SendPtr,
    shutting_down: Arc<AtomicBool>,
}

impl FfiProgressSink {
    pub(crate) fn new(
        event_cb: MiaoFfiEventCallback,
        user_data: SendPtr,
        shutting_down: Arc<AtomicBool>,
    ) -> Self {
        Self {
            event_cb,
            user_data,
            shutting_down,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportProgressDto<'a> {
    task_id: &'a str,
    total: usize,
    done: usize,
    failed: usize,
    duplicates: usize,
    current_file: &'a str,
    status: &'a str,
    errors: &'a [String],
}

impl ProgressSink for FfiProgressSink {
    fn emit(&self, p: &ImportProgress) {
        if self.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let Some(cb) = self.event_cb else {
            return;
        };
        let dto = ImportProgressDto {
            task_id: &p.task_id,
            total: p.total,
            done: p.done,
            failed: p.failed,
            duplicates: p.duplicates,
            current_file: &p.current_file,
            status: p.status.as_str(),
            errors: &p.errors,
        };
        if let Ok(json) = serde_json::to_string(&dto) {
            if let (Ok(ev_c), Ok(json_c)) = (CString::new("import:progress"), CString::new(json)) {
                cb(ev_c.as_ptr(), json_c.as_ptr(), self.user_data.as_ptr());
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BatchImportReq {
    paths: Vec<String>,
    #[serde(default = "default_mode")]
    mode: String,
    #[serde(default = "default_dup")]
    duplicate_policy: String,
    #[serde(default)]
    target_folder_id: Option<String>,
    #[serde(default)]
    root_id: Option<String>,
    #[serde(default)]
    preserve_folder_structure: bool,
}

fn default_mode() -> String {
    "managed".to_string()
}

fn default_dup() -> String {
    "skip".to_string()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BatchImportResultDto {
    task_id: String,
    root_id: String,
    mode: String,
    total: usize,
    created: usize,
    failed: usize,
    duplicates: usize,
    skipped_in_plan: usize,
    cancelled: bool,
    elapsed_ms: u64,
    asset_ids: Vec<String>,
    errors: Vec<String>,
}

/// 异步通用文件/文件夹批量导入（托管/索引双模式 + 100ms 进度 + 取消）。
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn import_paths_async_impl(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    request_json: *const c_char,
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
        let raw_req = match req_cstr(request_json, "request_json") {
            Ok(v) => v,
            Err(e) => return e,
        };
        let req: BatchImportReq = match serde_json::from_str(&raw_req) {
            Ok(v) => v,
            Err(e) => {
                return MiaoFfiResult::err(
                    MiaoFfiErrorCode::InvalidArgs,
                    format!("request_json 解析失败: {e}"),
                );
            }
        };
        let mode = match ImportMode::parse(&req.mode) {
            Ok(m) => m,
            Err(err) => return MiaoFfiResult::from_core_error(&err),
        };
        let dup = match DuplicatePolicy::parse(&req.duplicate_policy) {
            Ok(p) => p,
            Err(err) => return MiaoFfiResult::from_core_error(&err),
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
                run_batch_import_job(
                    &db,
                    &req.paths,
                    mode,
                    dup,
                    req.target_folder_id,
                    req.root_id,
                    req.preserve_folder_structure,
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

#[allow(clippy::too_many_arguments)]
fn run_batch_import_job(
    db_path: &Path,
    paths: &[String],
    mode: ImportMode,
    duplicate_policy: DuplicatePolicy,
    target_folder_id: Option<String>,
    requested_root_id: Option<String>,
    preserve_folder_structure: bool,
    task_id: &str,
    cancel_token: Arc<AtomicBool>,
    sink: &dyn ProgressSink,
) -> MiaoFfiResult {
    let plan = match plan_import(paths) {
        Ok(p) => p,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let skipped_in_plan = plan.skipped_total();

    let mut db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };

    let (root_id, root_path, copy_to_target_folder) =
        if mode == ImportMode::Indexed && requested_root_id.is_none() {
            match miaopic_core::db::indexed_fs::primary_indexed_root(db.conn(), db_path) {
                Ok(Some(idx_root)) => (idx_root.id, PathBuf::from(idx_root.root_path), true),
                Ok(None) => {
                    match resolve_or_create_root(&db, db_path, mode, None, paths) {
                        Ok((rid, rp)) => (rid, rp, false),
                        Err(err) => {
                            let _ = db.close();
                            return MiaoFfiResult::from_core_error(&err);
                        }
                    }
                }
                Err(err) => {
                    let _ = db.close();
                    return MiaoFfiResult::from_core_error(&err);
                }
            }
        } else {
            match resolve_or_create_root(&db, db_path, mode, requested_root_id.as_deref(), paths) {
                Ok((rid, rp)) => (rid, rp, false),
                Err(err) => {
                    let _ = db.close();
                    return MiaoFfiResult::from_core_error(&err);
                }
            }
        };

    if mode == ImportMode::Managed {
        if let Err(err) = ensure_images_dir(&root_path) {
            let _ = db.close();
            return MiaoFfiResult::from_core_error(&err);
        }
    }

    let opts = ImportOptions {
        root_path,
        root_id: root_id.clone(),
        mode,
        duplicate_policy,
        target_folder_id: target_folder_id.filter(|s| !s.is_empty()),
        preserve_folder_structure,
        copy_to_target_folder,
    };

    let res = run_import(db.conn_mut(), &plan, &opts, Some(cancel_token), sink, task_id);
    let _ = db.close();

    match res {
        Ok(o) => json_ok(&BatchImportResultDto {
            task_id: task_id.to_string(),
            root_id,
            mode: mode.as_str().to_string(),
            total: o.total,
            created: o.created,
            failed: o.failed,
            duplicates: o.duplicates,
            skipped_in_plan,
            cancelled: o.cancelled,
            elapsed_ms: o.elapsed_ms as u64,
            asset_ids: o.asset_ids,
            errors: o
                .errors
                .into_iter()
                .map(|e| format!("{}: {}", e.file_name, e.reason))
                .collect(),
        }),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

/// 取消指定导入任务（幂等，返回 `{ taskId, cancelled }`）。
pub(crate) unsafe fn cancel_import_impl(
    handle: *const MiaoEngineHandle,
    task_id: *const c_char,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        if handle.is_null() {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "engine handle 不能为空");
        }
        let tid = match req_cstr(task_id, "task_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        let cancelled = (&*handle).import_tasks().cancel(&tid);
        json_ok(&serde_json::json!({ "taskId": tid, "cancelled": cancelled }))
    })
}
