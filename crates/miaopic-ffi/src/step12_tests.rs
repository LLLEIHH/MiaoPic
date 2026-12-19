//! Step 1.2 FFI 集成单测：锁冲突与只读保护、WAL checkpoint、Eagle 导入与取消、
//! 通用双模式批量导入、剪贴板位图入库、离线卷保护与 Relocate、多槽目录监听。

use std::ffi::{c_char, c_void, CStr, CString};
use std::fs;
use std::path::Path;
use std::sync::{mpsc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tempfile::TempDir;

use crate::error::MiaoFfiErrorCode;
use crate::library_api::*;
use crate::{miaopic_engine_create, miaopic_engine_destroy, miaopic_ffi_result_free, MiaoEngineHandle, MiaoFfiResult};

/// 串行化访问进程级 `sync_safety::ACTIVE_LIBRARY`，避免并行测试互相抢占全局库锁状态。
pub(crate) static SERIAL: Mutex<()> = Mutex::new(());

struct SyncWaiter {
    tx: mpsc::Sender<(MiaoFfiErrorCode, String, String)>,
}

extern "C" fn collect_done(_req_id: u64, res: MiaoFfiResult, ud: *mut c_void) {
    unsafe {
        let code = res.code;
        let msg = if res.message.is_null() {
            String::new()
        } else {
            CStr::from_ptr(res.message).to_string_lossy().into_owned()
        };
        let json = if res.payload_json.is_null() {
            String::new()
        } else {
            CStr::from_ptr(res.payload_json).to_string_lossy().into_owned()
        };
        miaopic_ffi_result_free(res);
        let waiter = &*(ud as *const SyncWaiter);
        let _ = waiter.tx.send((code, msg, json));
    }
}

struct EventCollector {
    events: Mutex<Vec<(String, Value)>>,
}

extern "C" fn collect_event(ev_type: *const c_char, payload: *const c_char, ud: *mut c_void) {
    unsafe {
        if ev_type.is_null() || payload.is_null() || ud.is_null() {
            return;
        }
        let kind = CStr::from_ptr(ev_type).to_string_lossy().into_owned();
        let raw = CStr::from_ptr(payload).to_string_lossy().into_owned();
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            let c = &*(ud as *const EventCollector);
            c.events.lock().unwrap().push((kind, v));
        }
    }
}

fn take_res(res: MiaoFfiResult) -> (MiaoFfiErrorCode, String, String) {
    unsafe {
        let code = res.code;
        let msg = if res.message.is_null() {
            String::new()
        } else {
            CStr::from_ptr(res.message).to_string_lossy().into_owned()
        };
        let json = if res.payload_json.is_null() {
            String::new()
        } else {
            CStr::from_ptr(res.payload_json).to_string_lossy().into_owned()
        };
        miaopic_ffi_result_free(res);
        (code, msg, json)
    }
}

/// 无额外 crate 依赖的最小纯色 PNG 构造器（zlib stored block + IEEE CRC32 + Adler32）。
fn make_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if (crc & 1) != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }
    fn adler32(data: &[u8]) -> u32 {
        let (mut a, mut b) = (1u32, 0u32);
        for &byte in data {
            a = (a + u32::from(byte)) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    }
    fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    let mut row = Vec::with_capacity((w * 4 + 1) as usize);
    row.push(0); // filter type None
    for _ in 0..w {
        row.extend_from_slice(&rgba);
    }
    let mut raw = Vec::with_capacity(row.len() * h as usize);
    for _ in 0..h {
        raw.extend_from_slice(&row);
    }
    let mut zlib = Vec::with_capacity(raw.len() + 11);
    zlib.extend_from_slice(&[0x78, 0x01, 0x01]); // CMF, FLG, BFINAL=1 stored block
    let len = raw.len() as u16;
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&(!len).to_le_bytes());
    zlib.extend_from_slice(&raw);
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = vec![137, 80, 78, 71, 13, 10, 26, 10];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    push_chunk(&mut out, b"IHDR", &ihdr);
    push_chunk(&mut out, b"IDAT", &zlib);
    push_chunk(&mut out, b"IEND", &[]);
    out
}

