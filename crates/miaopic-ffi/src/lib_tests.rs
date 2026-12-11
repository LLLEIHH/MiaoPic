use super::*;
use std::ffi::{CStr, CString};
use std::ptr;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

struct CallbackCapture {
    request_id: u64,
    code: MiaoFfiErrorCode,
    code_str: String,
    message: String,
    payload_json: String,
}

extern "C" fn test_callback(
    request_id: u64,
    result: MiaoFfiResult,
    user_data: *mut c_void,
) {
    unsafe {
        let tx = &*(user_data as *const Sender<CallbackCapture>);
        let read_opt = |p: *mut c_char| {
            if p.is_null() {
                String::new()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        };
        let capture = CallbackCapture {
            request_id,
            code: result.code,
            code_str: read_opt(result.code_str),
            message: read_opt(result.message),
            payload_json: read_opt(result.payload_json),
        };
        miaopic_ffi_result_free(result);
        let _ = tx.send(capture);
    }
}

#[test]
fn create_ping_and_destroy_succeeds() {
    unsafe {
        let mut handle: *mut MiaoEngineHandle = ptr::null_mut();
        let create_res = miaopic_engine_create(&mut handle);
        assert_eq!(create_res.code, MiaoFfiErrorCode::Ok);
        assert!(!handle.is_null());
        miaopic_ffi_result_free(create_res);

        let (tx, rx) = mpsc::channel::<CallbackCapture>();
        let tx_ptr = (&tx as *const Sender<CallbackCapture>) as *mut c_void;
        let msg = CString::new("hello-ffi").unwrap();

        let submit_res = miaopic_engine_ping_async(
            handle,
            42,
            msg.as_ptr(),
            50,
            Some(test_callback),
            tx_ptr,
        );
        assert_eq!(submit_res.code, MiaoFfiErrorCode::Ok);
        miaopic_ffi_result_free(submit_res);

        let cap = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("应在超时内收到异步心跳回调");
        assert_eq!(cap.request_id, 42);
        assert_eq!(cap.code, MiaoFfiErrorCode::Ok);
        assert_eq!(cap.code_str, "OK");

        let parsed: serde_json::Value =
            serde_json::from_str(&cap.payload_json).expect("应返回合法 JSON");
        assert_eq!(parsed["engine"], "miaopic-core");
        assert_eq!(parsed["runtime"], "tokio");
        assert_eq!(parsed["echo"], "hello-ffi");
        assert!(parsed["waitedMs"].as_f64().unwrap_or(0.0) >= 45.0);
        assert!(parsed["pid"].as_i64().unwrap_or(0) > 0);

        let destroy_res = miaopic_engine_destroy(handle);
        assert_eq!(destroy_res.code, MiaoFfiErrorCode::Ok);
        miaopic_ffi_result_free(destroy_res);
    }
}

#[test]
fn async_error_propagates_stable_code() {
    unsafe {
        let mut handle: *mut MiaoEngineHandle = ptr::null_mut();
        let create_res = miaopic_engine_create(&mut handle);
        assert_eq!(create_res.code, MiaoFfiErrorCode::Ok);
        miaopic_ffi_result_free(create_res);

        let (tx, rx) = mpsc::channel::<CallbackCapture>();
        let tx_ptr = (&tx as *const Sender<CallbackCapture>) as *mut c_void;
        let msg = CString::new("too-long").unwrap();

        let submit_res = miaopic_engine_ping_async(
            handle,
            7,
            msg.as_ptr(),
            10_001,
            Some(test_callback),
            tx_ptr,
        );
        assert_eq!(submit_res.code, MiaoFfiErrorCode::Ok);
        miaopic_ffi_result_free(submit_res);

        let cap = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("应收到异步错误回调");
        assert_eq!(cap.request_id, 7);
        assert_eq!(cap.code, MiaoFfiErrorCode::InvalidArgs);
        assert_eq!(cap.code_str, "ERR_INVALID_ARGS");
        assert!(!cap.message.is_empty());

        let destroy_res = miaopic_engine_destroy(handle);
        assert_eq!(destroy_res.code, MiaoFfiErrorCode::Ok);
        miaopic_ffi_result_free(destroy_res);
    }
}

#[test]
fn destroy_cancels_inflight_ping_promptly() {
    unsafe {
        let mut handle: *mut MiaoEngineHandle = ptr::null_mut();
        let create_res = miaopic_engine_create(&mut handle);
        assert_eq!(create_res.code, MiaoFfiErrorCode::Ok);
        miaopic_ffi_result_free(create_res);

        let (tx, _rx) = mpsc::channel::<CallbackCapture>();
        let tx_ptr = (&tx as *const Sender<CallbackCapture>) as *mut c_void;
        let msg = CString::new("slow").unwrap();

        let submit_res = miaopic_engine_ping_async(
            handle,
            99,
            msg.as_ptr(),
            8_000,
            Some(test_callback),
            tx_ptr,
        );
        assert_eq!(submit_res.code, MiaoFfiErrorCode::Ok);
        miaopic_ffi_result_free(submit_res);

        let started = Instant::now();
        let destroy_res = miaopic_engine_destroy(handle);
        assert_eq!(destroy_res.code, MiaoFfiErrorCode::Ok);
        miaopic_ffi_result_free(destroy_res);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "销毁句柄应立即取消在途睡眠，而非等待 8 秒"
        );
    }
}

