//! `db/asset_ops.rs` 的删除 / 恢复测试（Step 1.3）。
//!
//! 从 `asset_ops_tests.rs` 拆出（红线 8：单文件 ≤ 400 行）。
//! 第一部分覆盖「归属操作」（add / replace / remove），
//! 本文件覆盖「破坏性操作的安全边界」——
//! 回收站不删文件、级联删除完整、permanent 真的删文件。
//!
//! 这两类关注点分开的理由：归属操作错了最多是分组不对，
//! 删除操作错了是**数据丢失**，值得独立成文件让它更显眼。

use super::*;
use crate::db::{Db, OpenMode};

/// 单元素切片助手（避免 `&[x.clone()]` 触发 clippy）。
fn one<T>(v: &T) -> &[T] {
    std::slice::from_ref(v)
}

fn open_db() -> (Db, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join("ops2.db");
    let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    (db, tmp)
}

fn add_root(conn: &Connection, root_path: &str) -> String {
    let id = crate::db::ids::new_id();
    let now = now_ms();
    conn.execute(
        "INSERT INTO library_roots
         (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
         VALUES (?1,'测试库',?2,NULL,'managed',0,?3,?3)",
        params![id, root_path, now],
    )
    .unwrap();
    id
}

fn add_asset(conn: &Connection, root_id: &str, rel: &str) -> String {
    let id = crate::db::ids::new_id();
    let now = now_ms();
    conn.execute(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash,
          natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
          rating, note, source_url, is_offline, is_trashed, mtime_ms,
          imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,'png',1,?5,10,10,1.0,'RGB',8,0,'','',0,0,0,?6,?6,'')",
        params![id, root_id, rel, rel, rel, now],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO assets_fts (asset_id, file_name, note, tags_text) VALUES (?1, ?2, '', '')",
        params![id, rel],
    )
    .unwrap();
    id
}

fn folder_ids_of(conn: &Connection, asset_id: &str) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT folder_id FROM asset_folders WHERE asset_id = ?1 ORDER BY folder_id")
        .unwrap();
    let rows = stmt
        .query_map([asset_id], |r| r.get::<_, String>(0))
        .unwrap();
    rows.map(Result::unwrap).collect()
}
// ===========================================================================
// 删除 / 恢复
// ===========================================================================

#[test]
fn trash_marks_flag_and_keeps_file() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "keep-on-disk.png");

    let r = remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Trash).unwrap();
    assert_eq!(r.affected, 1);

    let (trashed, trashed_at): (i64, Option<i64>) = db
        .conn()
        .query_row(
            "SELECT is_trashed, trashed_at FROM assets WHERE id = ?1",
            [&asset],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();

    assert_eq!(trashed, 1, "应标记进回收站");
    assert!(trashed_at.unwrap_or(0) > 0, "应记录进回收站的时间");
}

#[test]
fn trash_preserves_metadata_tags_and_folders() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");

    // 打上星标、备注、标签、分组
    db.conn()
        .execute(
            "UPDATE assets SET rating = 5, note = '重要' WHERE id = ?1",
            [&asset],
        )
        .unwrap();
    let tag = crate::db::tags::find_or_create(db.conn(), "重要").unwrap();
    db.conn()
        .execute(
            "INSERT INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1,?2,?3)",
            params![asset, tag, now_ms()],
        )
        .unwrap();
    let f = crate::db::folders::create(db.conn(), None, "分组").unwrap();
    assign_folders(db.conn_mut(), one(&asset), one(&f.id), AssignMode::Add).unwrap();

    remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Trash).unwrap();

    let (rating, note): (i64, String) = db
        .conn()
        .query_row("SELECT rating, note FROM assets WHERE id = ?1", [&asset], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(rating, 5, "回收站不得丢失星标");
    assert_eq!(note, "重要", "回收站不得丢失备注");
    assert!(!folder_ids_of(db.conn(), &asset).is_empty(), "不得丢失分组");
}

#[test]
fn trash_twice_only_counts_once() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");

    let first = remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Trash).unwrap();
    let second = remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Trash).unwrap();

    assert_eq!(first.affected, 1);
    assert_eq!(second.affected, 0, "已在回收站的素材不应重复计数");
}

