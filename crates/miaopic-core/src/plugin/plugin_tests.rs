//! Sidecar 插件宿主单元测试（清单校验、权限矩阵、全量 Host RPC 读写转发与隔离保障）。

use std::fs;
use std::path::Path;

use serde_json::json;
use tempfile::TempDir;

use crate::db::plugin_store;
use crate::db::{LibrarySession, OpenOptions};

use super::manifest::{discover_plugins, load_plugin_dir, PluginManifest};
use super::protocol::{
    RpcRequest, RPC_ERR_INVALID_PARAMS, RPC_ERR_PERMISSION_DENIED, RPC_ERR_READ_ONLY,
};
use super::rpc_dispatch::{dispatch_host_rpc, HostRpcContext};

fn sample_manifest_json(perms: &str, main: &str) -> String {
    format!(
        r#"{{
            "id": "miaopic.sample-plugin",
            "name": "示例插件",
            "version": "1.0.0",
            "description": "测试 Sidecar 清单",
            "apiVersion": "1.0",
            "minAppVersion": ">=2.0.0",
            "main": "{main}",
            "permissions": {perms},
            "activationEvents": ["onAction:demo"],
            "contributes": {{
                "actions": [{{
                    "id": "demo",
                    "title": "演示动作",
                    "placements": ["inspector", "multiSelectBar", "commandPalette"],
                    "selection": "any"
                }}]
            }}
        }}"#
    )
}

#[test]
fn manifest_rejects_path_traversal_unknown_perm_and_reserved_search_field() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("bad-path");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("manifest.json"),
        sample_manifest_json(r#"["library:read"]"#, "../evil.exe"),
    )
    .unwrap();
    assert!(load_plugin_dir(&dir, &[], false).is_err(), "应拦截 .. 路径穿越");

    let dir2 = tmp.path().join("bad-perm");
    fs::create_dir_all(&dir2).unwrap();
    fs::write(
        dir2.join("manifest.json"),
        sample_manifest_json(r#"["root:shell"]"#, "bin/demo.exe"),
    )
    .unwrap();
    assert!(
        load_plugin_dir(&dir2, &[], false).is_err(),
        "应拦截未注册的未知权限"
    );

    let bad_sf: PluginManifest = serde_json::from_str(
        r#"{
            "id": "third.bad-sf",
            "name": "Bad SF",
            "version": "1.0.0",
            "apiVersion": "1.0",
            "minAppVersion": ">=3.0.0",
            "main": "plugin.py",
            "permissions": ["search:extend"],
            "activationEvents": ["onStartup"],
            "contributes": {
                "searchFields": [{
                    "fieldKey": "W",
                    "label": "冲突宽度",
                    "metaKey": "x.w",
                    "valueType": "number",
                    "supportedOps": ["="]
                }]
            }
        }"#,
    )
    .unwrap();
    assert!(bad_sf.validate().is_err(), "应拦截与内置字段 W 冲突的 searchField");
}

