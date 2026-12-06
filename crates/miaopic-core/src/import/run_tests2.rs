//! `import/run.rs` 单元测试（第二部分：取消、进度节流、FTS、路径拼接）。
//!
//! 从 `run_tests.rs` 拆出（红线 8：单文件 ≤ 400 行）。
//! 第一部分覆盖「正常导入路径」，本文件覆盖「中断与边界」。
//!
//! 夹具通过 `use super::super::tests::*` 复用，避免两处各写一份
//! 临时目录构造逻辑（那样改一处会漏另一处）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::super::types::{ImportStatus, NoopSink};
use super::tests::{Fixture, RecordingSink};
use super::*;
#[test]
fn cancel_after_partial_progress_keeps_earlier_rows() {
    let f = Fixture::new("cancel-partial");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "indexed");

    // 用足够多的文件，保证总耗时远超 100ms 节流窗口 ——
    // 10 个小文件会在第一次节流之前就跑完，那样测不到「中途取消」。
    const N: usize = 400;
    for i in 0..N {
        f.write_png(&format!("img{i:03}.png"), 8, 8, [(i % 251) as u8, 0, 0, 255]);
    }
    let plan = f.scan(vec![f.src_root.to_string_lossy().to_string()]);
    assert_eq!(plan.files.len(), N);

    // 第一次上报 done > 0 时置位取消 —— 此时必定已写入至少一行、但远未跑完。
    //
    // 为什么不用「第 N 次事件」触发：节流是**按时间**（100ms）的，
    // 小文件几毫秒就跑完了，事件次数与文件数没有固定关系。
    // 用「done > 0」作为触发点是确定性的。
    let token = Arc::new(AtomicBool::new(false));
    let token_in_sink = token.clone();
    struct CancelWhenProgress {
        token: Arc<AtomicBool>,
        seen: Mutex<Vec<usize>>,
    }
    impl ProgressSink for CancelWhenProgress {
        fn emit(&self, p: &ImportProgress) {
            self.seen.lock().unwrap().push(p.done);
            if p.done > 0 {
                self.token.store(true, Ordering::Relaxed);
            }
        }
    }
    let sink = CancelWhenProgress {
        token: token_in_sink,
        seen: Mutex::new(Vec::new()),
    };

    let opts = ImportOptions {
        root_path: f.src_root.clone(),
        root_id,
        mode: ImportMode::Indexed,
        duplicate_policy: DuplicatePolicy::Skip,
        target_folder_id: None,
        preserve_folder_structure: false,
        copy_to_target_folder: false,
    };
    let out = run_import(db.conn_mut(), &plan, &opts, Some(token), &sink, "t").unwrap();

    assert!(out.cancelled, "应标记为已取消");
    assert!(out.created > 0, "取消前写入的行必须保留，实际 {}", out.created);
    assert!(
        out.created < N,
        "不应跑完整个计划（实际写入 {} / {N}）",
        out.created
    );

    let n: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n as usize, out.created, "数据库行数应等于报告的成功数");
}

#[test]
fn progress_events_are_throttled_and_bracketed() {
    let f = Fixture::new("progress");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "indexed");

    for i in 0..60 {
        f.write_png(&format!("p{i:02}.png"), 6, 6, [i, 1, 1, 255]);
    }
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
    let sink = RecordingSink::new();
    run_import(db.conn_mut(), &plan, &opts, None, &sink, "task-xyz").unwrap();

    let events = sink.events();
    assert!(!events.is_empty(), "至少要有首尾两次事件");
    assert_eq!(events[0].done, 0, "首个事件必须是 0/N");
    assert_eq!(events[0].status, ImportStatus::Running);

    let last = events.last().unwrap();
    assert_eq!(last.done, 60);
    assert_eq!(last.total, 60);
    assert_eq!(last.status, ImportStatus::Completed);
    assert!(last.task_id == "task-xyz", "taskId 应透传");

    // 节流：60 张图的导入耗时远小于 100ms，事件数应远小于 60
    assert!(
        events.len() < 20,
        "100ms 节流后事件数应远小于文件数，实际 {}",
        events.len()
    );
}

#[test]
fn target_folder_membership_is_written() {
    let f = Fixture::new("folder");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "indexed");

    let folder = crate::db::folders::create(db.conn(), None, "导入目标").unwrap();

    f.write_png("x.png", 10, 5, [0, 0, 255, 255]);
    let plan = f.scan(vec![f.src_root.to_string_lossy().to_string()]);

    let opts = ImportOptions {
        root_path: f.src_root.clone(),
        root_id,
        mode: ImportMode::Indexed,
        duplicate_policy: DuplicatePolicy::Skip,
        target_folder_id: Some(folder.id.clone()),
        preserve_folder_structure: false,
        copy_to_target_folder: false,
    };
    run_import(db.conn_mut(), &plan, &opts, None, &NoopSink, "t").unwrap();

    let n: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM asset_folders WHERE folder_id = ?1",
            [&folder.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1, "素材应归入目标文件夹");
}

#[test]
fn fts_row_is_written_so_search_finds_new_asset() {
    let f = Fixture::new("fts");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "indexed");

    f.write_png("unique-keyword.png", 10, 10, [7, 7, 7, 255]);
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
    run_import(db.conn_mut(), &plan, &opts, None, &NoopSink, "t").unwrap();

    let hit: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM assets_fts WHERE assets_fts MATCH 'keyword'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hit, 1, "导入后应立即可被 FTS 检索到");
}

