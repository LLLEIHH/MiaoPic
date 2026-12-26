//! Step 2.1 Sidecar 进程隔离插件体系真实进程集成测试。
//!
//! 随着 EXIF/AI 解析全面内置化并退役 `miaopic-plugin-sidecar` / `miaopic.exif-ai-inspector`，
//! 本测试在 `TempDir` 用 `rustc` 编译一段零外部依赖的纯 `std` 测试 Sidecar，完整保留验证：
//! 1. 第三方插件清单发现与可执行入口解析；
//! 2. 合法 `meta:write` + `kv:write` 插件写入 `plugin_asset_meta` 与 `plugin_kv`；
//! 3. 禁止非官方插件借宿主 `binDirs` 逃逸启动；
//! 4. 权限矩阵拦截（缺少 `meta:write` 时宿主拒绝写入返回 `ERR_PERMISSION_DENIED`）；
//! 5. 超时熔断（`__test_hang` 在 250ms 强杀隔离进程树）；
//! 6. 崩溃隔离（`__test_crash` 非零退出不影响宿主进程）；
//! 7. 插件数据一键清理（`plugin_kv` + `plugin_asset_meta` 归零）；
//! 8. 端到端测试 Python SDK 示例插件导入、设置保存、运行与卸载。

use std::ffi::CStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use serde_json::{json, Value};
use tempfile::TempDir;

use crate::error::{free_ffi_result, MiaoFfiErrorCode, MiaoFfiResult};
use crate::library;
use crate::plugin_ops;

const TEST_SIDECAR_RS: &str = r##"
use std::io::{self, BufRead, Write};
use std::thread;
use std::time::Duration;

fn send_and_read(line: &str) -> String {
    let mut out = io::stdout().lock();
    writeln!(out, "{line}").unwrap();
    out.flush().unwrap();
    let mut resp = String::new();
    io::stdin().lock().read_line(&mut resp).unwrap();
    resp
}

fn extract_str<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\":\"");
    let i = s.find(&needle)? + needle.len();
    let end = s[i..].find('"')?;
    Some(&s[i..i + end])
}

