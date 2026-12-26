//! Step 1.7 Phase 1 同步兜底单元测试：
//! - 托管库相对路径校验与整库搬迁自动重绑
//! - `.miaopic-lock` 并发拦截 / 只读打开 / 强制接管
//! - `PRAGMA wal_checkpoint(TRUNCATE)` 刷盘截断 WAL

use std::fs;
use std::sync::Mutex;

use rusqlite::params;
use tempfile::TempDir;

use super::*;
use crate::db::lock::LOCK_FILE_NAME;
use crate::import::{plan_import, run_import, ImportMode, ImportOptions, NoopSink};

/// 串行化修改进程全局库会话状态的单元测试，避免 `cargo test` 并行推进 `SESSION_GEN` 互相误杀。
static SESSION_TEST_MUTEX: Mutex<()> = Mutex::new(());

/// 最小合法 1×1 PNG（供托管导入实测相对路径）
fn tiny_png() -> Vec<u8> {
    let mut img = image::RgbaImage::new(2, 2);
    img.put_pixel(0, 0, image::Rgba([255, 80, 40, 255]));
    let mut buf = Vec::new();
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
        .unwrap();
    buf
}

#[test]
fn safe_relative_posix_path_rejects_absolute_drive_backslash_and_traversal() {
    assert!(is_safe_relative_posix_path("images/a3/a3f90123456789ab.png"));
    assert!(is_safe_relative_posix_path("foo.jpg"));

    assert!(!is_safe_relative_posix_path(""));
    assert!(!is_safe_relative_posix_path("/images/a.png"));
    assert!(!is_safe_relative_posix_path("C:/images/a.png"));
    assert!(!is_safe_relative_posix_path("D:images/a.png"));
    assert!(!is_safe_relative_posix_path("images\\a3\\a.png"));
    assert!(!is_safe_relative_posix_path("images/../secret.png"));
    assert!(!is_safe_relative_posix_path("images/./a.png"));
}

#[test]
fn managed_library_stores_strict_relative_paths_and_survives_directory_relocation() {
    let src_dir = TempDir::new().unwrap();
    let lib_a = TempDir::new().unwrap();
    let lib_b = TempDir::new().unwrap();

    let src_img = src_dir.path().join("sample.png");
    fs::write(&src_img, tiny_png()).unwrap();

    // 在机器 A（lib_a）创建托管库并导入素材
    let db_a = lib_a.path().join("miaopic.db");
    let mut db = Db::open(&db_a, OpenMode::ReadWrite).unwrap();
    migrate(db.conn_mut()).unwrap();
    let root = crate::db::roots::create(
        db.conn(),
        crate::db::roots::NewLibraryRoot {
            name: "托管主库",
            root_path: &lib_a.path().to_string_lossy(),
            volume_id: None,
            mode: crate::db::roots::RootMode::Managed,
        },
    )
    .unwrap();

    let plan = plan_import(&[src_img.to_string_lossy().into_owned()]).unwrap();
    let mut opts = ImportOptions::new(root.id.clone(), lib_a.path());
    opts.mode = ImportMode::Managed;
    let out = run_import(db.conn_mut(), &plan, &opts, None, &NoopSink, "t1").unwrap();
    assert_eq!(out.created, 1);

    // 1. 体检报告：100% 相对路径，0 违规
    let report = verify_managed_relative_paths(db.conn()).unwrap();
    assert_eq!(report.total_managed_assets, 1);
    assert_eq!(report.valid_relative_paths, 1);
    assert!(report.violations.is_empty());

    // 2. 刷盘关闭（模拟网盘/NAS 同步前收尾）
    db.wal_checkpoint_truncate().unwrap();
    db.close().unwrap();

    // 3. 把整个托管库目录复制到机器 B 的新路径（lib_b）
    copy_dir_recursive(lib_a.path(), lib_b.path());
    let db_b = lib_b.path().join("miaopic.db");

    // 在机器 B 打开库：自动重绑 managed 根路径
    let db2 = Db::open(&db_b, OpenMode::ReadWrite).unwrap();
    let rebound = rebind_managed_roots_to_dir(db2.conn(), lib_b.path()).unwrap();
    assert_eq!(rebound, 1);

    let cards = crate::db::query_assets(db2.conn(), &crate::db::AssetQuery::default()).unwrap();
    assert_eq!(cards.len(), 1);
    assert!(
        std::path::Path::new(&cards[0].abs_path).is_file(),
        "搬迁到新目录后托管素材应可直接访问，实际: {}",
        cards[0].abs_path
    );
    db2.close().unwrap();
}