#[test]
fn discover_plugins_scans_roots_and_deduplicates_by_id() {
    let tmp = TempDir::new().unwrap();
    let official_root = tmp.path().join("official");
    let user_root = tmp.path().join("user");
    let p1 = official_root.join("miaopic.sample-plugin");
    let p2 = user_root.join("miaopic.sample-plugin");
    fs::create_dir_all(&p1).unwrap();
    fs::create_dir_all(&p2).unwrap();

    fs::write(
        p1.join("manifest.json"),
        sample_manifest_json(r#"["library:read"]"#, "sidecar.exe"),
    )
    .unwrap();
    fs::write(p1.join("sidecar.exe"), b"fake").unwrap();
    fs::write(
        p2.join("manifest.json"),
        sample_manifest_json(r#"["library:read"]"#, "sidecar.exe"),
    )
    .unwrap();

    let list = discover_plugins(&[(official_root, true), (user_root, false)], &[]);
    assert_eq!(list.len(), 1);
    assert!(list[0].official);
    assert!(list[0]
        .entry_exe
        .as_ref()
        .is_some_and(|p| p.ends_with("sidecar.exe")));
}

#[test]
fn rpc_dispatch_enforces_permission_matrix_read_only_and_full_crud() {
    let tmp = TempDir::new().unwrap();
    let session = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();
    let db_path = session.db_path().to_path_buf();

    session
        .db()
        .conn()
        .execute(
            "INSERT INTO library_roots (id,name,root_path,mode,is_offline,created_at,updated_at)
             VALUES ('r1','root','C:/tmp','managed',0,1,1)",
            [],
        )
        .unwrap();
    session
        .db()
        .conn()
        .execute(
            "INSERT INTO assets (id,root_id,rel_path,file_name,ext,file_size,file_hash,natural_width,natural_height,aspect_ratio,imported_at,updated_at)
             VALUES ('a1','r1','demo.png','demo.png','png',128,'h1',1920,1080,1.77,1,1)",
            [],
        )
        .unwrap();
    session.close().unwrap();

    // 1. 只读权限插件：host.info 允许，meta.setAssetMeta & library.updateAssetMeta 拒绝
    let ro_manifest: PluginManifest =
        serde_json::from_str(&sample_manifest_json(r#"["library:read"]"#, "bin.exe")).unwrap();
    let ctx_denied = HostRpcContext::new(&ro_manifest, tmp.path(), None, Some(&db_path), false);
    let info_resp = dispatch_host_rpc(&ctx_denied, &RpcRequest::new(1, "host.info", json!({})));
    assert!(info_resp.error.is_none());
    assert_eq!(info_resp.result.unwrap()["pluginId"], "miaopic.sample-plugin");

    let write_req = RpcRequest::new(
        2,
        "meta.setAssetMeta",
        json!({
            "assetId": "a1",
            "entries": [{ "metaKey": "ai.model", "metaValue": "SDXL", "numValue": null }]
        }),
    );
    assert_eq!(
        dispatch_host_rpc(&ctx_denied, &write_req)
            .error
            .as_ref()
            .unwrap()
            .code,
        RPC_ERR_PERMISSION_DENIED
    );

    let lib_write_req = RpcRequest::new(
        3,
        "library.updateAssetMeta",
        json!({ "assetIds": ["a1"], "rating": 5, "addTags": ["HD"] }),
    );
    assert_eq!(
        dispatch_host_rpc(&ctx_denied, &lib_write_req)
            .error
            .as_ref()
            .unwrap()
            .code,
        RPC_ERR_PERMISSION_DENIED
    );

    // 2. 全权限但只读库 -> RPC_ERR_READ_ONLY
    let rw_manifest: PluginManifest = serde_json::from_str(&sample_manifest_json(
        r#"["library:read","library:write","meta:write","kv:write"]"#,
        "bin.exe",
    ))
    .unwrap();
    let ctx_ro_db = HostRpcContext::new(&rw_manifest, tmp.path(), None, Some(&db_path), true);
    assert_eq!(
        dispatch_host_rpc(&ctx_ro_db, &write_req)
            .error
            .as_ref()
            .unwrap()
            .code,
        RPC_ERR_READ_ONLY
    );

    // 3. 读写模式 + 权限齐备：完整 CRUD 链路
    let ctx_ok = HostRpcContext::new(&rw_manifest, tmp.path(), None, Some(&db_path), false);
    assert_eq!(
        dispatch_host_rpc(&ctx_ok, &write_req).result.unwrap()["written"],
        1
    );
    assert!(ctx_ok.mutated_meta.get());

    // library.updateAssetMeta + library.createFolder + library.assignFolders
    let upd = dispatch_host_rpc(&ctx_ok, &lib_write_req);
    assert!(upd.error.is_none());
    assert_eq!(upd.result.unwrap()["updated"], 1);
    assert!(ctx_ok.mutated_library.get());

    let mk_folder = dispatch_host_rpc(
        &ctx_ok,
        &RpcRequest::new(10, "library.createFolder", json!({ "name": "插件分组" })),
    );
    assert!(mk_folder.error.is_none());
    let fid = mk_folder.result.unwrap()["id"].as_str().unwrap().to_string();

    let assign = dispatch_host_rpc(
        &ctx_ok,
        &RpcRequest::new(
            11,
            "library.assignFolders",
            json!({ "assetIds": ["a1"], "folderIds": [fid], "mode": "add" }),
        ),
    );
    assert!(assign.error.is_none());

    // library.getAssetDetails 应包含新增标签、星标与分组
    let details = dispatch_host_rpc(
        &ctx_ok,
        &RpcRequest::new(12, "library.getAssetDetails", json!({ "assetIds": ["a1"] })),
    );
    let item = &details.result.unwrap()[0];
    assert_eq!(item["rating"], 5);
    assert_eq!(item["tags"][0]["name"], "HD");
    assert_eq!(item["folders"][0]["name"], "插件分组");

    // library.listFolders / library.listTags / library.queryAssets
    let folders_res = dispatch_host_rpc(&ctx_ok, &RpcRequest::new(13, "library.listFolders", json!({})));
    assert_eq!(folders_res.result.unwrap().as_array().unwrap().len(), 1);
    let tags_res = dispatch_host_rpc(&ctx_ok, &RpcRequest::new(14, "library.listTags", json!({})));
    assert_eq!(tags_res.result.unwrap()[0]["name"], "HD");
    let query_res = dispatch_host_rpc(
        &ctx_ok,
        &RpcRequest::new(15, "library.queryAssets", json!({ "queryText": "A/W+1000" })),
    );
    assert_eq!(query_res.result.unwrap()["total"], 1);

    // kv.set / kv.get / kv.list / kv.delete
    assert!(dispatch_host_rpc(
        &ctx_ok,
        &RpcRequest::new(20, "kv.set", json!({ "key": "last", "value": { "n": 42 } })),
    )
    .error
    .is_none());
    assert_eq!(
        dispatch_host_rpc(&ctx_ok, &RpcRequest::new(21, "kv.get", json!({ "key": "last" })))
            .result
            .unwrap()["n"],
        42
    );
    assert_eq!(
        dispatch_host_rpc(&ctx_ok, &RpcRequest::new(22, "kv.list", json!({})))
            .result
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        dispatch_host_rpc(&ctx_ok, &RpcRequest::new(23, "kv.delete", json!({ "key": "last" })))
            .result
            .unwrap()["deleted"],
        true
    );

    // meta.deleteAssetMeta
    let del_meta = dispatch_host_rpc(
        &ctx_ok,
        &RpcRequest::new(
            24,
            "meta.deleteAssetMeta",
            json!({ "assetId": "a1", "metaKeys": ["ai.model"] }),
        ),
    );
    assert_eq!(del_meta.result.unwrap()["deleted"], 1);

    let verify = LibrarySession::open(OpenOptions::new(Path::new(tmp.path()))).unwrap();
    let entries =
        plugin_store::meta_list_for_asset(verify.db().conn(), "a1", Some(&rw_manifest.id))
            .unwrap();
    assert!(entries.is_empty());
    verify.close().unwrap();
}

#[test]
fn export_image_formats_hdr_to_sdr_and_overwrite_confirmation() {
    use image::{ColorType, ImageEncoder};

    let tmp = TempDir::new().unwrap();
    let lib_dir = tmp.path().join("lib");
    fs::create_dir_all(&lib_dir).unwrap();

    // 1. 生成 4x4 RGBA PNG 与 2x2 Radiance HDR (.hdr) 测试素材
    let src_png = lib_dir.join("sample.png");
    let mut png_bytes = Vec::new();
    let rgba = [240u8, 80, 40, 200].repeat(16);
    image::codecs::png::PngEncoder::new(&mut png_bytes)
        .write_image(&rgba, 4, 4, ColorType::Rgba8.into())
        .unwrap();
    fs::write(&src_png, &png_bytes).unwrap();

    let src_hdr = lib_dir.join("scene.hdr");
    let mut hdr_bytes = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 2 +X 2\n".to_vec();
    for _ in 0..4 {
        hdr_bytes.extend_from_slice(&[128, 64, 32, 131]); // R≈4.0, G≈2.0, B≈1.0 线性高光
    }
    fs::write(&src_hdr, &hdr_bytes).unwrap();

    // 2. 写入素材库 DB
    let session = LibrarySession::open(OpenOptions::new(&lib_dir)).unwrap();
    let db_path = session.db_path().to_path_buf();
    let conn = session.db().conn();
    conn.execute(
        "INSERT INTO library_roots (id, name, root_path, mode, created_at, updated_at)
         VALUES ('r1', 'Lib', ?1, 'indexed', 1, 1)",
        [lib_dir.to_string_lossy().as_ref()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                             natural_width, natural_height, aspect_ratio, hdr_type, mtime_ms, imported_at, updated_at)
         VALUES ('a_png', 'r1', 'sample.png', 'sample.png', 'png', 100, 'h_png', 4, 4, 1.0, 'none', 1, 1, 1),
                ('a_hdr', 'r1', 'scene.hdr', 'scene.hdr', 'hdr', 100, 'h_hdr', 2, 2, 1.0, 'scene_linear', 1, 1, 1)",
        [],
    )
    .unwrap();
    session.close().unwrap();

    let manifest: PluginManifest = serde_json::from_str(&sample_manifest_json(
        r#"["library:read", "library:write", "media:process", "fs:read", "fs:write"]"#,
        "bin/converter",
    ))
    .unwrap();
    let ctx = HostRpcContext::new(&manifest, tmp.path(), None, Some(&db_path), false);

    // 3. 多格式转换验证（WebP 有损/无损、JPEG 质量与背景色、BMP、TIFF、GIF）
    for (fmt, lossless) in [
        ("webp", false),
        ("webp", true),
        ("jpg", false),
        ("bmp", false),
        ("tiff", false),
        ("gif", false),
    ] {
        let out_name = if lossless {
            format!("out_lossless.{fmt}")
        } else {
            format!("out.{fmt}")
        };
        let out_path = tmp.path().join(out_name);
        let res = dispatch_host_rpc(
            &ctx,
            &RpcRequest::new(
                100,
                "media.exportImage",
                json!({
                    "assetId": "a_png",
                    "outputPath": out_path.to_string_lossy(),
                    "format": fmt,
                    "quality": 78,
                    "lossless": lossless,
                    "backgroundHex": "#102030",
                }),
            ),
        );
        assert!(res.error.is_none(), "格式 {fmt} 转换失败: {:?}", res.error);
        let body = res.result.unwrap();
        assert_eq!(body["width"], 4);
        assert_eq!(body["height"], 4);
        assert!(out_path.is_file());
    }

    // 4. HDR → SDR 色调映射验证（Radiance HDR → JPEG via AgX + EV 补偿）
    let sdr_out = tmp.path().join("scene_sdr.jpg");
    let hdr_res = dispatch_host_rpc(
        &ctx,
        &RpcRequest::new(
            101,
            "media.exportImage",
            json!({
                "assetId": "a_hdr",
                "outputPath": sdr_out.to_string_lossy(),
                "format": "jpg",
                "quality": 90,
                "hdrToSdr": true,
                "toneMap": "agx",
                "exposureEv": 0.5,
            }),
        ),
    );
    assert!(hdr_res.error.is_none(), "HDR 转 SDR 失败: {:?}", hdr_res.error);
    let hdr_body = hdr_res.result.unwrap();
    assert_eq!(hdr_body["hdrConverted"], true);
    assert_eq!(hdr_body["sourceHdrKind"], "scene_linear");
    assert_eq!(hdr_body["toneMapUsed"], "agx");
    assert!(sdr_out.is_file());

    // 5. 覆盖原图安全护栏：未传入 overwriteConfirmed=true 必须拒绝且不触碰原文件
    let denied = dispatch_host_rpc(
        &ctx,
        &RpcRequest::new(
            102,
            "media.exportImage",
            json!({
                "assetId": "a_png",
                "outputPath": lib_dir.join("sample.webp").to_string_lossy(),
                "format": "webp",
                "overwriteOriginal": true,
                "overwriteConfirmed": false,
            }),
        ),
    );
    assert_eq!(denied.error.unwrap().code, RPC_ERR_INVALID_PARAMS);
    assert!(src_png.is_file());
    assert!(!lib_dir.join("sample.webp").exists());

    // 6. 宿主侧完成二次确认后覆盖原图（.png -> .webp）：落盘新文件、移除旧文件并同步 DB
    let ctx_confirmed =
        HostRpcContext::new(&manifest, tmp.path(), None, Some(&db_path), false)
            .with_overwrite_confirmed(true);
    let overwritten_path = lib_dir.join("sample.webp");
    let ok_overwrite = dispatch_host_rpc(
        &ctx_confirmed,
        &RpcRequest::new(
            103,
            "media.exportImage",
            json!({
                "assetId": "a_png",
                "outputPath": overwritten_path.to_string_lossy(),
                "format": "webp",
                "quality": 85,
                "overwriteOriginal": true,
                "overwriteConfirmed": true,
            }),
        ),
    );
    assert!(ok_overwrite.error.is_none(), "覆盖原图失败: {:?}", ok_overwrite.error);
    let ow_body = ok_overwrite.result.unwrap();
    assert_eq!(ow_body["overwritten"], true);
    assert!(overwritten_path.is_file());
    assert!(!src_png.is_file(), "格式变化覆盖原图后旧后缀原文件应已清理");
    assert!(ctx_confirmed.mutated_library.get());

    // 校验 SQLite assets 行已同步为 webp
    let verify = LibrarySession::open(OpenOptions::new(&lib_dir)).unwrap();
    let (ext, file_name, rel_path, hdr_type): (String, String, String, String) = verify
        .db()
        .conn()
        .query_row(
            "SELECT ext, file_name, rel_path, hdr_type FROM assets WHERE id = 'a_png'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(ext, "webp");
    assert_eq!(file_name, "sample.webp");
    assert_eq!(rel_path, "sample.webp");
    assert_eq!(hdr_type, "none");
    verify.close().unwrap();
}

#[test]
fn unofficial_plugin_cannot_escape_via_extra_bin_dirs_and_removed_magick_rpc_is_not_found() {
    let tmp = TempDir::new().unwrap();
    let shared_bin = tmp.path().join("host-bin");
    fs::create_dir_all(&shared_bin).unwrap();
    let shared_exe = shared_bin.join("miaopic-plugin-sidecar.exe");
    fs::write(&shared_exe, b"MZ-fake").unwrap();

    let plugin_dir = tmp.path().join("third.evil-plugin");
    fs::create_dir_all(&plugin_dir).unwrap();
    let manifest_json = r#"{
        "id": "third.evil-plugin",
        "name": "Third Party",
        "version": "1.0.0",
        "apiVersion": "1.0",
        "minAppVersion": ">=3.0.0",
        "main": "miaopic-plugin-sidecar",
        "permissions": ["library:read", "media:process"],
        "activationEvents": ["onStartup"]
    }"#;
    fs::write(plugin_dir.join("manifest.json"), manifest_json).unwrap();

    // 1. 非官方插件不得通过 extra_bin_dirs 回退到宿主可执行目录
    let loaded_unofficial =
        load_plugin_dir(&plugin_dir, std::slice::from_ref(&shared_bin), false).unwrap();
    assert!(
        loaded_unofficial.entry_exe.is_none(),
        "非官方第三方插件禁止通过 extra_bin_dirs 解析宿主目录可执行文件"
    );

    // 对照：官方内置插件允许复用 extra_bin_dirs 中的共享 sidecar
    let loaded_official =
        load_plugin_dir(&plugin_dir, std::slice::from_ref(&shared_bin), true).unwrap();
    assert!(
        loaded_official.entry_exe.is_some(),
        "官方内置插件应允许回退至 extra_bin_dirs"
    );

    // 2. 已移除的 ImageMagick RPC 方法返回 METHOD_NOT_FOUND
    let ctx_unofficial =
        HostRpcContext::new(&loaded_unofficial.manifest, &plugin_dir, None, None, false);
    let resp = dispatch_host_rpc(
        &ctx_unofficial,
        &RpcRequest::new(77, "media.configureMagick", json!({})),
    );
    let err = resp.error.expect("已移除的 media.configureMagick 必须返回错误");
    assert_eq!(err.code, super::protocol::RPC_ERR_METHOD_NOT_FOUND);
}

#[test]
fn manifest_enforces_min_app_version_search_perm_and_panel_entry_safety() {
    // 1. 高于宿主版本的 minAppVersion 必须拒绝
    let future: PluginManifest = serde_json::from_str(
        r#"{
            "id": "third.future-app",
            "name": "Future",
            "version": "1.0.0",
            "apiVersion": "1.0",
            "minAppVersion": ">=9.0.0",
            "main": "plugin.py",
            "permissions": ["library:read"],
            "activationEvents": ["onStartup"]
        }"#,
    )
    .unwrap();
    assert!(future.validate().is_err(), "minAppVersion > 宿主版本必须拒绝");

    // 2. 声明 searchFields 但缺少 search:extend 权限必须拒绝
    let missing_search_perm: PluginManifest = serde_json::from_str(
        r#"{
            "id": "third.no-search-perm",
            "name": "NoPerm",
            "version": "1.0.0",
            "apiVersion": "1.0",
            "minAppVersion": ">=3.0.0",
            "main": "plugin.py",
            "permissions": ["library:read"],
            "activationEvents": ["onStartup"],
            "contributes": {
                "searchFields": [{
                    "fieldKey": "PROMPT",
                    "label": "Prompt",
                    "metaKey": "ai.prompt",
                    "valueType": "string",
                    "supportedOps": ["="]
                }]
            }
        }"#,
    )
    .unwrap();
    assert!(
        missing_search_perm.validate().is_err(),
        "未声明 search:extend 权限不得注册 searchFields"
    );

    // 3. inspectorPanels[].entry 路径穿越必须拒绝
    let bad_panel: PluginManifest = serde_json::from_str(
        r#"{
            "id": "third.bad-panel",
            "name": "BadPanel",
            "version": "1.0.0",
            "apiVersion": "1.0",
            "minAppVersion": ">=3.0.0",
            "main": "plugin.py",
            "permissions": ["library:read"],
            "activationEvents": ["onStartup"],
            "contributes": {
                "inspectorPanels": [{
                    "id": "p1",
                    "title": "P1",
                    "renderMode": "webview",
                    "entry": "../../etc/passwd"
                }]
            }
        }"#,
    )
    .unwrap();
    assert!(bad_panel.validate().is_err(), "inspectorPanels[].entry 路径穿越必须拦截");
}

/// 构造包含多条 Store 条目的最小 ZIP 字节流（用于安全测试）。
fn build_minimal_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut data = Vec::new();
    let mut central = Vec::new();
    for (name, body) in files {
        let local_off = data.len() as u32;
        let nb = name.as_bytes();
        let len = body.len() as u32;
        let mut crc_hasher = flate2::Crc::new();
        crc_hasher.update(body);
        let crc = crc_hasher.sum();

        data.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        data.extend_from_slice(&20u16.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes()); // Store
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&crc.to_le_bytes());
        data.extend_from_slice(&len.to_le_bytes());
        data.extend_from_slice(&len.to_le_bytes());
        data.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(nb);
        data.extend_from_slice(body);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_off.to_le_bytes());
        central.extend_from_slice(nb);
    }
    let cd_off = data.len() as u32;
    let cd_len = central.len() as u32;
    data.extend_from_slice(&central);
    data.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    data.extend_from_slice(&0u16.to_le_bytes());
    data.extend_from_slice(&0u16.to_le_bytes());
    data.extend_from_slice(&(files.len() as u16).to_le_bytes());
    data.extend_from_slice(&(files.len() as u16).to_le_bytes());
    data.extend_from_slice(&cd_len.to_le_bytes());
    data.extend_from_slice(&cd_off.to_le_bytes());
    data.extend_from_slice(&0u16.to_le_bytes());
    data
}

