//! FFI 错误码、结果结构与 panic 防火墙。
//!
//! 任何 `extern "C"` 导出函数都必须经过 [`ffi_catch_unwind`] 包装，
//! 严禁 Rust panic 越过 C ABI 边界触发未定义行为。

use std::ffi::{c_char, CString};
use std::panic::{self, AssertUnwindSafe};
use std::ptr;

use miaopic_core::error::{
    MiaoError, ERR_ASSET_NOT_FOUND, ERR_CANCELLED, ERR_DB_LOCKED, ERR_DB_MIGRATION,
    ERR_DECODE_FAILED, ERR_INVALID_ARGS, ERR_IO_PERMISSION, ERR_PLUGIN_DENIED, ERR_PLUGIN_TIMEOUT,
    ERR_QUERY_SYNTAX, ERR_UNKNOWN, ERR_UNSUPPORTED_FORMAT, ERR_VOLUME_OFFLINE,
};

/// 稳定 FFI 错误码枚举，与 `miaopic-core::error` 的 13 个错误码一一对应。
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MiaoFfiErrorCode {
    Ok = 0,
    Unknown = 1,
    InvalidArgs = 2,
    DbLocked = 3,
    DbMigration = 4,
    VolumeOffline = 5,
    AssetNotFound = 6,
    UnsupportedFormat = 7,
    DecodeFailed = 8,
    QuerySyntax = 9,
    IoPermission = 10,
    Cancelled = 11,
    PluginTimeout = 12,
    PluginDenied = 13,
}

impl MiaoFfiErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            MiaoFfiErrorCode::Ok => "OK",
            MiaoFfiErrorCode::Unknown => ERR_UNKNOWN,
            MiaoFfiErrorCode::InvalidArgs => ERR_INVALID_ARGS,
            MiaoFfiErrorCode::DbLocked => ERR_DB_LOCKED,
            MiaoFfiErrorCode::DbMigration => ERR_DB_MIGRATION,
            MiaoFfiErrorCode::VolumeOffline => ERR_VOLUME_OFFLINE,
            MiaoFfiErrorCode::AssetNotFound => ERR_ASSET_NOT_FOUND,
            MiaoFfiErrorCode::UnsupportedFormat => ERR_UNSUPPORTED_FORMAT,
            MiaoFfiErrorCode::DecodeFailed => ERR_DECODE_FAILED,
            MiaoFfiErrorCode::QuerySyntax => ERR_QUERY_SYNTAX,
            MiaoFfiErrorCode::IoPermission => ERR_IO_PERMISSION,
            MiaoFfiErrorCode::Cancelled => ERR_CANCELLED,
            MiaoFfiErrorCode::PluginTimeout => ERR_PLUGIN_TIMEOUT,
            MiaoFfiErrorCode::PluginDenied => ERR_PLUGIN_DENIED,
        }
    }

    /// 返回静态只读 C 字符串指针（零堆分配），由 [`free_ffi_result`] 按指针恒等识别并跳过释放。
    pub fn as_static_c_ptr(self) -> *mut c_char {
        let bytes: &'static [u8] = match self {
            MiaoFfiErrorCode::Ok => b"OK\0",
            MiaoFfiErrorCode::Unknown => b"ERR_UNKNOWN\0",
            MiaoFfiErrorCode::InvalidArgs => b"ERR_INVALID_ARGS\0",
            MiaoFfiErrorCode::DbLocked => b"ERR_DB_LOCKED\0",
            MiaoFfiErrorCode::DbMigration => b"ERR_DB_MIGRATION\0",
            MiaoFfiErrorCode::VolumeOffline => b"ERR_VOLUME_OFFLINE\0",
            MiaoFfiErrorCode::AssetNotFound => b"ERR_ASSET_NOT_FOUND\0",
            MiaoFfiErrorCode::UnsupportedFormat => b"ERR_UNSUPPORTED_FORMAT\0",
            MiaoFfiErrorCode::DecodeFailed => b"ERR_DECODE_FAILED\0",
            MiaoFfiErrorCode::QuerySyntax => b"ERR_QUERY_SYNTAX\0",
            MiaoFfiErrorCode::IoPermission => b"ERR_IO_PERMISSION\0",
            MiaoFfiErrorCode::Cancelled => b"ERR_CANCELLED\0",
            MiaoFfiErrorCode::PluginTimeout => b"ERR_PLUGIN_TIMEOUT\0",
            MiaoFfiErrorCode::PluginDenied => b"ERR_PLUGIN_DENIED\0",
        };
        bytes.as_ptr() as *mut c_char
    }
}