#[test]
fn wal_checkpoint_truncate_flushes_wal_to_zero_bytes() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("miaopic.db");

    {
        let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        db.conn()
            .execute(
                "INSERT INTO library_roots (id,name,root_path,mode,is_offline,created_at,updated_at)
                 VALUES ('r1','测试','D:/x','managed',0,1,1)",
                params![],
            )
            .unwrap();
    }

    let stats = checkpoint_truncate(&db_path).unwrap();
    assert_eq!(stats.busy, 0, "无其它持锁连接时 checkpoint 不应阻塞");
    assert_eq!(stats.wal_size_bytes, 0, "TRUNCATE 后 -wal 应被截断为 0 字节");
}

#[test]
fn lifecycle_lock_blocks_concurrent_open_supports_readonly_and_takeover() {
    let _serial = SESSION_TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    // 使用独立临时目录并显式清理全局注册表，避免与其他测试并行干扰
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("miaopic.db");
    {
        let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
    }

    // 模拟另一个客户端先写入了 .miaopic-lock
    let external_lock = LibraryLock::acquire(tmp.path(), false).unwrap();
    assert!(tmp.path().join(LOCK_FILE_NAME).exists());

    // 1. 常规读写打开必须被 ERR_DB_LOCKED 拦截
    let err = open_library(&db_path, false, false).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DB_LOCKED);

    // 2. 选择「只读打开」应成功且不覆盖外部锁
    let ro = open_library(&db_path, true, false).unwrap();
    assert!(ro.read_only);
    assert!(ro.lock_owner.is_some());
    assert!(is_current_read_only());

    // 3. 选择「强制接管」应成功写入新锁并切换为读写模式
    let rw = open_library(&db_path, false, true).unwrap();
    assert!(!rw.read_only);
    assert!(!is_current_read_only());

    // 4. 关闭库执行 checkpoint 并释放锁
    let stats = close_library(Some(&db_path)).unwrap();
    assert_eq!(stats.busy, 0);
    assert!(!tmp.path().join(LOCK_FILE_NAME).exists());

    // 外部旧锁 Drop 不会出错
    drop(external_lock);
}

