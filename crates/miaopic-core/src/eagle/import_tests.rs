//! Eagle 落库层单元测试。
//!
//! 用**内存 SQLite**（`Db::open_in_memory`）跑真实 INSERT ——
//! 只 mock 文件系统，不 mock 数据库。理由是这里要验证的是
//! 外键、CHECK 约束、路径拼接这些**只有真 schema 才会暴露**的问题。

use super::*;
use crate::db::{Db, OpenMode};
use crate::eagle::parse::EaglePalette;

use std::path::{Path, PathBuf};

/// 在临时目录里造一个最小的 Eagle 库结构。
pub(super) struct FakeLib {
    root: PathBuf,
}

impl FakeLib {
    pub(super) fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "miaopic-eagle-test-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("images")).unwrap();
        Self { root }
    }

    pub(super) fn write(&self, rel: &str, bytes: &[u8]) {
        let p = self.root.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(p, bytes).unwrap();
    }

    pub(super) fn path(&self) -> &Path {
        &self.root
    }
}

impl Drop for FakeLib {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub(super) fn open_db() -> (Db, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join("test.db");
    let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    (db, tmp)
}

pub(super) fn palette(r: u8, g: u8, b: u8, ratio: f64) -> EaglePalette {
    EaglePalette { r, g, b, ratio }
}

/// 构造一个最小但完整的扫描结果。
pub(super) fn make_scan(lib: &FakeLib) -> EagleLibraryScan {
    use crate::eagle::parse::{EagleFolder, EagleItem};

    let mut scan = EagleLibraryScan {
        library_dir: lib.path().to_path_buf(),
        app_version: "4.0.0".into(),
        ..Default::default()
    };

    // 两级文件夹：A(根) → B(子)
    scan.folders.push(EagleFolder {
        eagle_id: "A".into(),
        name: "人像".into(),
        parent: None,
        sort_index: 0,
        icon: None,
        icon_color: Some("red".into()),
    });
    scan.folders.push(EagleFolder {
        eagle_id: "B".into(),
        name: "卧室".into(),
        parent: Some(0),
        sort_index: 0,
        icon: Some("photo".into()),
        icon_color: None,
    });

    // 两个有效素材 + 一个已删除
    for (i, (id, folder, deleted)) in [
        ("ID1", vec!["A".to_string()], false),
        ("ID2", vec!["B".to_string(), "A".to_string()], false),
        ("ID3", vec![], true),
    ]
    .into_iter()
    .enumerate()
    {
        let file = format!("images/{id}.info/img{i}.png");
        lib.write(&file, format!("content-{id}").as_bytes());
        scan.items.push(EagleItem {
            eagle_id: id.into(),
            name: format!("图{i}"),
            file_path: lib.path().join(&file),
            info_dir: lib.path().join(format!("images/{id}.info")),
            ext: "png".into(),
            file_size: 10,
            width: 800,
            height: 600,
            rating: if i == 0 { 4 } else { 0 },
            is_deleted: deleted,
            source_url: if i == 0 { "https://ex.com".into() } else { String::new() },
            annotation: if i == 0 { "备注".into() } else { String::new() },
            tags: if i == 1 { vec!["卧室".into()] } else { vec![] },
            folder_ids: folder,
            palettes: if i == 0 {
                vec![palette(10, 20, 30, 60.0), palette(40, 50, 60, 30.0)]
            } else {
                vec![]
            },
            mtime_ms: 1_700_000_000_000,
        });
    }

    scan
}

#[test]
fn imports_root_folders_assets_and_colors() {
    let lib = FakeLib::new("basic");
    let scan = make_scan(&lib);
    let (mut db, _tmp) = open_db();

    let opts = ImportOptions::new("示例素材库");
    let out = import_library(db.conn_mut(), &scan, &opts).unwrap();

    assert_eq!(out.folders_created, 2);
    assert_eq!(out.assets_created, 2, "已删除的应被跳过");
    assert_eq!(out.assets_skipped_deleted, 1);
    assert_eq!(out.colors_created, 2);
    assert_eq!(out.orphan_assets, 0);

    // root 记录
    let roots = crate::db::roots::list(db.conn()).unwrap();
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].name, "示例素材库");
    assert_eq!(roots[0].mode, crate::db::roots::RootMode::Indexed);
    assert!(!roots[0].is_offline);

    // 文件夹父子关系
    let roots_f = crate::db::folders::list_children(db.conn(), None).unwrap();
    assert_eq!(roots_f.len(), 1);
    assert_eq!(roots_f[0].name, "人像");
    let kids = crate::db::folders::list_children(db.conn(), Some(&roots_f[0].id)).unwrap();
    assert_eq!(kids.len(), 1);
    assert_eq!(kids[0].name, "卧室");
    // 子路径必须是父路径的前缀延伸
    assert!(kids[0].path.starts_with(&roots_f[0].path));
    assert!(kids[0].path.ends_with('/'));
}

