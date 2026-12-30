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
    assert_eq!(out.resolved_asset_ids, out.asset_ids);
    assert!(out.asset_ids.iter().all(|id| id.len() == 26), "应是合法 ULID");
}

#[test]
fn resolved_asset_ids_include_existing_duplicates_without_polluting_asset_ids() {
    let f = Fixture::new("resolved-dup");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "managed");

    let p_new = f.write_png("first.png", 16, 10, [20, 80, 140, 255]);
    let plan1 = f.scan(vec![p_new.to_string_lossy().to_string()]);
    let opts = ImportOptions {
        root_path: f.lib_root.clone(),
        root_id,
        mode: ImportMode::Managed,
        duplicate_policy: DuplicatePolicy::Skip,
        target_folder_id: None,
        preserve_folder_structure: false,
        copy_to_target_folder: false,
    };
    let out1 = run_import(db.conn_mut(), &plan1, &opts, None, &NoopSink, "r1").unwrap();
    assert_eq!(out1.created, 1);
    assert_eq!(out1.asset_ids.len(), 1);
    let first_id = out1.asset_ids[0].clone();
    assert_eq!(out1.resolved_asset_ids, vec![first_id.clone()]);

    // 再次导入相同文件 + 一张新图：asset_ids 仅含新图，resolved_asset_ids 同时含重复图与新图
    let p_second = f.write_png("second.png", 12, 18, [200, 50, 30, 255]);
    let plan2 = f.scan(vec![
        p_new.to_string_lossy().to_string(),
        p_second.to_string_lossy().to_string(),
    ]);
    let out2 = run_import(db.conn_mut(), &plan2, &opts, None, &NoopSink, "r2").unwrap();
    assert_eq!(out2.created, 1);
    assert_eq!(out2.duplicates, 1);
    assert_eq!(out2.asset_ids.len(), 1);
    assert_eq!(out2.resolved_asset_ids.len(), 2);
    assert!(out2.resolved_asset_ids.contains(&first_id));
    assert!(out2.resolved_asset_ids.contains(&out2.asset_ids[0]));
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

#[test]
fn managed_keep_duplicate_allocates_unique_rel_path_without_unique_conflict() {
    let f = Fixture::new("managed-keep");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "managed");

    let p1 = f.write_png("dup1.png", 12, 12, [100, 120, 140, 255]);
    let p2 = f.write_png("dup2.png", 12, 12, [100, 120, 140, 255]); // 完全相同字节内容
    let plan = f.scan(vec![
        p1.to_string_lossy().to_string(),
        p2.to_string_lossy().to_string(),
    ]);
    let opts = ImportOptions {
        root_path: f.lib_root.clone(),
        root_id: root_id.clone(),
        mode: ImportMode::Managed,
        duplicate_policy: DuplicatePolicy::Keep,
        target_folder_id: None,
        preserve_folder_structure: false,
        copy_to_target_folder: false,
    };

    let out = run_import(db.conn_mut(), &plan, &opts, None, &NoopSink, "t-keep").unwrap();
    assert_eq!(out.created, 2, "Keep 策略下两份相同内容文件均应成功入库，不得报 UNIQUE 冲突");
    assert_eq!(out.failed, 0);

    let mut stmt = db
        .conn()
        .prepare("SELECT rel_path FROM assets WHERE root_id = ?1 ORDER BY rel_path")
        .unwrap();
    let rels: Vec<String> = stmt
        .query_map([&root_id], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(rels.len(), 2);
    assert_ne!(rels[0], rels[1], "两份托管副本必须各自拥有独立 rel_path");
    assert!(f.lib_root.join(&rels[0]).is_file());
    assert!(f.lib_root.join(&rels[1]).is_file());
}