#[test]
fn rebind_managed_roots_supports_canonical_and_legacy_assets_layouts() {
    // 1) 标准布局：<lib>/images -> 重绑至 <lib>
    let tmp_canon = TempDir::new().unwrap();
    fs::create_dir_all(tmp_canon.path().join("images")).unwrap();
    let mut db_c = Db::open(tmp_canon.path().join("miaopic.db"), OpenMode::ReadWrite).unwrap();
    migrate(db_c.conn_mut()).unwrap();
    db_c.conn()
        .execute(
            "INSERT INTO library_roots (id,name,root_path,mode,is_offline,created_at,updated_at)
             VALUES ('r_c','托管','X:/old/location','managed',1,1,1)",
            [],
        )
        .unwrap();
    let n_c = rebind_managed_roots_to_dir(db_c.conn(), tmp_canon.path()).unwrap();
    assert_eq!(n_c, 1);
    let path_c: String = db_c
        .conn()
        .query_row("SELECT root_path FROM library_roots WHERE id = 'r_c'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(path_c, tmp_canon.path().to_string_lossy().replace('\\', "/"));

    // 2) 历史兼容布局：<lib>/assets/images -> 重绑至 <lib>/assets
    let tmp_legacy = TempDir::new().unwrap();
    let legacy_assets = tmp_legacy.path().join("assets");
    fs::create_dir_all(legacy_assets.join("images")).unwrap();
    let mut db_l = Db::open(tmp_legacy.path().join("miaopic.db"), OpenMode::ReadWrite).unwrap();
    migrate(db_l.conn_mut()).unwrap();
    db_l.conn()
        .execute(
            "INSERT INTO library_roots (id,name,root_path,mode,is_offline,created_at,updated_at)
             VALUES ('r_l','旧托管','Y:/old/assets','managed',1,1,1)",
            [],
        )
        .unwrap();
    let n_l = rebind_managed_roots_to_dir(db_l.conn(), tmp_legacy.path()).unwrap();
    assert_eq!(n_l, 1);
    let path_l: String = db_l
        .conn()
        .query_row("SELECT root_path FROM library_roots WHERE id = 'r_l'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(path_l, legacy_assets.to_string_lossy().replace('\\', "/"));

    // 3) 两种布局均不存在 -> 返回 0，不改动
    let tmp_empty = TempDir::new().unwrap();
    let mut db_e = Db::open(tmp_empty.path().join("miaopic.db"), OpenMode::ReadWrite).unwrap();
    migrate(db_e.conn_mut()).unwrap();
    db_e.conn()
        .execute(
            "INSERT INTO library_roots (id,name,root_path,mode,is_offline,created_at,updated_at)
             VALUES ('r_e','无图','Z:/orig','managed',0,1,1)",
            [],
        )
        .unwrap();
    assert_eq!(rebind_managed_roots_to_dir(db_e.conn(), tmp_empty.path()).unwrap(), 0);
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        // 跳过 -wal / -shm / 锁文件，模拟仅同步主库与 images 的干净快照
        if name_str.ends_with("-wal") || name_str.ends_with("-shm") || name_str == LOCK_FILE_NAME {
            continue;
        }
        let target = dst.join(&name);
        if entry.path().is_dir() {
            copy_dir_recursive(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn stale_async_open_is_rejected_without_stealing_active_lock() {
    let _serial = SESSION_TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let tmp_a = TempDir::new().unwrap();
    let tmp_b = TempDir::new().unwrap();
    let db_a = tmp_a.path().join("library.db");
    let db_b = tmp_b.path().join("library.db");
    for p in [&db_a, &db_b] {
        let mut db = Db::open(p, OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
    }

    // 模拟请求 1（打开 A）先登记代次，请求 2（打开 B）随后到达并完成打开
    let gen_a = begin_session_request();
    let gen_b = begin_session_request();
    let open_b = open_library_with_gen(&db_b, false, false, Some(gen_b), false).unwrap();
    assert!(!open_b.read_only);
    assert!(tmp_b.path().join(LOCK_FILE_NAME).exists());

    // 陈旧的请求 1 延迟抵达：必须返回 Cancelled，不得抢占 A 的锁，也不得释放 B 的锁
    let stale_err = open_library_with_gen(&db_a, false, false, Some(gen_a), false).unwrap_err();
    assert_eq!(stale_err.code(), crate::error::ERR_CANCELLED);
    assert!(
        !tmp_a.path().join(LOCK_FILE_NAME).exists(),
        "陈旧打开不得为旧库创建 .miaopic-lock"
    );
    assert!(
        tmp_b.path().join(LOCK_FILE_NAME).exists(),
        "陈旧打开不得释放新库正在持有的 .miaopic-lock"
    );

    close_library(Some(&db_b)).unwrap();
    assert!(!tmp_b.path().join(LOCK_FILE_NAME).exists());
}

#[test]
fn local_indexed_library_auto_rebinds_root_after_directory_move() {
    let _serial = SESSION_TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    fs::write(dir_a.path().join("sample.png"), tiny_png()).unwrap();
    let db_a = dir_a.path().join("library.db");
    {
        let mut db = Db::open(&db_a, OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        let root = crate::db::roots::create(
            db.conn(),
            crate::db::roots::NewLibraryRoot {
                name: "我的索引库",
                root_path: &dir_a.path().to_string_lossy().replace('\\', "/"),
                volume_id: None,
                mode: crate::db::roots::RootMode::Indexed,
            },
        )
        .unwrap();
        crate::db::indexed_fs::persist_library_kind(
            db.conn(),
            crate::db::indexed_fs::LibraryKind::LocalIndexed,
            Some(&root.id),
        )
        .unwrap();
        db.wal_checkpoint_truncate().unwrap();
        db.close().unwrap();
    }

    // 整体拷贝索引目录（含 library.db）到新路径并打开
    copy_dir_recursive(dir_a.path(), dir_b.path());
    let db_b = dir_b.path().join("library.db");
    let outcome = open_library(&db_b, false, false).unwrap();
    assert_eq!(outcome.rebound_managed_roots, 1, "本地索引库整体搬迁后必须自动重绑主根");

    let db2 = Db::open(&db_b, OpenMode::ReadOnly).unwrap();
    let info = crate::db::query::library_info(db2.conn()).unwrap().unwrap();
    assert_eq!(info.library_kind, "indexed");
    assert_eq!(
        normalize_path_key(Path::new(&info.root_path)),
        normalize_path_key(dir_b.path())
    );
    db2.close().unwrap();
    close_library(Some(&db_b)).unwrap();
}

#[test]
fn eagle_import_into_empty_library_preserves_external_root_across_multiple_reopens() {
    let _serial = SESSION_TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempDir::new().unwrap();
    let lib_dir = tmp.path().join("my_miaopic_lib");
    let eagle_dir = tmp.path().join("ExternalDesign.library");
    let eagle_item_dir = eagle_dir.join("images").join("ITEM1.info");
    fs::create_dir_all(&eagle_item_dir).unwrap();
    fs::write(
        eagle_dir.join("metadata.json"),
        r#"{"folders":[{"id":"F1","name":"UI参考","children":[]}],"applicationVersion":"4.0"}"#,
    )
    .unwrap();
    fs::write(eagle_item_dir.join("shot.png"), tiny_png()).unwrap();
    fs::write(
        eagle_item_dir.join("metadata.json"),
        r#"{"id":"ITEM1","name":"shot","ext":"png","width":1,"height":1,"size":68,"folders":["F1"],"tags":[]}"#,
    )
    .unwrap();

    let db_path = lib_dir.join("library.db");
    open_library_with_gen(&db_path, false, false, None, true).unwrap();

    let scan = crate::eagle::scan_library(&eagle_dir).unwrap();
    let opts = crate::eagle::ImportOptions::new("ExternalDesign");
    let out = crate::eagle::import_library_pooled(
        &db_path,
        &scan,
        &opts,
        None,
        &crate::import::NoopSink,
        "eagle-p0",
    )
    .unwrap();
    assert_eq!(out.assets_created, 1);

    // 连续关库重开两次（含手动清除 library_kind 模拟旧版本遗留库回填路径），外部 .library 根绝不得被篡改为 lib_dir
    for round in 0..3 {
        if round == 1 {
            crate::db::pool::with_rw(&db_path, |db| {
                crate::db::plugin_store::kv_delete(
                    db.conn(),
                    crate::db::indexed_fs::LIB_KV_PLUGIN_ID,
                    crate::db::indexed_fs::LIB_KV_LIBRARY_KIND,
                )?;
                Ok(())
            })
            .unwrap();
        }
        close_library(Some(&db_path)).unwrap();
        let reopen = open_library(&db_path, false, false).unwrap();
        assert_eq!(reopen.rebound_managed_roots, 0, "第 {round} 次重开不得重绑外部 Eagle 根");
    }

    crate::db::pool::with_ro(&db_path, |db| {
        assert_eq!(
            crate::db::indexed_fs::detect_library_kind(db.conn()).unwrap(),
            crate::db::indexed_fs::LibraryKind::Managed
        );
        assert!(crate::db::indexed_fs::primary_indexed_root(db.conn(), &db_path)
            .unwrap()
            .is_none());
        let roots = crate::db::roots::list(db.conn()).unwrap();
        assert_eq!(roots.len(), 1);
        assert_eq!(
            normalize_path_key(Path::new(&roots[0].root_path)),
            normalize_path_key(&eagle_dir),
            "Eagle 外部根目录路径必须完好保持不变"
        );
        Ok(())
    })
    .unwrap();
    close_library(Some(&db_path)).unwrap();
}