#[test]
fn asset_ids_are_capped_but_count_is_exact() {
    let f = Fixture::new("ids-cap");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "indexed");

    for i in 0..12 {
        f.write_png(&format!("c{i:02}.png"), 4, 4, [i, 2, 3, 255]);
    }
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

    assert_eq!(out.created, 12);
    assert_eq!(out.asset_ids.len(), 12, "未超过 200 上限时应全量返回");
    assert!(out.asset_ids.iter().all(|id| id.len() == 26), "应是合法 ULID");
}

#[test]
fn duplicate_policy_parse_roundtrip() {
    assert_eq!(DuplicatePolicy::parse("skip").unwrap(), DuplicatePolicy::Skip);
    assert_eq!(DuplicatePolicy::parse("keep").unwrap(), DuplicatePolicy::Keep);
    assert!(DuplicatePolicy::parse("merge").is_err());
}

#[test]
fn status_strings_match_contract() {
    assert_eq!(ImportStatus::Running.as_str(), "running");
    assert_eq!(ImportStatus::Completed.as_str(), "completed");
    assert_eq!(ImportStatus::Cancelled.as_str(), "cancelled");
    assert_eq!(ImportStatus::Failed.as_str(), "failed");
}

#[test]
fn rel_path_is_posix_style() {
    let root = Path::new("C:/lib");
    let file = Path::new("C:/lib/images/ab/abc.png");
    assert_eq!(rel_path_of(root, file), "images/ab/abc.png");

    // 不在 root 下的文件：退化为绝对路径的 POSIX 形式（不含盘符）
    let other = Path::new("D:/elsewhere/x.png");
    let rel = rel_path_of(root, other);
    assert!(!rel.contains('\\'), "必须是 POSIX 风格: {rel}");
    assert!(!rel.contains("D:"), "盘符不应出现在相对路径里: {rel}");
}

#[test]
fn truncate_chars_handles_unicode_boundaries() {
    let long = "图".repeat(100);
    let out = truncate_chars(&long, 10);
    assert_eq!(out.chars().count(), 11, "10 个字符 + 省略号");
    assert!(out.ends_with('…'));

    assert_eq!(truncate_chars("short", 10), "short");
}

#[test]
fn preserve_folder_structure_imports_at_root_and_under_parent() {
    let f = Fixture::new("hier-folder");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "indexed");

    f.write_png("角色库/基础.png", 16, 16, [10, 20, 30, 255]);
    f.write_png("角色库/盔甲/头盔.png", 16, 16, [40, 50, 60, 255]);
    let import_dir = f.src_root.join("角色库");
    let plan = f.scan(vec![import_dir.to_string_lossy().to_string()]);
    assert_eq!(plan.files.len(), 2);

    // 1. 根层级导入：应在根下创建「角色库」及子文件夹「盔甲」
    let opts_root = ImportOptions {
        root_path: f.src_root.clone(),
        root_id: root_id.clone(),
        mode: ImportMode::Indexed,
        duplicate_policy: DuplicatePolicy::Skip,
        target_folder_id: None,
        preserve_folder_structure: true,
        copy_to_target_folder: false,
    };
    let out1 = run_import(db.conn_mut(), &plan, &opts_root, None, &NoopSink, "t1").unwrap();
    assert_eq!(out1.created, 2);

    let root_f_id: String = db
        .conn()
        .query_row(
            "SELECT id FROM folders WHERE parent_id IS NULL AND name = '角色库'",
            [],
            |r| r.get(0),
        )
        .expect("应在根层级创建 角色库");
    let sub_f_id: String = db
        .conn()
        .query_row(
            "SELECT id FROM folders WHERE parent_id = ?1 AND name = '盔甲'",
            [&root_f_id],
            |r| r.get(0),
        )
        .expect("应在 角色库 下创建子文件夹 盔甲");
    let sub_count: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM asset_folders WHERE folder_id = ?1",
            [&sub_f_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(sub_count, 1, "头盔.png 应归属子文件夹 盔甲");

    // 2. 指定父文件夹导入：应在「项目A」下嵌套创建「角色库 -> 盔甲」
    let parent = crate::db::folders::create(db.conn(), None, "项目A").unwrap();
    let opts_child = ImportOptions {
        root_path: f.src_root.clone(),
        root_id,
        mode: ImportMode::Indexed,
        duplicate_policy: DuplicatePolicy::Skip,
        target_folder_id: Some(parent.id.clone()),
        preserve_folder_structure: true,
        copy_to_target_folder: false,
    };
    let _out2 = run_import(db.conn_mut(), &plan, &opts_child, None, &NoopSink, "t2").unwrap();
    let nested_id: String = db
        .conn()
        .query_row(
            "SELECT id FROM folders WHERE parent_id = ?1 AND name = '角色库'",
            [&parent.id],
            |r| r.get(0),
        )
        .expect("应在 项目A 下创建 角色库");
    let nested_sub: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM folders WHERE parent_id = ?1 AND name = '盔甲'",
            [&nested_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(nested_sub, 1, "应在 项目A/角色库 下创建 盔甲");
}