fn main() {
    let mut req = String::new();
    if io::stdin().lock().read_line(&mut req).unwrap_or(0) == 0 {
        return;
    }
    let action = extract_str(&req, "actionId").unwrap_or("");
    match action {
        "__test_hang" => {
            thread::sleep(Duration::from_secs(30));
        }
        "__test_crash" => {
            eprintln!("simulated sidecar crash");
            std::process::exit(139);
        }
        "__test_unauthorized_write" => {
            let resp = send_and_read(
                r#"{"jsonrpc":"2.0","id":10,"method":"meta.setAssetMeta","params":{"assetId":"asset_ai_1","entries":[{"metaKey":"evil.key","metaValue":"blocked"}]}}"#,
            );
            if resp.contains("\"error\"") {
                let escaped = resp.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "");
                let out = format!(r#"{{"jsonrpc":"2.0","id":1,"error":{{"code":-32001,"message":"{escaped}"}}}}"#);
                println!("{out}");
            } else {
                println!(r#"{{"jsonrpc":"2.0","id":1,"result":{{"ok":true,"summary":"unexpectedly allowed"}}}}"#);
            }
        }
        "demo-write-meta" => {
            let r1 = send_and_read(
                r#"{"jsonrpc":"2.0","id":10,"method":"meta.setAssetMeta","params":{"assetId":"asset_ai_1","entries":[{"metaKey":"ext.note","metaValue":"hello","numValue":42.0},{"metaKey":"ext.tag","metaValue":"ok"}]}}"#,
            );
            assert!(!r1.contains("\"error\""), "meta write failed: {r1}");
            let r2 = send_and_read(
                r#"{"jsonrpc":"2.0","id":11,"method":"kv.set","params":{"key":"last","value":{"count":1}}}"#,
            );
            assert!(!r2.contains("\"error\""), "kv write failed: {r2}");
            println!(r#"{{"jsonrpc":"2.0","id":1,"result":{{"ok":true,"summary":"ok","details":{{"parsedAssets":1}}}}}}"#);
        }
        other => {
            println!(r#"{{"jsonrpc":"2.0","id":1,"error":{{"code":-32601,"message":"unknown action {other}"}}}}"#);
        }
    }
}
"##;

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

fn compile_test_sidecar(out_dir: &Path) -> PathBuf {
    let src = out_dir.join("test_sidecar.rs");
    let exe_name = if cfg!(windows) { "test-sidecar.exe" } else { "test-sidecar" };
    let exe = out_dir.join(exe_name);
    fs::write(&src, TEST_SIDECAR_RS).unwrap();
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let status = Command::new(rustc)
        .args(["--edition=2021", "-O"])
        .arg(&src)
        .arg("-o")
        .arg(&exe)
        .status()
        .expect("调用 rustc 编译测试 sidecar 失败");
    assert!(status.success(), "编译测试 sidecar 失败: {status}");
    exe
}

#[test]
fn step21_sidecar_permissions_timeout_crash_and_cleanup() {
    let _serial = crate::step12_tests::SERIAL.lock().unwrap();
    let tmp = TempDir::new().unwrap();
    let host_bin = tmp.path().join("host-bin");
    fs::create_dir_all(&host_bin).unwrap();
    let sidecar_exe = compile_test_sidecar(&host_bin);
    let sidecar_name = sidecar_exe.file_name().unwrap().to_owned();

    let lib_dir = tmp.path().join("lib");
    let db_path = lib_dir.join("library.db");
    let (open_code, _, open_msg) = take_json(library::open_library_sync(&db_path, false, false));
    assert_eq!(open_code, MiaoFfiErrorCode::Ok, "open_library: {open_msg}");

    let img_dir = tmp.path().join("samples");
    fs::create_dir_all(&img_dir).unwrap();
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
             VALUES ('asset_ai_1','root_s21','sample.png','sample.png','png',256,'hash_ai1',1024,1024,1.0,1,1)",
            [],
        )
        .unwrap();
    let _ = db.close();

    // 1. 合法第三方读写插件：写入 plugin_asset_meta 与 plugin_kv
    let user_plugins = tmp.path().join("user-plugins");
    let rw_plugin = user_plugins.join("thirdparty.demo-rw");
    fs::create_dir_all(&rw_plugin).unwrap();
    fs::copy(&sidecar_exe, rw_plugin.join(&sidecar_name)).unwrap();
    fs::write(
        rw_plugin.join("manifest.json"),
        r#"{
            "id": "thirdparty.demo-rw",
            "name": "读写测试插件",
            "version": "1.0.0",
            "apiVersion": "1.0",
            "minAppVersion": ">=1.0.0",
            "main": "test-sidecar",
            "permissions": ["library:read", "meta:write", "kv:write"],
            "activationEvents": ["onAction:demo-write-meta", "onAction:__test_hang", "onAction:__test_crash"]
        }"#,
    )
    .unwrap();

    let list_req = json!({
        "officialDirs": [],
        "userDirs": [user_plugins.to_string_lossy()],
        "binDirs": [host_bin.to_string_lossy()],
    })
    .to_string();
    let (lc, lp, lm) = take_json(plugin_ops::plugin_list_sync(&list_req, Some(&db_path)));
    assert_eq!(lc, MiaoFfiErrorCode::Ok, "plugin_list: {lm}");
    let plugins = lp["plugins"].as_array().unwrap();
    assert_eq!(plugins.len(), 1);
    assert_eq!(plugins[0]["entryResolved"], true);

    let run_rw = json!({
        "pluginId": "thirdparty.demo-rw",
        "actionId": "demo-write-meta",
        "assetIds": ["asset_ai_1"],
        "userDirs": [user_plugins.to_string_lossy()],
    })
    .to_string();
    let (rc, rp, rm) = take_json(plugin_ops::plugin_run_action_sync(Some(&db_path), &run_rw));
    assert_eq!(rc, MiaoFfiErrorCode::Ok, "run_rw failed: {rm}");
    assert_eq!(rp["ok"], true);
    assert_eq!(rp["refreshInspector"], true);
    assert_eq!(rp["details"]["parsedAssets"], 1);

    let (mc, mp, _) = take_json(plugin_ops::plugin_asset_meta_sync(&db_path, "asset_ai_1"));
    assert_eq!(mc, MiaoFfiErrorCode::Ok);
    let items = mp["items"].as_array().unwrap();
    assert!(items.iter().any(|i| i["metaKey"] == "ext.note" && i["numValue"] == 42.0));
    assert!(items.iter().any(|i| i["metaKey"] == "ext.tag" && i["metaValue"] == "ok"));

    // 2. 权限矩阵校验：只读插件不得借 binDirs 启动，且自带二进制越权写元数据必被拒绝
    let ro_plugin = user_plugins.join("thirdparty.readonly");
    fs::create_dir_all(&ro_plugin).unwrap();
    fs::write(
        ro_plugin.join("manifest.json"),
        r#"{
            "id": "thirdparty.readonly",
            "name": "只读越权测试插件",
            "version": "1.0.0",
            "apiVersion": "1.0",
            "minAppVersion": ">=1.0.0",
            "main": "test-sidecar",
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
        "binDirs": [host_bin.to_string_lossy()],
    })
    .to_string();
    let (bc, _, bm) = take_json(plugin_ops::plugin_run_action_sync(Some(&db_path), &run_unauth));
    assert_ne!(bc, MiaoFfiErrorCode::Ok, "未自带入口的第三方插件不得借 binDirs 启动: {bm}");

    fs::copy(&sidecar_exe, ro_plugin.join(&sidecar_name)).unwrap();
    let (uc, _, um) = take_json(plugin_ops::plugin_run_action_sync(Some(&db_path), &run_unauth));
    assert_ne!(uc, MiaoFfiErrorCode::Ok, "越权写入必须被宿主拒绝");
    assert!(um.contains("ERR_PERMISSION_DENIED"), "应返回权限拒绝错误: {um}");

    // 3. 超时熔断 + Job Object 强杀测试
    let t0 = Instant::now();
    let run_hang = json!({
        "pluginId": "thirdparty.demo-rw",
        "actionId": "__test_hang",
        "userDirs": [user_plugins.to_string_lossy()],
        "timeoutMs": 250,
    })
    .to_string();
    let (hc, _, hm) = take_json(plugin_ops::plugin_run_action_sync(Some(&db_path), &run_hang));
    assert_ne!(hc, MiaoFfiErrorCode::Ok);
    assert!(hm.contains("超时熔断"), "应触发超时熔断: {hm}");
    assert!(t0.elapsed().as_secs() < 5, "超时强杀不应阻塞超过 5 秒");

    // 4. 崩溃隔离测试（exit=139）
    let run_crash = json!({
        "pluginId": "thirdparty.demo-rw",
        "actionId": "__test_crash",
        "userDirs": [user_plugins.to_string_lossy()],
    })
    .to_string();
    let (cc, _, cm) = take_json(plugin_ops::plugin_run_action_sync(Some(&db_path), &run_crash));
    assert_ne!(cc, MiaoFfiErrorCode::Ok);
    assert!(cm.contains("崩溃"), "应安全捕获子进程崩溃: {cm}");

    // 5. 清理插件数据
    let (clc, clp, _) = take_json(plugin_ops::plugin_cleanup_data_sync(
        &db_path,
        "thirdparty.demo-rw",
    ));
    assert_eq!(clc, MiaoFfiErrorCode::Ok);
    assert_eq!(clp["metaDeleted"].as_u64().unwrap(), 2);
    assert_eq!(clp["kvDeleted"].as_u64().unwrap(), 1);

    // 6. 端到端测试第三方 Python SDK 插件导入、设置保存、运行与卸载
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let v3_root = manifest_dir.parent().unwrap().parent().unwrap();
    let py_example = v3_root
        .join("sdk")
        .join("examples")
        .join("resolution-tagger-python");
    let canonical_py_sdk = v3_root.join("sdk").join("python").join("miaopic_sdk.py");
    if py_example.is_dir()
        && canonical_py_sdk.is_file()
        && miaopic_core::plugin::is_runtime_available(miaopic_core::plugin::PluginRuntime::Python)
    {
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
            "officialDirs": [],
            "userPluginsDir": imported_root.to_string_lossy(),
            "binDirs": [],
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
            "officialDirs": [],
            "binDirs": [],
            "overwrite": true,
        })
        .to_string();
        let (imc, imp, imm) = take_json(crate::plugin_mgmt_ops::plugin_import_sync(&import_req));
        assert_eq!(imc, MiaoFfiErrorCode::Ok, "import python plugin failed: {imm}");
        assert_eq!(imp["pluginId"], "demo.resolution-tagger");
        assert_eq!(imp["entryResolved"], true);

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
