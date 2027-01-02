//! 插件包导入、预检、Zip Slip 防御、覆盖升级与安全卸载单元测试。

use std::collections::HashSet;
use std::fs;

use tempfile::TempDir;

use super::installer::{inspect_plugin_source, install_plugin, uninstall_plugin};
use super::zip_reader::build_stored_zip;

fn demo_manifest(id: &str, version: &str) -> String {
    format!(
        r#"{{
            "id": "{id}",
            "name": "示例第三方插件",
            "version": "{version}",
            "description": "测试导入与升级",
            "author": "Tester",
            "apiVersion": "1.0",
            "minAppVersion": ">=1.0.0",
            "main": "plugin.py",
            "permissions": ["library:read", "meta:write"],
            "activationEvents": ["onAction:run-demo"],
            "contributes": {{
                "actions": [{{
                    "id": "run-demo",
                    "title": "运行示例",
                    "placements": ["inspector", "commandPalette"],
                    "selection": "any"
                }}]
            }}
        }}"#
    )
}

#[test]
fn import_mplugin_archive_nested_upgrade_and_uninstall() {
    let tmp = TempDir::new().unwrap();
    let user_dir = tmp.path().join("user-plugins");
    let official_ids: HashSet<String> = ["miaopic.exif-ai-inspector".to_string()].into();

    // 1. 单层嵌套目录 ZIP（常见打包方式：my-plugin/manifest.json + my-plugin/plugin.py）
    let m1 = demo_manifest("third.demo-py", "1.0.0");
    let zip_v1 = build_stored_zip(&[
        ("demo-folder/manifest.json", m1.as_bytes()),
        ("demo-folder/plugin.py", b"print('v1')\n"),
    ]);
    let pkg_v1 = tmp.path().join("demo-v1.mplugin");
    fs::write(&pkg_v1, zip_v1).unwrap();

    // 预检应正确解包单层目录并识别 Python 运行时
    let preview = inspect_plugin_source(&pkg_v1, Some(&user_dir), &official_ids, &[]).unwrap();
    assert_eq!(preview.manifest.id, "third.demo-py");
    assert_eq!(preview.runtime, "python");
    assert!(preview.entry_exists_in_source);
    assert!(!preview.already_installed);
    assert!(!preview.conflicts_official);

    // 首次安装
    let rep1 = install_plugin(&pkg_v1, &user_dir, &official_ids, &[], false).unwrap();
    assert_eq!(rep1.plugin_id, "third.demo-py");
    assert_eq!(rep1.version, "1.0.0");
    assert!(!rep1.replaced);
    assert!(user_dir.join("third.demo-py").join("plugin.py").is_file());

    // 2. 再次导入 v1.1.0：overwrite=false 必须拦截，overwrite=true 原子覆盖升级
    let m2 = demo_manifest("third.demo-py", "1.1.0");
    let zip_v2 = build_stored_zip(&[
        ("manifest.json", m2.as_bytes()),
        ("plugin.py", b"print('v2')\n"),
    ]);
    let pkg_v2 = tmp.path().join("demo-v2.zip");
    fs::write(&pkg_v2, zip_v2).unwrap();

    let preview2 = inspect_plugin_source(&pkg_v2, Some(&user_dir), &official_ids, &[]).unwrap();
    assert!(preview2.already_installed);
    assert_eq!(preview2.existing_version.as_deref(), Some("1.0.0"));

    assert!(install_plugin(&pkg_v2, &user_dir, &official_ids, &[], false).is_err());
    let rep2 = install_plugin(&pkg_v2, &user_dir, &official_ids, &[], true).unwrap();
    assert!(rep2.replaced);
    assert_eq!(rep2.previous_version.as_deref(), Some("1.0.0"));
    assert_eq!(rep2.version, "1.1.0");
    assert_eq!(
        fs::read_to_string(user_dir.join("third.demo-py").join("plugin.py")).unwrap(),
        "print('v2')\n"
    );

    // 3. 安全卸载
    assert!(uninstall_plugin("third.demo-py", &user_dir).unwrap());
    assert!(!user_dir.join("third.demo-py").exists());
    assert!(!uninstall_plugin("third.demo-py", &user_dir).unwrap());
}

#[test]
fn installer_rejects_zip_slip_and_official_id_conflict() {
    let tmp = TempDir::new().unwrap();
    let user_dir = tmp.path().join("user-plugins");
    let official_ids: HashSet<String> = ["miaopic.exif-ai-inspector".to_string()].into();

    // Zip Slip 攻击包必须拦截
    let m_ok = demo_manifest("third.evil", "1.0.0");
    let evil_zip = build_stored_zip(&[
        ("manifest.json", m_ok.as_bytes()),
        ("../escape.txt", b"pwned"),
    ]);
    let evil_pkg = tmp.path().join("evil.zip");
    fs::write(&evil_pkg, evil_zip).unwrap();
    let err = install_plugin(&evil_pkg, &user_dir, &official_ids, &[], true).unwrap_err();
    assert!(err.to_string().contains("Zip Slip"), "应拦截 Zip Slip: {err}");

    // 覆盖官方内置插件 ID 必须拦截
    let conflict_dir = tmp.path().join("conflict-dir");
    fs::create_dir_all(&conflict_dir).unwrap();
    fs::write(
        conflict_dir.join("manifest.json"),
        demo_manifest("miaopic.exif-ai-inspector", "9.9.9"),
    )
    .unwrap();
    fs::write(conflict_dir.join("plugin.py"), b"pass\n").unwrap();
    let err2 = install_plugin(&conflict_dir, &user_dir, &official_ids, &[], true).unwrap_err();
    assert!(
        err2.to_string().contains("官方内置插件冲突"),
        "应拦截官方 ID 冲突: {err2}"
    );
}