impl From<&MiaoError> for MiaoFfiErrorCode {
    fn from(err: &MiaoError) -> Self {
        match err {
            MiaoError::InvalidArgs(_) => MiaoFfiErrorCode::InvalidArgs,
            MiaoError::DbLocked(_) => MiaoFfiErrorCode::DbLocked,
            MiaoError::DbMigration(_) => MiaoFfiErrorCode::DbMigration,
            MiaoError::VolumeOffline(_) => MiaoFfiErrorCode::VolumeOffline,
            MiaoError::AssetNotFound(_) => MiaoFfiErrorCode::AssetNotFound,
            MiaoError::UnsupportedFormat(_) => MiaoFfiErrorCode::UnsupportedFormat,
            MiaoError::DecodeFailed(_) => MiaoFfiErrorCode::DecodeFailed,
            MiaoError::QuerySyntax(_) => MiaoFfiErrorCode::QuerySyntax,
            MiaoError::IoPermission(_) => MiaoFfiErrorCode::IoPermission,
            MiaoError::Cancelled(_) => MiaoFfiErrorCode::Cancelled,
            MiaoError::PluginTimeout(_) => MiaoFfiErrorCode::PluginTimeout,
            MiaoError::PluginDenied(_) => MiaoFfiErrorCode::PluginDenied,
            MiaoError::Unknown(_) => MiaoFfiErrorCode::Unknown,
        }
    }
}

/// 跨 FFI 边界的统一结果结构。
///
/// 调用方（C++）使用完毕后必须调用 `miaopic_ffi_result_free` 释放堆分配字符串。
#[repr(C)]
pub struct MiaoFfiResult {
    pub code: MiaoFfiErrorCode,
    pub code_str: *mut c_char,
    pub message: *mut c_char,
    pub payload_json: *mut c_char,
}

impl MiaoFfiResult {
    pub fn ok() -> Self {
        Self {
            code: MiaoFfiErrorCode::Ok,
            code_str: MiaoFfiErrorCode::Ok.as_static_c_ptr(),
            message: ptr::null_mut(),
            payload_json: ptr::null_mut(),
        }
    }

    pub fn ok_json(json: String) -> Self {
        Self {
            code: MiaoFfiErrorCode::Ok,
            code_str: MiaoFfiErrorCode::Ok.as_static_c_ptr(),
            message: ptr::null_mut(),
            payload_json: into_c_string_owned(json),
        }
    }

    pub fn err(code: MiaoFfiErrorCode, message: impl AsRef<str>) -> Self {
        Self {
            code,
            code_str: code.as_static_c_ptr(),
            message: into_c_string(message.as_ref()),
            payload_json: ptr::null_mut(),
        }
    }

    pub fn err_with_payload(
        code: MiaoFfiErrorCode,
        message: impl AsRef<str>,
        payload_json: String,
    ) -> Self {
        Self {
            code,
            code_str: code.as_static_c_ptr(),
            message: into_c_string(message.as_ref()),
            payload_json: into_c_string_owned(payload_json),
        }
    }

    pub fn from_core_error(err: &MiaoError) -> Self {
        Self::err(MiaoFfiErrorCode::from(err), err.to_string())
    }
}

/// 零拷贝消费已有 `String` 转为 NUL 结尾 C 字符串：直接复用原堆缓冲，避免 4–8MB 快照 JSON 整块 memcpy。
pub fn into_c_string_owned(s: String) -> *mut c_char {
    match CString::new(s.into_bytes()) {
        Ok(cs) => cs.into_raw(),
        Err(nul_err) => {
            let bytes = nul_err.into_vec();
            let lossy = String::from_utf8_lossy(&bytes).replace('\0', "\\0");
            CString::new(lossy.into_bytes())
                .expect("已清理 NUL 字节后不应失败")
                .into_raw()
        }
    }
}

/// 将字符串转换为堆分配 NUL 结尾 C 字符串；若内部含 NUL 字节则替换为安全占位。
pub fn into_c_string(s: &str) -> *mut c_char {
    match CString::new(s) {
        Ok(cs) => cs.into_raw(),
        Err(_) => {
            let sanitized = s.replace('\0', "\\0");
            CString::new(sanitized.into_bytes())
                .expect("已清理 NUL 字节后不应失败")
                .into_raw()
        }
    }
}

/// 释放 `MiaoFfiResult` 内由 Rust 分配的全部字符串指针。
///
/// # Safety
/// 每个非空堆指针必须来源于本动态库 `CString::into_raw()`，静态 `code_str` 自动跳过释放。
pub unsafe fn free_ffi_result(result: MiaoFfiResult) {
    if !result.code_str.is_null() && result.code_str != result.code.as_static_c_ptr() {
        drop(CString::from_raw(result.code_str));
    }
    if !result.message.is_null() {
        drop(CString::from_raw(result.message));
    }
    if !result.payload_json.is_null() {
        drop(CString::from_raw(result.payload_json));
    }
}

/// FFI 入口统一 panic 捕获包装器。
pub fn ffi_catch_unwind<F>(f: F) -> MiaoFfiResult
where
    F: FnOnce() -> MiaoFfiResult,
{
    match panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(res) => res,
        Err(payload) => {
            let detail = if let Some(s) = payload.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "Rust FFI 发生未知 panic".to_string()
            };
            MiaoFfiResult::err(MiaoFfiErrorCode::Unknown, format!("panic: {detail}"))
        }
    }
}
