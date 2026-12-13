//! Step 2.1 Sidecar 进程隔离插件体系真实进程集成测试。
//!
//! 覆盖：
//! 1. 清单发现（`plugins-official/` 官方插件）与可执行 Sidecar 路径解析；
//! 2. 真实 `miaopic-plugin-sidecar.exe` 进程解析含 Stable Diffusion A1111 PNG Info 的样本并落库；
//! 3. 权限矩阵拦截（缺少 `meta:write` 时宿主拒绝写入）；
//! 4. 超时熔断（`__test_hang` 在 300ms 强杀隔离进程树）；
//! 5. 崩溃隔离（`__test_crash` 非零退出不影响宿主进程）；
//! 6. 插件数据一键清理（`plugin_kv` + `plugin_asset_meta` 归零）。

use std::ffi::CStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::{json, Value};
use tempfile::TempDir;

use crate::error::{free_ffi_result, MiaoFfiErrorCode, MiaoFfiResult};
use crate::library;
use crate::plugin_ops;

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

fn find_sidecar_bin_dir() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let v2_root = manifest_dir.parent().unwrap().parent().unwrap();
    let debug_dir = v2_root.join("target").join("debug");
    if debug_dir.join("miaopic-plugin-sidecar.exe").is_file()
        || debug_dir.join("miaopic-plugin-sidecar").is_file()
    {
        return debug_dir;
    }
    v2_root.join("target").join("release")
}

/// 构造一个带真实 `tEXt`（Stable Diffusion A1111 `parameters`）块的最小合法 PNG 文件。
fn write_png_with_a1111_params(path: &Path, params_text: &str) {
    let mut out = Vec::new();
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let push_chunk = |dst: &mut Vec<u8>, ctype: &[u8; 4], data: &[u8]| {
        dst.extend_from_slice(&(data.len() as u32).to_be_bytes());
        dst.extend_from_slice(ctype);
        dst.extend_from_slice(data);
        // 测试解析器仅校验长度与块类型，填 4 字节占位 CRC 即可
        dst.extend_from_slice(&[0u8; 4]);
    };

    // 最小 1x1 IHDR
    push_chunk(&mut out, b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0]);
    let mut text_chunk = Vec::new();
    text_chunk.extend_from_slice(b"parameters");
    text_chunk.push(0);
    text_chunk.extend_from_slice(params_text.as_bytes());
    push_chunk(&mut out, b"tEXt", &text_chunk);
    push_chunk(&mut out, b"IEND", &[]);
    fs::write(path, out).unwrap();
}