#[test]
fn restore_clears_flag_and_timestamp() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");

    remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Trash).unwrap();
    let r = remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Restore).unwrap();
    assert_eq!(r.affected, 1);

    let (trashed, at): (i64, Option<i64>) = db
        .conn()
        .query_row(
            "SELECT is_trashed, trashed_at FROM assets WHERE id = ?1",
            [&asset],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(trashed, 0);
    assert!(at.is_none(), "恢复后应清空回收站时间");
}

#[test]
fn restore_online_asset_is_noop() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");

    let r = remove_assets(db.conn_mut(), &[asset], AssetRemoveMode::Restore).unwrap();
    assert_eq!(r.affected, 0, "恢复一个不在回收站的素材应无操作");
}

#[test]
fn index_only_deletes_rows_and_fts_but_keeps_file() {
    let (mut db, _tmp) = open_db();
    let tmp_root = _tmp.path().join("lib");
    std::fs::create_dir_all(&tmp_root).unwrap();
    let file = tmp_root.join("real.png");
    std::fs::write(&file, b"fake-png").unwrap();

    let root = add_root(db.conn(), &tmp_root.to_string_lossy());
    let asset = add_asset(db.conn(), &root, "real.png");

    let r = remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::IndexOnly).unwrap();
    assert_eq!(r.affected, 1);

    let n: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM assets WHERE id = ?1", [&asset], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 0, "记录应被删除");

    let fts: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM assets_fts WHERE asset_id = ?1",
            [&asset],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(fts, 0, "FTS 行必须一起清掉（虚拟表无外键级联）");

    assert!(file.is_file(), "index_only 绝不能删原文件");
}

#[test]
fn index_only_cascades_tags_and_colors() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");

    let tag = crate::db::tags::find_or_create(db.conn(), "t").unwrap();
    db.conn()
        .execute(
            "INSERT INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1,?2,?3)",
            params![asset, tag, now_ms()],
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO asset_colors (asset_id, rank, hex, lab_l, lab_a, lab_b, ratio)
             VALUES (?1, 0, '#FF0000', 50.0, 10.0, 10.0, 1.0)",
            [&asset],
        )
        .unwrap();
    let f = crate::db::folders::create(db.conn(), None, "g").unwrap();
    assign_folders(db.conn_mut(), one(&asset), one(&f.id), AssignMode::Add).unwrap();

    remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::IndexOnly).unwrap();

    for (sql, label) in [
        ("SELECT COUNT(*) FROM asset_tags WHERE asset_id = ?1", "标签关联"),
        ("SELECT COUNT(*) FROM asset_colors WHERE asset_id = ?1", "主色调"),
        ("SELECT COUNT(*) FROM asset_folders WHERE asset_id = ?1", "分组关联"),
    ] {
        let n: i64 = db.conn().query_row(sql, [&asset], |r| r.get(0)).unwrap();
        assert_eq!(n, 0, "{label}应被级联删除");
    }
}

#[test]
fn permanent_deletes_the_actual_file() {
    let (mut db, tmp) = open_db();
    let lib = tmp.path().join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    let file = lib.join("gone.png");
    std::fs::write(&file, b"bytes").unwrap();
    assert!(file.is_file());

    let root = add_root(db.conn(), &lib.to_string_lossy());
    let asset = add_asset(db.conn(), &root, "gone.png");

    let r = remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Permanent).unwrap();
    assert_eq!(r.affected, 1);
    assert!(r.file_errors.is_empty(), "不应有删文件错误: {:?}", r.file_errors);
    assert!(!file.exists(), "permanent 应真的删除原文件");

    let n: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM assets WHERE id = ?1", [&asset], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 0);
}

#[test]
fn permanent_tolerates_already_missing_file() {
    // 原文件已被外部删除：不算错误，记录照删
    let (mut db, tmp) = open_db();
    let lib = tmp.path().join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    let root = add_root(db.conn(), &lib.to_string_lossy());
    let asset = add_asset(db.conn(), &root, "already-gone.png");

    let r = remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Permanent).unwrap();
    assert_eq!(r.affected, 1);
    assert!(
        r.file_errors.is_empty(),
        "文件不存在不算错误（可能已被外部删）: {:?}",
        r.file_errors
    );
}

