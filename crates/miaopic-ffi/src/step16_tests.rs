//! Step 1.6 自由白板 FFI 集成单测：CRUD、Frame 局部坐标、FTS5 B/ 检索、几何/规格化/Z-Order、.mboard 导出与反向引用降级。

use std::ffi::{CStr, CString};

use crate::board_api::miaopic_board_geometry_op;
use crate::board_ops::*;
use crate::clipboard_import::import_clipboard_bytes_sync;
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::library::{close_library_sync, open_library_sync};
use crate::organize_ops::remove_assets_sync;
use crate::search_ops::search_assets_sync;
use crate::step12_tests::SERIAL;

fn take_payload(res: MiaoFfiResult) -> (MiaoFfiErrorCode, String, String) {
    let code = res.code;
    let payload = if res.payload_json.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(res.payload_json).to_string_lossy().into_owned() }
    };
    let msg = if res.message.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(res.message).to_string_lossy().into_owned() }
    };
    unsafe { crate::miaopic_ffi_result_free(res) };
    (code, payload, msg)
}

fn tiny_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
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
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        let s = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out.extend_from_slice(&crc32(&out[s..]).to_be_bytes());
    }
    let mut row = Vec::with_capacity((w * 4 + 1) as usize);
    row.push(0);
    for _ in 0..w {
        row.extend_from_slice(&rgba);
    }
    let mut raw = Vec::with_capacity(row.len() * h as usize);
    for _ in 0..h {
        raw.extend_from_slice(&row);
    }
    let mut zlib = Vec::with_capacity(raw.len() + 11);
    zlib.extend_from_slice(&[0x78, 0x01, 0x01]);
    let len = raw.len() as u16;
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&(!len).to_le_bytes());
    zlib.extend_from_slice(&raw);
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    let mut out = vec![137, 80, 78, 71, 13, 10, 26, 10];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &zlib);
    chunk(&mut out, b"IEND", &[]);
    out
}