fn with_engine<F: FnOnce(*mut MiaoEngineHandle)>(f: F) {
    unsafe {
        let mut h: *mut MiaoEngineHandle = std::ptr::null_mut();
        let (code, msg, _) = take_res(miaopic_engine_create(&mut h));
        assert_eq!(code, MiaoFfiErrorCode::Ok, "create engine failed: {msg}");
        f(h);
        let (c2, m2, _) = take_res(miaopic_engine_destroy(h));
        assert_eq!(c2, MiaoFfiErrorCode::Ok, "destroy engine failed: {m2}");
    }
}

fn make_fake_eagle_library(root: &Path, count: usize) {
    fs::create_dir_all(root.join("images")).unwrap();
    let meta = r#"{"folders":[{"id":"F1","name":"灵感收集","children":[{"id":"F2","name":"界面参考","children":[]}]}]}"#;
    fs::write(root.join("metadata.json"), meta).unwrap();

    for i in 0..count {
        let eid = format!("EAGLE{i:04}");
        let info_dir = root.join("images").join(format!("{eid}.info"));
        fs::create_dir_all(&info_dir).unwrap();
        let png = make_png(16, 12, [(i % 250) as u8, 80, 160, 255]);
        let img_name = format!("pic_{i:04}.png");
        fs::write(info_dir.join(&img_name), &png).unwrap();
        let folder = if i % 2 == 0 { "F2" } else { "F1" };
        let item_meta = format!(
            r#"{{"id":"{eid}","name":"pic_{i:04}","ext":"png","width":16,"height":12,"size":{},"folders":["{folder}"],"tags":["测试"],"palettes":[{{"color":[64,128,192],"ratio":60}}]}}"#,
            png.len()
        );
        fs::write(info_dir.join("metadata.json"), item_meta).unwrap();
    }
}

#[test]
fn lock_conflict_readonly_and_takeover_work() {
    let _g = SERIAL.lock().unwrap();
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("library.db");
    let db_c = CString::new(db_path.to_string_lossy().as_ref()).unwrap();

    // 预写一个其他进程占用的 .miaopic-lock
    let lock_path = tmp.path().join(miaopic_core::db::lock::LOCK_FILE_NAME);
    fs::write(
        &lock_path,
        r#"{"pid":999999,"host":"OTHER-PC","locked_at":1700000000000,"app_version":"2.0.0"}"#,
    )
    .unwrap();

    with_engine(|eng| unsafe {
        // 1) 默认打开应触发 ERR_DB_LOCKED 并携带 lockOwner 信息
        let (tx, rx) = mpsc::channel();
        let waiter = SyncWaiter { tx };
        let (sub_c, _, _) = take_res(miaopic_library_open_async(
            eng,
            1,
            db_c.as_ptr(),
            false,
            false,
            Some(collect_done),
            (&waiter as *const SyncWaiter) as *mut c_void,
        ));
        assert_eq!(sub_c, MiaoFfiErrorCode::Ok);
        let (code, _msg, json) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(code, MiaoFfiErrorCode::DbLocked);
        let v: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["lockOwner"]["host"], "OTHER-PC");

        // 2) 只读模式打开应成功，且禁止写入（剪贴板导入返回 DbLocked）
        let (tx2, rx2) = mpsc::channel();
        let waiter2 = SyncWaiter { tx: tx2 };
        miaopic_library_open_async(
            eng,
            2,
            db_c.as_ptr(),
            true,
            false,
            Some(collect_done),
            (&waiter2 as *const SyncWaiter) as *mut c_void,
        );
        let (c2, _, j2) = rx2.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(c2, MiaoFfiErrorCode::Ok);
        let v2: Value = serde_json::from_str(&j2).unwrap();
        assert_eq!(v2["readOnly"], true);

        let png = make_png(4, 4, [10, 20, 30, 255]);
        let (c_ro, _, _) = take_res(miaopic_import_clipboard_async(
            eng,
            3,
            db_c.as_ptr(),
            png.as_ptr(),
            png.len(),
            std::ptr::null(),
            std::ptr::null(),
            Some(collect_done),
            (&waiter2 as *const SyncWaiter) as *mut c_void,
        ));
        assert_eq!(c_ro, MiaoFfiErrorCode::DbLocked, "只读模式必须拦截写入");

        // 3) 强制接管应成功并初始化库，退出关闭后释放锁
        let (tx3, rx3) = mpsc::channel();
        let waiter3 = SyncWaiter { tx: tx3 };
        miaopic_library_open_async(
            eng,
            4,
            db_c.as_ptr(),
            false,
            true,
            Some(collect_done),
            (&waiter3 as *const SyncWaiter) as *mut c_void,
        );
        let (c3, m3, j3) = rx3.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(c3, MiaoFfiErrorCode::Ok, "takeover failed: {m3}");
        let v3: Value = serde_json::from_str(&j3).unwrap();
        assert_eq!(v3["readOnly"], false);
        assert!(db_path.exists());

        let (cc, mc, _) = take_res(miaopic_library_close(eng, db_c.as_ptr()));
        assert_eq!(cc, MiaoFfiErrorCode::Ok, "close failed: {mc}");
        assert!(!lock_path.exists(), "关闭后应释放 .miaopic-lock");
    });
}