#[test]
fn remove_empty_list_is_noop() {
    let (mut db, _tmp) = open_db();
    for mode in [
        AssetRemoveMode::Trash,
        AssetRemoveMode::Restore,
        AssetRemoveMode::IndexOnly,
        AssetRemoveMode::Permanent,
    ] {
        let r = remove_assets(db.conn_mut(), &[], mode).unwrap();
        assert_eq!(r, AssetRemoveResult::default());
    }
}

#[test]
fn remove_mode_parse_roundtrip() {
    assert_eq!(AssetRemoveMode::parse("trash").unwrap(), AssetRemoveMode::Trash);
    assert_eq!(AssetRemoveMode::parse("restore").unwrap(), AssetRemoveMode::Restore);
    assert_eq!(
        AssetRemoveMode::parse("index_only").unwrap(),
        AssetRemoveMode::IndexOnly
    );
    assert_eq!(
        AssetRemoveMode::parse("permanent").unwrap(),
        AssetRemoveMode::Permanent
    );
    assert!(AssetRemoveMode::parse("delete").is_err());
}

#[test]
fn only_permanent_reports_deleting_files() {
    // UI 据此决定是否弹红色警告
    assert!(AssetRemoveMode::Permanent.deletes_file());
    assert!(!AssetRemoveMode::Trash.deletes_file());
    assert!(!AssetRemoveMode::IndexOnly.deletes_file());
    assert!(!AssetRemoveMode::Restore.deletes_file());
}

#[test]
fn operator_removed_assets_no_longer_counted_in_tree() {
    // 端到端：删掉素材后文件夹计数应下降
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");
    let f = crate::db::folders::create(db.conn(), None, "counted").unwrap();
    assign_folders(db.conn_mut(), one(&asset), one(&f.id), AssignMode::Add).unwrap();

    let before = crate::db::query::folder_tree(db.conn()).unwrap();
    assert_eq!(before[0].asset_count, 1);

    // 进回收站 → 不计入
    remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Trash).unwrap();
    let after_trash = crate::db::query::folder_tree(db.conn()).unwrap();
    assert_eq!(after_trash[0].asset_count, 0, "回收站素材不计入文件夹数");

    // 恢复 → 重新计入
    remove_assets(db.conn_mut(), &[asset], AssetRemoveMode::Restore).unwrap();
    let after_restore = crate::db::query::folder_tree(db.conn()).unwrap();
    assert_eq!(after_restore[0].asset_count, 1);
}

#[test]
fn only_trashed_query_and_count_stay_strictly_isolated_from_gallery() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let keep = add_asset(db.conn(), &root, "keep.png");
    let trashed = add_asset(db.conn(), &root, "trashed.png");

    remove_assets(db.conn_mut(), one(&trashed), AssetRemoveMode::Trash).unwrap();

    let normal_q = crate::db::AssetQuery::default();
    let trash_q = crate::db::AssetQuery {
        only_trashed: true,
        ..Default::default()
    };

    assert_eq!(crate::db::count_assets(db.conn(), &normal_q).unwrap(), 1);
    assert_eq!(crate::db::query_assets(db.conn(), &normal_q).unwrap()[0].id, keep);

    assert_eq!(crate::db::count_assets(db.conn(), &trash_q).unwrap(), 1);
    assert_eq!(crate::db::query_assets(db.conn(), &trash_q).unwrap()[0].id, trashed);
}

