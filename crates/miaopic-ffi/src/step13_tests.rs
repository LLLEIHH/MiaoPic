//! Step 1.3 FFI 集成单测：多级文件夹 CRUD、一图多分组、大小写不敏感标签复用、
//! AND/OR 标签组合筛选、星标与备注 FTS5 同步、回收站软删除/恢复/永久移除。

use std::ffi::{c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;
use tempfile::TempDir;

use crate::error::MiaoFfiErrorCode;
use crate::library_api::*;
use crate::organize_api::*;
use crate::{
    miaopic_engine_create, miaopic_engine_destroy, miaopic_ffi_result_free, MiaoEngineHandle,
    MiaoFfiResult,
};

struct Waiter {
    tx: mpsc::Sender<(MiaoFfiErrorCode, String, String)>,
}

extern "C" fn on_done(_req_id: u64, res: MiaoFfiResult, ud: *mut c_void) {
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
        let w = &*(ud as *const Waiter);
        let _ = w.tx.send((code, msg, json));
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
fn step13_folders_tags_meta_multiselect_and_trash_full_cycle() {
    // 复用 step12_tests 同进程锁安全串行策略：直接用独立引擎与临时目录
    let _g = crate::step12_tests::SERIAL.lock().unwrap();
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("step13.db");
    let db_c = CString::new(db_path.to_string_lossy().as_ref()).unwrap();

    unsafe {
        let mut eng: *mut MiaoEngineHandle = std::ptr::null_mut();
        assert_eq!(take_res(miaopic_engine_create(&mut eng)).0, MiaoFfiErrorCode::Ok);
        let (tx, rx) = mpsc::channel();
        let w = Waiter { tx };
        let ud = (&w as *const Waiter) as *mut c_void;

        // 1) 打开新库并写入 3 张托管 PNG
        take_res(miaopic_library_open_async(eng, 1, db_c.as_ptr(), false, false, Some(on_done), ud));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().0, MiaoFfiErrorCode::Ok);

        let mut asset_ids = Vec::new();
        for (i, rgb) in [[200, 40, 40, 255], [40, 200, 40, 255], [40, 40, 200, 255]].iter().enumerate() {
            let png = make_png(24, 16, *rgb);
            let fname = CString::new(format!("card_{i}.png")).unwrap();
            take_res(miaopic_import_clipboard_async(
                eng, (10 + i) as u64, db_c.as_ptr(), png.as_ptr(), png.len(),
                fname.as_ptr(), std::ptr::null(), Some(on_done), ud,
            ));
            let (c, m, j) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(c, MiaoFfiErrorCode::Ok, "{m}");
            let v: Value = serde_json::from_str(&j).unwrap();
            asset_ids.push(v["assetId"].as_str().unwrap().to_string());
        }

        // 2) 创建两级文件夹（A -> B）与另一个根文件夹 C，演示一图多分组
        let name_a = CString::new("品牌规范").unwrap();
        take_res(miaopic_folder_create_async(eng, 20, db_c.as_ptr(), std::ptr::null(), name_a.as_ptr(), Some(on_done), ud));
        let fa = serde_json::from_str::<Value>(&rx.recv_timeout(Duration::from_secs(5)).unwrap().2).unwrap()["id"].as_str().unwrap().to_string();

        let fa_c = CString::new(fa.as_str()).unwrap();
        let name_b = CString::new("色彩参考").unwrap();
        take_res(miaopic_folder_create_async(eng, 21, db_c.as_ptr(), fa_c.as_ptr(), name_b.as_ptr(), Some(on_done), ud));
        let fb = serde_json::from_str::<Value>(&rx.recv_timeout(Duration::from_secs(5)).unwrap().2).unwrap()["id"].as_str().unwrap().to_string();

        let assign_req = CString::new(serde_json::json!({
            "assetIds": [&asset_ids[0], &asset_ids[1]],
            "folderIds": [&fa, &fb],
            "mode": "add"
        }).to_string()).unwrap();
        take_res(miaopic_assets_assign_folders_async(eng, 22, db_c.as_ptr(), assign_req.as_ptr(), Some(on_done), ud));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().0, MiaoFfiErrorCode::Ok);

        // 3) 星标 + 备注 + 标签（大小写不敏感复用 UI / ui）
        let patch0 = CString::new(serde_json::json!({
            "assetIds": [&asset_ids[0]],
            "rating": 5,
            "note": "核心视觉主海报",
            "addTags": ["UI", "深色模式"]
        }).to_string()).unwrap();
        take_res(miaopic_asset_update_meta_async(eng, 30, db_c.as_ptr(), patch0.as_ptr(), Some(on_done), ud));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().0, MiaoFfiErrorCode::Ok);

        let patch1 = CString::new(serde_json::json!({
            "assetIds": [&asset_ids[1]],
            "rating": 3,
            "addTags": ["ui"]
        }).to_string()).unwrap();
        take_res(miaopic_asset_update_meta_async(eng, 31, db_c.as_ptr(), patch1.as_ptr(), Some(on_done), ud));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().0, MiaoFfiErrorCode::Ok);

        // 4) 查询详情：校验 8 色主色调、多分组、标签、星标与备注
        let aid0_c = CString::new(asset_ids[0].as_str()).unwrap();
        take_res(miaopic_asset_detail_async(eng, 32, db_c.as_ptr(), aid0_c.as_ptr(), Some(on_done), ud));
        let detail: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5)).unwrap().2).unwrap();
        assert_eq!(detail["rating"], 5);
        assert_eq!(detail["note"], "核心视觉主海报");
        assert_eq!(detail["folders"].as_array().unwrap().len(), 2);
        assert_eq!(detail["tags"].as_array().unwrap().len(), 2);
        assert!(!detail["palettes"].as_array().unwrap().is_empty());

        // 5) 快照标签 AND/OR 筛选校验（UI 与 ui 复用为同一标签，共 2 个标签：UI(2) 与 深色模式(1)）
        take_res(miaopic_library_snapshot_async(eng, 40, db_c.as_ptr(), std::ptr::null(), Some(on_done), ud));
        let snap: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5)).unwrap().2).unwrap();
        let tags = snap["tags"].as_array().unwrap();
        assert_eq!(tags.len(), 2, "UI 与 ui 必须大小写不敏感复用为 1 个标签");
        let ui_tag = tags.iter().find(|t| t["name"] == "UI").unwrap();
        let dark_tag = tags.iter().find(|t| t["name"] == "深色模式").unwrap();
        assert_eq!(ui_tag["assetCount"], 2);
        assert_eq!(dark_tag["assetCount"], 1);
        assert_eq!(snap["counts"]["untagged"], 1);

        let q_and = CString::new(serde_json::json!({
            "tagIds": [ui_tag["id"], dark_tag["id"]],
            "tagMode": "and"
        }).to_string()).unwrap();
        take_res(miaopic_library_snapshot_async(eng, 41, db_c.as_ptr(), q_and.as_ptr(), Some(on_done), ud));
        let snap_and: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5)).unwrap().2).unwrap();
        assert_eq!(snap_and["assets"].as_array().unwrap().len(), 1);

        // 6) 软删除进入回收站 → 标签计数过滤回收站 → 一键恢复 → 永久删除连同磁盘文件
        let trash_req = CString::new(serde_json::json!({
            "assetIds": [&asset_ids[1]],
            "mode": "trash"
        }).to_string()).unwrap();
        take_res(miaopic_assets_remove_async(eng, 50, db_c.as_ptr(), trash_req.as_ptr(), Some(on_done), ud));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().0, MiaoFfiErrorCode::Ok);

        take_res(miaopic_library_snapshot_async(eng, 51, db_c.as_ptr(), std::ptr::null(), Some(on_done), ud));
        let snap_trashed: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5)).unwrap().2).unwrap();
        assert_eq!(snap_trashed["counts"]["all"], 2);
        assert_eq!(snap_trashed["counts"]["trashed"], 1);
        let ui_after_trash = snap_trashed["tags"].as_array().unwrap().iter().find(|t| t["name"] == "UI").unwrap();
        assert_eq!(ui_after_trash["assetCount"], 1, "回收站素材不得计入标签数");

        let restore_req = CString::new(serde_json::json!({
            "assetIds": [&asset_ids[1]],
            "mode": "restore"
        }).to_string()).unwrap();
        take_res(miaopic_assets_remove_async(eng, 52, db_c.as_ptr(), restore_req.as_ptr(), Some(on_done), ud));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().0, MiaoFfiErrorCode::Ok);

        // 永久删除第 3 张并确认原文件一并移除
        let aid2_c = CString::new(asset_ids[2].as_str()).unwrap();
        take_res(miaopic_asset_detail_async(eng, 53, db_c.as_ptr(), aid2_c.as_ptr(), Some(on_done), ud));
        let d2: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5)).unwrap().2).unwrap();
        let abs2 = PathBuf::from(d2["absPath"].as_str().unwrap());
        assert!(abs2.exists());

        let perm_req = CString::new(serde_json::json!({
            "assetIds": [&asset_ids[2]],
            "mode": "permanent"
        }).to_string()).unwrap();
        take_res(miaopic_assets_remove_async(eng, 54, db_c.as_ptr(), perm_req.as_ptr(), Some(on_done), ud));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().0, MiaoFfiErrorCode::Ok);
        assert!(!abs2.exists(), "permanent 删除应移除磁盘原文件");

        // 7) 标签重命名冲突拒绝（把 深色模式 改名为 UI）
        let dark_id_c = CString::new(dark_tag["id"].as_str().unwrap()).unwrap();
        let dup_name_c = CString::new("UI").unwrap();
        take_res(miaopic_tag_rename_async(eng, 60, db_c.as_ptr(), dark_id_c.as_ptr(), dup_name_c.as_ptr(), Some(on_done), ud));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().0, MiaoFfiErrorCode::InvalidArgs);

        // 8) 自定义文件夹图标颜色（设置 #3b82f6 → 规范化 #3B82F6，再清空恢复默认）
        let color_c = CString::new("#3b82f6").unwrap();
        take_res(miaopic_folder_set_color_async(eng, 61, db_c.as_ptr(), fa_c.as_ptr(), color_c.as_ptr(), Some(on_done), ud));
        let (c_set, m_set, j_set) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(c_set, MiaoFfiErrorCode::Ok, "{m_set}");
        let v_set: Value = serde_json::from_str(&j_set).unwrap();
        assert_eq!(v_set["color"], "#3B82F6");

        take_res(miaopic_library_snapshot_async(eng, 62, db_c.as_ptr(), std::ptr::null(), Some(on_done), ud));
        let snap_colored: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5)).unwrap().2).unwrap();
        let fa_node = snap_colored["folderTree"].as_array().unwrap().iter().find(|n| n["id"] == fa).unwrap();
        assert_eq!(fa_node["color"], "#3B82F6");

        take_res(miaopic_folder_set_color_async(eng, 63, db_c.as_ptr(), fa_c.as_ptr(), std::ptr::null(), Some(on_done), ud));
        let (c_clr, m_clr, j_clr) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(c_clr, MiaoFfiErrorCode::Ok, "{m_clr}");
        let v_clr: Value = serde_json::from_str(&j_clr).unwrap();
        assert!(v_clr["color"].is_null());

        // 9) 同级文件夹手动重排（创建根级 C、D，将 D 移至最前并校验快照 folderTree 顺序）
        let name_c = CString::new("排版灵感").unwrap();
        take_res(miaopic_folder_create_async(eng, 64, db_c.as_ptr(), std::ptr::null(), name_c.as_ptr(), Some(on_done), ud));
        let fc = serde_json::from_str::<Value>(&rx.recv_timeout(Duration::from_secs(5)).unwrap().2).unwrap()["id"].as_str().unwrap().to_string();

        let name_d = CString::new("光影参考").unwrap();
        take_res(miaopic_folder_create_async(eng, 65, db_c.as_ptr(), std::ptr::null(), name_d.as_ptr(), Some(on_done), ud));
        let fd = serde_json::from_str::<Value>(&rx.recv_timeout(Duration::from_secs(5)).unwrap().2).unwrap()["id"].as_str().unwrap().to_string();

        let fd_c = CString::new(fd.as_str()).unwrap();
        take_res(miaopic_folder_reorder_async(eng, 66, db_c.as_ptr(), fd_c.as_ptr(), fa_c.as_ptr(), Some(on_done), ud));
        let (c_reord, m_reord, _) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(c_reord, MiaoFfiErrorCode::Ok, "{m_reord}");

        take_res(miaopic_library_snapshot_async(eng, 67, db_c.as_ptr(), std::ptr::null(), Some(on_done), ud));
        let snap_reord: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5)).unwrap().2).unwrap();
        let root_ids: Vec<&str> = snap_reord["folderTree"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].as_str().unwrap())
            .collect();
        assert_eq!(root_ids, vec![fd.as_str(), fa.as_str(), fc.as_str()]);

        // 10) 按位新建文件夹：在 fd 下一个位置新建同级，以及在 fa 子树顶部新建子文件夹
        let name_after_fd = CString::new("同级插队").unwrap();
        take_res(miaopic_folder_create_at_async(
            eng,
            68,
            db_c.as_ptr(),
            std::ptr::null(),
            name_after_fd.as_ptr(),
            fd_c.as_ptr(),
            0,
            Some(on_done),
            ud,
        ));
        let (c_sib, m_sib, j_sib) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(c_sib, MiaoFfiErrorCode::Ok, "{m_sib}");
        let f_sib = serde_json::from_str::<Value>(&j_sib).unwrap()["id"].as_str().unwrap().to_string();

        let name_top_sub = CString::new("置顶子目录").unwrap();
        take_res(miaopic_folder_create_at_async(
            eng,
            69,
            db_c.as_ptr(),
            fa_c.as_ptr(),
            name_top_sub.as_ptr(),
            std::ptr::null(),
            1,
            Some(on_done),
            ud,
        ));
        let (c_sub, m_sub, j_sub) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(c_sub, MiaoFfiErrorCode::Ok, "{m_sub}");
        let f_top_sub = serde_json::from_str::<Value>(&j_sub).unwrap()["id"].as_str().unwrap().to_string();

        take_res(miaopic_library_snapshot_async(eng, 70, db_c.as_ptr(), std::ptr::null(), Some(on_done), ud));
        let snap_pos: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5)).unwrap().2).unwrap();
        let root_ids2: Vec<&str> = snap_pos["folderTree"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].as_str().unwrap())
            .collect();
        assert_eq!(root_ids2, vec![fd.as_str(), f_sib.as_str(), fa.as_str(), fc.as_str()]);
        let fa_kids: Vec<&str> = snap_pos["folderTree"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == fa)
            .unwrap()["children"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].as_str().unwrap())
            .collect();
        assert_eq!(fa_kids.first().copied(), Some(f_top_sub.as_str()));

        take_res(miaopic_library_close(eng, db_c.as_ptr()));
        take_res(miaopic_engine_destroy(eng));
    }
}
