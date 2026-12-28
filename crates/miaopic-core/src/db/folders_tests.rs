    use super::*;
    use crate::db::conn::{Db, OpenMode};
    use crate::db::migrate::migrate;
    use crate::db::roots::{self, NewLibraryRoot, RootMode};
    use tempfile::TempDir;

    fn setup() -> (TempDir, Db) {
        let tmp = TempDir::new().unwrap();
        let mut db = Db::open(tmp.path().join("t.db"), OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        (tmp, db)
    }

    fn seed_root_and_asset(db: &Db, name: &str) -> (String, String) {
        let root = roots::create(
            db.conn(),
            NewLibraryRoot {
                name: "r",
                root_path: "D:/lib",
                volume_id: None,
                mode: RootMode::Managed,
            },
        )
        .unwrap();
        let aid = crate::db::ids::new_id();
        let now = now_ms();
        db.conn()
            .execute(
                "INSERT INTO assets
                 (id,root_id,rel_path,file_name,ext,file_size,file_hash,natural_width,natural_height,
                  aspect_ratio,color_mode,bit_depth,rating,note,source_url,is_offline,is_trashed,
                  mtime_ms,imported_at,updated_at,hlc_ts)
                 VALUES (?1,?2,?3,?3,'png',1,'h',10,10,1.0,'RGB',8,0,'','',0,0,0,?4,?4,'')",
                params![aid, root.id, name, now],
            )
            .unwrap();
        (root.id, aid)
    }

    #[test]
    fn create_nested_folder_builds_materialized_path() {
        let (_tmp, db) = setup();
        let a = create(db.conn(), None, "A").unwrap();
        assert_eq!(a.path, format!("/{}/", a.id));
        assert!(a.parent_id.is_none());

        let b = create(db.conn(), Some(&a.id), "B").unwrap();
        assert_eq!(b.path, format!("/{}/{}/", a.id, b.id));
        assert_eq!(b.parent_id.as_deref(), Some(a.id.as_str()));

        let c = create(db.conn(), Some(&b.id), "C").unwrap();
        assert_eq!(c.path, format!("/{}/{}/{}/", a.id, b.id, c.id));
    }

    #[test]
    fn reject_invalid_names() {
        let (_tmp, db) = setup();
        assert_eq!(
            create(db.conn(), None, "  ").unwrap_err().code(),
            crate::error::ERR_INVALID_ARGS
        );
        assert_eq!(
            create(db.conn(), None, "a/b").unwrap_err().code(),
            crate::error::ERR_INVALID_ARGS
        );
        assert_eq!(
            create(db.conn(), None, "a\\b").unwrap_err().code(),
            crate::error::ERR_INVALID_ARGS
        );
    }

    #[test]
    fn create_under_missing_parent_fails() {
        let (_tmp, db) = setup();
        let e = create(db.conn(), Some("nope"), "X").unwrap_err();
        assert_eq!(e.code(), crate::error::ERR_ASSET_NOT_FOUND);
    }

    #[test]
    fn list_children_orders_by_fractional_index() {
        let (_tmp, db) = setup();
        for n in ["alpha", "beta", "gamma"] {
            create(db.conn(), None, n).unwrap();
        }
        let kids = list_children(db.conn(), None).unwrap();
        assert_eq!(
            kids.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            vec!["alpha", "beta", "gamma"]
        );

        let sorts: Vec<_> = kids.iter().map(|f| f.sort_order.clone()).collect();
        assert!(fractional::is_strictly_sorted(&sorts));
    }

    #[test]
    fn descendants_returns_whole_subtree() {
        let (_tmp, db) = setup();
        let a = create(db.conn(), None, "A").unwrap();
        let b = create(db.conn(), Some(&a.id), "B").unwrap();
        let _c = create(db.conn(), Some(&b.id), "C").unwrap();
        let other = create(db.conn(), None, "Other").unwrap();

        let sub = descendants(db.conn(), &a.id).unwrap();
        assert_eq!(sub.len(), 3, "A 及其 B、C 共 3 个");
        assert!(sub.iter().any(|f| f.id == a.id));
        assert!(sub.iter().any(|f| f.id == b.id));
        assert!(
            !sub.iter().any(|f| f.id == other.id),
            "不应包含旁支文件夹"
        );
    }

    #[test]
    fn rename_updates_name_only() {
        let (_tmp, db) = setup();
        let f = create(db.conn(), None, "old").unwrap();
        rename(db.conn(), &f.id, "new").unwrap();
        let after = get(db.conn(), &f.id).unwrap().unwrap();
        assert_eq!(after.name, "new");
        assert_eq!(after.path, f.path, "重命名不应改变 path");
    }

    #[test]
    fn set_color_validates_normalizes_and_clears() {
        let (_tmp, db) = setup();
        let f = create(db.conn(), None, "色彩").unwrap();
        assert!(f.color.is_none());

        let norm = set_color(db.conn(), &f.id, Some("#3b82f6")).unwrap();
        assert_eq!(norm.as_deref(), Some("#3B82F6"));
        assert_eq!(
            get(db.conn(), &f.id).unwrap().unwrap().color.as_deref(),
            Some("#3B82F6")
        );

        let expanded = set_color(db.conn(), &f.id, Some("#f90")).unwrap();
        assert_eq!(expanded.as_deref(), Some("#FF9900"));

        let cleared = set_color(db.conn(), &f.id, Some("   ")).unwrap();
        assert!(cleared.is_none());
        assert!(get(db.conn(), &f.id).unwrap().unwrap().color.is_none());

        assert_eq!(
            set_color(db.conn(), &f.id, Some("not-a-color"))
                .unwrap_err()
                .code(),
            crate::error::ERR_INVALID_ARGS
        );
        assert_eq!(
            set_color(db.conn(), "missing", Some("#112233"))
                .unwrap_err()
                .code(),
            crate::error::ERR_ASSET_NOT_FOUND
        );
    }

    /// 核心性能断言：移动父目录时子树 path 一次批量改写，
    /// 素材关联完全不变（不产生任何 assets 写入）。
    #[test]
    fn moving_parent_rewrites_subtree_paths_in_one_go() {
        let (_tmp, mut db) = setup();
        let p = create(db.conn(), None, "P").unwrap();
        let c1 = create(db.conn(), Some(&p.id), "C1").unwrap();
        let c2 = create(db.conn(), Some(&p.id), "C2").unwrap();
        let g = create(db.conn(), Some(&c1.id), "G").unwrap();

        let (_root, asset) = seed_root_and_asset(&db, "x.png");
        assign_assets(db.conn(), &g.id, std::slice::from_ref(&asset)).unwrap();

        let target = create(db.conn(), None, "Target").unwrap();
        move_to(db.conn_mut(), &p.id, Some(&target.id)).unwrap();

        let p2 = get(db.conn(), &p.id).unwrap().unwrap();
        let c1b = get(db.conn(), &c1.id).unwrap().unwrap();
        let c2b = get(db.conn(), &c2.id).unwrap().unwrap();
        let gb = get(db.conn(), &g.id).unwrap().unwrap();

        assert_eq!(p2.path, format!("/{}/{}/", target.id, p.id));
        assert!(
            c1b.path.starts_with(&p2.path),
            "子文件夹 path 应同步改写到新前缀: {}",
            c1b.path
        );
        assert!(c2b.path.starts_with(&p2.path));
        assert!(
            gb.path.starts_with(&p2.path),
            "孙文件夹也必须被重写: {}",
            gb.path
        );

        // 素材关联不受影响
        assert_eq!(folders_of_asset(db.conn(), &asset).unwrap(), vec![g.id.clone()]);
    }

    #[test]
    fn move_to_self_is_rejected() {
        let (_tmp, mut db) = setup();
        let a = create(db.conn(), None, "A").unwrap();
        let e = move_to(db.conn_mut(), &a.id, Some(&a.id)).unwrap_err();
        assert_eq!(e.code(), crate::error::ERR_INVALID_ARGS);
    }

    #[test]
    fn move_into_own_descendant_is_rejected() {
        let (_tmp, mut db) = setup();
        let a = create(db.conn(), None, "A").unwrap();
        let b = create(db.conn(), Some(&a.id), "B").unwrap();
        let c = create(db.conn(), Some(&b.id), "C").unwrap();

        let e = move_to(db.conn_mut(), &a.id, Some(&c.id)).unwrap_err();
        assert_eq!(
            e.code(),
            crate::error::ERR_INVALID_ARGS,
            "移动到自己子孙应被拒绝以防环"
        );
    }

    #[test]
    fn move_to_root_level_works() {
        let (_tmp, mut db) = setup();
        let a = create(db.conn(), None, "A").unwrap();
        let b = create(db.conn(), Some(&a.id), "B").unwrap();

        move_to(db.conn_mut(), &b.id, None).unwrap();
        let moved = get(db.conn(), &b.id).unwrap().unwrap();
        assert!(moved.parent_id.is_none());
        assert_eq!(moved.path, format!("/{}/", b.id));
    }

    #[test]
    fn one_asset_can_belong_to_many_folders() {
        let (_tmp, db) = setup();
        let f1 = create(db.conn(), None, "分组1").unwrap();
        let f2 = create(db.conn(), None, "分组2").unwrap();
        let f3 = create(db.conn(), None, "分组3").unwrap();
        let (_r, asset) = seed_root_and_asset(&db, "multi.png");

        assign_assets(db.conn(), &f1.id, std::slice::from_ref(&asset)).unwrap();
        assign_assets(db.conn(), &f2.id, std::slice::from_ref(&asset)).unwrap();
        assign_assets(db.conn(), &f3.id, std::slice::from_ref(&asset)).unwrap();

        let folders = folders_of_asset(db.conn(), &asset).unwrap();
        assert_eq!(folders.len(), 3, "同一素材应可归属多个分组");
    }

    #[test]
    fn assign_is_idempotent() {
        let (_tmp, db) = setup();
        let f = create(db.conn(), None, "F").unwrap();
        let (_r, asset) = seed_root_and_asset(&db, "i.png");

        assert_eq!(assign_assets(db.conn(), &f.id, std::slice::from_ref(&asset)).unwrap(), 1);
        assert_eq!(
            assign_assets(db.conn(), &f.id, std::slice::from_ref(&asset)).unwrap(),
            0,
            "重复加入应被 OR IGNORE 吃掉"
        );
        assert_eq!(asset_count(db.conn(), &f.id).unwrap(), 1);
    }

    #[test]
    fn assign_to_missing_folder_fails() {
        let (_tmp, db) = setup();
        let (_r, asset) = seed_root_and_asset(&db, "m.png");
        let e = assign_assets(db.conn(), "nope", &[asset]).unwrap_err();
        assert_eq!(e.code(), crate::error::ERR_ASSET_NOT_FOUND);
    }

    #[test]
    fn unassign_removes_relation_only() {
        let (_tmp, db) = setup();
        let f = create(db.conn(), None, "F").unwrap();
        let (_r, asset) = seed_root_and_asset(&db, "u.png");
        assign_assets(db.conn(), &f.id, std::slice::from_ref(&asset)).unwrap();

        assert_eq!(unassign_assets(db.conn(), &f.id, std::slice::from_ref(&asset)).unwrap(), 1);
        assert_eq!(asset_count(db.conn(), &f.id).unwrap(), 0);

        // 素材本身仍在
        let n: i64 = db
            .conn()
            .query_row("SELECT COUNT(*) FROM assets WHERE id = ?1", [&asset], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(n, 1, "解绑分组不得删除素材");
    }

    #[test]
    fn recursive_count_dedups_across_subfolders() {
        let (_tmp, db) = setup();
        let a = create(db.conn(), None, "A").unwrap();
        let b = create(db.conn(), Some(&a.id), "B").unwrap();
        let (_r, asset) = seed_root_and_asset(&db, "dup.png");

        // 同一素材同时挂在父子两个文件夹
        assign_assets(db.conn(), &a.id, std::slice::from_ref(&asset)).unwrap();
        assign_assets(db.conn(), &b.id, std::slice::from_ref(&asset)).unwrap();

        assert_eq!(asset_count(db.conn(), &a.id).unwrap(), 1);
        assert_eq!(asset_count(db.conn(), &b.id).unwrap(), 1);
        assert_eq!(
            asset_count_recursive(db.conn(), &a.id).unwrap(),
            1,
            "递归统计应去重"
        );
    }

    #[test]
    fn deleting_folder_keeps_assets_but_drops_relations() {
        let (_tmp, db) = setup();
        let f = create(db.conn(), None, "Temp").unwrap();
        let (_r, asset) = seed_root_and_asset(&db, "keep.png");
        assign_assets(db.conn(), &f.id, std::slice::from_ref(&asset)).unwrap();

        delete(db.conn(), &f.id).unwrap();

        assert_eq!(folders_of_asset(db.conn(), &asset).unwrap().len(), 0);
        let n: i64 = db
            .conn()
            .query_row("SELECT COUNT(*) FROM assets WHERE id = ?1", [&asset], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn deleting_parent_cascades_children() {
        let (_tmp, db) = setup();
        let a = create(db.conn(), None, "A").unwrap();
        let b = create(db.conn(), Some(&a.id), "B").unwrap();
        let c = create(db.conn(), Some(&b.id), "C").unwrap();

        delete(db.conn(), &a.id).unwrap();
        assert!(get(db.conn(), &b.id).unwrap().is_none());
        assert!(get(db.conn(), &c.id).unwrap().is_none());
    }

    #[test]
    fn path_prefix_index_is_used_for_subtree_query() {
        // 子树查询必须走 idx_folders_path 索引，而非全表扫描。
        // 这是把 LIKE 改成范围查询的直接原因。
        let (_tmp, mut db) = setup();
        for i in 0..30 {
            create(db.conn(), None, &format!("f{i}")).unwrap();
        }

        let (lower, upper) = path_range("/x/");
        let plan: String = db
            .conn_mut()
            .query_row(
                "EXPLAIN QUERY PLAN
                 SELECT id FROM folders WHERE path >= ?1 AND path < ?2",
                rusqlite::params![lower, upper],
                |r| r.get::<_, String>(3),
            )
            .unwrap();

        assert!(
            plan.to_uppercase().contains("INDEX"),
            "子树范围查询应走索引，实际计划: {plan}"
        );
        assert!(
            !plan.to_uppercase().contains("SCAN"),
            "不应出现全表扫描: {plan}"
        );
    }

    #[test]
    fn path_range_bounds_are_correct() {
        // "/f01/" 的子树区间应为 ["/f01/", "/f010")
        let (lo, hi) = path_range("/f01/");
        assert_eq!(lo, "/f01/");
        assert_eq!(hi, "/f010");

        // 区间必须包含自身与子孙
        let self_path = "/f01/";
        let child_path = "/f01/f08/";
        assert!(self_path >= lo.as_str() && self_path < hi.as_str());
        assert!(child_path >= lo.as_str() && child_path < hi.as_str());

        // 不能包含兄弟前缀
        let sibling = "/f011";
        assert!(!(sibling < hi.as_str()), "/f011 不应落在区间内");
    }

    #[test]
    fn all_folders_listing_is_path_ordered() {
        let (_tmp, db) = setup();
        let a = create(db.conn(), None, "A").unwrap();
        let b = create(db.conn(), Some(&a.id), "B").unwrap();
        let all = list_all(db.conn()).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, a.id, "父路径应排在子路径之前");
        assert_eq!(all[1].id, b.id);
    }


    #[test]
    fn dissolve_nested_folder_moves_children_and_assets_to_parent() {
        let (_tmp, mut db) = setup();
        let parent = create(db.conn(), None, "父级").unwrap();
        let mid = create(db.conn(), Some(&parent.id), "中间层").unwrap();
        let child = create(db.conn(), Some(&mid.id), "子级").unwrap();
        let grand = create(db.conn(), Some(&child.id), "孙级").unwrap();
        let (_r, a1) = seed_root_and_asset(&db, "in_mid.png");
        let (_r2, a2) = seed_root_and_asset(&db, "in_child.png");

        assign_assets(db.conn(), &mid.id, std::slice::from_ref(&a1)).unwrap();
        assign_assets(db.conn(), &child.id, std::slice::from_ref(&a2)).unwrap();

        let res = dissolve(db.conn_mut(), &mid.id).unwrap();
        assert_eq!(res.parent_id.as_deref(), Some(parent.id.as_str()));
        assert_eq!(res.moved_children, 1);
        assert_eq!(res.moved_assets, 1);
        assert_eq!(res.uncategorized_assets, 0);

        assert!(get(db.conn(), &mid.id).unwrap().is_none(), "中间层自身应已删除");
        let child_after = get(db.conn(), &child.id).unwrap().unwrap();
        let grand_after = get(db.conn(), &grand.id).unwrap().unwrap();
        assert_eq!(child_after.parent_id.as_deref(), Some(parent.id.as_str()));
        assert_eq!(child_after.path, format!("/{}/{}/", parent.id, child.id));
        assert_eq!(
            grand_after.path,
            format!("/{}/{}/{}/", parent.id, child.id, grand.id)
        );
        assert_eq!(folders_of_asset(db.conn(), &a1).unwrap(), vec![parent.id.clone()]);
        assert_eq!(folders_of_asset(db.conn(), &a2).unwrap(), vec![child.id.clone()]);
    }

    #[test]
    fn dissolve_root_folder_moves_children_to_root_and_orphans_exclusive_assets() {
        let (_tmp, mut db) = setup();
        let root_f = create(db.conn(), None, "根A").unwrap();
        let other_f = create(db.conn(), None, "根B").unwrap();
        let child = create(db.conn(), Some(&root_f.id), "子A1").unwrap();
        let (_r1, exclusive_a) = seed_root_and_asset(&db, "exclusive.png");
        let (_r2, shared_a) = seed_root_and_asset(&db, "shared.png");

        assign_assets(db.conn(), &root_f.id, &[exclusive_a.clone(), shared_a.clone()]).unwrap();
        assign_assets(db.conn(), &other_f.id, std::slice::from_ref(&shared_a)).unwrap();

        let res = dissolve(db.conn_mut(), &root_f.id).unwrap();
        assert!(res.parent_id.is_none());
        assert_eq!(res.moved_children, 1);
        assert_eq!(res.moved_assets, 0);
        assert_eq!(res.uncategorized_assets, 1, "仅属于根A的素材应进入未分类");

        let child_after = get(db.conn(), &child.id).unwrap().unwrap();
        assert!(child_after.parent_id.is_none());
        assert_eq!(child_after.path, format!("/{}/", child.id));

        assert!(
            folders_of_asset(db.conn(), &exclusive_a).unwrap().is_empty(),
            "独占素材应不再属于任何文件夹（自动出现在未分类）"
        );
        assert_eq!(
            folders_of_asset(db.conn(), &shared_a).unwrap(),
            vec![other_f.id.clone()],
            "共享素材应保留在根B"
        );
    }

    #[test]
    fn delete_with_exclusive_assets_deletes_single_folder_only_and_preserves_multi_folder_assets() {
        let (_tmp, mut db) = setup();
        let f_del = create(db.conn(), None, "待删").unwrap();
        let f_sub = create(db.conn(), Some(&f_del.id), "待删子目录").unwrap();
        let f_keep = create(db.conn(), None, "保留目录").unwrap();

        let (_r1, only_in_del) = seed_root_and_asset(&db, "only_del.png");
        let (_r2, only_in_sub) = seed_root_and_asset(&db, "only_sub.png");
        let (_r3, shared_asset) = seed_root_and_asset(&db, "shared_multi.png");

        assign_assets(db.conn(), &f_del.id, &[only_in_del.clone(), shared_asset.clone()]).unwrap();
        assign_assets(db.conn(), &f_sub.id, std::slice::from_ref(&only_in_sub)).unwrap();
        assign_assets(db.conn(), &f_keep.id, std::slice::from_ref(&shared_asset)).unwrap();

        let plan = plan_delete_with_assets(db.conn(), &f_del.id).unwrap();
        assert_eq!(plan.subfolder_count, 1);
        assert_eq!(plan.exclusive_assets.len(), 2);
        assert_eq!(plan.shared_asset_count, 1);

        let res = delete_with_exclusive_assets(db.conn_mut(), &f_del.id).unwrap();
        assert_eq!(res.deleted_exclusive_assets, 2);
        assert_eq!(res.preserved_shared_assets, 1);

        assert!(get(db.conn(), &f_del.id).unwrap().is_none());
        assert!(get(db.conn(), &f_sub.id).unwrap().is_none());
        assert!(get(db.conn(), &f_keep.id).unwrap().is_some());

        let exists = |aid: &str| -> i64 {
            db.conn()
                .query_row("SELECT COUNT(*) FROM assets WHERE id = ?1", [aid], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(exists(&only_in_del), 0, "单文件夹独占素材应被删除");
        assert_eq!(exists(&only_in_sub), 0, "子文件夹独占素材应被删除");
        assert_eq!(exists(&shared_asset), 1, "多文件夹共享素材必须保留");
        assert_eq!(
            folders_of_asset(db.conn(), &shared_asset).unwrap(),
            vec![f_keep.id.clone()],
            "共享素材应仅保留在其他文件夹中"
        );
    }

    #[test]
    fn asset_counts_and_delete_plan_exclude_trashed_assets() {
        let (_tmp, db) = setup();
        let parent = create(db.conn(), None, "父目录").unwrap();
        let child = create(db.conn(), Some(&parent.id), "子目录").unwrap();
        let (_r1, live_a) = seed_root_and_asset(&db, "live.png");
        let (_r2, trashed_a) = seed_root_and_asset(&db, "trashed.png");

        assign_assets(db.conn(), &parent.id, std::slice::from_ref(&live_a)).unwrap();
        assign_assets(db.conn(), &child.id, std::slice::from_ref(&trashed_a)).unwrap();

        db.conn()
            .execute("UPDATE assets SET is_trashed = 1 WHERE id = ?1", [&trashed_a])
            .unwrap();

        assert_eq!(asset_count(db.conn(), &parent.id).unwrap(), 1);
        assert_eq!(asset_count(db.conn(), &child.id).unwrap(), 0, "回收站素材不得计入直属计数");
        assert_eq!(asset_count_recursive(db.conn(), &parent.id).unwrap(), 1, "回收站素材不得计入递归计数");

        let plan = plan_delete_with_assets(db.conn(), &parent.id).unwrap();
        assert_eq!(plan.exclusive_assets.len(), 1);
        assert_eq!(plan.exclusive_assets[0].id, live_a);
    }

    #[test]
    fn reorder_siblings_supports_front_middle_end_and_nested_levels() {
        let (_tmp, mut db) = setup();
        let a = create(db.conn(), None, "A").unwrap();
        let b = create(db.conn(), None, "B").unwrap();
        let c = create(db.conn(), None, "C").unwrap();
        let d = create(db.conn(), None, "D").unwrap();

        let names = |conn: &Connection, pid: Option<&str>| -> Vec<String> {
            list_children(conn, pid).unwrap().into_iter().map(|f| f.name).collect()
        };

        // 末尾移至开头：D -> A 之前 => [D, A, B, C]
        reorder(db.conn_mut(), &d.id, Some(&a.id)).unwrap();
        assert_eq!(names(db.conn(), None), vec!["D", "A", "B", "C"]);

        // 中间互换：A -> C 之前 => [D, B, A, C]
        reorder(db.conn_mut(), &a.id, Some(&c.id)).unwrap();
        assert_eq!(names(db.conn(), None), vec!["D", "B", "A", "C"]);

        // 移至末尾：D -> None => [B, A, C, D]
        reorder(db.conn_mut(), &d.id, None).unwrap();
        assert_eq!(names(db.conn(), None), vec!["B", "A", "C", "D"]);

        // 幂等无操作：B 已经在 A 之前
        let b_before = get(db.conn(), &b.id).unwrap().unwrap().sort_order;
        let b_after = reorder(db.conn_mut(), &b.id, Some(&a.id)).unwrap();
        assert_eq!(b_before, b_after);
        assert_eq!(names(db.conn(), None), vec!["B", "A", "C", "D"]);

        // 子目录层级同样支持独立排序
        let c1 = create(db.conn(), Some(&a.id), "A1").unwrap();
        let c2 = create(db.conn(), Some(&a.id), "A2").unwrap();
        let c3 = create(db.conn(), Some(&a.id), "A3").unwrap();
        reorder(db.conn_mut(), &c3.id, Some(&c1.id)).unwrap();
        reorder(db.conn_mut(), &c1.id, None).unwrap();
        assert_eq!(names(db.conn(), Some(&a.id)), vec!["A3", "A2", "A1"]);
        // 跨父级参考目标必须被拒绝
        let err = reorder(db.conn_mut(), &c2.id, Some(&b.id)).unwrap_err();
        assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);
        // 不存在的目标应返回 AssetNotFound
        let missing = reorder(db.conn_mut(), &c2.id, Some("missing_id")).unwrap_err();
        assert_eq!(missing.code(), crate::error::ERR_ASSET_NOT_FOUND);
    }

    #[test]
    fn reorder_auto_renumbers_duplicate_or_exhausted_keys_and_move_appends_cleanly() {
        let (_tmp, mut db) = setup();
        let f1 = create(db.conn(), None, "F1").unwrap();
        let f2 = create(db.conn(), None, "F2").unwrap();
        let f3 = create(db.conn(), None, "F3").unwrap();

        // 人为制造重复 sort_order（模拟历史遗留或并发冲突）
        db.conn()
            .execute("UPDATE folders SET sort_order = 'VVVV'", [])
            .unwrap();

        // 将第 3 个插入第 1 与第 2 个之间（prev == next == "VVVV"）应自动触发 renumber 恢复严格升序
        let siblings_before = list_children(db.conn(), None).unwrap();
        let second_id = siblings_before[1].id.clone();
        let third_id = siblings_before[2].id.clone();
        reorder(db.conn_mut(), &third_id, Some(&second_id)).unwrap();

        let siblings_after = list_children(db.conn(), None).unwrap();
        assert_eq!(siblings_after[1].id, third_id);
        assert_eq!(siblings_after[2].id, second_id);
        let keys: Vec<String> = siblings_after.iter().map(|f| f.sort_order.clone()).collect();
        assert!(fractional::is_strictly_sorted(&keys), "renumber 后键必须严格升序: {keys:?}");

        // move_to 将文件夹移动到已有子目录的父级时，应追加到末尾且不与既有子目录冲突
        let sub1 = create(db.conn(), Some(&f1.id), "Sub1").unwrap();
        move_to(db.conn_mut(), &f2.id, Some(&f1.id)).unwrap();
        let kids = list_children(db.conn(), Some(&f1.id)).unwrap();
        assert_eq!(kids.len(), 2);
        assert_eq!(kids[0].id, sub1.id);
        assert_eq!(kids[1].id, f2.id);
        let child_keys: Vec<String> = kids.iter().map(|f| f.sort_order.clone()).collect();
        assert!(fractional::is_strictly_sorted(&child_keys));
        let _ = f3;
    }

    #[test]
    fn create_at_inserts_after_sibling_and_prepends_subfolder_with_renumber_fallback() {
        let (_tmp, db) = setup();
        let r1 = create(db.conn(), None, "R1").unwrap();
        let r2 = create(db.conn(), None, "R2").unwrap();
        let r3 = create(db.conn(), None, "R3").unwrap();

        // 新建同级文件夹：插在 R1 下一个位置 → [R1, R1_next, R2, R3]
        let r1_next = create_at(db.conn(), None, "R1_next", InsertPosition::After(&r1.id)).unwrap();
        // 插在末尾 R3 之后 → [R1, R1_next, R2, R3, R3_next]
        let r3_next = create_at(db.conn(), None, "R3_next", InsertPosition::After(&r3.id)).unwrap();
        // 参考节点不存在时优雅回退至末尾
        let fallback_tail =
            create_at(db.conn(), None, "Fallback", InsertPosition::After("nonexistent")).unwrap();

        let roots: Vec<String> =
            list_children(db.conn(), None).unwrap().into_iter().map(|f| f.id).collect();
        assert_eq!(roots, vec![r1.id.clone(), r1_next.id, r2.id, r3.id, r3_next.id, fallback_tail.id]);

        // 新建子文件夹：每次均插入子文件夹树顶部 → [S3, S2, S1]
        let s1 = create_at(db.conn(), Some(&r1.id), "S1", InsertPosition::Start).unwrap();
        let s2 = create_at(db.conn(), Some(&r1.id), "S2", InsertPosition::Start).unwrap();
        let s3 = create_at(db.conn(), Some(&r1.id), "S3", InsertPosition::Start).unwrap();
        let kids: Vec<String> =
            list_children(db.conn(), Some(&r1.id)).unwrap().into_iter().map(|f| f.id).collect();
        assert_eq!(kids, vec![s3.id.clone(), s2.id.clone(), s1.id.clone()]);

        // 在子级里新建同级文件夹（插在 S2 之后）→ [S3, S2, S2_next, S1]
        let s2_next =
            create_at(db.conn(), Some(&r1.id), "S2_next", InsertPosition::After(&s2.id)).unwrap();
        let kids2: Vec<String> =
            list_children(db.conn(), Some(&r1.id)).unwrap().into_iter().map(|f| f.id).collect();
        assert_eq!(kids2, vec![s3.id.clone(), s2.id.clone(), s2_next.id.clone(), s1.id.clone()]);

        // 人为制造重复键 '0000'，验证 Start 与 After 均自动重排且严格升序
        db.conn()
            .execute("UPDATE folders SET sort_order = '0000' WHERE parent_id = ?1", [&r1.id])
            .unwrap();
        let s_top = create_at(db.conn(), Some(&r1.id), "S_top", InsertPosition::Start).unwrap();
        let kids3 = list_children(db.conn(), Some(&r1.id)).unwrap();
        assert_eq!(kids3[0].id, s_top.id);
        let keys3: Vec<String> = kids3.iter().map(|f| f.sort_order.clone()).collect();
        assert!(fractional::is_strictly_sorted(&keys3), "prepend renumber 后必须严格升序: {keys3:?}");

        db.conn()
            .execute("UPDATE folders SET sort_order = 'VVVV' WHERE parent_id = ?1", [&r1.id])
            .unwrap();
        let before_ids: Vec<String> =
            list_children(db.conn(), Some(&r1.id)).unwrap().into_iter().map(|f| f.id).collect();
        let anchor_id = before_ids[1].clone();
        let s_mid =
            create_at(db.conn(), Some(&r1.id), "S_mid", InsertPosition::After(&anchor_id)).unwrap();
        let kids4 = list_children(db.conn(), Some(&r1.id)).unwrap();
        assert_eq!(kids4[1].id, anchor_id);
        assert_eq!(kids4[2].id, s_mid.id);
        let keys4: Vec<String> = kids4.iter().map(|f| f.sort_order.clone()).collect();
        assert!(fractional::is_strictly_sorted(&keys4), "after renumber 后必须严格升序: {keys4:?}");
    }