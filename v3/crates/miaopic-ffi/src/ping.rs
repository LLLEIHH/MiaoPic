//! 异步心跳（`ping_engine`）FFI 桥接，用于验证 Rust Tokio -> C++ GUI 线程的完整异步链路。

use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::Ordering;

use serde::Serialize;

use crate::error::{ffi_catch_unwind, MiaoFfiErrorCode, MiaoFfiResult};
use crate::runtime::MiaoEngineHandle;

/// 异步任务完成回调类型（将在 Tokio 工作线程上触发）。
///
/// 回调接收 `result` 的所有权，必须在处理完毕后调用 `miaopic_ffi_result_free(result)`。
/// 内嵌 `Option` 使 `cbindgen` 直接输出标准可空 C 函数指针。
pub type MiaoFfiAsyncCallback =
    Option<extern "C" fn(request_id: u64, result: MiaoFfiResult, user_data: *mut c_void)>;

/// 用于跨越 `tokio::spawn` 边界传递 C++ 上下文指针的安全包装。
///
/// 安全性由 `MiaoEngineHandle::shutdown` 保证：在 `user_data` 释放前必须先销毁引擎句柄。
struct SendUserData(*mut c_void);
unsafe impl Send for SendUserData {}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PingPayload {
    engine: String,
    version: String,
    waited_ms: f64,
    runtime: String,
    pid: i64,
    echo: String,
}

/// 异步心跳内部执行逻辑（已做参数校验）。
///
/// # Safety
/// - `handle` 若非空，必须指向有效的 [`MiaoEngineHandle`]；
/// - `message` 若非空，必须指向合法的 NUL 结尾 UTF-8 字符串；
/// - `user_data` 必须在引擎销毁前保持有效。
pub(crate) unsafe fn dispatch_ping_async(
    handle: *const MiaoEngineHandle,
    request_id: u64,
    message: *const c_char,
    wait_ms: u32,
    callback: MiaoFfiAsyncCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    if handle.is_null() {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "engine handle 不能为空");
    }
    let Some(cb) = callback else {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "callback 不能为空");
    };

    let msg = if message.is_null() {
        String::new()
    } else {
        match CStr::from_ptr(message).to_str() {
            Ok(s) => s.to_string(),
            Err(_) => {
                return MiaoFfiResult::err(
                    MiaoFfiErrorCode::InvalidArgs,
                    "message 不是合法的 UTF-8 字符串",
                );
            }
        }
    };

    let engine = &*handle;
    let ud = SendUserData(user_data);

    match engine.spawn_cancellable(move |shutting_down, notify| async move {
        let user_ptr = ud;
        let ping_res = tokio::select! {
            biased;
            _ = notify.notified() => return,
            res = miaopic_core::ping_engine(msg, Some(wait_ms)) => res,
        };

        if shutting_down.load(Ordering::SeqCst) {
            return;
        }

        let ffi_result = ffi_catch_unwind(|| match ping_res {
            Ok(r) => {
                let payload = PingPayload {
                    engine: r.engine,
                    version: r.version,
                    waited_ms: r.waited_ms,
                    runtime: r.runtime,
                    pid: r.pid,
                    echo: r.echo,
                };
                match serde_json::to_string(&payload) {
                    Ok(json) => MiaoFfiResult::ok_json(json),
                    Err(e) => MiaoFfiResult::err(
                        MiaoFfiErrorCode::Unknown,
                        format!("序列化 ping 结果失败: {e}"),
                    ),
                }
            }
            Err(err) => MiaoFfiResult::from_core_error(&err),
        });

        if !shutting_down.load(Ordering::SeqCst) {
            cb(request_id, ffi_result, user_ptr.0);
        } else {
            crate::error::free_ffi_result(ffi_result);
        }
    }) {
        Ok(()) => MiaoFfiResult::ok(),
        Err(err_res) => err_res,
    }
}
