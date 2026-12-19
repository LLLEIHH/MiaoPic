//! `miaopic-ffi` 共享 FFI 边界原语：统一 `catch_unwind`、`?` 参数解析、异步池派发、读写事务 JSON 封装与离线卷探测。

use std::ffi::{c_char, c_void, CStr};
use std::path::{Component, Path, PathBuf};

use miaopic_core::db::conn::Db;
use miaopic_core::db::pool;
use miaopic_core::error::{MiaoError, MiaoResult};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::clipboard_import::guard_writable_for;
use crate::error::{ffi_catch_unwind, MiaoFfiErrorCode, MiaoFfiResult};
use crate::library_api::dispatch_blocking_async;
use crate::ping::MiaoFfiAsyncCallback;
use crate::runtime::MiaoEngineHandle;

/// 跨线程传递 C++ 不透明 `user_data` 句柄的轻量封装（统一消除 FFI 各模块重复定义）。
#[derive(Clone, Copy)]
pub(crate) struct SendPtr(pub(crate) *mut c_void);
unsafe impl Send for SendPtr {}
unsafe impl Sync for SendPtr {}

impl SendPtr {
    #[inline]
    pub(crate) fn new(p: *mut c_void) -> Self {
        Self(p)
    }

    #[inline]
    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

#[inline]
pub(crate) fn ffi_try(f: impl FnOnce() -> Result<MiaoFfiResult, MiaoFfiResult>) -> MiaoFfiResult {
    ffi_catch_unwind(|| match f() {
        Ok(r) | Err(r) => r,
    })
}

pub(crate) unsafe fn req_cstr(ptr: *const c_char, name: &str) -> Result<String, MiaoFfiResult> {
    if ptr.is_null() {
        return Err(MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("{name} 不能为空")));
    }
    let s = CStr::from_ptr(ptr).to_str().map_err(|_| {
        MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("{name} 不是合法 UTF-8"))
    })?;
    if s.trim().is_empty() {
        return Err(MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("{name} 不能为空字符串")));
    }
    Ok(s.to_string())
}

pub(crate) unsafe fn req_path(ptr: *const c_char, name: &str) -> Result<PathBuf, MiaoFfiResult> {
    req_cstr(ptr, name).map(PathBuf::from)
}

pub(crate) unsafe fn opt_cstr(
    ptr: *const c_char,
    name: &str,
) -> Result<Option<String>, MiaoFfiResult> {
    if ptr.is_null() {
        return Ok(None);
    }
    let s = CStr::from_ptr(ptr).to_str().map_err(|_| {
        MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("{name} 不是合法 UTF-8"))
    })?;
    if s.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(s.to_string()))
}

pub(crate) unsafe fn opt_path(
    ptr: *const c_char,
    name: &str,
) -> Result<Option<PathBuf>, MiaoFfiResult> {
    opt_cstr(ptr, name).map(|o| o.map(PathBuf::from))
}

pub(crate) fn parse_req<T: DeserializeOwned>(json: &str, label: &str) -> Result<T, MiaoFfiResult> {
    serde_json::from_str(json)
        .map_err(|e| MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("{label} 解析失败: {e}")))
}

pub(crate) fn parse_opt_req<T: DeserializeOwned + Default>(
    json: &str,
    label: &str,
) -> Result<T, MiaoFfiResult> {
    if json.trim().is_empty() {
        Ok(T::default())
    } else {
        parse_req(json, label)
    }
}

pub(crate) fn json_ok<T: Serialize>(value: &T) -> MiaoFfiResult {
    match serde_json::to_string(value) {
        Ok(json) => MiaoFfiResult::ok_json(json),
        Err(e) => MiaoFfiResult::err(MiaoFfiErrorCode::Unknown, format!("JSON 序列化失败: {e}")),
    }
}

pub(crate) fn core_result_json<T: Serialize>(res: MiaoResult<T>) -> MiaoFfiResult {
    match res {
        Ok(v) => json_ok(&v),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn ro_json_op<T: Serialize>(
    db_path: &Path,
    f: impl FnOnce(&Db) -> MiaoResult<T>,
) -> MiaoFfiResult {
    core_result_json(pool::with_ro(db_path, f))
}

pub(crate) fn rw_json_op<T: Serialize>(
    db_path: &Path,
    f: impl FnOnce(&mut Db) -> MiaoResult<T>,
) -> MiaoFfiResult {
    if let Some(ro) = guard_writable_for(db_path) {
        return ro;
    }
    core_result_json(pool::with_rw(db_path, f))
}

pub(crate) unsafe fn dispatch_db<F>(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
    work: F,
) -> MiaoFfiResult
where
    F: FnOnce(&Path) -> MiaoFfiResult + Send + 'static,
{
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || work(&db)))
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn dispatch_db_str<F>(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    arg: *const c_char,
    arg_name: &str,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
    work: F,
) -> MiaoFfiResult
where
    F: FnOnce(&Path, &str) -> MiaoFfiResult + Send + 'static,
{
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let val = req_cstr(arg, arg_name)?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            work(&db, &val)
        }))
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn dispatch_db_2str<F>(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    a: *const c_char,
    a_name: &str,
    b: *const c_char,
    b_name: &str,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
    work: F,
) -> MiaoFfiResult
where
    F: FnOnce(&Path, &str, &str) -> MiaoFfiResult + Send + 'static,
{
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let av = req_cstr(a, a_name)?;
        let bv = req_cstr(b, b_name)?;
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            work(&db, &av, &bv)
        }))
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn dispatch_db_cache_req<F>(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    db_path: *const c_char,
    cache_root: *const c_char,
    request_json: *const c_char,
    req_optional: bool,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
    work: F,
) -> MiaoFfiResult
where
    F: FnOnce(&Path, &Path, &str) -> MiaoFfiResult + Send + 'static,
{
    ffi_try(|| {
        let db = req_path(db_path, "db_path")?;
        let cache = req_path(cache_root, "cache_root")?;
        let req = if req_optional {
            opt_cstr(request_json, "request_json")?.unwrap_or_default()
        } else {
            req_cstr(request_json, "request_json")?
        };
        Ok(dispatch_blocking_async(handle, request_id, callback, user_data, move || {
            work(&db, &cache, &req)
        }))
    })
}

/// 若路径指向不存在的盘符/卷根目录，返回 `ERR_VOLUME_OFFLINE` 而非普通缺失错误。
pub(crate) fn check_volume_offline(path: &Path) -> Option<MiaoError> {
    if path.exists() {
        return None;
    }
    let mut prefix_root = PathBuf::new();
    let mut has_prefix = false;
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => {
                prefix_root.push(p.as_os_str());
                has_prefix = true;
            }
            Component::RootDir => {
                prefix_root.push(comp.as_os_str());
                break;
            }
            _ => break,
        }
    }
    if has_prefix && !prefix_root.exists() {
        return Some(MiaoError::VolumeOffline(format!(
            "磁盘卷不可达：{}",
            prefix_root.display()
        )));
    }
    None
}
