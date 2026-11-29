//! 右键菜单扩展 FFI 单元测试（重命名 / 刷新缩略图 / pHash 相似图 / 发送到白板）。

use std::fs;
use std::path::Path;

use serde_json::Value;
use tempfile::TempDir;

use crate::asset_ctx_ops;
use crate::board_ops;
use crate::clipboard_import;
use crate::error::{free_ffi_result, MiaoFfiErrorCode, MiaoFfiResult};
use crate::library;

fn take_json(res: MiaoFfiResult) -> Value {
    assert_eq!(res.code, MiaoFfiErrorCode::Ok);
    let raw = unsafe { std::ffi::CStr::from_ptr(res.payload_json) }
        .to_string_lossy()
        .into_owned();
    unsafe { free_ffi_result(res) };
    serde_json::from_str(&raw).expect("valid json")
}

fn fixture_png_bytes() -> Vec<u8> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let p = manifest_dir.join("../../test-fixtures/test.png");
    fs::read(&p).expect("test-fixtures/test.png must exist")
}

#[test]
fn context_menu_rename_refresh_similar_and_append_board_flow() {
    let _guard = crate::step12_tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("ctx-lib/library.db");
    let cache_dir = tmp.path().join("cache");
    fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    fs::create_dir_all(&cache_dir).unwrap();

    let _ = take_json(library::open_library_sync(&db_path, false, false));

    let png = fixture_png_bytes();
    let mut png2 = png.clone();
    // 末尾追加 1 字节零值，保持视觉像素完全一致（pHash 距离 = 0）但 BLAKE3 哈希不同，不被剪贴板去重合并
    png2.push(0);

    let r1 = take_json(clipboard_import::import_clipboard_bytes_sync(
        &db_path,
        &png,
        Some("poster_a.png".to_string()),
        None,
    ));
    let id1 = r1["assetId"].as_str().unwrap().to_string();

    let r2 = take_json(clipboard_import::import_clipboard_bytes_sync(
        &db_path,
        &png2,
        Some("poster_b.png".to_string()),
        None,
    ));
    let id2 = r2["assetId"].as_str().unwrap().to_string();
    assert_ne!(id1, id2);

    // 1. 单图重命名（自动保留原扩展名并同步磁盘与 FTS）
    let ren1 = take_json(asset_ctx_ops::assets_rename_sync(
        &db_path,
        &serde_json::json!({
            "assetIds": [&id1],
            "mode": "single",
            "newName": "霓虹主视觉"
        })
        .to_string(),
    ));
    assert_eq!(ren1["renamed"].as_u64(), Some(1));

    // 2. 批量重命名
    let ren2 = take_json(asset_ctx_ops::assets_rename_sync(
        &db_path,
        &serde_json::json!({
            "assetIds": [&id1, &id2],
            "mode": "batch",
            "pattern": "参考_{nn}",
            "startIndex": 1
        })
        .to_string(),
    ));
    assert_eq!(ren2["renamed"].as_u64(), Some(2));

    // 3. 刷新缩略图与 pHash/调色板
    let ref_res = take_json(asset_ctx_ops::assets_refresh_thumbs_sync(
        &db_path,
        &cache_dir,
        &serde_json::json!({ "assetIds": [&id1, &id2] }).to_string(),
    ));
    assert_eq!(ref_res["refreshed"].as_u64(), Some(2));

    // 4. pHash 相似图查找（两张相同图像汉明距离应为 0，双双命中）
    let sim = take_json(asset_ctx_ops::assets_find_similar_sync(
        &db_path,
        &cache_dir,
        &serde_json::json!({ "assetId": &id1, "maxDistance": 12, "limit": 20 }).to_string(),
    ));
    let matched: Vec<String> = sim["assetIds"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    assert!(matched.contains(&id1));
    assert!(matched.contains(&id2));

    // 验证快照按 assetIds 顺序筛选
    let snap = take_json(library::library_snapshot_sync(
        &db_path,
        &serde_json::json!({ "assetIds": [&id2, &id1] }).to_string(),
    ));
    let snap_assets = snap["assets"].as_array().unwrap();
    assert_eq!(snap_assets.len(), 2);
    assert_eq!(snap_assets[0]["id"].as_str(), Some(id2.as_str()));
    assert_eq!(snap_assets[1]["id"].as_str(), Some(id1.as_str()));

    // 5. 发送到已有白板（含重复发送幂等去重）
    let b = take_json(board_ops::board_create_sync(&db_path, "灵感板", None, None));
    let bid = b["id"].as_str().unwrap().to_string();
    let app1 = take_json(asset_ctx_ops::board_append_assets_sync(
        &db_path,
        &bid,
        &serde_json::json!([&id1, &id2]).to_string(),
    ));
    assert_eq!(app1["added"].as_u64(), Some(2));
    let app2 = take_json(asset_ctx_ops::board_append_assets_sync(
        &db_path,
        &bid,
        &serde_json::json!([&id1, &id2]).to_string(),
    ));
    assert_eq!(app2["added"].as_u64(), Some(0));

    let _ = take_json(library::close_library_sync(None, Some(&db_path)));
}