#[test]
fn null_args_and_panic_firewall_are_safe() {
    unsafe {
        let res = miaopic_engine_create(ptr::null_mut());
        assert_eq!(res.code, MiaoFfiErrorCode::InvalidArgs);
        miaopic_ffi_result_free(res);

        let res2 = miaopic_engine_ping_async(ptr::null(), 1, ptr::null(), 0, None, ptr::null_mut());
        assert_eq!(res2.code, MiaoFfiErrorCode::InvalidArgs);
        miaopic_ffi_result_free(res2);

        let panic_res = error::ffi_catch_unwind(|| {
            panic!("模拟内部故障");
        });
        assert_eq!(panic_res.code, MiaoFfiErrorCode::Unknown);
        let msg = CStr::from_ptr(panic_res.message).to_string_lossy();
        assert!(msg.contains("模拟内部故障"));
        miaopic_ffi_result_free(panic_res);
    }
}

#[test]
fn double_destroy_and_use_after_destroy_return_invalid_args_safely() {
    unsafe {
        let mut handle: *mut MiaoEngineHandle = ptr::null_mut();
        let create_res = miaopic_engine_create(&mut handle);
        assert_eq!(create_res.code, MiaoFfiErrorCode::Ok);
        miaopic_ffi_result_free(create_res);
        assert!(!handle.is_null());

        let d1 = miaopic_engine_destroy(handle);
        assert_eq!(d1.code, MiaoFfiErrorCode::Ok);
        miaopic_ffi_result_free(d1);

        // 二次销毁同一令牌必须幂等返回 Ok（不 double-free）
        let d2 = miaopic_engine_destroy(handle);
        assert_eq!(d2.code, MiaoFfiErrorCode::Ok);
        miaopic_ffi_result_free(d2);

        // 销毁后继续调用异步接口必须返回 InvalidArgs（不 UAF）
        let msg = CString::new("after-destroy").unwrap();
        let ping_res =
            miaopic_engine_ping_async(handle, 999, msg.as_ptr(), 0, Some(test_callback), ptr::null_mut());
        assert_eq!(ping_res.code, MiaoFfiErrorCode::InvalidArgs);
        miaopic_ffi_result_free(ping_res);
    }
}

#[test]
fn board_commit_patch_monotonic_seq_skips_stale_patch() {
    let tmp = tempfile::TempDir::new().unwrap();
    let session = miaopic_core::db::LibrarySession::open(
        miaopic_core::db::OpenOptions::new(tmp.path()),
    )
    .unwrap();
    let db_path = session.db_path().to_path_buf();
    let board = miaopic_core::board::create_board(session.db().conn(), "SeqTest", None, None).unwrap();
    session.close().unwrap();

    // 先提交新序号 patchSeq=20（x=200），再模拟晚到的旧序号 patchSeq=10（x=100）
    let p20 = serde_json::json!({
        "patchSeq": 20,
        "viewport": { "x": 200.0, "y": 50.0, "zoom": 1.5 },
        "upserts": [],
        "deleteIds": []
    })
    .to_string();
    let p10 = serde_json::json!({
        "patchSeq": 10,
        "viewport": { "x": 100.0, "y": 10.0, "zoom": 1.0 },
        "upserts": [],
        "deleteIds": []
    })
    .to_string();

    let r1 = crate::board_ops::board_commit_patch_sync(&db_path, &board.id, &p20);
    assert_eq!(r1.code, MiaoFfiErrorCode::Ok);
    unsafe { miaopic_ffi_result_free(r1) };

    let r2 = crate::board_ops::board_commit_patch_sync(&db_path, &board.id, &p10);
    assert_eq!(r2.code, MiaoFfiErrorCode::Ok);
    let r2_payload = unsafe { CStr::from_ptr(r2.payload_json).to_string_lossy().into_owned() };
    unsafe { miaopic_ffi_result_free(r2) };
    assert!(
        r2_payload.contains("\"staleSkipped\":true"),
        "较旧 patchSeq 必须被标记 staleSkipped，实际: {r2_payload}"
    );

    let loaded = crate::board_ops::board_load_sync(&db_path, &board.id);
    assert_eq!(loaded.code, MiaoFfiErrorCode::Ok);
    let loaded_json: serde_json::Value = unsafe {
        serde_json::from_str(&CStr::from_ptr(loaded.payload_json).to_string_lossy()).unwrap()
    };
    unsafe { miaopic_ffi_result_free(loaded) };
    assert_eq!(
        loaded_json["board"]["viewport"]["x"].as_f64(),
        Some(200.0),
        "晚到的旧序号补丁不得覆盖较新视口坐标"
    );
    miaopic_core::db::pool::evict(&db_path);
}
