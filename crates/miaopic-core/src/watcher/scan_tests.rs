//! `watcher/scan.rs` 单元测试。
//!
//! 用真实临时目录 + 真实 SQLite：这里要验证的是「删除只标离线、
//! 绝不删元数据」这条硬要求，它只有在真 schema（外键、CHECK）
//! 下才有意义。

use super::*;
use crate::db::{Db, OpenMode};

struct Fixture {
    tmp: tempfile::TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path().join("lib");
        std::fs::create_dir_all(root.join("images")).unwrap();
        std::fs::write(root.join("metadata.json"), r#"{"folders":[]}"#).unwrap();
        Self { tmp, root }
    }

    fn db(&self) -> Db {
        let p = self.tmp.path().join("w.db");
        let mut db = Db::open(&p, OpenMode::ReadWrite).unwrap();
        crate::db::migrate::migrate(db.conn_mut()).unwrap();
        db
    }

    fn add_root(&self, db: &Db) -> String {
        let id = crate::db::ids::new_id();
        let now = crate::db::migrate::now_ms();
        db.conn()
            .execute(
                "INSERT INTO library_roots
                 (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
                 VALUES (?1,'监听测试',?2,NULL,'indexed',0,?3,?3)",
                params![id, self.root.to_string_lossy(), now],
            )
            .unwrap();
        id
    }

    /// 手工插入一条素材（模拟「导入时已在库」的既有数据）。
    fn seed_asset(&self, db: &Db, root_id: &str, rel: &str, name: &str) -> String {
        let id = crate::db::ids::new_id();
        let now = crate::db::migrate::now_ms();
        db.conn()
            .execute(
                "INSERT INTO assets
                 (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                  natural_width, natural_height, aspect_ratio,
                  color_mode, bit_depth, rating, note, source_url,
                  is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
                 VALUES (?1,?2,?3,?4,'png',1,'deadbeef',10,10,1.0,'RGB',8,3,'重要备注','',0,0,0,?5,?5,'')",
                params![id, root_id, rel, name, now],
            )
            .unwrap();
        id
    }

    /// 造一个真实的 Eagle `.info` 目录。
    fn make_info_dir(&self, eagle_id: &str, name: &str, w: u32, h: u32) -> PathBuf {
        let dir = self.root.join("images").join(format!("{eagle_id}.info"));
        std::fs::create_dir_all(&dir).unwrap();
        // 写一张真 PNG，供哈希与尺寸探测
        let png = crate::media::testdata::solid_png(w, h, [200, 100, 50, 255]);
        std::fs::write(dir.join(format!("{name}.png")), &png).unwrap();
        let meta = format!(
            r#"{{"id":"{eagle_id}","name":"{name}","ext":"png","width":{w},"height":{h},
                "size":{},"isDeleted":false,"annotation":"","tags":["测试"],
                "folders":[],"url":"https://example.com"}}"#,
            png.len()
        );
        std::fs::write(dir.join("metadata.json"), meta).unwrap();
        dir
    }
}

#[test]
fn added_info_dir_creates_asset() {
    let f = Fixture::new();
    let mut db = f.db();
    let root_id = f.add_root(&db);

    let dir = f.make_info_dir("NEW1", "新图", 64, 32);
    let changes = vec![FsChange {
        kind: ChangeKind::Added,
        path: dir.clone(),
    }];

    let out = apply_changes(db.conn_mut(), &root_id, &f.root, &changes).unwrap();

    assert_eq!(out.created, 1);
    assert!(out.changed());

    let (name, w, h, offline): (String, i64, i64, i64) = db
        .conn()
        .query_row(
            "SELECT file_name, natural_width, natural_height, is_offline FROM assets",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();

    assert_eq!(name, "新图.png");
    assert_eq!((w, h), (64, 32), "尺寸应来自 Eagle 元数据");
    assert_eq!(offline, 0);
}

#[test]
fn added_info_dir_is_searchable_via_fts() {
    let f = Fixture::new();
    let mut db = f.db();
    let root_id = f.add_root(&db);

    let dir = f.make_info_dir("FTS1", "赛博朋克风格", 10, 10);
    let changes = vec![FsChange {
        kind: ChangeKind::Added,
        path: dir,
    }];
    apply_changes(db.conn_mut(), &root_id, &f.root, &changes).unwrap();

    // Step 1.4：索引写入走 jieba 分词，查询侧也必须切词后再 MATCH。
    // 「赛博朋克风格」切完是 `赛 博 朋克 风格`，因此用同样的分词构造短语。
    let expr = crate::search::fts::build_match_expr(&["赛博朋克风格".to_string()]).unwrap();
    let hit: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM assets_fts WHERE assets_fts MATCH ?1",
            [&expr],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hit, 1, "新增素材应立即可被检索");
}