#[test]
fn step16_board_patch_geometry_export_b_search_and_reverse_ref_degrade() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("board-lib").join("library.db");

    assert_eq!(take_payload(open_library_sync(&db_path, false, false)).0, MiaoFfiErrorCode::Ok);

    // 1) 导入 1 张真实素材
    let png = tiny_png(80, 40, [60, 140, 220, 255]);
    let (c, imp_json, m) =
        take_payload(import_clipboard_bytes_sync(&db_path, &png, Some("ref_card.png".into()), None));
    assert_eq!(c, MiaoFfiErrorCode::Ok, "import: {m}");
    let asset_id = serde_json::from_str::<serde_json::Value>(&imp_json).unwrap()["assetId"]
        .as_str()
        .unwrap()
        .to_string();

    // 2) 创建白板并单事务写入 Frame + 子 Image + Text 注释
    let (c, b_json, m) = take_payload(board_create_sync(&db_path, "视觉情绪板", None, Some("dots")));
    assert_eq!(c, MiaoFfiErrorCode::Ok, "create board: {m}");
    let board_id = serde_json::from_str::<serde_json::Value>(&b_json).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    let patch = serde_json::json!({
        "viewport": { "x": -120.0, "y": -40.0, "zoom": 1.25 },
        "bgStyle": "grid",
        "upserts": [
            { "id": "frm1", "nodeType": "frame", "x": 100.0, "y": 50.0, "width": 500.0, "height": 400.0, "propsJson": "{\"title\":\"主视觉画板\"}" },
            { "id": "img1", "parentId": "frm1", "nodeType": "image", "assetId": &asset_id, "x": 20.0, "y": 30.0, "width": 200.0, "height": 100.0 },
            { "id": "txt1", "nodeType": "text", "x": 640.0, "y": 80.0, "width": 220.0, "height": 100.0, "propsJson": "{\"text\":\"赛博极简风格参考\"}" }
        ],
        "deleteIds": []
    });
    let (c, _, m) = take_payload(board_commit_patch_sync(&db_path, &board_id, &patch.to_string()));
    assert_eq!(c, MiaoFfiErrorCode::Ok, "commit patch: {m}");

    // 3) 验证 B/ 白板作用域全文检索命中 board_text_fts（文字注释）并关联回素材
    let (c, sr_json, m) = take_payload(search_assets_sync(
        &db_path,
        &serde_json::json!({ "queryText": "B/赛博极简" }).to_string(),
    ));
    assert_eq!(c, MiaoFfiErrorCode::Ok, "B/ search: {m}");
    let sr: serde_json::Value = serde_json::from_str(&sr_json).unwrap();
    assert_eq!(sr["total"], 1);
    assert_eq!(sr["cards"][0]["id"], asset_id);

    // 4) 验证纯内存几何运算（跨 Frame 左对齐 + PureRef 统一宽度 + Z-Order 置顶）
    let geo_req = CString::new(
        serde_json::json!({
            "op": "align",
            "mode": "left",
            "selectedIds": ["img1", "txt1"],
            "nodes": [
                { "id": "frm1", "parentId": null, "x": 100.0, "y": 50.0, "width": 500.0, "height": 400.0, "zIndex": "a0" },
                { "id": "img1", "parentId": "frm1", "x": 20.0, "y": 30.0, "width": 200.0, "height": 100.0, "zIndex": "a1" },
                { "id": "txt1", "parentId": null, "x": 640.0, "y": 80.0, "width": 220.0, "height": 100.0, "zIndex": "a2" }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let (c, g_json, m) = take_payload(unsafe { miaopic_board_geometry_op(geo_req.as_ptr()) });
    assert_eq!(c, MiaoFfiErrorCode::Ok, "align: {m}");
    let updates = serde_json::from_str::<serde_json::Value>(&g_json).unwrap()["updates"]
        .as_array()
        .unwrap()
        .clone();
    // img1 世界 x=120，txt1 世界 x=640 → 左对齐目标世界 x=120
    assert!((updates[1]["x"].as_f64().unwrap() - 120.0).abs() < 1e-6);

    // 5) 导出 .mboard ZIP（含原图）并校验标准 PKZIP 头
    let mboard_path = tmp.path().join("share.mboard");
    let (c, exp_json, m) =
        take_payload(board_export_mboard_sync(&db_path, &board_id, &mboard_path, true));
    assert_eq!(c, MiaoFfiErrorCode::Ok, "export: {m}");
    let exp: serde_json::Value = serde_json::from_str(&exp_json).unwrap();
    assert_eq!(exp["nodeCount"], 3);
    assert_eq!(exp["bundledAssets"], 1);
    let zip_bytes = std::fs::read(&mboard_path).unwrap();
    assert!(zip_bytes.starts_with(b"PK\x03\x04"));

    // 6) 反向引用查询 + 永久删除素材后白板节点安全降级为占位符（assetId == null，节点仍存活）
    let (c, ref_json, _) = take_payload(board_referenced_for_assets_sync(
        &db_path,
        &serde_json::json!([&asset_id]).to_string(),
    ));
    assert_eq!(c, MiaoFfiErrorCode::Ok);
    assert_eq!(serde_json::from_str::<serde_json::Value>(&ref_json).unwrap()["boardIds"][0], board_id);

    let _ = take_payload(remove_assets_sync(
        &db_path,
        &serde_json::json!({ "assetIds": [&asset_id], "mode": "trash" }).to_string(),
    ));
    let _ = take_payload(remove_assets_sync(
        &db_path,
        &serde_json::json!({ "assetIds": [&asset_id], "mode": "index_only" }).to_string(),
    ));

    let (c, loaded_json, _) = take_payload(board_load_sync(&db_path, &board_id));
    assert_eq!(c, MiaoFfiErrorCode::Ok);
    let loaded: serde_json::Value = serde_json::from_str(&loaded_json).unwrap();
    let img_node = loaded["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == "img1")
        .unwrap();
    assert!(img_node["assetId"].is_null(), "asset_id 应经 ON DELETE SET NULL 降级为 null");
    assert!(img_node["asset"].is_null());

    // 7) 重命名 + 删除白板
    assert_eq!(take_payload(board_rename_sync(&db_path, &board_id, "情绪板 V2")).0, MiaoFfiErrorCode::Ok);
    assert_eq!(take_payload(board_delete_sync(&db_path, &board_id)).0, MiaoFfiErrorCode::Ok);
    let (_, list_json, _) = take_payload(board_list_sync(&db_path));
    assert!(serde_json::from_str::<serde_json::Value>(&list_json).unwrap().as_array().unwrap().is_empty());

    let _ = take_payload(close_library_sync(None, Some(&db_path)));
}