#[test]
fn rel_path_is_posix_relative_to_library_root() {
    let lib = FakeLib::new("relpath");
    let scan = make_scan(&lib);
    let (mut db, _tmp) = open_db();
    import_library(db.conn_mut(), &scan, &ImportOptions::new("x")).unwrap();

    let mut stmt = db
        .conn()
        .prepare("SELECT rel_path FROM assets ORDER BY rel_path")
        .unwrap();
    let paths: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();

    assert_eq!(paths.len(), 2);
    for p in &paths {
        assert!(!p.contains('\\'), "rel_path 必须是 POSIX 风格: {p}");
        assert!(p.starts_with("images/"), "必须相对库根: {p}");
        assert!(p.ends_with(".png"), "{p}");
    }
}

#[test]
fn asset_dims_and_aspect_are_populated() {
    let lib = FakeLib::new("dims");
    let scan = make_scan(&lib);
    let (mut db, _tmp) = open_db();
    import_library(db.conn_mut(), &scan, &ImportOptions::new("x")).unwrap();

    let (w, h, ar): (i64, i64, f64) = db
        .conn()
        .query_row(
            "SELECT natural_width, natural_height, aspect_ratio FROM assets LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((w, h), (800, 600));
    assert!((ar - 800.0 / 600.0).abs() < 1e-9, "aspect={ar}");
}

#[test]
fn missing_dims_fall_back_to_square() {
    // 红线 5：缺失宽高比按 1:1 锁死。若写 0，Rust 排版会得到 inf。
    let lib = FakeLib::new("nodims");
    let mut scan = make_scan(&lib);
    for item in &mut scan.items {
        item.width = 0;
        item.height = 0;
    }
    let (mut db, _tmp) = open_db();
    import_library(db.conn_mut(), &scan, &ImportOptions::new("x")).unwrap();

    let ar: f64 = db
        .conn()
        .query_row("SELECT aspect_ratio FROM assets LIMIT 1", [], |r| r.get(0))
        .unwrap();
    assert!((ar - 1.0).abs() < 1e-9, "缺失尺寸必须回落 1.0，实际 {ar}");
}

#[test]
fn multi_folder_membership_is_preserved() {
    let lib = FakeLib::new("multifolder");
    let scan = make_scan(&lib);
    let (mut db, _tmp) = open_db();
    import_library(db.conn_mut(), &scan, &ImportOptions::new("x")).unwrap();

    // ID2 同时属于 A 与 B
    let n: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM asset_folders af
             JOIN assets a ON a.id = af.asset_id
             WHERE a.file_name LIKE 'img1%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 2, "一图多分组必须保留两条关联");
}

#[test]
fn orphan_assets_are_counted() {
    let lib = FakeLib::new("orphan");
    let mut scan = make_scan(&lib);
    // 让一个有文件夹的素材变成孤儿
    scan.items[1].folder_ids.clear();
    let (mut db, _tmp) = open_db();
    let out = import_library(db.conn_mut(), &scan, &ImportOptions::new("x")).unwrap();
    assert_eq!(out.orphan_assets, 1);
    assert_eq!(out.assets_created, 2, "孤儿素材仍要入库");
}

#[test]
fn deleted_items_are_importable_when_requested() {
    let lib = FakeLib::new("deleted");
    let scan = make_scan(&lib);
    let (mut db, _tmp) = open_db();

    let mut opts = ImportOptions::new("x");
    opts.include_deleted = true;
    let out = import_library(db.conn_mut(), &scan, &opts).unwrap();

    assert_eq!(out.assets_created, 3);
    assert_eq!(out.assets_skipped_deleted, 0);
}