#[test]
fn eagle_import_clipboard_offline_relocate_and_watcher_flow() {
    let _g = SERIAL.lock().unwrap();
    let tmp = TempDir::new().unwrap();
    let lib_dir = tmp.path().join("lib");
    let db_path = lib_dir.join("library.db");
    let eagle_dir = tmp.path().join("Demo.library");
    make_fake_eagle_library(&eagle_dir, 8);

    let db_c = CString::new(db_path.to_string_lossy().as_ref()).unwrap();
    let eagle_c = CString::new(eagle_dir.to_string_lossy().as_ref()).unwrap();

    with_engine(|eng| unsafe {
        // 打开新库
        let (tx, rx) = mpsc::channel();
        let waiter = SyncWaiter { tx };
        let (c0, _, _) = take_res(miaopic_library_open_async(
            eng, 1, db_c.as_ptr(), false, false, Some(collect_done),
            (&waiter as *const SyncWaiter) as *mut c_void,
        ));
        assert_eq!(c0, MiaoFfiErrorCode::Ok);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().0, MiaoFfiErrorCode::Ok);

        // 1) Eagle 索引导入 + 进度回调
        let ev_col = EventCollector { events: Mutex::new(Vec::new()) };
        let (sub_c, sub_m, sub_j) = take_res(miaopic_import_eagle_async(
            eng, 2, db_c.as_ptr(), eagle_c.as_ptr(), std::ptr::null(), false,
            Some(collect_event), (&ev_col as *const EventCollector) as *mut c_void,
            Some(collect_done), (&waiter as *const SyncWaiter) as *mut c_void,
        ));
        assert_eq!(sub_c, MiaoFfiErrorCode::Ok, "{sub_m}");
        assert!(serde_json::from_str::<Value>(&sub_j).unwrap()["taskId"].is_string());

        let (ec, em, ej) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(ec, MiaoFfiErrorCode::Ok, "{em}");
        let ev: Value = serde_json::from_str(&ej).unwrap();
        assert_eq!(ev["assetsCreated"], 8);
        assert_eq!(ev["foldersCreated"], 2);
        let root_id = ev["rootId"].as_str().unwrap().to_string();
        assert!(!ev_col.events.lock().unwrap().is_empty(), "应收到导入进度事件");

        // 2) 剪贴板 PNG 位图入库 + 重复去重
        let clip_png = make_png(20, 10, [200, 50, 90, 255]);
        let (cc1, _, _) = take_res(miaopic_import_clipboard_async(
            eng, 3, db_c.as_ptr(), clip_png.as_ptr(), clip_png.len(),
            std::ptr::null(), std::ptr::null(),
            Some(collect_done), (&waiter as *const SyncWaiter) as *mut c_void,
        ));
        assert_eq!(cc1, MiaoFfiErrorCode::Ok);
        let (cd1, dm1, dj1) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(cd1, MiaoFfiErrorCode::Ok, "{dm1}");
        let dv1: Value = serde_json::from_str(&dj1).unwrap();
        assert_eq!(dv1["duplicate"], false);
        assert_eq!(dv1["width"], 20);

        // 3) 快照查询：8 张 Eagle + 1 张剪贴板 = 9 张，文件夹树 1 个顶层（含 1 子级）
        take_res(miaopic_library_snapshot_async(
            eng, 4, db_c.as_ptr(), std::ptr::null(),
            Some(collect_done), (&waiter as *const SyncWaiter) as *mut c_void,
        ));
        let (sc, sm, sj) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(sc, MiaoFfiErrorCode::Ok, "{sm}");
        let sv: Value = serde_json::from_str(&sj).unwrap();
        assert_eq!(sv["counts"]["all"], 9);
        assert_eq!(sv["folderTree"].as_array().unwrap().len(), 1);
        assert_eq!(sv["folderTree"][0]["totalCount"], 8);

        // 4) 多槽目录监听：启动全部在线 indexed 根，验证槽位与幂等停止
        let (wc, wm, wj) = take_res(miaopic_watcher_start_all_indexed(
            eng, db_c.as_ptr(), 150,
            Some(collect_event), (&ev_col as *const EventCollector) as *mut c_void,
        ));
        assert_eq!(wc, MiaoFfiErrorCode::Ok, "{wm}");
        assert_eq!(serde_json::from_str::<Value>(&wj).unwrap()["started"].as_array().unwrap().len(), 1);

        let (wstop, _, wstopj) = take_res(miaopic_watcher_stop_all(eng));
        assert_eq!(wstop, MiaoFfiErrorCode::Ok);
        assert_eq!(serde_json::from_str::<Value>(&wstopj).unwrap()["stoppedCount"], 1);

        // 5) 离线卷保护与 Relocate Root：将 Eagle 目录改名模拟拔盘 → refresh_offline 标离线而不删 → relocate 恢复在线
        let moved_eagle = tmp.path().join("MovedDemo.library");
        fs::rename(&eagle_dir, &moved_eagle).unwrap();

        take_res(miaopic_roots_refresh_offline_async(
            eng, 5, db_c.as_ptr(), Some(collect_done),
            (&waiter as *const SyncWaiter) as *mut c_void,
        ));
        let (oc, om, oj) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(oc, MiaoFfiErrorCode::Ok, "{om}");
        let ov: Value = serde_json::from_str(&oj).unwrap();
        assert_eq!(ov["offline"], 1);
        assert_eq!(ov["offlineRoots"][0]["id"], root_id);

        let rid_c = CString::new(root_id.as_str()).unwrap();
        let moved_c = CString::new(moved_eagle.to_string_lossy().as_ref()).unwrap();
        take_res(miaopic_roots_relocate_async(
            eng, 6, db_c.as_ptr(), rid_c.as_ptr(), moved_c.as_ptr(),
            Some(collect_done), (&waiter as *const SyncWaiter) as *mut c_void,
        ));
        let (rc, rm, rj) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(rc, MiaoFfiErrorCode::Ok, "{rm}");
        let rv: Value = serde_json::from_str(&rj).unwrap();
        assert_eq!(rv["reachable"], true);
        assert_eq!(rv["affectedAssets"], 8);

        // 6) WAL checkpoint 与关闭
        take_res(miaopic_library_checkpoint_async(
            eng, 7, db_c.as_ptr(), Some(collect_done),
            (&waiter as *const SyncWaiter) as *mut c_void,
        ));
        let (cpc, cpm, _) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(cpc, MiaoFfiErrorCode::Ok, "{cpm}");

        let (cl, clm, _) = take_res(miaopic_library_close(eng, db_c.as_ptr()));
        assert_eq!(cl, MiaoFfiErrorCode::Ok, "{clm}");
    });
}

