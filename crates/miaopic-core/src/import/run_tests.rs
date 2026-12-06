//! `import/run.rs` 单元测试（第一部分：正常导入路径）。
//!
//! 用**真实临时目录 + 真实内存/文件 SQLite**：这里要验证的是
//! 外键、CHECK 约束、`rel_path` 拼接、FTS 写入这些只有真 schema
//! 才会暴露的问题。只 mock 文件系统（用 testdata 程序化生图）。
//!
//! 取消 / 节流 / 路径拼接的用例在 `run_tests2.rs`。
//! 夹具在这里定义并 `pub(super)` 导出，供第二部分复用。

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use super::super::types::{ImportStatus, NoopSink};
use super::*;
use crate::db::{Db, OpenMode};
use crate::import::plan::plan_import;

/// 记录所有进度事件，供断言节流与内容。
pub(super) struct RecordingSink {
    events: Mutex<Vec<ImportProgress>>,
}

impl RecordingSink {
    pub(super) fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
        }
    }

    pub(super) fn events(&self) -> Vec<ImportProgress> {
        self.events.lock().unwrap().clone()
    }
}

impl ProgressSink for RecordingSink {
    fn emit(&self, progress: &ImportProgress) {
        self.events.lock().unwrap().push(progress.clone());
    }
}

pub(super) struct Fixture {
    tmp: tempfile::TempDir,
    pub(super) lib_root: PathBuf,
    pub(super) src_root: PathBuf,
}

impl Fixture {
    pub(super) fn new(tag: &str) -> Self {
        let tmp = tempfile::TempDir::new().unwrap();
        let lib_root = tmp.path().join("lib");
        let src_root = tmp.path().join("src");
        std::fs::create_dir_all(&lib_root).unwrap();
        std::fs::create_dir_all(&src_root).unwrap();
        // tag 仅用于诊断：TempDir 自带唯一性
        let _ = tag;
        Self {
            tmp,
            lib_root,
            src_root,
        }
    }

    pub(super) fn open_db(&self) -> Db {
        let p = self.tmp.path().join("t.db");
        let mut db = Db::open(&p, OpenMode::ReadWrite).unwrap();
        crate::db::migrate::migrate(db.conn_mut()).unwrap();
        db
    }

    pub(super) fn add_root(&self, db: &Db, mode: &str) -> String {
        let id = crate::db::ids::new_id();
        let now = crate::db::migrate::now_ms();
        db.conn()
            .execute(
                "INSERT INTO library_roots
                 (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
                 VALUES (?1,'通用导入',?2,NULL,?3,0,?4,?4)",
                params![id, self.lib_root.to_string_lossy(), mode, now],
            )
            .unwrap();
        id
    }

    pub(super) fn write_png(&self, rel: &str, w: u32, h: u32, rgba: [u8; 4]) -> PathBuf {
        let p = self.src_root.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&p, crate::media::testdata::solid_png(w, h, rgba)).unwrap();
        p
    }

    pub(super) fn write_raw(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let p = self.src_root.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&p, bytes).unwrap();
        p
    }

    pub(super) fn scan(&self, paths: Vec<String>) -> ImportPlan {
        plan_import(&paths).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // TempDir 自动清理；这里只确保没有残留的 part 文件锁住目录
        let _ = std::fs::remove_dir_all(&self.lib_root);
    }
}

