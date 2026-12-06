//! Step 2.2 多库托管初始化与双设备无服务端增量同步（OpLog + LWW + BLAKE3 CAS + 瘦客户端）FFI 集成测试。

use std::ffi::CStr;
use std::fs;
use std::path::Path;

use serde_json::{json, Value};
use tempfile::TempDir;

use crate::clipboard_import::import_clipboard_bytes_sync;
use crate::error::{free_ffi_result, MiaoFfiErrorCode, MiaoFfiResult};
use crate::library;
use crate::organize_ops;
use crate::step12_tests::SERIAL;
use crate::sync_ops;

fn take_json(res: MiaoFfiResult) -> (MiaoFfiErrorCode, Value, String) {
    let code = res.code;
    let payload = if !res.payload_json.is_null() {
        let s = unsafe { CStr::from_ptr(res.payload_json) }
            .to_string_lossy()
            .into_owned();
        serde_json::from_str(&s).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let msg = if !res.message.is_null() {
        unsafe { CStr::from_ptr(res.message) }
            .to_string_lossy()
            .into_owned()
    } else {
        String::new()
    };
    unsafe { free_ffi_result(res) };
    (code, payload, msg)
}

fn tiny_png_bytes() -> Vec<u8> {
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let fixture = manifest_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("test-fixtures")
        .join("test.png");
    fs::read(fixture).unwrap()
}

#[test]
fn step22_dual_device_sync_thin_client_and_on_demand_fetch() {
    let _serial = SERIAL.lock().unwrap();
    let tmp = TempDir::new().unwrap();
    let remote_dir = tmp.path().join("remote-cloud-share");
    let lib_a_dir = tmp.path().join("device-a-lib");
    let lib_b_dir = tmp.path().join("device-b-lib");
    let cache_a = tmp.path().join("cache-a");
    let cache_b = tmp.path().join("cache-b");
    let db_a = lib_a_dir.join("library.db");
    let db_b = lib_b_dir.join("library.db");

    // 1. 设备 A 打开库，初始化为托管库并导入一张真实 PNG，设置星标/备注/标签
    let (oc, _, om) = take_json(library::open_library_sync(&db_a, false, false));
    assert_eq!(oc, MiaoFfiErrorCode::Ok, "open A: {om}");
    let (ec, ep, em) = take_json(sync_ops::ensure_managed_root_sync(&db_a, Some("设备A托管库")));
    assert_eq!(ec, MiaoFfiErrorCode::Ok, "ensure_managed A: {em}");
    assert_eq!(ep["status"]["isManagedLibrary"], true);

    let (ic, ip, im) = take_json(import_clipboard_bytes_sync(
        &db_a,
        &tiny_png_bytes(),
        Some("sync_demo.png".to_string()),
        None,
    ));
    assert_eq!(ic, MiaoFfiErrorCode::Ok, "import A: {im}");
    let asset_id = ip["assetId"].as_str().unwrap().to_string();

    let meta_req = json!({
        "assetIds": [&asset_id],
        "rating": 5,
        "note": "跨端同步验收样本",
        "addTags": ["同步标签"]
    })
    .to_string();
    let (mc, _, mm) = take_json(organize_ops::update_meta_sync(&db_a, &meta_req));
    assert_eq!(mc, MiaoFfiErrorCode::Ok, "update_meta A: {mm}");

    // 配置设备 A 同步目录并执行 Push
    let cfg_a = json!({
        "backendType": "fs",
        "remotePath": remote_dir.to_string_lossy(),
        "deviceId": "dev-alpha",
        "thinClient": false,
        "autoSync": true
    })
    .to_string();
    let (cc, cp, cm) = take_json(sync_ops::sync_configure_sync(&db_a, &cfg_a));
    assert_eq!(cc, MiaoFfiErrorCode::Ok, "cfg A: {cm}");
    assert_eq!(cp["config"]["deviceId"], "dev-alpha");

    let (sa_code, sa_val, sa_msg) = take_json(sync_ops::sync_now_sync(&db_a, &cache_a, ""));
    assert_eq!(sa_code, MiaoFfiErrorCode::Ok, "sync A: {sa_msg}");
    assert!(sa_val["report"]["pushedOps"].as_u64().unwrap() >= 4);
    assert_eq!(sa_val["report"]["blobsUploaded"], 1);
    let _ = take_json(library::close_library_sync(None, Some(&db_a)));

    // 确认远端共享目录不包含任何 .db 文件（严格遵守三层分离红线）
    assert!(remote_dir.join("oplogs").join("dev-alpha").is_dir());
    assert!(remote_dir.join("blobs").is_dir());
    assert!(!remote_dir.join("library.db").exists());

    // 2. 设备 B 创建独立空托管库并以瘦客户端模式（thinClient=true）同步
    let (ob, _, obm) = take_json(library::open_library_sync(&db_b, false, false));
    assert_eq!(ob, MiaoFfiErrorCode::Ok, "open B: {obm}");
    let cfg_b = json!({
        "backendType": "fs",
        "remotePath": remote_dir.to_string_lossy(),
        "deviceId": "dev-beta",
        "thinClient": true,
        "ensureManagedRoot": true
    })
    .to_string();
    let (cb, cbp, cbm) = take_json(sync_ops::sync_configure_sync(&db_b, &cfg_b));
    assert_eq!(cb, MiaoFfiErrorCode::Ok, "cfg B: {cbm}");
    assert_eq!(cbp["isManagedLibrary"], true);
    assert_eq!(cbp["config"]["thinClient"], true);

    let (sb_code, sb_val, sb_msg) = take_json(sync_ops::sync_now_sync(&db_b, &cache_b, ""));
    assert_eq!(sb_code, MiaoFfiErrorCode::Ok, "sync B: {sb_msg}");
    assert!(sb_val["report"]["pulledSegments"].as_u64().unwrap() >= 1);
    assert!(sb_val["report"]["appliedOps"].as_u64().unwrap() >= 4);
    assert_eq!(sb_val["report"]["blobsDownloaded"], 0, "瘦客户端不应批量下载原图");

    // 校验设备 B 元数据（星标 5 + 备注 + 标签）均已完整同步
    let (dc, dp, dm) = take_json(organize_ops::asset_detail_sync(&db_b, &asset_id));
    assert_eq!(dc, MiaoFfiErrorCode::Ok, "detail B: {dm}");
    assert_eq!(dp["rating"], 5);
    assert_eq!(dp["note"], "跨端同步验收样本");
    assert_eq!(dp["tags"][0]["name"], "同步标签");
    let local_b_orig = dp["absPath"].as_str().unwrap();
    assert!(!Path::new(local_b_orig).is_file(), "按需拉取前原图不应落盘");

    // 3. 瘦客户端按需下载原图（校验 BLAKE3）
    let (fc, fp, fm) = take_json(sync_ops::sync_fetch_original_sync(&db_b, &asset_id, ""));
    assert_eq!(fc, MiaoFfiErrorCode::Ok, "fetch_original B: {fm}");
    assert_eq!(fp["downloaded"], true);
    assert!(Path::new(fp["absPath"].as_str().unwrap()).is_file());

    // 再次调用应命中本地缓存（downloaded=false）
    let (fc2, fp2, _) = take_json(sync_ops::sync_fetch_original_sync(&db_b, &asset_id, ""));
    assert_eq!(fc2, MiaoFfiErrorCode::Ok);
    assert_eq!(fp2["downloaded"], false);

    let _ = take_json(library::close_library_sync(None, Some(&db_b)));
}
