//! 通用文件/文件夹双模式批量导入、100ms 节流进度与取消 FFI 桥接（Step 1.2）。

use std::ffi::{c_char, c_void, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use miaopic_core::db::pool;
use miaopic_core::import::types::{DuplicatePolicy, ImportProgress, ProgressSink};
use miaopic_core::import::{
    ensure_images_dir, plan_import, run_import_fast_pooled, run_import_pooled, ImportMode,
    ImportOptions, TaskRegistry,
};
use serde::{Deserialize, Serialize};

use crate::clipboard_import::resolve_or_create_root;
use crate::error::{ffi_catch_unwind, MiaoFfiErrorCode, MiaoFfiResult};
pub(crate) use crate::ffi_util::SendPtr;
use crate::library::{json_ok, req_cstr};
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::{MiaoEngineHandle, MiaoFfiEventCallback};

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
    created: usize,
    failed: usize,
    duplicates: usize,
    folders_ready: bool,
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
            created: p.created,
            failed: p.failed,
            duplicates: p.duplicates,
            folders_ready: p.folders_ready,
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
    resolved_asset_ids: Vec<String>,
    resolved_assets: Vec<miaopic_core::db::asset_detail::ResolvedAssetMeta>,
    errors: Vec<String>,
}

fn query_resolved_import_assets(
    db_path: &Path,
    ids: &[String],
) -> Vec<miaopic_core::db::asset_detail::ResolvedAssetMeta> {
    if ids.is_empty() {
        return Vec::new();
    }
    pool::with_ro(db_path, |db| {
        miaopic_core::db::asset_detail::resolve_assets_meta(db.conn(), ids)
    })
    .unwrap_or_default()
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
        let engine = match MiaoEngineHandle::lookup(handle) {
            Ok(e) => e,
            Err(err) => return err,
        };
        let Some(done) = done_cb else {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "done_cb 不能为空");
        };
        let db = match req_cstr(db_path, "db_path") {
            Ok(v) => PathBuf::from(v),
            Err(e) => return e,
        };
        if let Some(ro_err) = crate::clipboard_import::guard_writable_for(&db) {
            return ro_err;
        }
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
    let (plan, precomputed_hashes) =
        match miaopic_core::db::indexed_fs::take_cached_import_precheck(db_path, paths) {
            Some((p, hashes)) => (p, Some(hashes)),
            None => match plan_import(paths) {
                Ok(p) => (p, None),
                Err(err) => return MiaoFfiResult::from_core_error(&err),
            },
        };
    let skipped_in_plan = plan.skipped_total();

    let (root_id, root_path, copy_to_target_folder, is_nas_shared) = match pool::with_rw(db_path, |db| {
        let is_nas = matches!(
            miaopic_core::db::indexed_fs::detect_library_kind(db.conn())?,
            miaopic_core::db::indexed_fs::LibraryKind::NasShared
        );
        if mode == ImportMode::Indexed && requested_root_id.is_none() {
            if let Some(idx_root) =
                miaopic_core::db::indexed_fs::primary_indexed_root(db.conn(), db_path)?
            {
                return Ok((idx_root.id, PathBuf::from(idx_root.root_path), true, is_nas));
            }
            let (rid, rp) = resolve_or_create_root(db, db_path, mode, None, paths)?;
            Ok((rid, rp, false, is_nas))
        } else {
            let (rid, rp) =
                resolve_or_create_root(db, db_path, mode, requested_root_id.as_deref(), paths)?;
            Ok((rid, rp, false, is_nas))
        }
    }) {
        Ok(v) => v,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };

    if mode == ImportMode::Managed {
        if let Err(err) = ensure_images_dir(&root_path) {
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

    // 极小批次本地拖入（≤16 张且总计 ≤16 MiB，非 NAS）保留同步色板/dHash/EXIF 提取，让即时搜色与检查器零等待；
    // 大批量或 NAS 导入统一走快速入库通道（单遍流式拷贝 + 64KB 头探 + 跳过同步解码），由缩略图流水线后台单遍补全。
    const INLINE_ENRICH_MAX_FILES: usize = 16;
    const INLINE_ENRICH_MAX_BYTES: u64 = 16 * 1024 * 1024;
    let total_bytes: u64 = plan.files.iter().map(|f| f.size).sum();
    let use_inline_enrich = !is_nas_shared
        && plan.files.len() <= INLINE_ENRICH_MAX_FILES
        && total_bytes <= INLINE_ENRICH_MAX_BYTES;

    let res = if use_inline_enrich {
        run_import_pooled(db_path, &plan, &opts, Some(cancel_token), sink, task_id)
    } else {
        run_import_fast_pooled(
            db_path,
            &plan,
            &opts,
            precomputed_hashes.as_ref(),
            Some(cancel_token),
            sink,
            task_id,
        )
    };

    match res {
        Ok(o) => {
            let resolved_assets = query_resolved_import_assets(db_path, &o.resolved_asset_ids);
            json_ok(&BatchImportResultDto {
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
                resolved_asset_ids: o.resolved_asset_ids,
                resolved_assets,
                errors: o
                    .errors
                    .into_iter()
                    .map(|e| format!("{}: {}", e.file_name, e.reason))
                    .collect(),
            })
        }
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

/// 取消指定导入任务（幂等，返回 `{ taskId, cancelled }`）。
pub(crate) unsafe fn cancel_import_impl(
    handle: *const MiaoEngineHandle,
    task_id: *const c_char,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let engine = match MiaoEngineHandle::lookup(handle) {
            Ok(e) => e,
            Err(err) => return err,
        };
        let tid = match req_cstr(task_id, "task_id") {
            Ok(v) => v,
            Err(e) => return e,
        };
        let cancelled = engine.import_tasks().cancel(&tid);
        json_ok(&serde_json::json!({ "taskId": tid, "cancelled": cancelled }))
    })
}