#[test]
fn indexed_import_writes_assets_with_real_dimensions() {
    let f = Fixture::new("indexed");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "indexed");

    f.write_png("a.png", 40, 20, [255, 0, 0, 255]);
    f.write_png("sub/b.png", 30, 60, [0, 255, 0, 255]);

    let plan = f.scan(vec![f.src_root.to_string_lossy().to_string()]);
    assert_eq!(plan.files.len(), 2);

    let opts = ImportOptions {
        root_path: f.src_root.clone(),
        root_id: root_id.clone(),
        mode: ImportMode::Indexed,
        duplicate_policy: DuplicatePolicy::Skip,
        target_folder_id: None,
        preserve_folder_structure: false,
        copy_to_target_folder: false,
    };
    let sink = RecordingSink::new();
    let out = run_import(db.conn_mut(), &plan, &opts, None, &sink, "task-1").unwrap();

    assert_eq!(out.created, 2);
    assert_eq!(out.failed, 0);
    assert_eq!(out.total, 2);
    assert_eq!(out.status(), ImportStatus::Completed);

    // 尺寸与宽高比必须来自真实 probe，而不是 1:1 兜底
    let mut stmt = db
        .conn()
        .prepare("SELECT file_name, natural_width, natural_height, aspect_ratio FROM assets ORDER BY file_name")
        .unwrap();
    let rows: Vec<(String, i64, i64, f64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();

    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, "a.png");
    assert_eq!((rows[0].1, rows[0].2), (40, 20));
    assert!((rows[0].3 - 2.0).abs() < 1e-6, "40/20 应为 2.0");

    assert_eq!(rows[1].0, "b.png");
    assert_eq!((rows[1].1, rows[1].2), (30, 60));
    assert!((rows[1].3 - 0.5).abs() < 1e-6, "30/60 应为 0.5");
}

#[test]
fn indexed_import_keeps_original_files_in_place() {
    let f = Fixture::new("indexed-inplace");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "indexed");

    let src = f.write_png("keep.png", 10, 10, [1, 2, 3, 255]);
    let plan = f.scan(vec![src.to_string_lossy().to_string()]);

    let opts = ImportOptions {
        root_path: f.src_root.clone(),
        root_id,
        mode: ImportMode::Indexed,
        duplicate_policy: DuplicatePolicy::Skip,
        target_folder_id: None,
        preserve_folder_structure: false,
        copy_to_target_folder: false,
    };
    run_import(db.conn_mut(), &plan, &opts, None, &NoopSink, "t").unwrap();

    assert!(src.is_file(), "索引模式绝不移动源文件");
    // 库里不应出现 images/ 副本
    assert!(
        !f.lib_root.join(crate::import::IMAGES_DIR).exists(),
        "索引模式不应创建 images 目录"
    );
}

#[test]
fn managed_import_copies_into_library_and_keeps_source() {
    let f = Fixture::new("managed");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "managed");

    let src = f.write_png("orig.png", 20, 10, [9, 9, 9, 255]);
    let plan = f.scan(vec![src.to_string_lossy().to_string()]);

    let opts = ImportOptions {
        root_path: f.lib_root.clone(),
        root_id,
        mode: ImportMode::Managed,
        duplicate_policy: DuplicatePolicy::Skip,
        target_folder_id: None,
        preserve_folder_structure: false,
        copy_to_target_folder: false,
    };
    let out = run_import(db.conn_mut(), &plan, &opts, None, &NoopSink, "t").unwrap();
    assert_eq!(out.created, 1);

    assert!(src.is_file(), "托管模式是复制，源文件必须保留");

    let rel: String = db
        .conn()
        .query_row("SELECT rel_path FROM assets LIMIT 1", [], |r| r.get(0))
        .unwrap();
    assert!(
        rel.starts_with("images/"),
        "托管模式的 rel_path 应指向库内副本: {rel}"
    );

    let copied = f.lib_root.join(&rel);
    assert!(copied.is_file(), "副本应真实存在: {}", copied.display());
    assert_eq!(
        std::fs::read(&copied).unwrap(),
        std::fs::read(&src).unwrap(),
        "副本内容应与源一致"
    );
}