#[test]
fn removed_info_dir_marks_offline_without_deleting() {
    let f = Fixture::new();
    let mut db = f.db();
    let root_id = f.add_root(&db);

    // 先有一条在库素材
    let dir = f.root.join("images").join("OLD1.info");
    let asset_id = f.seed_asset(&db, &root_id, "images/OLD1.info/old.png", "old.png");

    let changes = vec![FsChange {
        kind: ChangeKind::Removed,
        path: dir,
    }];
    let out = apply_changes(db.conn_mut(), &root_id, &f.root, &changes).unwrap();

    assert_eq!(out.marked_offline, 1);

    // ---- 核心断言：元数据必须完整保留 ----
    let (rating, note, off): (i64, String, i64) = db
        .conn()
        .query_row(
            "SELECT rating, note, is_offline FROM assets WHERE id = ?1",
            [&asset_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("素材行必须仍然存在 —— 离线保护绝不删元数据");

    assert_eq!(off, 1, "应标记离线");
    assert_eq!(rating, 3, "星标不得丢失");
    assert_eq!(note, "重要备注", "备注不得丢失");
}

#[test]
fn removed_marks_descendant_paths_too() {
    let f = Fixture::new();
    let mut db = f.db();
    let root_id = f.add_root(&db);

    // 两条素材都在同一个 info 目录下（一个素材目录可能有多文件）
    f.seed_asset(&db, &root_id, "images/D1.info/a.png", "a.png");
    f.seed_asset(&db, &root_id, "images/D1.info/b.png", "b.png");

    let changes = vec![FsChange {
        kind: ChangeKind::Removed,
        path: f.root.join("images").join("D1.info"),
    }];
    let out = apply_changes(db.conn_mut(), &root_id, &f.root, &changes).unwrap();

    assert_eq!(out.marked_offline, 2, "目录下所有素材都应标记离线");
}

#[test]
fn reappearing_info_dir_restores_offline_asset() {
    let f = Fixture::new();
    let mut db = f.db();
    let root_id = f.add_root(&db);

    let rel = "images/BACK1.info/x.png";
    let asset_id = f.seed_asset(&db, &root_id, rel, "x.png");
    // 先标为离线
    db.conn()
        .execute("UPDATE assets SET is_offline = 1 WHERE id = ?1", [&asset_id])
        .unwrap();

    // 目录重新出现（真实建出来，好让 ingest 能读 metadata）
    let dir = f.make_info_dir("BACK1", "x", 20, 20);

    let changes = vec![FsChange {
        kind: ChangeKind::Added,
        path: dir,
    }];
    let out = apply_changes(db.conn_mut(), &root_id, &f.root, &changes).unwrap();

    assert_eq!(out.restored, 1, "应识别为「恢复」而不是「新建」");
    assert_eq!(out.created, 0, "不应重复插入");

    let off: i64 = db
        .conn()
        .query_row("SELECT is_offline FROM assets WHERE id = ?1", [&asset_id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(off, 0, "离线标记应被清除");

    let n: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1, "不应产生重复行");
}

#[test]
fn re_adding_existing_online_asset_is_a_noop() {
    let f = Fixture::new();
    let mut db = f.db();
    let root_id = f.add_root(&db);

    let dir = f.make_info_dir("SAME1", "same", 12, 12);
    let rel = "images/SAME1.info/same.png".to_string();
    f.seed_asset(&db, &root_id, &rel, "same.png");

    let changes = vec![FsChange {
        kind: ChangeKind::Added,
        path: dir,
    }];
    let out = apply_changes(db.conn_mut(), &root_id, &f.root, &changes).unwrap();

    assert_eq!(out.created, 0);
    assert_eq!(out.restored, 0);
    assert_eq!(out.skipped, 1, "已在线素材应被跳过");
}

#[test]
fn info_dir_without_metadata_is_skipped_not_fatal() {
    let f = Fixture::new();
    let mut db = f.db();
    let root_id = f.add_root(&db);

    // 空壳目录（Eagle 建了但没写元数据）
    let dir = f.root.join("images").join("EMPTY1.info");
    std::fs::create_dir_all(&dir).unwrap();

    let changes = vec![FsChange {
        kind: ChangeKind::Added,
        path: dir,
    }];
    let out = apply_changes(db.conn_mut(), &root_id, &f.root, &changes).unwrap();

    assert_eq!(out.skipped, 1);
    assert_eq!(out.failed, 0, "空壳不是错误");
    assert_eq!(out.created, 0);
}

#[test]
fn corrupt_metadata_counts_as_failed_but_does_not_abort() {
    let f = Fixture::new();
    let mut db = f.db();
    let root_id = f.add_root(&db);

    // 目录 1：好的
    let good = f.make_info_dir("GOOD1", "good", 8, 8);
    // 目录 2：metadata.json 是垃圾
    let bad = f.root.join("images").join("BAD1.info");
    std::fs::create_dir_all(&bad).unwrap();
    std::fs::write(bad.join("metadata.json"), b"{ this is not json").unwrap();
    std::fs::write(bad.join("x.png"), b"whatever").unwrap();

    let changes = vec![
        FsChange {
            kind: ChangeKind::Added,
            path: bad,
        },
        FsChange {
            kind: ChangeKind::Added,
            path: good,
        },
    ];
    let out = apply_changes(db.conn_mut(), &root_id, &f.root, &changes).unwrap();

    assert_eq!(out.created, 1, "好目录仍应入库");
    assert_eq!(out.failed, 1, "坏目录应计入失败");
}

#[test]
fn duplicate_changes_for_same_path_are_deduped() {
    let f = Fixture::new();
    let mut db = f.db();
    let root_id = f.add_root(&db);

    let dir = f.make_info_dir("DUP1", "dup", 6, 6);
    let ch = FsChange {
        kind: ChangeKind::Added,
        path: dir,
    };
    // 同一路径出现三次（真实情况：Create + Modify + Close 各一次）
    let out = apply_changes(
        db.conn_mut(),
        &root_id,
        &f.root,
        &[ch.clone(), ch.clone(), ch],
    )
    .unwrap();

    assert_eq!(out.created, 1, "同一路径只应处理一次");
}

#[test]
fn paths_outside_images_dir_are_ignored() {
    let f = Fixture::new();
    let mut db = f.db();
    let root_id = f.add_root(&db);

    // 深层路径（不是 images 的直属子项）
    let changes = vec![FsChange {
        kind: ChangeKind::Added,
        path: f.root.join("images").join("A.info").join("nested"),
    }];
    let out = apply_changes(db.conn_mut(), &root_id, &f.root, &changes).unwrap();

    assert_eq!(out.created, 0);
    assert_eq!(out.failed, 0);
    assert_eq!(out.skipped, 0, "非直属条目应完全忽略");
}

#[test]
fn empty_changes_is_a_noop() {
    let f = Fixture::new();
    let mut db = f.db();
    let root_id = f.add_root(&db);

    let out = apply_changes(db.conn_mut(), &root_id, &f.root, &[]).unwrap();
    assert_eq!(out, ApplyOutcome::default());
    assert!(!out.changed());
}

#[test]
fn count_assets_of_root_filters_trashed() {
    let f = Fixture::new();
    let db = f.db();
    let root_id = f.add_root(&db);

    let a = f.seed_asset(&db, &root_id, "images/a.png", "a.png");
    f.seed_asset(&db, &root_id, "images/b.png", "b.png");
    db.conn()
        .execute("UPDATE assets SET is_trashed = 1 WHERE id = ?1", [&a])
        .unwrap();

    let n = count_assets_of_root(db.conn(), &root_id).unwrap();
    assert_eq!(n, 1, "回收站里的素材不应计入");
}

#[test]
fn apply_outcome_changed_reflects_any_mutation() {
    assert!(!ApplyOutcome::default().changed());

    let created = ApplyOutcome {
        created: 1,
        ..Default::default()
    };
    assert!(created.changed());

    let offline = ApplyOutcome {
        marked_offline: 1,
        ..Default::default()
    };
    assert!(offline.changed());

    let skipped_only = ApplyOutcome {
        skipped: 5,
        ..Default::default()
    };
    assert!(!skipped_only.changed(), "纯跳过不算变更");
}

#[test]
fn regular_indexed_root_adds_and_marks_offline_plain_image() {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path().join("plain-lib");
    std::fs::create_dir_all(&root).unwrap();

    let db_path = tmp.path().join("plain.db");
    let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    let root_id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms();
    db.conn()
        .execute(
            "INSERT INTO library_roots
             (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
             VALUES (?1,'普通索引目录',?2,NULL,'indexed',0,?3,?3)",
            params![root_id, root.to_string_lossy(), now],
        )
        .unwrap();

    let img_path = root.join("concept.png");
    let png = crate::media::testdata::solid_png(48, 24, [12, 180, 90, 255]);
    std::fs::write(&img_path, &png).unwrap();

    let added = apply_changes(
        db.conn_mut(),
        &root_id,
        &root,
        &[FsChange {
            kind: ChangeKind::Added,
            path: img_path.clone(),
        }],
    )
    .unwrap();
    assert_eq!(added.created, 1);

    std::fs::remove_file(&img_path).unwrap();
    let removed = apply_changes(
        db.conn_mut(),
        &root_id,
        &root,
        &[FsChange {
            kind: ChangeKind::Removed,
            path: img_path.clone(),
        }],
    )
    .unwrap();
    assert_eq!(removed.marked_offline, 1);

    std::fs::write(&img_path, &png).unwrap();
    let restored = apply_changes(
        db.conn_mut(),
        &root_id,
        &root,
        &[FsChange {
            kind: ChangeKind::Added,
            path: img_path,
        }],
    )
    .unwrap();
    assert_eq!(restored.restored, 1);
}

#[test]
fn removed_folder_with_underscore_does_not_mark_unrelated_folder_offline() {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path().join("plain-like");
    let dir_under = root.join("cat_1");
    let dir_other = root.join("catX1");
    std::fs::create_dir_all(&dir_under).unwrap();
    std::fs::create_dir_all(&dir_other).unwrap();

    let db_path = tmp.path().join("like.db");
    let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    let root_id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms();
    db.conn()
        .execute(
            "INSERT INTO library_roots
             (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
             VALUES (?1,'测试索引',?2,NULL,'indexed',0,?3,?3)",
            params![root_id, root.to_string_lossy(), now],
        )
        .unwrap();

    let p1 = dir_under.join("a.png");
    let p2 = dir_other.join("b.png");
    let png = crate::media::testdata::solid_png(16, 16, [200, 100, 50, 255]);
    std::fs::write(&p1, &png).unwrap();
    std::fs::write(&p2, &png).unwrap();

    let added = apply_changes(
        db.conn_mut(),
        &root_id,
        &root,
        &[
            FsChange { kind: ChangeKind::Added, path: p1 },
            FsChange { kind: ChangeKind::Added, path: p2 },
        ],
    )
    .unwrap();
    assert_eq!(added.created, 2);

    // 删除 cat_1，验证未转义 LIKE 不会误伤 catX1/b.png
    std::fs::remove_dir_all(&dir_under).unwrap();
    let removed = apply_changes(
        db.conn_mut(),
        &root_id,
        &root,
        &[FsChange {
            kind: ChangeKind::Removed,
            path: dir_under,
        }],
    )
    .unwrap();
    assert_eq!(removed.marked_offline, 1, "只应将 cat_1 下的素材标离线，绝不误伤 catX1");
    let other_offline: i64 = db
        .conn()
        .query_row(
            "SELECT is_offline FROM assets WHERE root_id = ?1 AND rel_path = 'catX1/b.png'",
            [&root_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(other_offline, 0);
}

#[test]
fn regular_library_with_images_subdir_is_not_misclassified_as_eagle() {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path().join("regular-with-images");
    let images_dir = root.join("images");
    std::fs::create_dir_all(&images_dir).unwrap();

    let db_path = tmp.path().join("plain_img.db");
    let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    let root_id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms();
    db.conn()
        .execute(
            "INSERT INTO library_roots
             (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
             VALUES (?1,'含images普通库',?2,NULL,'indexed',0,?3,?3)",
            params![root_id, root.to_string_lossy(), now],
        )
        .unwrap();

    let img_path = images_dir.join("poster.png");
    let png = crate::media::testdata::solid_png(16, 16, [50, 120, 220, 255]);
    std::fs::write(&img_path, &png).unwrap();

    let out = apply_changes(
        db.conn_mut(),
        &root_id,
        &root,
        &[FsChange { kind: ChangeKind::Added, path: img_path }],
    )
    .unwrap();
    assert_eq!(out.created, 1, "普通索引库下 images/ 内的常规图片应正常入库");
}

#[test]
fn eagle_info_dir_preserves_rating_and_falls_back_to_actual_file_size() {
    let f = Fixture::new();
    let mut db = f.db();
    let root_id = f.add_root(&db);

    let dir = f.root.join("images").join("STAR1.info");
    std::fs::create_dir_all(&dir).unwrap();
    let png = crate::media::testdata::solid_png(16, 16, [20, 40, 80, 255]);
    std::fs::write(dir.join("rated.png"), &png).unwrap();
    std::fs::write(
        dir.join("metadata.json"),
        r#"{"id":"STAR1","name":"rated","ext":"png","width":16,"height":16,"size":0,"star":4,"isDeleted":false,"annotation":"高分","tags":[],"folders":[],"url":""}"#,
    )
    .unwrap();

    let out = apply_changes(
        db.conn_mut(),
        &root_id,
        &f.root,
        &[FsChange { kind: ChangeKind::Added, path: dir }],
    )
    .unwrap();
    assert_eq!(out.created, 1);

    let (rating, size): (i64, i64) = db
        .conn()
        .query_row("SELECT rating, file_size FROM assets LIMIT 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(rating, 4, "应保留 Eagle metadata.json 中的星标评分");
    assert_eq!(size, png.len() as i64, "size=0 时应回退为源文件真实字节大小");
}

#[test]
fn watcher_handles_case_mismatch_on_modify_remove_and_restore() {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path().join("case-lib");
    let sub = root.join("SubDir");
    std::fs::create_dir_all(&sub).unwrap();

    let db_path = tmp.path().join("case.db");
    let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    let root_id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms();
    db.conn()
        .execute(
            "INSERT INTO library_roots
             (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
             VALUES (?1,'大小写测试根',?2,NULL,'indexed',0,?3,?3)",
            params![root_id, root.to_string_lossy(), now],
        )
        .unwrap();

    let img_path = sub.join("HeroArt.PNG");
    let png = crate::media::testdata::solid_png(16, 16, [90, 140, 210, 255]);
    std::fs::write(&img_path, &png).unwrap();

    let added = apply_changes(
        db.conn_mut(),
        &root_id,
        &root,
        &[FsChange { kind: ChangeKind::Added, path: img_path.clone() }],
    )
    .unwrap();
    assert_eq!(added.created, 1);

    // 使用不同大小写路径触发删除，应准确命中并标离线
    std::fs::remove_file(&img_path).unwrap();
    let lower_path = root.join("subdir").join("heroart.png");
    let removed = apply_changes(
        db.conn_mut(),
        &root_id,
        &root,
        &[FsChange { kind: ChangeKind::Removed, path: lower_path.clone() }],
    )
    .unwrap();
    assert_eq!(removed.marked_offline, 1, "大小写差异删除事件应正确标记离线");

    // 使用不同大小写路径重新触发 Added（在 Windows 大小写不敏感文件系统上指向同一文件），应恢复而非重复建行
    std::fs::write(&img_path, &png).unwrap();
    let restore_path = if lower_path.is_file() { lower_path } else { img_path };
    let restored = apply_changes(
        db.conn_mut(),
        &root_id,
        &root,
        &[FsChange { kind: ChangeKind::Added, path: restore_path }],
    )
    .unwrap();
    assert_eq!(restored.restored, 1);
    assert_eq!(restored.created, 0);
    assert_eq!(count_assets_of_root(db.conn(), &root_id).unwrap(), 1);
}