#[test]
fn import_from_local_directory_and_manifest_file() {
    let tmp = TempDir::new().unwrap();
    let src_dir = tmp.path().join("my-local-plugin");
    fs::create_dir_all(src_dir.join("lib")).unwrap();
    fs::write(
        src_dir.join("manifest.json"),
        demo_manifest("third.folder-import", "0.2.0"),
    )
    .unwrap();
    fs::write(src_dir.join("plugin.py"), b"print('ok')\n").unwrap();
    fs::write(src_dir.join("lib/helper.py"), b"X = 1\n").unwrap();

    let user_dir = tmp.path().join("installed");
    let official = HashSet::new();

    // 支持直接传 manifest.json 文件路径
    let rep = install_plugin(
        &src_dir.join("manifest.json"),
        &user_dir,
        &official,
        &[],
        false,
    )
    .unwrap();
    assert_eq!(rep.plugin_id, "third.folder-import");
    assert_eq!(rep.file_count, 3);
    assert!(user_dir
        .join("third.folder-import")
        .join("lib/helper.py")
        .is_file());
}

#[test]
fn installer_rejects_tampered_zip_crc32_and_windows_reserved_names() {
    let tmp = TempDir::new().unwrap();
    let user_dir = tmp.path().join("user-plugins");
    let official = HashSet::new();

    // 1. 篡改 ZIP 文件内有效载荷的单个字节，验证 CRC-32 完整性校验立即拒绝
    let m = demo_manifest("third.crc-tamper", "1.0.0");
    let mut zip_bytes = build_stored_zip(&[
        ("manifest.json", m.as_bytes()),
        ("plugin.py", b"print('legitimate_payload')\n"),
    ]);
    let needle = b"legitimate_payload";
    let pos = zip_bytes
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("应找到未压缩载荷字节");
    zip_bytes[pos] ^= 0x01; // 翻转 1 bit，破坏 CRC-32
    let tampered_pkg = tmp.path().join("tampered.mplugin");
    fs::write(&tampered_pkg, &zip_bytes).unwrap();
    let err = install_plugin(&tampered_pkg, &user_dir, &official, &[], true).unwrap_err();
    assert!(
        err.to_string().contains("CRC-32"),
        "篡改 ZIP 内容后必须触发 CRC-32 校验失败，实际: {err}"
    );

    // 2. Windows 保留设备名（如 CON.txt / NUL）与尾随点路径必须拒绝
    let reserved_zip = build_stored_zip(&[
        ("manifest.json", m.as_bytes()),
        ("plugin.py", b"pass\n"),
        ("sub/CON.txt", b"boom"),
    ]);
    let reserved_pkg = tmp.path().join("reserved.mplugin");
    fs::write(&reserved_pkg, &reserved_zip).unwrap();
    let err2 = install_plugin(&reserved_pkg, &user_dir, &official, &[], true).unwrap_err();
    assert!(
        err2.to_string().contains("保留设备名"),
        "包含 CON.txt 保留设备名的插件包必须被拦截，实际: {err2}"
    );
}

#[test]
fn installer_supports_native_library_plugin_and_host_rejects_sidecar_spawn() {
    let tmp = TempDir::new().unwrap();
    let user_dir = tmp.path().join("user-plugins");
    let official = HashSet::new();

    let manifest = r#"{
        "id": "miaopic-video-ffmpeg",
        "name": "全格式视频播放引擎 (FFmpeg)",
        "version": "1.0.0",
        "description": "FFmpeg 8.1 LGPL 进程内视频解码组件",
        "apiVersion": "1.0",
        "minAppVersion": ">=1.0.0",
        "runtime": "native-library",
        "main": "miaopic_video.dll",
        "permissions": [],
        "activationEvents": ["onVideo"]
    }"#;
    let zip_bytes = build_stored_zip(&[
        ("manifest.json", manifest.as_bytes()),
        ("miaopic_video.dll", b"MZ-fake-dll-bytes"),
    ]);
    let pkg = tmp.path().join("miaopic-video-ffmpeg-v1.0.0-win-x64.mplugin");
    fs::write(&pkg, &zip_bytes).unwrap();

    let preview = inspect_plugin_source(&pkg, Some(&user_dir), &official, &[]).unwrap();
    assert_eq!(preview.runtime, "native-library");
    assert!(preview.entry_exists_in_source);
    assert!(preview.runtime_available);
    assert!(preview.entry_warning.is_none());

    let report = install_plugin(&pkg, &user_dir, &official, &[], true).unwrap();
    assert_eq!(report.plugin_id, "miaopic-video-ffmpeg");
    assert_eq!(report.runtime, "native-library");
    assert!(report.entry_resolved);
    assert!(report.entry_error.is_none());

    let discovered = super::discover_plugins(&[(user_dir.clone(), false)], &[]);
    let loaded = discovered
        .iter()
        .find(|p| p.manifest.id == "miaopic-video-ffmpeg")
        .expect("应发现已安装的 native-library 插件");
    assert!(loaded.is_entry_resolved());
    assert!(loaded.entry_exe.is_none());

    let run_err = super::run_plugin_action(loaded, "noop", &[], None, &super::PluginRunOptions::default())
        .unwrap_err();
    assert!(run_err.to_string().contains("原生动态库"));
}