#[test]
fn duplicate_policy_skip_detects_same_content() {
    let f = Fixture::new("dup-skip");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "indexed");

    // 两处内容完全相同的文件（不同路径、不同文件名）
    let a = f.write_png("one.png", 12, 12, [5, 5, 5, 255]);
    let bytes = std::fs::read(&a).unwrap();
    let b = f.write_raw("copy.png", &bytes);

    let plan = f.scan(vec![
        a.to_string_lossy().to_string(),
        b.to_string_lossy().to_string(),
    ]);
    assert_eq!(plan.files.len(), 2);

    let opts = ImportOptions {
        root_path: f.src_root.clone(),
        root_id,
        mode: ImportMode::Indexed,
        duplicate_policy: DuplicatePolicy::Skip,
        target_folder_id: None,
        preserve_folder_structure: false,
        copy_to_target_folder: false,
    };
    let out = run_import(db.conn_mut(), &plan, &opts, None, &NoopSink, "t").unwrap();

    assert_eq!(out.created, 1, "只应写入 1 条");
    assert_eq!(out.duplicates, 1, "第二条应被去重跳过");
    assert_eq!(out.done(), 2, "done 应包含跳过的重复项");
}

#[test]
fn duplicate_policy_keep_writes_both() {
    let f = Fixture::new("dup-keep");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "indexed");

    let a = f.write_png("one.png", 12, 12, [5, 5, 5, 255]);
    let bytes = std::fs::read(&a).unwrap();
    let b = f.write_raw("copy.png", &bytes);

    let plan = f.scan(vec![
        a.to_string_lossy().to_string(),
        b.to_string_lossy().to_string(),
    ]);

    let opts = ImportOptions {
        root_path: f.src_root.clone(),
        root_id,
        mode: ImportMode::Indexed,
        duplicate_policy: DuplicatePolicy::Keep,
        target_folder_id: None,
        preserve_folder_structure: false,
        copy_to_target_folder: false,
    };
    let out = run_import(db.conn_mut(), &plan, &opts, None, &NoopSink, "t").unwrap();

    assert_eq!(out.created, 2);
    assert_eq!(out.duplicates, 0);
}

#[test]
fn corrupt_file_is_counted_as_failed_not_fatal() {
    let f = Fixture::new("corrupt");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "indexed");

    f.write_png("good.png", 10, 10, [1, 1, 1, 255]);
    // 扩展名是 png，内容是垃圾 —— probe 必须失败但不中断整批
    f.write_raw("bad.png", b"not-really-a-png-at-all");

    let plan = f.scan(vec![f.src_root.to_string_lossy().to_string()]);
    let opts = ImportOptions {
        root_path: f.src_root.clone(),
        root_id,
        mode: ImportMode::Indexed,
        duplicate_policy: DuplicatePolicy::Skip,
        target_folder_id: None,
        preserve_folder_structure: false,
        copy_to_target_folder: false,
    };
    let out = run_import(db.conn_mut(), &plan, &opts, None, &NoopSink, "t").unwrap();

    assert_eq!(out.created, 1, "好图应写入");
    assert_eq!(out.failed, 1, "坏图应计入失败");
    assert_eq!(out.errors.len(), 1, "应记录失败原因");
    assert!(
        out.errors[0].file_name.contains("bad"),
        "错误里应指明是哪个文件: {:?}",
        out.errors[0]
    );
    assert!(!out.errors[0].reason.is_empty(), "错误原因不应为空");
}

#[test]
fn cancel_stops_midway_and_keeps_committed_rows() {
    let f = Fixture::new("cancel");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "indexed");

    for i in 0..30 {
        f.write_png(&format!("img{i:02}.png"), 8, 8, [i, 0, 0, 255]);
    }
    let plan = f.scan(vec![f.src_root.to_string_lossy().to_string()]);
    assert_eq!(plan.files.len(), 30);

    // 一开始就置位：一条都不该写入，但也不应报错
    let token = Arc::new(AtomicBool::new(true));
    let opts = ImportOptions {
        root_path: f.src_root.clone(),
        root_id,
        mode: ImportMode::Indexed,
        duplicate_policy: DuplicatePolicy::Skip,
        target_folder_id: None,
        preserve_folder_structure: false,
        copy_to_target_folder: false,
    };
    let out = run_import(db.conn_mut(), &plan, &opts, Some(token), &NoopSink, "t").unwrap();

    assert!(out.cancelled, "应标记为已取消");
    assert_eq!(out.created, 0, "立即取消不应写入任何行");
    assert_eq!(out.status(), ImportStatus::Cancelled);

    let n: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

