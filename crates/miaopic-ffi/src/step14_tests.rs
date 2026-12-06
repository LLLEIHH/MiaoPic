//! Step 1.4 FFI 集成测试：Omni-Bar 词法解析、jieba/色彩/尺寸/作用域检索与智能文件夹闭环。

use std::ffi::{CStr, CString};

use crate::clipboard_import::import_clipboard_bytes_sync;
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::library::{close_library_sync, library_snapshot_sync, open_library_sync};
use crate::organize_ops::{assign_folders_sync, folder_create_sync, update_meta_sync};
use crate::search_api::miaopic_search_parse;
use crate::search_ops::{
    search_assets_sync, smart_folder_create_sync, smart_folder_delete_sync, smart_folder_list_sync,
    smart_folder_rename_sync, smart_folder_update_query_sync,
};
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

/// 生成单块无压缩 PNG（要求 `(w*4 + 1) * h <= 65535`）。
fn make_solid_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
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
        out.extend_from_slice(&crc32(&out[start..]).to_be_bytes());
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
    push_chunk(&mut out, b"IHDR", &ihdr);
    push_chunk(&mut out, b"IDAT", &zlib);
    push_chunk(&mut out, b"IEND", &[]);
    out
}

#[test]
fn step14_parse_directives_quotes_color_swatch_and_issues() {
    let raw = CString::new(r#"A/W+2000 F=PNG,JPG C=暖黄 "W-2000" W= 极简海报"#).unwrap();
    let (code, payload, msg) = take_payload(unsafe { miaopic_search_parse(raw.as_ptr()) });
    assert_eq!(code, MiaoFfiErrorCode::Ok, "parse failed: {msg}");

    let v: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(v["scope"], "all");
    assert_eq!(v["scopeRaw"], "A/");
    assert_eq!(v["hasOnlyErrors"], false);

    let terms = v["terms"].as_array().unwrap();
    assert_eq!(terms.len(), 6);
    assert_eq!(terms[0]["kind"], "directive");
    assert_eq!(terms[0]["prefix"], "宽度");
    assert_eq!(terms[2]["colorHex"], "#F8D25A");
    assert_eq!(terms[3]["kind"], "keyword");
    assert_eq!(terms[3]["quoted"], true);
    assert_eq!(terms[3]["label"], "W-2000");
    assert_eq!(terms[4]["kind"], "issue");
    assert!(terms[4]["issue"].as_str().unwrap().contains("缺少值"));
    assert_eq!(terms[5]["kind"], "keyword");
    assert_eq!(terms[5]["label"], "极简海报");
}

#[test]
fn step14_search_jieba_color_size_scope_and_smart_folders() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("lib").join("library.db");

    let (c, _, m) = take_payload(open_library_sync(&db_path, false, false));
    assert_eq!(c, MiaoFfiErrorCode::Ok, "open: {m}");

    // 写入 3 张不同尺寸与主色的真实 PNG：暖黄宽图(240x50)、红中图(120x50)、蓝小图(64x50)
    let specs = [
        ("poster_warm.png", 240u32, 50u32, [248u8, 210, 90, 255]),
        ("banner_red.png", 120u32, 50u32, [220u8, 38, 38, 255]),
        ("icon_blue.png", 64u32, 50u32, [35u8, 80, 210, 255]),
    ];
    let mut ids = Vec::new();
    for (name, w, h, rgba) in specs {
        let png = make_solid_png(w, h, rgba);
        let (ci, j, mi) = take_payload(import_clipboard_bytes_sync(
            &db_path,
            &png,
            Some(name.to_string()),
            None,
        ));
        assert_eq!(ci, MiaoFfiErrorCode::Ok, "import {name}: {mi}");
        let v: serde_json::Value = serde_json::from_str(&j).unwrap();
        ids.push(v["assetId"].as_str().unwrap().to_string());
    }
    let warm_id = ids[0].clone();
    let red_id = ids[1].clone();

    // 写入中文备注、星标与标签（同步 FTS5）
    let (c, _, m) = take_payload(update_meta_sync(
        &db_path,
        &serde_json::json!({
            "assetIds": [&warm_id],
            "rating": 5,
            "note": "极简海报主视觉设计",
            "addTags": ["精选"]
        })
        .to_string(),
    ));
    assert_eq!(c, MiaoFfiErrorCode::Ok, "update meta: {m}");

    // 建父/子文件夹验证作用域（默认子树 vs ./仅当前层 vs A/全局）
    let (_, f1_json, _) = take_payload(folder_create_sync(&db_path, None, "设计稿"));
    let f1_id = serde_json::from_str::<serde_json::Value>(&f1_json).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (_, f2_json, _) = take_payload(folder_create_sync(&db_path, Some(&f1_id), "子集"));
    let f2_id = serde_json::from_str::<serde_json::Value>(&f2_json).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    let _ = take_payload(assign_folders_sync(
        &db_path,
        &serde_json::json!({"assetIds": [&warm_id], "folderIds": [&f1_id], "mode": "add"})
            .to_string(),
    ));
    let _ = take_payload(assign_folders_sync(
        &db_path,
        &serde_json::json!({"assetIds": [&red_id], "folderIds": [&f2_id], "mode": "add"})
            .to_string(),
    ));

    // 1) jieba 中文短语分词检索
    let (c, res_json, m) = take_payload(search_assets_sync(
        &db_path,
        &serde_json::json!({"queryText": "A/极简海报"}).to_string(),
    ));
    assert_eq!(c, MiaoFfiErrorCode::Ok, "jieba: {m}");
    let r: serde_json::Value = serde_json::from_str(&res_json).unwrap();
    assert_eq!(r["total"], 1);
    assert_eq!(r["cards"][0]["id"], warm_id);

    // 2) 色彩 C=暖黄 + 尺寸 W+200 + 星标 *+4 联合检索
    let (c, res_json, m) = take_payload(search_assets_sync(
        &db_path,
        &serde_json::json!({"queryText": "A/C=暖黄 W+200 *+4"}).to_string(),
    ));
    assert_eq!(c, MiaoFfiErrorCode::Ok, "color+size: {m}");
    let r: serde_json::Value = serde_json::from_str(&res_json).unwrap();
    assert_eq!(r["total"], 1);
    assert_eq!(r["cards"][0]["id"], warm_id);

    // 3) 作用域验证：在 f1 下无前缀命中 f1+f2 (2 张)；./ 仅命中 f1 (1 张)；A/ 命中全局 (3 张)
    let (_, r_tree, _) = take_payload(search_assets_sync(
        &db_path,
        &serde_json::json!({"queryText": "F=PNG", "currentFolderId": &f1_id}).to_string(),
    ));
    assert_eq!(serde_json::from_str::<serde_json::Value>(&r_tree).unwrap()["total"], 2);

    let (_, r_layer, _) = take_payload(search_assets_sync(
        &db_path,
        &serde_json::json!({"queryText": "./F=PNG", "currentFolderId": &f1_id}).to_string(),
    ));
    assert_eq!(serde_json::from_str::<serde_json::Value>(&r_layer).unwrap()["total"], 1);

    let (_, r_global, _) = take_payload(search_assets_sync(
        &db_path,
        &serde_json::json!({"queryText": "A/F=PNG", "currentFolderId": &f1_id}).to_string(),
    ));
    assert_eq!(serde_json::from_str::<serde_json::Value>(&r_global).unwrap()["total"], 3);

    // 4) 智能文件夹 CRUD + 非法规则拦截 + 实时计数一致性
    let (c_bad, _, _) = take_payload(smart_folder_create_sync(&db_path, "坏规则", "W=abc"));
    assert_eq!(c_bad, MiaoFfiErrorCode::QuerySyntax);

    let (c_sf, sf_json, m) =
        take_payload(smart_folder_create_sync(&db_path, "高星暖黄", "A/C=暖黄 *+4"));
    assert_eq!(c_sf, MiaoFfiErrorCode::Ok, "create smart folder: {m}");
    let sf: serde_json::Value = serde_json::from_str(&sf_json).unwrap();
    let sf_id = sf["id"].as_str().unwrap().to_string();
    assert_eq!(sf["assetCount"], 1);

    // 快照按 smartFolderId 查询返回一致卡片和 smartFolders 列表
    let (c, snap2_json, _) = take_payload(library_snapshot_sync(
        &db_path,
        &serde_json::json!({"smartFolderId": &sf_id}).to_string(),
    ));
    assert_eq!(c, MiaoFfiErrorCode::Ok);
    let snap2: serde_json::Value = serde_json::from_str(&snap2_json).unwrap();
    assert_eq!(snap2["assets"].as_array().unwrap().len(), 1);
    assert_eq!(snap2["smartFolders"].as_array().unwrap().len(), 1);
    assert_eq!(snap2["smartFolders"][0]["assetCount"], 1);

    // 重命名 + 更新规则为 A/F=PNG（计数从 1 变 3）+ 删除
    let (c, _, _) = take_payload(smart_folder_rename_sync(&db_path, &sf_id, "全部 PNG"));
    assert_eq!(c, MiaoFfiErrorCode::Ok);
    let (c, _, _) = take_payload(smart_folder_update_query_sync(&db_path, &sf_id, "A/F=PNG"));
    assert_eq!(c, MiaoFfiErrorCode::Ok);
    let (_, list_json, _) = take_payload(smart_folder_list_sync(&db_path));
    let list: serde_json::Value = serde_json::from_str(&list_json).unwrap();
    assert_eq!(list[0]["name"], "全部 PNG");
    assert_eq!(list[0]["assetCount"], 3);

    let (c, _, _) = take_payload(smart_folder_delete_sync(&db_path, &sf_id));
    assert_eq!(c, MiaoFfiErrorCode::Ok);
    let (_, list2_json, _) = take_payload(smart_folder_list_sync(&db_path));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&list2_json)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        0
    );

    let _ = take_payload(close_library_sync(None, Some(&db_path)));
}
