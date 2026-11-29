//! Sidecar 插件宿主单元测试（清单校验、路径穿越拦截、权限矩阵、Job Object 隔离与 RPC 转发）。

use std::fs;
use std::path::Path;

use serde_json::json;
use tempfile::TempDir;

use crate::db::plugin_store;
use crate::db::{LibrarySession, OpenOptions};

use super::manifest::{discover_plugins, load_plugin_dir, PluginManifest};
use super::protocol::{RpcRequest, RPC_ERR_PERMISSION_DENIED, RPC_ERR_READ_ONLY};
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
                    "placements": ["inspector", "multiSelectBar"],
                    "selection": "any"
                }}]
            }}
        }}"#
    )
}

#[test]
fn manifest_rejects_path_traversal_and_unknown_permission() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("bad-path");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("manifest.json"),
        sample_manifest_json(r#"["library:read"]"#, "../evil.exe"),
    )
    .unwrap();
    assert!(
        load_plugin_dir(&dir, &[], false).is_err(),
        "应拦截 .. 路径穿越"
    );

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
    assert!(list[0].entry_exe.as_ref().is_some_and(|p| p.ends_with("sidecar.exe")));
}

#[test]
fn rpc_dispatch_enforces_permission_matrix_and_read_only_guard() {
    let tmp = TempDir::new().unwrap();
    let session = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();
    let db_path = session.db_path().to_path_buf();

    // 插入最小根卷与素材供元数据测试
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
            "INSERT INTO assets (id,root_id,rel_path,file_name,ext,file_size,file_hash,imported_at,updated_at)
             VALUES ('a1','r1','demo.png','demo.png','png',128,'h1',1,1)",
            [],
        )
        .unwrap();
    session.close().unwrap();

    // 1. 仅声明 library:read 的插件尝试写 meta 应被权限矩阵拦截
    let ro_manifest: PluginManifest =
        serde_json::from_str(&sample_manifest_json(r#"["library:read"]"#, "bin.exe")).unwrap();
    let ctx_denied = HostRpcContext {
        manifest: &ro_manifest,
        plugin_dir: tmp.path(),
        db_path: Some(&db_path),
        read_only: false,
    };
    let write_req = RpcRequest::new(
        2,
        "meta.setAssetMeta",
        json!({
            "assetId": "a1",
            "entries": [{ "metaKey": "ai.model", "metaValue": "SDXL", "numValue": null }]
        }),
    );
    let resp = dispatch_host_rpc(&ctx_denied, &write_req);
    assert_eq!(resp.error.as_ref().unwrap().code, RPC_ERR_PERMISSION_DENIED);

    // 2. 声明 meta:write + kv:write，但库只读模式应返回 RPC_ERR_READ_ONLY
    let rw_manifest: PluginManifest = serde_json::from_str(&sample_manifest_json(
        r#"["library:read","meta:write","kv:write"]"#,
        "bin.exe",
    ))
    .unwrap();
    let ctx_ro_db = HostRpcContext {
        manifest: &rw_manifest,
        plugin_dir: tmp.path(),
        db_path: Some(&db_path),
        read_only: true,
    };
    let resp_ro = dispatch_host_rpc(&ctx_ro_db, &write_req);
    assert_eq!(resp_ro.error.as_ref().unwrap().code, RPC_ERR_READ_ONLY);

    // 3. 读写模式 + 权限齐备：写入元数据与 KV 成功落库，随后可读回
    let ctx_ok = HostRpcContext {
        manifest: &rw_manifest,
        plugin_dir: tmp.path(),
        db_path: Some(&db_path),
        read_only: false,
    };
    let resp_ok = dispatch_host_rpc(&ctx_ok, &write_req);
    assert!(resp_ok.error.is_none());
    assert_eq!(resp_ok.result.unwrap()["written"], 1);

    let kv_req = RpcRequest::new(3, "kv.set", json!({ "key": "last", "value": { "n": 42 } }));
    assert!(dispatch_host_rpc(&ctx_ok, &kv_req).error.is_none());

    let kv_get_req = RpcRequest::new(4, "kv.get", json!({ "key": "last" }));
    let kv_resp = dispatch_host_rpc(&ctx_ok, &kv_get_req);
    assert_eq!(kv_resp.result.unwrap()["n"], 42);

    let verify = LibrarySession::open(OpenOptions::new(Path::new(tmp.path()))).unwrap();
    let entries =
        plugin_store::meta_list_for_asset(verify.db().conn(), "a1", Some(&rw_manifest.id))
            .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].meta_key, "ai.model");
    assert_eq!(entries[0].meta_value, "SDXL");
    verify.close().unwrap();
}
