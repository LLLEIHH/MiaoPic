    use super::*;
    use crate::db::conn::{Db, OpenMode};
    use crate::db::migrate::migrate;
    use tempfile::TempDir;

    fn setup() -> (TempDir, Db) {
        let tmp = TempDir::new().unwrap();
        let mut db = Db::open(tmp.path().join("t.db"), OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        (tmp, db)
    }

    #[test]
    fn create_and_read_back() {
        let (_tmp, db) = setup();
        let root = create(
            db.conn(),
            NewLibraryRoot {
                name: "电商设计主库",
                root_path: "D:/MiaoPic/main",
                volume_id: Some("VOL-123"),
                mode: RootMode::Managed,
            },
        )
        .unwrap();

        assert!(!root.id.is_empty());
        assert_eq!(root.name, "电商设计主库");
        assert_eq!(root.mode, RootMode::Managed);
        assert!(!root.is_offline);
        assert!(root.created_at > 0);

        let again = get(db.conn(), &root.id).unwrap().unwrap();
        assert_eq!(again, root);
    }

    #[test]
    fn ulid_ids_are_time_sortable_and_unique() {
        let (_tmp, db) = setup();
        let mut ids = Vec::new();
        for i in 0..10 {
            let r = create(
                db.conn(),
                NewLibraryRoot {
                    name: &format!("lib{i}"),
                    root_path: &format!("D:/lib{i}"),
                    volume_id: None,
                    mode: RootMode::Indexed,
                },
            )
            .unwrap();
            ids.push(r.id);
        }
        let mut sorted = ids.clone();
        sorted.sort();
        assert_eq!(ids, sorted, "ULID 应随时间递增保持字典序");
        let uniq: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(uniq.len(), ids.len());
    }

    #[test]
    fn reject_empty_name_or_path() {
        let (_tmp, db) = setup();
        let e1 = create(
            db.conn(),
            NewLibraryRoot {
                name: "  ",
                root_path: "D:/x",
                volume_id: None,
                mode: RootMode::Managed,
            },
        )
        .unwrap_err();
        assert_eq!(e1.code(), crate::error::ERR_INVALID_ARGS);

        let e2 = create(
            db.conn(),
            NewLibraryRoot {
                name: "ok",
                root_path: "",
                volume_id: None,
                mode: RootMode::Managed,
            },
        )
        .unwrap_err();
        assert_eq!(e2.code(), crate::error::ERR_INVALID_ARGS);
    }

    #[test]
    fn list_orders_by_creation() {
        let (_tmp, db) = setup();
        for n in ["a", "b", "c"] {
            create(
                db.conn(),
                NewLibraryRoot {
                    name: n,
                    root_path: &format!("D:/{n}"),
                    volume_id: None,
                    mode: RootMode::Managed,
                },
            )
            .unwrap();
        }
        let all = list(db.conn()).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(
            all.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            vec!["a", "b", "c"]
        );
    }

    #[test]
    fn rename_works_and_validates() {
        let (_tmp, db) = setup();
        let r = create(
            db.conn(),
            NewLibraryRoot {
                name: "old",
                root_path: "D:/x",
                volume_id: None,
                mode: RootMode::Managed,
            },
        )
        .unwrap();

        rename(db.conn(), &r.id, "new").unwrap();
        assert_eq!(get(db.conn(), &r.id).unwrap().unwrap().name, "new");

        assert_eq!(
            rename(db.conn(), &r.id, "").unwrap_err().code(),
            crate::error::ERR_INVALID_ARGS
        );
        assert_eq!(
            rename(db.conn(), "no-such", "x").unwrap_err().code(),
            crate::error::ERR_ASSET_NOT_FOUND
        );
    }

    #[test]
    fn offline_flag_toggles_without_deleting_metadata() {
        let (_tmp, db) = setup();
        let r = create(
            db.conn(),
            NewLibraryRoot {
                name: "外接盘",
                root_path: "E:/lib",
                volume_id: Some("VOL-E"),
                mode: RootMode::Indexed,
            },
        )
        .unwrap();

        set_offline(db.conn(), &r.id, true).unwrap();
        let off = get(db.conn(), &r.id).unwrap().unwrap();
        assert!(off.is_offline, "应标记离线");
        assert_eq!(off.name, "外接盘", "离线不得丢失元数据");

        assert_eq!(list_by_offline(db.conn(), true).unwrap().len(), 1);
        assert_eq!(list_by_offline(db.conn(), false).unwrap().len(), 0);

        set_offline(db.conn(), &r.id, false).unwrap();
        assert!(!get(db.conn(), &r.id).unwrap().unwrap().is_offline);
    }

    #[test]
    fn relocate_updates_path_and_clears_offline() {
        let (_tmp, mut db) = setup();
        let r = create(
            db.conn(),
            NewLibraryRoot {
                name: "移动过的库",
                root_path: "E:/old",
                volume_id: None,
                mode: RootMode::Indexed,
            },
        )
        .unwrap();

        // 造一个素材并标为离线
        insert_asset(db.conn(), &r.id, "a.png");
        set_offline(db.conn(), &r.id, true).unwrap();
        db.conn()
            .execute("UPDATE assets SET is_offline = 1 WHERE root_id = ?1", [&r.id])
            .unwrap();

        let affected = relocate(db.conn_mut(), &r.id, "F:/new").unwrap();
        assert_eq!(affected, 1, "应返回受影响的素材数");

        let after = get(db.conn(), &r.id).unwrap().unwrap();
        assert_eq!(after.root_path, "F:/new");
        assert!(!after.is_offline, "重定位后应清除离线标记");

        let asset_offline: i64 = db
            .conn()
            .query_row(
                "SELECT is_offline FROM assets WHERE root_id = ?1",
                [&r.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(asset_offline, 0, "素材的离线标记也应清除");
    }

    #[test]
    fn relocate_rejects_unknown_root() {
        let (_tmp, mut db) = setup();
        let e = relocate(db.conn_mut(), "nope", "F:/x").unwrap_err();
        assert_eq!(e.code(), crate::error::ERR_ASSET_NOT_FOUND);
    }

    #[test]
    fn delete_refuses_when_assets_exist() {
        let (_tmp, db) = setup();
        let r = create(
            db.conn(),
            NewLibraryRoot {
                name: "有素材",
                root_path: "D:/y",
                volume_id: None,
                mode: RootMode::Managed,
            },
        )
        .unwrap();
        insert_asset(db.conn(), &r.id, "b.png");

        let e = delete(db.conn(), &r.id).unwrap_err();
        assert_eq!(e.code(), crate::error::ERR_INVALID_ARGS);
        assert!(get(db.conn(), &r.id).unwrap().is_some(), "拒绝删除时必须保留记录");
    }

    #[test]
    fn delete_empty_root_succeeds() {
        let (_tmp, db) = setup();
        let r = create(
            db.conn(),
            NewLibraryRoot {
                name: "空库",
                root_path: "D:/z",
                volume_id: None,
                mode: RootMode::Managed,
            },
        )
        .unwrap();
        delete(db.conn(), &r.id).unwrap();
        assert!(get(db.conn(), &r.id).unwrap().is_none());
    }

    /// 测试辅助：插入一条最小合法 asset 记录
    pub(crate) fn insert_asset(conn: &Connection, root_id: &str, rel_path: &str) {
        let id = crate::db::ids::new_id();
        let now = now_ms();
        conn.execute(
            "INSERT INTO assets
             (id,root_id,rel_path,file_name,ext,file_size,file_hash,natural_width,natural_height,
              aspect_ratio,color_mode,bit_depth,rating,note,source_url,is_offline,is_trashed,
              mtime_ms,imported_at,updated_at,hlc_ts)
             VALUES (?1,?2,?3,?3,'png',1,'hash',100,100,1.0,'RGB',8,0,'','',0,0,0,?4,?4,'')",
            params![id, root_id, rel_path, now],
        )
        .unwrap();
    }

    // =======================================================================
    // 离线卷探测（Step 1.2：TODO-IMPORT-10）
    // =======================================================================

    /// 造一个真实存在的目录当「可达的卷」。
    fn reachable_dir(tmp: &TempDir, name: &str) -> String {
        let p = tmp.path().join(name);
        std::fs::create_dir_all(&p).unwrap();
        p.to_string_lossy().to_string()
    }

    /// 一个必定不可达的路径：不存在的盘符下的目录。
    fn unreachable_dir(tmp: &TempDir) -> String {
        tmp.path()
            .join("no-such-volume")
            .join("deep")
            .to_string_lossy()
            .to_string()
    }

    #[test]
    fn refresh_offline_marks_unreachable_root() {
        let (tmp, mut db) = setup();
        let good = reachable_dir(&tmp, "good");
        let bad = unreachable_dir(&tmp);

        let r_good = create(db.conn(), NewLibraryRoot { name: "在线库", root_path: &good, volume_id: None, mode: RootMode::Indexed }).unwrap();
        let r_bad = create(db.conn(), NewLibraryRoot { name: "离线库", root_path: &bad, volume_id: None, mode: RootMode::Indexed }).unwrap();

        let scan = refresh_offline(db.conn_mut()).unwrap();

        assert_eq!(scan.online, 1);
        assert_eq!(scan.offline, 1);
        assert_eq!(scan.newly_offline, 1);
        assert_eq!(scan.recovered, 0);
        assert_eq!(scan.offline_roots.len(), 1);
        assert_eq!(scan.offline_roots[0].id, r_bad.id);

        assert!(!get(db.conn(), &r_good.id).unwrap().unwrap().is_offline);
        assert!(get(db.conn(), &r_bad.id).unwrap().unwrap().is_offline);
    }

    #[test]
    fn refresh_offline_marks_assets_of_offline_root() {
        let (tmp, mut db) = setup();
        let bad = unreachable_dir(&tmp);
        let r = create(db.conn(), NewLibraryRoot { name: "离线库", root_path: &bad, volume_id: None, mode: RootMode::Indexed }).unwrap();
        insert_asset(db.conn(), &r.id, "images/a.png");
        insert_asset(db.conn(), &r.id, "images/b.png");

        refresh_offline(db.conn_mut()).unwrap();

        let n: i64 = db.conn().query_row(
            "SELECT COUNT(*) FROM assets WHERE root_id = ?1 AND is_offline = 1",
            [&r.id], |row| row.get(0),
        ).unwrap();
        assert_eq!(n, 2, "离线卷下的素材都应被标记，前端一次查询即可带上状态");
    }

    #[test]
    fn refresh_offline_never_deletes_assets() {
        let (tmp, mut db) = setup();
        let bad = unreachable_dir(&tmp);
        let r = create(db.conn(), NewLibraryRoot { name: "离线库", root_path: &bad, volume_id: None, mode: RootMode::Indexed }).unwrap();
        insert_asset(db.conn(), &r.id, "images/keep.png");

        // 连跑三次，确认幂等且不删数据
        for _ in 0..3 {
            refresh_offline(db.conn_mut()).unwrap();
        }

        let n: i64 = db.conn().query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0)).unwrap();
        assert_eq!(n, 1, "离线保护绝不删除元数据（AGENTS.md 四.1）");
        let roots_n: i64 = db.conn().query_row("SELECT COUNT(*) FROM library_roots", [], |row| row.get(0)).unwrap();
        assert_eq!(roots_n, 1, "根目录记录也必须保留");
    }

    #[test]
    fn refresh_offline_recovers_when_volume_returns() {
        let (tmp, mut db) = setup();
        // 用一个先不存在、随后创建的目录来模拟「移动硬盘插回来了」
        let path = tmp.path().join("removable");
        let path_s = path.to_string_lossy().to_string();

        let r = create(db.conn(), NewLibraryRoot { name: "移动盘", root_path: &path_s, volume_id: None, mode: RootMode::Indexed }).unwrap();
        insert_asset(db.conn(), &r.id, "images/a.png");

        // 第一次：目录不存在 → 离线
        let first = refresh_offline(db.conn_mut()).unwrap();
        assert_eq!(first.newly_offline, 1);
        assert!(get(db.conn(), &r.id).unwrap().unwrap().is_offline);

        // 插回：目录出现
        std::fs::create_dir_all(&path).unwrap();
        let second = refresh_offline(db.conn_mut()).unwrap();

        assert_eq!(second.recovered, 1, "应识别为恢复");
        assert_eq!(second.newly_offline, 0);
        assert!(!get(db.conn(), &r.id).unwrap().unwrap().is_offline);
        let off: i64 = db.conn().query_row(
            "SELECT COUNT(*) FROM assets WHERE root_id = ?1 AND is_offline = 1",
            [&r.id], |row| row.get(0),
        ).unwrap();
        assert_eq!(off, 0, "素材的离线标记也应被清除");
    }

    #[test]
    fn refresh_offline_is_idempotent_on_stable_state() {
        let (tmp, mut db) = setup();
        let good = reachable_dir(&tmp, "stable");
        create(db.conn(), NewLibraryRoot { name: "稳定库", root_path: &good, volume_id: None, mode: RootMode::Indexed }).unwrap();

        let a = refresh_offline(db.conn_mut()).unwrap();
        let b = refresh_offline(db.conn_mut()).unwrap();

        assert_eq!(a.newly_offline, 0);
        assert_eq!(b.newly_offline, 0);
        assert_eq!(b.recovered, 0, "状态没变就不应重复计为恢复");
        assert_eq!(b.online, 1);
    }

    #[test]
    fn refresh_one_reports_reachability_after_relocate() {
        let (tmp, mut db) = setup();
        let good = reachable_dir(&tmp, "target");
        let bad = unreachable_dir(&tmp);

        let r = create(db.conn(), NewLibraryRoot { name: "待重定位", root_path: &bad, volume_id: None, mode: RootMode::Indexed }).unwrap();

        // 重定位到可达路径（relocate 需要 &mut Connection，直接用 db 的可变借用）
        let n = relocate(db.conn_mut(), &r.id, &good).unwrap();
        assert_eq!(n, 0, "该根下还没有素材");

        let reachable = refresh_one(db.conn(), &r.id).unwrap();
        assert!(reachable, "新路径可达");
        assert!(!get(db.conn(), &r.id).unwrap().unwrap().is_offline);
    }

    #[test]
    fn refresh_one_marks_offline_when_new_path_also_unreachable() {
        let (tmp, mut db) = setup();
        let bad1 = unreachable_dir(&tmp);
        let bad2 = tmp.path().join("also-missing").to_string_lossy().to_string();

        let r = create(db.conn(), NewLibraryRoot { name: "重定位失败", root_path: &bad1, volume_id: None, mode: RootMode::Indexed }).unwrap();
        refresh_offline(db.conn_mut()).unwrap();
        assert!(get(db.conn(), &r.id).unwrap().unwrap().is_offline);

        // relocate 会先清离线标记，随后 refresh_one 必须重新标回
        relocate(db.conn_mut(), &r.id, &bad2).unwrap();
        let reachable = refresh_one(db.conn(), &r.id).unwrap();

        assert!(!reachable, "新路径也不可达");
        assert!(
            get(db.conn(), &r.id).unwrap().unwrap().is_offline,
            "状态必须与磁盘事实一致，不能因为 relocate 就谎称在线"
        );
    }

    #[test]
    fn path_reachable_matches_filesystem() {
        let (tmp, _db) = setup();
        let good = reachable_dir(&tmp, "yes");
        assert!(path_reachable(&good));

        assert!(!path_reachable(&unreachable_dir(&tmp)));
        assert!(!path_reachable(""), "空路径不可达");
        assert!(!path_reachable("   "), "纯空白不可达");
    }