#[test]
fn indexed_mode_without_copy_rejects_files_outside_root() {
    let f = Fixture::new("indexed-outside");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "indexed");

    // src_root 与 lib_root 是不同目录，不复制直接索引 lib_root 外的文件必须失败报错
    let outside = f.write_png("escape.png", 8, 8, [1, 2, 3, 255]);
    let plan = f.scan(vec![outside.to_string_lossy().to_string()]);
    let opts = ImportOptions {
        root_path: f.lib_root.clone(),
        root_id,
        mode: ImportMode::Indexed,
        duplicate_policy: DuplicatePolicy::Skip,
        target_folder_id: None,
        preserve_folder_structure: false,
        copy_to_target_folder: false,
    };

    let out = run_import(db.conn_mut(), &plan, &opts, None, &NoopSink, "t-out").unwrap();
    assert_eq!(out.created, 0, "库外文件不得剥离盘符写入脏 rel_path");
    assert_eq!(out.failed, 1);
    assert!(
        out.errors.iter().any(|e| e.reason.contains("不在库根目录")),
        "应报告明确的越界错误原因，实际: {:?}",
        out.errors
    );
}

#[test]
fn benchmark_import_1000_assets_parallel_pipeline_with_concurrent_ui_reads_zero_busy() {
    use std::sync::atomic::AtomicUsize;

    const N: usize = 1000;
    let f = Fixture::new("bench-1000");
    let db_path = f.lib_root.join("bench1k.db");

    // 初始化库与根目录（走连接池）
    let (root_id, folder_id) = crate::db::pool::with_rw(&db_path, |db| {
        crate::db::migrate::migrate(db.conn_mut())?;
        let rid = crate::db::ids::new_id();
        let now = crate::db::migrate::now_ms();
        db.conn()
            .execute(
                "INSERT INTO library_roots
                 (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
                 VALUES (?1,'千图压测库',?2,NULL,'indexed',0,?3,?3)",
                rusqlite::params![rid, f.src_root.to_string_lossy().as_ref(), now],
            )
            .map_err(|e| MiaoError::DbMigration(e.to_string()))?;
        let folder = crate::db::folders::create(db.conn(), None, "并发读写目录")?;
        Ok((rid, folder.id))
    })
    .unwrap();

    // 预生成 1,000 张唯一内容 PNG
    for i in 0..N {
        let r = (i % 251) as u8;
        let g = ((i / 251) * 47 % 256) as u8;
        let b = ((i * 13) % 256) as u8;
        f.write_png(&format!("asset_{i:04}.png"), 16, 16, [r, g, b, 255]);
    }
    let plan = f.scan(vec![f.src_root.to_string_lossy().to_string()]);
    assert_eq!(plan.files.len(), N);

    let stop = Arc::new(AtomicBool::new(false));
    let ro_reads = Arc::new(AtomicUsize::new(0));
    let rw_writes = Arc::new(AtomicUsize::new(0));
    let busy_errors = Arc::new(AtomicUsize::new(0));

    // 启动 2 个并发 UI 读线程 + 1 个并发 UI 写线程模拟导入期间用户交互
    let mut workers = Vec::new();
    for _ in 0..2 {
        let p = db_path.clone();
        let st = Arc::clone(&stop);
        let cnt = Arc::clone(&ro_reads);
        let errs = Arc::clone(&busy_errors);
        workers.push(std::thread::spawn(move || {
            while !st.load(Ordering::Relaxed) {
                let res = crate::db::pool::with_ro(&p, |db| {
                    let q = crate::db::query::AssetQuery {
                        limit: Some(50),
                        ..Default::default()
                    };
                    let _ = crate::db::query::count_assets(db.conn(), &q)?;
                    let _ = crate::db::query::query_assets(db.conn(), &q)?;
                    Ok(())
                });
                match res {
                    Ok(()) => {
                        cnt.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(e) => {
                        eprintln!("[bench-1k] RO error: {e}");
                        errs.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }));
    }
    {
        let p = db_path.clone();
        let fid = folder_id.clone();
        let st = Arc::clone(&stop);
        let cnt = Arc::clone(&rw_writes);
        let errs = Arc::clone(&busy_errors);
        workers.push(std::thread::spawn(move || {
            let mut n = 0usize;
            while !st.load(Ordering::Relaxed) {
                n += 1;
                let res = crate::db::pool::with_rw(&p, |db| {
                    crate::db::folders::rename(db.conn(), &fid, &format!("并发目录-{n}"))
                });
                match res {
                    Ok(()) => {
                        cnt.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(e) => {
                        eprintln!("[bench-1k] RW error: {e}");
                        errs.fetch_add(1, Ordering::Relaxed);
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }));
    }

    let opts = ImportOptions {
        root_path: f.src_root.clone(),
        root_id,
        mode: ImportMode::Indexed,
        duplicate_policy: DuplicatePolicy::Skip,
        target_folder_id: Some(folder_id),
        preserve_folder_structure: false,
        copy_to_target_folder: false,
    };
    let out = run_import_pooled(&db_path, &plan, &opts, None, &NoopSink, "bench-1k").unwrap();

    stop.store(true, Ordering::Relaxed);
    for h in workers {
        h.join().unwrap();
    }

    let ro_ok = ro_reads.load(Ordering::Relaxed);
    let rw_ok = rw_writes.load(Ordering::Relaxed);
    let busy = busy_errors.load(Ordering::Relaxed);
    let throughput = (N as f64) / (out.elapsed_ms.max(1) as f64 / 1000.0);
    eprintln!(
        "[bench-1k] imported={}/{} in {} ms ({:.1} assets/s), concurrent RO={}, concurrent RW={}, busy_errors={}",
        out.created, N, out.elapsed_ms, throughput, ro_ok, rw_ok, busy
    );

    assert_eq!(out.created, N);
    assert_eq!(out.failed, 0);
    assert_eq!(out.duplicates, 0);
    assert_eq!(busy, 0, "千图并行导入期间并发读写绝不得出现 SQLITE_BUSY");
    assert!(ro_ok > 0, "导入期间并发 UI 读取应正常穿插执行");

    // 校验 dHash(phash)、主色调与 rowid 对齐 FTS 均已一次性落库
    crate::db::pool::with_ro(&db_path, |db| {
        let phash_cnt: i64 = db
            .conn()
            .query_row("SELECT COUNT(*) FROM assets WHERE phash IS NOT NULL", [], |r| r.get(0))
            .unwrap();
        assert_eq!(phash_cnt as usize, N, "导入应顺带写入全部 1000 张图的 dHash");

        let aligned_fts: i64 = db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM assets a JOIN assets_fts f ON f.rowid = a.rowid AND f.asset_id = a.id",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(aligned_fts as usize, N, "全部 1000 条 FTS 行必须严格对齐 assets.rowid");

        let color_assets: i64 = db
            .conn()
            .query_row("SELECT COUNT(DISTINCT asset_id) FROM asset_colors", [], |r| r.get(0))
            .unwrap();
        assert_eq!(color_assets as usize, N, "全部 1000 张图均应写入主色调");
        Ok(())
    })
    .unwrap();

    crate::db::pool::evict(&db_path);
}

#[test]
fn managed_duplicate_skip_and_streaming_copy_do_not_leak_orphan_files() {
    let f = Fixture::new("orphan-cleanup");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "managed");

    let src = f.write_png("dup.png", 12, 12, [77, 88, 99, 255]);
    let bytes = std::fs::read(&src).unwrap();
    let hash = crate::media::cache::content_hash(&bytes);

    // 验证流式文件复制与新建追踪标志
    let (stream_dst, first_created) =
        crate::import::copy::copy_file_into_library_unique_tracked(
            &f.lib_root,
            &hash,
            "png",
            "existing",
            &src,
        )
        .unwrap();
    assert!(first_created);
    let (_, second_created) = crate::import::copy::copy_file_into_library_unique_tracked(
        &f.lib_root,
        &hash,
        "png",
        "existing",
        &src,
    )
    .unwrap();
    assert!(!second_created, "已存在同尺寸目标文件时不应误报新建");

    // 库内仅登记带后缀路径（默认 managed_path 尚未落盘）
    let existing_rel = rel_path_of(&f.lib_root, &stream_dst);
    let now = crate::db::migrate::now_ms();
    db.conn()
        .execute(
            "INSERT INTO assets
             (id, root_id, rel_path, file_name, ext, file_size, file_hash,
              natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
              rating, note, source_url, is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
             VALUES ('pre_dup', ?1, ?2, 'dup.png', 'png', ?3, ?4, 12, 12, 1.0, 'RGB', 8,
                     0, '', '', 0, 0, ?5, ?5, ?5, '')",
            params![root_id, existing_rel, bytes.len() as i64, hash, now],
        )
        .unwrap();

    // 以 DuplicatePolicy::Skip 导入相同文件：Stage 1 新写的默认路径必须在跳过后自动清理，不留孤儿文件
    let default_target = managed_path(&f.lib_root, &hash, "png").unwrap();
    assert!(!default_target.exists());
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
    let out = run_import(db.conn_mut(), &plan, &opts, None, &NoopSink, "t-dup-orphan").unwrap();
    assert_eq!(out.created, 0);
    assert_eq!(out.duplicates, 1);
    assert!(!default_target.exists(), "重复跳过后不得残留 Stage 1 新写的孤儿文件");
    assert!(stream_dst.is_file(), "原已入库文件必须完好保留");
}

#[test]
fn managed_import_handles_extensionless_underscore_ext_and_mismatched_magic_bytes() {
    let f = Fixture::new("norm-ext");
    let mut db = f.open_db();
    let root_id = f.add_root(&db, "managed");

    let png_a = f.write_png("seed_a.png", 10, 10, [200, 30, 40, 255]);
    let png_b = f.write_png("seed_b.png", 10, 10, [30, 200, 40, 255]);
    let png_c = f.write_png("seed_c.png", 10, 10, [30, 40, 200, 255]);

    let no_ext = f.src_root.join("raw_blob_without_ext");
    let underscore_ext = f.src_root.join("social_photo.png_large");
    let wrong_ext = f.src_root.join("actually_png.jpg");
    std::fs::copy(&png_a, &no_ext).unwrap();
    std::fs::copy(&png_b, &underscore_ext).unwrap();
    std::fs::copy(&png_c, &wrong_ext).unwrap();

    let plan = f.scan(vec![
        no_ext.to_string_lossy().to_string(),
        underscore_ext.to_string_lossy().to_string(),
        wrong_ext.to_string_lossy().to_string(),
    ]);
    assert_eq!(plan.files.len(), 3);

    let opts = ImportOptions {
        root_path: f.lib_root.clone(),
        root_id,
        mode: ImportMode::Managed,
        duplicate_policy: DuplicatePolicy::Keep,
        target_folder_id: None,
        preserve_folder_structure: false,
        copy_to_target_folder: false,
    };
    let out = run_import(db.conn_mut(), &plan, &opts, None, &NoopSink, "t-norm-ext").unwrap();
    assert_eq!(out.created, 3, "无后缀、_large 后缀与伪后缀图片均应按魔数识别成功入库");
    assert_eq!(out.failed, 0);

    let mut stmt = db
        .conn()
        .prepare("SELECT file_name, ext, rel_path FROM assets ORDER BY file_name ASC")
        .unwrap();
    let rows: Vec<(String, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(rows.len(), 3);
    for (fname, ext, rel) in &rows {
        assert_eq!(ext, "png", "{fname} 的数据库 ext 必须为魔数识别出的 png");
        assert!(
            rel.ends_with(".png"),
            "{fname} 的托管落盘路径 {rel} 必须与识别格式一致为 .png"
        );
        assert!(f.lib_root.join(rel).is_file(), "落盘文件必须存在: {rel}");
    }
    assert!(rows.iter().any(|(fname, ..)| fname == "raw_blob_without_ext.png"));
}

fn assert_no_part_files(dir: &std::path::Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                assert_no_part_files(&p);
            } else {
                let name = entry.file_name().to_string_lossy().into_owned();
                assert!(!name.ends_with(".part"), "不得残留暂存文件: {name}");
            }
        }
    }
}

#[test]
fn fast_import_managed_single_pass_dedup_and_progress() {
    let f = Fixture::new("fast-managed");
    let db_path = f.lib_root.join("library.db");
    let root_id = {
        let mut db = crate::db::Db::open(&db_path, crate::db::OpenMode::ReadWrite).unwrap();
        crate::db::migrate::migrate(db.conn_mut()).unwrap();
        let rid = f.add_root(&db, "managed");
        let _ = db.close();
        rid
    };

    let a_path = f.write_png("sub/a.png", 64, 32, [220, 40, 40, 255]);
    let _b_path = f.write_png("sub/b.png", 48, 96, [40, 180, 220, 255]);
    // 批内完全同内容的重复文件：Skip 策略下必须精准识别为 duplicate 且不残留 .stage.*.part 临时文件
    std::fs::copy(&a_path, f.src_root.join("sub/a_dup.png")).unwrap();

    let plan = f.scan(vec![f.src_root.join("sub").to_string_lossy().to_string()]);
    assert_eq!(plan.files.len(), 3);

    struct CollectSink(Mutex<Vec<ImportProgress>>);
    impl ProgressSink for CollectSink {
        fn emit(&self, p: &ImportProgress) {
            self.0.lock().unwrap().push(p.clone());
        }
    }
    let sink = CollectSink(Mutex::new(Vec::new()));
    let opts = ImportOptions {
        root_path: f.lib_root.clone(),
        root_id,
        mode: ImportMode::Managed,
        duplicate_policy: DuplicatePolicy::Skip,
        target_folder_id: None,
        preserve_folder_structure: true,
        copy_to_target_folder: false,
    };

    let out = run_import_fast_pooled(&db_path, &plan, &opts, None, None, &sink, "t-fast-m").unwrap();
    assert_eq!(out.created, 2);
    assert_eq!(out.duplicates, 1);
    assert_eq!(out.failed, 0);

    let events = sink.0.lock().unwrap();
    assert!(
        events.iter().any(|e| e.folders_ready),
        "开启目录结构保留时必须发送 folders_ready 进度事件"
    );
    assert!(
        events.iter().any(|e| e.created > 0),
        "进度事件必须携带已提交新增数 created"
    );

    // 验证快路径已写入准确自然宽高与 64 位哈希，同时跳过同步像素解码（phash/主色调留待后台单遍富化）
    crate::db::pool::with_ro(&db_path, |db| {
        let mut stmt = db.conn().prepare(
            "SELECT file_name, length(file_hash), natural_width, natural_height, phash
             FROM assets ORDER BY file_name ASC",
        )?;
        let rows: Vec<(String, i64, i64, i64, Option<i64>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(rows.len(), 2);
        for (name, hlen, w, h, phash) in &rows {
            assert_eq!(*hlen, 64, "{name} 托管模式单遍复制应立即可得 64 字符 BLAKE3");
            assert!(*w > 0 && *h > 0, "{name} 应通过 64KB 头部探测获得真实宽高");
            assert!(phash.is_none(), "{name} 极速入库阶段应跳过同步 dHash 像素解码");
        }
        let color_cnt: i64 = db
            .conn()
            .query_row("SELECT COUNT(*) FROM asset_colors", [], |r| r.get(0))?;
        assert_eq!(color_cnt, 0, "极速入库阶段应跳过同步主色调像素解码");
        Ok(())
    })
    .unwrap();

    assert_no_part_files(&f.lib_root.join("images"));
    crate::db::pool::evict(&db_path);
}

#[test]
fn fast_import_indexed_header_only_and_precheck_cache_reuse() {
    let f = Fixture::new("fast-indexed");
    let db_path = f.lib_root.join("library.db");
    let (root_id, target_folder_id) = {
        let mut db = crate::db::Db::open(&db_path, crate::db::OpenMode::ReadWrite).unwrap();
        crate::db::migrate::migrate(db.conn_mut()).unwrap();
        let rid = f.add_root(&db, "indexed");
        crate::db::indexed_fs::persist_library_kind(
            db.conn(),
            crate::db::indexed_fs::LibraryKind::LocalIndexed,
            Some(&rid),
        )
        .unwrap();
        let folder = crate::db::folders::create(db.conn(), None, "收集箱").unwrap();
        let _ = db.close();
        (rid, folder.id)
    };
    std::fs::create_dir_all(f.src_root.join("收集箱")).unwrap();

    // 1) 库内就地极速索引（copy_to_target_folder = false）：仅 64KB 头部探测宽高，免全文件哈希
    let inside = f.write_png("收集箱/in_place.png", 120, 80, [80, 120, 200, 255]);
    let plan_in = f.scan(vec![inside.to_string_lossy().to_string()]);
    let opts_in = ImportOptions {
        root_path: f.src_root.clone(),
        root_id: root_id.clone(),
        mode: ImportMode::Indexed,
        duplicate_policy: DuplicatePolicy::Skip,
        target_folder_id: Some(target_folder_id.clone()),
        preserve_folder_structure: false,
        copy_to_target_folder: false,
    };
    let out_in =
        run_import_fast_pooled(&db_path, &plan_in, &opts_in, None, None, &NoopSink, "t-idx-in")
            .unwrap();
    assert_eq!(out_in.created, 1);
    crate::db::pool::with_ro(&db_path, |db| {
        let (h, w, h_px): (String, i64, i64) = db.conn().query_row(
            "SELECT file_hash, natural_width, natural_height FROM assets WHERE file_name = 'in_place.png'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert!(h.is_empty(), "本地索引极速入库无体积冲突时应免全文件哈希");
        assert_eq!((w, h_px), (120, 80));
        Ok(())
    })
    .unwrap();

    // 2) 外部拖入预检缓存命中 + 单遍流式复制入目标目录
    let ext_tmp = tempfile::TempDir::new().unwrap();
    let ext_img = ext_tmp.path().join("external_drop.png");
    image::RgbaImage::from_pixel(90, 45, image::Rgba([240, 180, 60, 255]))
        .save(&ext_img)
        .unwrap();
    let ext_paths = vec![ext_img.to_string_lossy().to_string()];

    let dup_plan = crate::db::indexed_fs::check_indexed_import_dups_pooled(
        &db_path,
        &ext_paths,
        Some(&target_folder_id),
    )
    .unwrap();
    assert!(!dup_plan.needs_confirm);

    let (cached_plan, cached_hashes) =
        crate::db::indexed_fs::take_cached_import_precheck(&db_path, &ext_paths)
            .expect("check_indexed_import_dups_pooled 后应能直接命中短 TTL 预检缓存");
    assert_eq!(cached_plan.files.len(), 1);
    assert!(
        crate::db::indexed_fs::take_cached_import_precheck(&db_path, &ext_paths).is_none(),
        "预检缓存为一次性消费，取出后不应重复命中"
    );

    let opts_ext = ImportOptions {
        root_path: f.src_root.clone(),
        root_id,
        mode: ImportMode::Indexed,
        duplicate_policy: DuplicatePolicy::Skip,
        target_folder_id: Some(target_folder_id),
        preserve_folder_structure: false,
        copy_to_target_folder: true,
    };
    let out_ext = run_import_fast_pooled(
        &db_path,
        &cached_plan,
        &opts_ext,
        Some(&cached_hashes),
        None,
        &NoopSink,
        "t-idx-ext",
    )
    .unwrap();
    assert_eq!(out_ext.created, 1);
    assert!(f.src_root.join("收集箱/external_drop.png").is_file());
    crate::db::pool::with_ro(&db_path, |db| {
        let (hlen, w, h_px): (i64, i64, i64) = db.conn().query_row(
            "SELECT length(file_hash), natural_width, natural_height FROM assets WHERE file_name = 'external_drop.png'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(hlen, 64, "外部拖入单遍流式复制应同时产出 64 字符哈希");
        assert_eq!((w, h_px), (90, 45));
        Ok(())
    })
    .unwrap();

    crate::db::pool::evict(&db_path);
}