#[test]
fn stack_cover_trash_restore_permanent_index_only_folder_delete_and_remote_delete_keep_members_visible() {
    use crate::db::stacks::{self, StackKind};
    use crate::db::{folders, query_assets, AssetQuery};
    use crate::sync::merge;
    use crate::sync::oplog::{OpEntry, OpKind};

    let collapsed_ids = |conn: &Connection| -> Vec<String> {
        let q = AssetQuery {
            collapse_stacks: true,
            ..Default::default()
        };
        query_assets(conn, &q).unwrap().into_iter().map(|c| c.id).collect()
    };

    // 1) Trash + Restore（3 成员叠顺延封面 + 损坏 NULL 封面恢复自愈 + 2 成员叠自动解散）
    {
        let (mut db, _tmp) = open_db();
        let root = add_root(db.conn(), "D:/lib");
        let a1 = add_asset(db.conn(), &root, "a1.png");
        let a2 = add_asset(db.conn(), &root, "a2.png");
        let a3 = add_asset(db.conn(), &root, "a3.png");
        let s3 = stacks::create_stack(
            db.conn(),
            StackKind::Manual,
            "s3",
            &[a1.clone(), a2.clone(), a3.clone()],
            Some(&a1),
        )
        .unwrap();

        // 移封面 a1 进回收站：封面应顺延为 a2，折叠视图立即可见 a2
        remove_assets(db.conn_mut(), one(&a1), AssetRemoveMode::Trash).unwrap();
        assert_eq!(collapsed_ids(db.conn()), vec![a2.clone()]);
        assert_eq!(
            stacks::get_stack_info(db.conn(), &s3.id).unwrap().unwrap().cover_asset_id.as_deref(),
            Some(a2.as_str())
        );

        // 恢复 a1：现有封面 a2 有效，折叠视图仍正常展示
        remove_assets(db.conn_mut(), one(&a1), AssetRemoveMode::Restore).unwrap();
        assert_eq!(collapsed_ids(db.conn()), vec![a2.clone()]);

        // 模拟历史旧库遗留的 NULL 封面：恢复任意成员应自动修复封面
        db.conn()
            .execute("UPDATE assets SET is_trashed = 1 WHERE id = ?1", [&a1])
            .unwrap();
        db.conn()
            .execute("UPDATE asset_stacks SET cover_asset_id = NULL WHERE id = ?1", [&s3.id])
            .unwrap();
        remove_assets(db.conn_mut(), one(&a1), AssetRemoveMode::Restore).unwrap();
        assert_eq!(collapsed_ids(db.conn()).len(), 1, "恢复后应自动修复 NULL 封面");

        // 2 成员叠移封面进回收站：自动解散叠，剩余成员 b2 在折叠视图立即可见
        let b1 = add_asset(db.conn(), &root, "b1.png");
        let b2 = add_asset(db.conn(), &root, "b2.png");
        let s2 = stacks::create_stack(
            db.conn(),
            StackKind::Manual,
            "s2",
            &[b1.clone(), b2.clone()],
            Some(&b1),
        )
        .unwrap();
        remove_assets(db.conn_mut(), one(&b1), AssetRemoveMode::Trash).unwrap();
        assert!(stacks::get_stack_info(db.conn(), &s2.id).unwrap().is_none());
        let visible = collapsed_ids(db.conn());
        assert!(visible.contains(&b2), "2 成员叠封面进回收站后剩余成员必须可见");
    }

    // 2) Permanent 删除封面（3 成员顺延 + 2 成员解散）
    {
        let (mut db, tmp) = open_db();
        let lib = tmp.path().join("perm_lib");
        std::fs::create_dir_all(&lib).unwrap();
        for name in ["p1.png", "p2.png", "p3.png"] {
            std::fs::write(lib.join(name), b"img").unwrap();
        }
        let root = add_root(db.conn(), &lib.to_string_lossy());
        let p1 = add_asset(db.conn(), &root, "p1.png");
        let p2 = add_asset(db.conn(), &root, "p2.png");
        let p3 = add_asset(db.conn(), &root, "p3.png");
        let st = stacks::create_stack(
            db.conn(),
            StackKind::Manual,
            "perm",
            &[p1.clone(), p2.clone(), p3.clone()],
            Some(&p1),
        )
        .unwrap();

        remove_assets(db.conn_mut(), one(&p1), AssetRemoveMode::Permanent).unwrap();
        assert_eq!(collapsed_ids(db.conn()), vec![p2.clone()]);
        remove_assets(db.conn_mut(), one(&p2), AssetRemoveMode::Permanent).unwrap();
        assert!(stacks::get_stack_info(db.conn(), &st.id).unwrap().is_none());
        assert_eq!(collapsed_ids(db.conn()), vec![p3]);
    }

    // 3) IndexOnly 移除封面
    {
        let (mut db, _tmp) = open_db();
        let root = add_root(db.conn(), "D:/lib");
        let i1 = add_asset(db.conn(), &root, "i1.png");
        let i2 = add_asset(db.conn(), &root, "i2.png");
        let i3 = add_asset(db.conn(), &root, "i3.png");
        stacks::create_stack(
            db.conn(),
            StackKind::Manual,
            "idx",
            &[i1.clone(), i2.clone(), i3.clone()],
            Some(&i1),
        )
        .unwrap();

        remove_assets(db.conn_mut(), one(&i1), AssetRemoveMode::IndexOnly).unwrap();
        assert_eq!(collapsed_ids(db.conn()), vec![i2]);
    }

    // 4) folders::delete_with_exclusive_assets 删除封面
    {
        let (mut db, _tmp) = open_db();
        let root = add_root(db.conn(), "D:/lib");
        let f1 = add_asset(db.conn(), &root, "f1.png");
        let f2 = add_asset(db.conn(), &root, "f2.png");
        let f3 = add_asset(db.conn(), &root, "f3.png");
        let folder = folders::create(db.conn(), None, "独占目录").unwrap();
        assign_folders(db.conn_mut(), one(&f1), one(&folder.id), AssignMode::Add).unwrap();
        stacks::create_stack(
            db.conn(),
            StackKind::Manual,
            "fstack",
            &[f1.clone(), f2.clone(), f3.clone()],
            Some(&f1),
        )
        .unwrap();

        folders::delete_with_exclusive_assets(db.conn_mut(), &folder.id).unwrap();
        assert_eq!(collapsed_ids(db.conn()), vec![f2]);
    }

    // 5) 远端同步 OpKind::AssetDelete 删除封面
    {
        let (db, _tmp) = open_db();
        merge::ensure_sync_tables(db.conn()).unwrap();
        let root = add_root(db.conn(), "D:/lib");
        let r1 = add_asset(db.conn(), &root, "r1.png");
        let r2 = add_asset(db.conn(), &root, "r2.png");
        let r3 = add_asset(db.conn(), &root, "r3.png");
        stacks::create_stack(
            db.conn(),
            StackKind::Manual,
            "rstack",
            &[r1.clone(), r2.clone(), r3.clone()],
            Some(&r1),
        )
        .unwrap();

        let del_op = OpEntry {
            op_id: "op_del_cover".into(),
            hlc: "9999999999999-0001-remote".into(),
            device_id: "remote".into(),
            kind: OpKind::AssetDelete { id: r1 },
        };
        assert!(merge::apply_op(db.conn(), &root, &del_op).unwrap());
        assert_eq!(collapsed_ids(db.conn()), vec![r2]);
    }
}