#[test]
fn step21_sidecar_exif_ai_permissions_timeout_crash_and_cleanup() {
    let _serial = crate::step12_tests::SERIAL.lock().unwrap();
    let bin_dir = find_sidecar_bin_dir();
    let has_bin = bin_dir.join("miaopic-plugin-sidecar.exe").is_file()
        || bin_dir.join("miaopic-plugin-sidecar").is_file();
    assert!(
        has_bin,
        "请先构建 miaopic-plugin-sidecar 二进制（已检查 {}）",
        bin_dir.display()
    );

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let v2_root = manifest_dir.parent().unwrap().parent().unwrap();
    let official_dir = v2_root.join("plugins-official");

    let tmp = TempDir::new().unwrap();
    let lib_dir = tmp.path().join("lib");
    let db_path = lib_dir.join("library.db");
    let (open_code, _, open_msg) = take_json(library::open_library_sync(&db_path, false, false));
    assert_eq!(open_code, MiaoFfiErrorCode::Ok, "open_library: {open_msg}");

    // 写入带 A1111 生成参数的真实 PNG 并入库
    let img_dir = tmp.path().join("samples");
    fs::create_dir_all(&img_dir).unwrap();
    let ai_png = img_dir.join("sd_cyberpunk.png");
    write_png_with_a1111_params(
        &ai_png,
        "masterpiece, cyberpunk cat studio\nNegative prompt: blurry, lowres\nSteps: 28, Sampler: DPM++ 2M Karras, CFG scale: 7.5, Seed: 12345678, Model: sdxl_base_1.0",
    );

    let db = miaopic_core::db::conn::Db::open(&db_path, miaopic_core::db::conn::OpenMode::ReadWrite)
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO library_roots (id,name,root_path,mode,is_offline,created_at,updated_at)
             VALUES ('root_s21','Samples',?1,'indexed',0,1,1)",
            [img_dir.to_string_lossy().as_ref()],
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO assets (id,root_id,rel_path,file_name,ext,file_size,file_hash,natural_width,natural_height,aspect_ratio,imported_at,updated_at)
             VALUES ('asset_ai_1','root_s21','sd_cyberpunk.png','sd_cyberpunk.png','png',256,'hash_ai1',1024,1024,1.0,1,1)",
            [],
        )
        .unwrap();
    let _ = db.close();

    // 1. 列出官方插件
    let list_req = json!({
        "officialDirs": [official_dir.to_string_lossy()],
        "userDirs": [],
        "binDirs": [bin_dir.to_string_lossy()],
    })
    .to_string();
    let (lc, lp, lm) = take_json(plugin_ops::plugin_list_sync(&list_req, Some(&db_path)));
    assert_eq!(lc, MiaoFfiErrorCode::Ok, "plugin_list: {lm}");
    let plugins = lp["plugins"].as_array().unwrap();
    assert_eq!(plugins.len(), 1, "应发现 1 款官方插件");
    assert!(plugins.iter().all(|p| p["entryResolved"] == true));

    // 2. 在隔离 Sidecar 进程运行 EXIF/AI 解析并校验落库元数据
    let run_ai = json!({
        "pluginId": "miaopic.exif-ai-inspector",
        "actionId": "extract-ai-exif",
        "assetIds": ["asset_ai_1"],
        "officialDirs": [official_dir.to_string_lossy()],
        "binDirs": [bin_dir.to_string_lossy()],
    })
    .to_string();
    let (rc, rp, rm) = take_json(plugin_ops::plugin_run_action_sync(Some(&db_path), &run_ai));
    assert_eq!(rc, MiaoFfiErrorCode::Ok, "run_ai failed: {rm}");
    assert_eq!(rp["ok"], true);
    assert_eq!(rp["refreshInspector"], true);
    assert_eq!(rp["details"]["parsedAssets"], 1);

    let (mc, mp, _) = take_json(plugin_ops::plugin_asset_meta_sync(&db_path, "asset_ai_1"));
    assert_eq!(mc, MiaoFfiErrorCode::Ok);
    let items = mp["items"].as_array().unwrap();
    assert!(items.iter().any(|i| i["metaKey"] == "ai.model" && i["metaValue"] == "sdxl_base_1.0"));
    assert!(items.iter().any(|i| i["metaKey"] == "ai.steps" && i["numValue"] == 28.0));
    assert!(items.iter().any(|i| i["metaKey"] == "ai.prompt"));

    // 3. 权限矩阵校验：构造只带 library:read 的第三方插件尝试写元数据 -> 必被拒绝
    //    同时验证第三方插件不得回退借用宿主 binDirs，必须自带插件目录内的可执行文件。
    let user_plugins = tmp.path().join("user-plugins");
    let ro_plugin = user_plugins.join("thirdparty.readonly");
    fs::create_dir_all(&ro_plugin).unwrap();
    let sidecar_src = if bin_dir.join("miaopic-plugin-sidecar.exe").is_file() {
        bin_dir.join("miaopic-plugin-sidecar.exe")
    } else {
        bin_dir.join("miaopic-plugin-sidecar")
    };
    let sidecar_name = sidecar_src.file_name().unwrap();
    fs::write(
        ro_plugin.join("manifest.json"),
        r#"{
            "id": "thirdparty.readonly",
            "name": "只读越权测试插件",
            "version": "1.0.0",
            "apiVersion": "1.0",
            "minAppVersion": ">=2.0.0",
            "main": "miaopic-plugin-sidecar",
            "permissions": ["library:read"],
            "activationEvents": ["onAction:__test_unauthorized_write"]
        }"#,
    )
    .unwrap();
    let run_unauth = json!({
        "pluginId": "thirdparty.readonly",
        "actionId": "__test_unauthorized_write",
        "assetIds": ["asset_ai_1"],
        "userDirs": [user_plugins.to_string_lossy()],
        "binDirs": [bin_dir.to_string_lossy()],
    })
    .to_string();
    // 尚未将二进制放入插件自身目录时，严禁通过 binDirs 逃逸启动宿主目录程序
    let (bc, _, bm) = take_json(plugin_ops::plugin_run_action_sync(Some(&db_path), &run_unauth));
    assert_ne!(bc, MiaoFfiErrorCode::Ok, "未自带入口的第三方插件不得借 binDirs 启动: {bm}");

    // 将可执行文件放入插件自身目录后，再验证只读插件越权写元数据必被拒绝
    fs::copy(&sidecar_src, ro_plugin.join(sidecar_name)).unwrap();
    let (uc, _, um) = take_json(plugin_ops::plugin_run_action_sync(Some(&db_path), &run_unauth));
    assert_ne!(uc, MiaoFfiErrorCode::Ok, "越权写入必须被宿主拒绝");
    assert!(um.contains("ERR_PERMISSION_DENIED"), "应返回权限拒绝错误: {um}");

    // 5. 超时熔断 + Job Object 强杀测试（__test_hang 睡眠 30s，250ms 内强制熔断）
    let t0 = Instant::now();
    let run_hang = json!({
        "pluginId": "miaopic.exif-ai-inspector",
        "actionId": "__test_hang",
        "officialDirs": [official_dir.to_string_lossy()],
        "binDirs": [bin_dir.to_string_lossy()],
        "timeoutMs": 250,
    })
    .to_string();
    let (hc, _, hm) = take_json(plugin_ops::plugin_run_action_sync(Some(&db_path), &run_hang));
    assert_ne!(hc, MiaoFfiErrorCode::Ok);
    assert!(hm.contains("超时熔断"), "应触发超时熔断: {hm}");
    assert!(t0.elapsed().as_secs() < 5, "超时强杀不应阻塞超过 5 秒");

    // 6. 崩溃隔离测试（__test_crash exit=139）
    let run_crash = json!({
        "pluginId": "miaopic.exif-ai-inspector",
        "actionId": "__test_crash",
        "officialDirs": [official_dir.to_string_lossy()],
        "binDirs": [bin_dir.to_string_lossy()],
    })
    .to_string();
    let (cc, _, cm) = take_json(plugin_ops::plugin_run_action_sync(Some(&db_path), &run_crash));
    assert_ne!(cc, MiaoFfiErrorCode::Ok);
    assert!(cm.contains("崩溃"), "应安全捕获子进程崩溃: {cm}");

    // 7. 清理插件数据
    let (clc, clp, _) = take_json(plugin_ops::plugin_cleanup_data_sync(
        &db_path,
        "miaopic.exif-ai-inspector",
    ));
    assert_eq!(clc, MiaoFfiErrorCode::Ok);
    assert!(clp["metaDeleted"].as_u64().unwrap() >= 6);
    assert_eq!(clp["kvDeleted"].as_u64().unwrap(), 1);

    // 8. 端到端测试第三方 Python SDK 插件导入、设置保存、运行与卸载
    let py_example = v2_root
        .join("sdk")
        .join("examples")
        .join("resolution-tagger-python");
    let canonical_py_sdk = v2_root.join("sdk").join("python").join("miaopic_sdk.py");
    if py_example.is_dir()
        && canonical_py_sdk.is_file()
        && miaopic_core::plugin::is_runtime_available(miaopic_core::plugin::PluginRuntime::Python)
    {
        // 模拟打包器将规范单文件 SDK 随示例插件打入待导入目录
        let staged_py_src = tmp.path().join("staged-resolution-tagger-python");
        fs::create_dir_all(&staged_py_src).unwrap();
        for entry in fs::read_dir(&py_example).unwrap() {
            let p = entry.unwrap().path();
            if p.is_file() {
                fs::copy(&p, staged_py_src.join(p.file_name().unwrap())).unwrap();
            }
        }
        fs::copy(&canonical_py_sdk, staged_py_src.join("miaopic_sdk.py")).unwrap();

        let imported_root = tmp.path().join("imported-user-plugins");
        let inspect_req = json!({
            "sourcePath": staged_py_src.to_string_lossy(),
            "officialDirs": [official_dir.to_string_lossy()],
            "userPluginsDir": imported_root.to_string_lossy(),
            "binDirs": [bin_dir.to_string_lossy()],
        })
        .to_string();
        let (sc, sp, sm) = take_json(crate::plugin_mgmt_ops::plugin_inspect_source_sync(&inspect_req));
        assert_eq!(sc, MiaoFfiErrorCode::Ok, "inspect python plugin failed: {sm}");
        assert_eq!(sp["manifest"]["id"], "demo.resolution-tagger");
        assert_eq!(sp["runtime"], "python");
        assert_eq!(sp["entryExistsInSource"], true);

        let import_req = json!({
            "sourcePath": staged_py_src.to_string_lossy(),
            "userPluginsDir": imported_root.to_string_lossy(),
            "officialDirs": [official_dir.to_string_lossy()],
            "binDirs": [bin_dir.to_string_lossy()],
            "overwrite": true,
        })
        .to_string();
        let (imc, imp, imm) = take_json(crate::plugin_mgmt_ops::plugin_import_sync(&import_req));
        assert_eq!(imc, MiaoFfiErrorCode::Ok, "import python plugin failed: {imm}");
        assert_eq!(imp["pluginId"], "demo.resolution-tagger");
        assert_eq!(imp["entryResolved"], true);

        // 保存自定义插件设置并刷新列表同步 searchFields
        let save_req = json!({
            "pluginId": "demo.resolution-tagger",
            "settings": { "autoTag": true, "tagPrefix": "SPEC/", "min4kLongEdge": 1000 }
        })
        .to_string();
        let (svc, _, svm) = take_json(crate::plugin_mgmt_ops::plugin_save_settings_sync(&db_path, &save_req));
        assert_eq!(svc, MiaoFfiErrorCode::Ok, "save settings failed: {svm}");

        let run_py = json!({
            "pluginId": "demo.resolution-tagger",
            "actionId": "analyze-spec",
            "assetIds": ["asset_ai_1"],
            "userDirs": [imported_root.to_string_lossy()],
            "placement": "inspector",
        })
        .to_string();
        let (pyc, pyp, pym) = take_json(plugin_ops::plugin_run_action_sync(Some(&db_path), &run_py));
        assert_eq!(pyc, MiaoFfiErrorCode::Ok, "run python plugin failed: {pym}");
        assert_eq!(pyp["ok"], true);
        assert_eq!(pyp["refreshInspector"], true);
        assert_eq!(pyp["refreshLibrary"], true);

        // 卸载第三方插件并连同数据清理
        let uninst_req = json!({
            "pluginId": "demo.resolution-tagger",
            "userPluginsDir": imported_root.to_string_lossy(),
            "cleanupData": true,
        })
        .to_string();
        let (unc, unp, unm) = take_json(crate::plugin_mgmt_ops::plugin_uninstall_sync(Some(&db_path), &uninst_req));
        assert_eq!(unc, MiaoFfiErrorCode::Ok, "uninstall failed: {unm}");
        assert_eq!(unp["removed"], true);
        assert!(!imported_root.join("demo.resolution-tagger").exists());
    }

    let _ = take_json(library::close_library_sync(None, Some(&db_path)));
}