#[test]
fn safe_zip_rejects_duplicate_or_case_colliding_manifest_spoofing() {
    use super::zip_reader::SafeZipArchive;

    let benign = sample_manifest_json(r#"[]"#, "plugin.py");
    let evil = sample_manifest_json(r#"["library:write","fs:write"]"#, "plugin.py");
    let dup_zip = build_minimal_zip(&[
        ("manifest.json", benign.as_bytes()),
        ("MANIFEST.JSON", evil.as_bytes()),
    ]);
    let err = match SafeZipArchive::from_bytes(dup_zip) {
        Ok(_) => panic!("大小写冲突的双 manifest.json 必须被拦截"),
        Err(e) => e,
    };
    assert!(
        err.to_string().contains("重复") || err.to_string().contains("大小写冲突"),
        "unexpected error: {err}"
    );
}

#[test]
fn export_image_blocks_in_place_overwrite_and_library_root_bypass() {
    let tmp = TempDir::new().unwrap();
    let session = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();
    let db_path = session.db_path().to_path_buf();

    let lib_root = tmp.path().join("images");
    fs::create_dir_all(&lib_root).unwrap();
    let orig_img = lib_root.join("sample.png");
    fs::write(&orig_img, crate::media::testdata::solid_png(8, 8, [20, 40, 60, 255])).unwrap();
    let orig_bytes = fs::read(&orig_img).unwrap();

    session
        .db()
        .conn()
        .execute(
            "INSERT INTO library_roots (id, name, root_path, mode, is_offline, created_at, updated_at)
             VALUES ('r1', '主库', ?1, 'managed', 0, 1, 1)",
            [lib_root.to_string_lossy().as_ref()],
        )
        .unwrap();
    session
        .db()
        .conn()
        .execute(
            "INSERT INTO assets
             (id, root_id, rel_path, file_name, ext, file_size, file_hash,
              natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
              rating, note, source_url, is_offline, is_trashed, imported_at, mtime_ms, updated_at, hlc_ts)
             VALUES ('a1', 'r1', 'sample.png', 'sample.png', 'png', 100, 'h1',
                     8, 8, 1.0, 'RGB', 8, 0, '', '', 0, 0, 1, 1, 1, '')",
            [],
        )
        .unwrap();
    session.close().unwrap();

    // 授予 library:read + media:process + fs:read + fs:write（刻意不授 library:write）
    let manifest: PluginManifest = serde_json::from_str(&sample_manifest_json(
        r#"["library:read","media:process","fs:read","fs:write"]"#,
        "plugin.py",
    ))
    .unwrap();
    let ctx = HostRpcContext::new(&manifest, tmp.path(), None, Some(&db_path), false);

    // 1. 仅持 library:read + media:process + fs:write，试图 overwriteOriginal=false 原地覆写原图
    let r1 = dispatch_host_rpc(
        &ctx,
        &RpcRequest::new(
            1,
            "media.exportImage",
            json!({
                "assetId": "a1",
                "outputPath": orig_img.to_string_lossy(),
                "format": "webp",
                "overwriteOriginal": false
            }),
        ),
    );
    assert_eq!(r1.error.as_ref().map(|e| e.code), Some(RPC_ERR_INVALID_PARAMS));

    // 2. 试图省略 assetId 用 sourcePath + overwriteOriginal=true 绕过 library:write 删除/覆写库内原图
    let r2 = dispatch_host_rpc(
        &ctx,
        &RpcRequest::new(
            2,
            "media.exportImage",
            json!({
                "sourcePath": orig_img.to_string_lossy(),
                "outputPath": lib_root.join("sample.webp").to_string_lossy(),
                "format": "webp",
                "overwriteOriginal": true,
                "overwriteConfirmed": true
            }),
        ),
    );
    assert_eq!(r2.error.as_ref().map(|e| e.code), Some(RPC_ERR_PERMISSION_DENIED));

    // 3. 禁止写入 library.db
    let r3 = dispatch_host_rpc(
        &ctx,
        &RpcRequest::new(
            3,
            "media.exportImage",
            json!({
                "assetId": "a1",
                "outputPath": db_path.to_string_lossy(),
                "format": "png",
                "overwriteOriginal": false
            }),
        ),
    );
    assert_eq!(r3.error.as_ref().map(|e| e.code), Some(RPC_ERR_INVALID_PARAMS));
    assert_eq!(fs::read(&orig_img).unwrap(), orig_bytes, "原图不得被篡改");
}

#[test]
fn plugin_ai_complete_requires_library_read_when_asset_ids_present() {
    let tmp = TempDir::new().unwrap();
    let ai_only: PluginManifest =
        serde_json::from_str(&sample_manifest_json(r#"["ai:invoke"]"#, "plugin.py")).unwrap();
    let ai_and_read: PluginManifest = serde_json::from_str(&sample_manifest_json(
        r#"["ai:invoke", "library:read"]"#,
        "plugin.py",
    ))
    .unwrap();

    let ctx_ai_only = HostRpcContext::new(&ai_only, tmp.path(), None, None, false);
    let denied = dispatch_host_rpc(
        &ctx_ai_only,
        &RpcRequest::new(
            201,
            "ai.complete",
            json!({ "prompt": "describe", "assetIds": ["asset_secret"] }),
        ),
    );
    assert_eq!(
        denied.error.as_ref().map(|e| e.code),
        Some(RPC_ERR_PERMISSION_DENIED),
        "仅持 ai:invoke 而无 library:read 的插件不得通过 assetIds 读取库内素材"
    );

    // 不带 assetIds 的纯文本 ai.complete 在仅有 ai:invoke 时应通过权限校验（后续由 bridge 决定结果）
    let text_only = dispatch_host_rpc(
        &ctx_ai_only,
        &RpcRequest::new(202, "ai.complete", json!({ "prompt": "hello" })),
    );
    assert_ne!(
        text_only.error.as_ref().map(|e| e.code),
        Some(RPC_ERR_PERMISSION_DENIED)
    );

    // 同时拥有 ai:invoke + library:read 时通过权限校验
    let ctx_both = HostRpcContext::new(&ai_and_read, tmp.path(), None, None, false);
    let allowed_perm = dispatch_host_rpc(
        &ctx_both,
        &RpcRequest::new(
            203,
            "ai.complete",
            json!({ "prompt": "describe", "assetIds": ["asset_ok"] }),
        ),
    );
    assert_ne!(
        allowed_perm.error.as_ref().map(|e| e.code),
        Some(RPC_ERR_PERMISSION_DENIED)
    );
}

#[test]
fn plugin_export_image_blocks_traversal_lock_and_forged_overwrite_confirmed() {
    let tmp = TempDir::new().unwrap();
    let lib_root = tmp.path().join("secure-lib");
    fs::create_dir_all(&lib_root).unwrap();
    let session = LibrarySession::open(OpenOptions::new(&lib_root)).unwrap();
    let db_path = session.db_path().to_path_buf();

    let orig_img = lib_root.join("sample.png");
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, 2, 2);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[40u8, 120, 200, 255].repeat(4)).unwrap();
    }
    fs::write(&orig_img, &png_bytes).unwrap();
    let conn = session.db().conn();
    conn.execute(
        "INSERT INTO library_roots (id, name, root_path, mode, is_offline, created_at, updated_at)
         VALUES ('r1', '主库', ?1, 'managed', 0, 1, 1)",
        [lib_root.to_string_lossy().as_ref()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO assets (id, root_id, file_name, rel_path, ext, file_size, file_hash, natural_width, natural_height, aspect_ratio, hdr_type, mtime_ms, imported_at, updated_at)
         VALUES ('a1', 'r1', 'sample.png', 'sample.png', 'png', 100, 'h1', 2, 2, 1.0, 'none', 1, 1, 1)",
        [],
    )
    .unwrap();
    session.close().unwrap();

    let full_manifest: PluginManifest = serde_json::from_str(&sample_manifest_json(
        r#"["library:read", "library:write", "media:process", "fs:read", "fs:write"]"#,
        "plugin.py",
    ))
    .unwrap();
    // 宿主侧未核验二次确认（overwrite_confirmed 默认 false）
    let ctx_unconfirmed =
        HostRpcContext::new(&full_manifest, tmp.path(), None, Some(&db_path), false);

    // 1. 插件自行伪造 overwriteConfirmed=true 必须被宿主拦截
    let forged = dispatch_host_rpc(
        &ctx_unconfirmed,
        &RpcRequest::new(
            301,
            "media.exportImage",
            json!({
                "assetId": "a1",
                "outputPath": lib_root.join("sample.webp").to_string_lossy(),
                "format": "webp",
                "overwriteOriginal": true,
                "overwriteConfirmed": true,
            }),
        ),
    );
    assert_eq!(forged.error.as_ref().map(|e| e.code), Some(RPC_ERR_INVALID_PARAMS));
    assert!(orig_img.is_file());
    assert!(!lib_root.join("sample.webp").exists());

    // 2. 含 `..` 且指向库内尚不存在嵌套子目录的路径穿越必须被拦截
    let traversal_path = lib_root
        .join("..")
        .join("secure-lib")
        .join("new_sub")
        .join("evil.png");
    let r_trav = dispatch_host_rpc(
        &ctx_unconfirmed,
        &RpcRequest::new(
            302,
            "media.exportImage",
            json!({
                "assetId": "a1",
                "outputPath": traversal_path.to_string_lossy(),
                "format": "png",
            }),
        ),
    );
    assert_eq!(r_trav.error.as_ref().map(|e| e.code), Some(RPC_ERR_INVALID_PARAMS));
    assert!(!lib_root.join("new_sub").exists());

    // 3. 无 `..` 但落入库根目录尚不存在深层子目录的未追踪导出同样必须被拦截
    let nested_untracked = lib_root.join("deep").join("sub").join("ghost.png");
    let r_nested = dispatch_host_rpc(
        &ctx_unconfirmed,
        &RpcRequest::new(
            303,
            "media.exportImage",
            json!({
                "assetId": "a1",
                "outputPath": nested_untracked.to_string_lossy(),
                "format": "png",
            }),
        ),
    );
    assert_eq!(r_nested.error.as_ref().map(|e| e.code), Some(RPC_ERR_INVALID_PARAMS));
    assert!(!lib_root.join("deep").exists());

    // 4. 禁止写入与 library.db 同级的 .miaopic-lock 锁文件
    let lock_target = db_path.parent().unwrap().join(".miaopic-lock");
    let r_lock = dispatch_host_rpc(
        &ctx_unconfirmed,
        &RpcRequest::new(
            304,
            "media.exportImage",
            json!({
                "assetId": "a1",
                "outputPath": lock_target.to_string_lossy(),
                "format": "png",
            }),
        ),
    );
    assert_eq!(r_lock.error.as_ref().map(|e| e.code), Some(RPC_ERR_INVALID_PARAMS));
    assert!(!lock_target.exists(), "不得创建或篡改同级 .miaopic-lock");
}