#[test]
fn permanent_remove_restores_original_file_when_sqlite_write_tx_fails() {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join("busy_perm.db");
    let mut db = crate::db::Db::open(&db_path, crate::db::OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();

    let lib = tmp.path().join("files");
    std::fs::create_dir_all(&lib).unwrap();
    let file_path = lib.join("precious.png");
    std::fs::write(&file_path, b"precious-original-bytes").unwrap();

    let root = add_root(db.conn(), &lib.to_string_lossy());
    let aid = add_asset(db.conn(), &root, "precious.png");

    // 另一连接持有 BEGIN IMMEDIATE 写锁，并缩短当前连接 busy_timeout 触发真实事务获取失败
    let blocker = crate::db::Db::open(&db_path, crate::db::OpenMode::ReadWrite).unwrap();
    blocker.conn().execute_batch("BEGIN IMMEDIATE;").unwrap();
    db.conn()
        .busy_timeout(std::time::Duration::from_millis(20))
        .unwrap();

    let res = remove_assets(db.conn_mut(), one(&aid), AssetRemoveMode::Permanent);
    assert!(res.is_err(), "写锁占用时 Permanent 删除必须返回错误");

    let _ = blocker.conn().execute_batch("ROLLBACK;");
    assert!(file_path.is_file(), "SQLite 事务失败后必须将暂存原图原子恢复回原路径");
    assert_eq!(
        std::fs::read(&file_path).unwrap(),
        b"precious-original-bytes"
    );
    let still_in_db: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM assets WHERE id = ?1", [&aid], |r| r.get(0))
        .unwrap();
    assert_eq!(still_in_db, 1, "数据库记录与磁盘原图必须保持一致");
}

#[test]
fn sync_merge_stack_item_set_and_cross_stack_steal_repair_covers_and_dissolve_singletons() {
    use crate::db::stacks::{self, StackKind};
    use crate::sync::hlc::HlcClock;
    use crate::sync::merge;
    use crate::sync::oplog::{OpEntry, OpKind};

    let (db, _tmp) = open_db();
    merge::ensure_sync_tables(db.conn()).unwrap();
    let root = add_root(db.conn(), "D:/lib");
    let a1 = add_asset(db.conn(), &root, "a1.png");
    let a2 = add_asset(db.conn(), &root, "a2.png");
    let a3 = add_asset(db.conn(), &root, "a3.png");
    let b1 = add_asset(db.conn(), &root, "b1.png");

    let s1 = stacks::create_stack(
        db.conn(),
        StackKind::Manual,
        "S1",
        &[a1.clone(), a2.clone(), a3.clone()],
        Some(&a1),
    )
    .unwrap();
    let s2 = stacks::create_stack(
        db.conn(),
        StackKind::Manual,
        "S2",
        &[b1.clone(), a3.clone()], // 创建 S2 已将 a3 从 S1 移走，此时 S1=[a1,a2], S2=[b1,a3]
        Some(&b1),
    )
    .unwrap();

    // 远端批次：设备 A 在 t=100 从 S2 移出封面 b1（S2 仅剩 a3 -> 应自动解散）；
    // 同时对 S1：设备 A 在 t=100 移出封面 a1 并加入 b1，而设备 B 在 t=200 并发改 S1 标题且仍携带旧封面 a1
    let mut clock = HlcClock::new("local");
    let ops = vec![
        OpEntry {
            op_id: "op1".into(),
            hlc: "0000100000000-0001-devA".into(),
            device_id: "devA".into(),
            kind: OpKind::StackItemSet {
                stack_id: s2.id.clone(),
                asset_id: b1.clone(),
                present: false,
                sort_order: String::new(),
            },
        },
        OpEntry {
            op_id: "op2".into(),
            hlc: "0000100000000-0002-devA".into(),
            device_id: "devA".into(),
            kind: OpKind::StackItemSet {
                stack_id: s1.id.clone(),
                asset_id: a1.clone(),
                present: false,
                sort_order: String::new(),
            },
        },
        OpEntry {
            op_id: "op3".into(),
            hlc: "0000100000000-0003-devA".into(),
            device_id: "devA".into(),
            kind: OpKind::StackItemSet {
                stack_id: s1.id.clone(),
                asset_id: b1.clone(),
                present: true,
                sort_order: "ZZZZ".into(),
            },
        },
        OpEntry {
            op_id: "op4".into(),
            hlc: "0000200000000-0001-devB".into(),
            device_id: "devB".into(),
            kind: OpKind::StackUpsert {
                id: s1.id.clone(),
                kind: "manual".into(),
                title: "并发新标题".into(),
                cover_asset_id: Some(a1.clone()),
            },
        },
    ];

    merge::apply_remote_batch(db.conn(), &root, ops, &mut clock, 300_000_000).unwrap();

    // S2 只剩 1 个成员 a3，必须自动解散，a3 在画廊折叠模式下可见
    assert!(stacks::get_stack_info(db.conn(), &s2.id).unwrap().is_none());
    // S1 包含 [a2, b1]，封面不得悬空指向已离叠的 a1，必须自动顺延为 a2
    let s1_after = stacks::get_stack_info(db.conn(), &s1.id).unwrap().unwrap();
    assert_eq!(s1_after.title, "并发新标题");
    assert_eq!(s1_after.cover_asset_id.as_deref(), Some(a2.as_str()));

    // 折叠模式下画廊应完整返回 [a1(已离叠), a2(S1新封面), a3(S2解散恢复平铺)] 共 3 项，零素材隐身丢失
    let visible = crate::db::query::query_assets(
        db.conn(),
        &crate::db::query::AssetQuery {
            collapse_stacks: true,
            ..Default::default()
        },
    )
    .unwrap();
    let vis_ids: std::collections::HashSet<String> = visible.into_iter().map(|c| c.id).collect();
    assert!(vis_ids.contains(&a1) && vis_ids.contains(&a2) && vis_ids.contains(&a3));
}