#[test]
fn import_paths_returns_resolved_assets_including_duplicates() {
    let _g = SERIAL.lock().unwrap();
    let tmp = TempDir::new().unwrap();
    let lib_dir = tmp.path().join("lib");
    let db_path = lib_dir.join("library.db");
    let src_dir = tmp.path().join("src");
    fs::create_dir_all(&src_dir).unwrap();
    let img_a = src_dir.join("alpha.png");
    let img_b = src_dir.join("beta.png");
    fs::write(&img_a, make_png(24, 16, [10, 120, 220, 255])).unwrap();
    fs::write(&img_b, make_png(12, 18, [220, 80, 40, 255])).unwrap();

    let db_c = CString::new(db_path.to_string_lossy().as_ref()).unwrap();

    with_engine(|eng| unsafe {
        let (tx, rx) = mpsc::channel();
        let waiter = SyncWaiter { tx };
        let (c0, _, _) = take_res(miaopic_library_open_async(
            eng, 1, db_c.as_ptr(), false, false, Some(collect_done),
            (&waiter as *const SyncWaiter) as *mut c_void,
        ));
        assert_eq!(c0, MiaoFfiErrorCode::Ok);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().0, MiaoFfiErrorCode::Ok);

        let req1 = serde_json::json!({
            "paths": [img_a.to_string_lossy()],
            "mode": "managed",
            "duplicatePolicy": "skip"
        });
        let req1_c = CString::new(req1.to_string()).unwrap();
        let (s1, sm1, _) = take_res(miaopic_import_paths_async(
            eng, 2, db_c.as_ptr(), req1_c.as_ptr(), None, std::ptr::null_mut(),
            Some(collect_done), (&waiter as *const SyncWaiter) as *mut c_void,
        ));
        assert_eq!(s1, MiaoFfiErrorCode::Ok, "{sm1}");
        let (d1, dm1, dj1) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(d1, MiaoFfiErrorCode::Ok, "{dm1}");
        let v1: Value = serde_json::from_str(&dj1).unwrap();
        assert_eq!(v1["created"], 1);
        let id_a = v1["assetIds"][0].as_str().unwrap().to_string();
        assert_eq!(v1["resolvedAssetIds"][0].as_str().unwrap(), id_a);
        assert_eq!(v1["resolvedAssets"].as_array().unwrap().len(), 1);
        assert_eq!(v1["resolvedAssets"][0]["naturalWidth"], 24);
        assert_eq!(v1["resolvedAssets"][0]["naturalHeight"], 16);
        assert!(!v1["resolvedAssets"][0]["absPath"].as_str().unwrap().is_empty());

        // 再次导入 alpha.png（重复） + beta.png（新图）
        let req2 = serde_json::json!({
            "paths": [img_a.to_string_lossy(), img_b.to_string_lossy()],
            "mode": "managed",
            "duplicatePolicy": "skip"
        });
        let req2_c = CString::new(req2.to_string()).unwrap();
        let (s2, sm2, _) = take_res(miaopic_import_paths_async(
            eng, 3, db_c.as_ptr(), req2_c.as_ptr(), None, std::ptr::null_mut(),
            Some(collect_done), (&waiter as *const SyncWaiter) as *mut c_void,
        ));
        assert_eq!(s2, MiaoFfiErrorCode::Ok, "{sm2}");
        let (d2, dm2, dj2) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(d2, MiaoFfiErrorCode::Ok, "{dm2}");
        let v2: Value = serde_json::from_str(&dj2).unwrap();
        assert_eq!(v2["created"], 1);
        assert_eq!(v2["duplicates"], 1);
        assert_eq!(v2["assetIds"].as_array().unwrap().len(), 1);
        let resolved = v2["resolvedAssets"].as_array().unwrap();
        assert_eq!(resolved.len(), 2);
        assert!(resolved.iter().any(|a| a["id"] == id_a && a["naturalWidth"] == 24));
        assert!(resolved.iter().any(|a| a["naturalWidth"] == 12 && a["naturalHeight"] == 18));

        let (cl, clm, _) = take_res(miaopic_library_close(eng, db_c.as_ptr()));
        assert_eq!(cl, MiaoFfiErrorCode::Ok, "{clm}");
    });
}
