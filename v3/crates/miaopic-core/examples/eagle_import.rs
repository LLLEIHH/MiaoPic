//! 真实 Eagle 库导入验证（手动运行，不入 CI）。
//!
//! 用法：
//! ```powershell
//! cargo run --release --manifest-path crates/core-engine/Cargo.toml \
//!   --example eagle_import -- "D:\工作\Eagle-261119-备份\嘉佩雅集.library" .tmp-eagle/miaopic.db
//! ```
//!
//! 为什么单独成 example：真实库有 3700 条、3.5 GB，跑一次约 20~40 秒，
//! 不适合放进 `cargo test`。单元测试已用构造数据覆盖所有分支，
//! 这里只验证「真实数据上端到端不炸、数字合理」。

use std::path::PathBuf;

use miaopic_core::db::{migrate, Db, OpenMode};
use miaopic_core::eagle::{import_library, scan_library, ImportOptions};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("用法: eagle_import <library目录> <输出.db路径>");
        std::process::exit(1);
    }
    let lib_dir = PathBuf::from(&args[1]);
    let db_path = PathBuf::from(&args[2]);

    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent).expect("创建输出目录失败");
    }
    // 每次都从干净库开始，避免重复导入干扰数字
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(db_path.with_extension("db-wal"));
    let _ = std::fs::remove_file(db_path.with_extension("db-shm"));

    println!("=== 扫描 {} ===", lib_dir.display());
    let t_scan = std::time::Instant::now();
    let scan = scan_library(&lib_dir).expect("扫描失败");
    println!("扫描耗时: {} ms", t_scan.elapsed().as_millis());
    println!("Eagle 版本: {}", scan.app_version);
    println!("文件夹: {}", scan.folders.len());
    println!("素材条目: {}", scan.items.len());
    println!("可导入(非删除): {}", scan.importable_count());
    println!("扫描跳过: {}", scan.skipped.len());
    for s in scan.skipped.iter().take(5) {
        println!("  - {} : {}", s.id, s.reason);
    }
    if scan.skipped.len() > 5 {
        println!("  ... 还有 {} 条", scan.skipped.len() - 5);
    }

    let mut db = Db::open(&db_path, OpenMode::ReadWrite).expect("打开库失败");
    migrate(db.conn_mut()).expect("迁移失败");

    let name = lib_dir
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "Eagle 库".into());
    let opts = ImportOptions::new(name.clone());

    println!("\n=== 导入 ===");
    let t_import = std::time::Instant::now();
    let out = import_library(db.conn_mut(), &scan, &opts).expect("导入失败");
    println!("导入耗时: {} ms（含 {} 次文件哈希）", t_import.elapsed().as_millis(), out.assets_created);
    println!("root_id: {}", out.root_id);
    println!("文件夹写入: {}", out.folders_created);
    println!("素材写入: {}", out.assets_created);
    println!("主色调写入: {}", out.colors_created);
    println!("跳过(已删除): {}", out.assets_skipped_deleted);
    println!("跳过(无效): {}", out.assets_skipped_invalid);
    println!("孤儿素材(无文件夹): {}", out.orphan_assets);

    // 从库里回查，证明数据真的落库了（而不是只返回了一个数字）
    let conn = db.conn();
    let n_assets: i64 = conn
        .query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0))
        .unwrap();
    let n_folders: i64 = conn
        .query_row("SELECT COUNT(*) FROM folders", [], |r| r.get(0))
        .unwrap();
    let n_af: i64 = conn
        .query_row("SELECT COUNT(*) FROM asset_folders", [], |r| r.get(0))
        .unwrap();
    let n_colors: i64 = conn
        .query_row("SELECT COUNT(*) FROM asset_colors", [], |r| r.get(0))
        .unwrap();
    let w_sum: i64 = conn
        .query_row("SELECT COUNT(*) FROM assets WHERE natural_width = 0", [], |r| r.get(0))
        .unwrap();
    let ar_bad: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM assets WHERE aspect_ratio <= 0 OR aspect_ratio IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let distinct_hash: i64 = conn
        .query_row("SELECT COUNT(DISTINCT file_hash) FROM assets", [], |r| r.get(0))
        .unwrap();
    let n_fts: i64 = conn
        .query_row("SELECT COUNT(*) FROM assets_fts", [], |r| r.get(0))
        .unwrap();
    let max_depth: i64 = conn
        .query_row(
            "SELECT MAX(LENGTH(path) - LENGTH(REPLACE(path, '/', ''))) FROM folders",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let top_folder: String = conn
        .query_row(
            "SELECT name FROM folders WHERE parent_id IS NULL ORDER BY sort_order LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();

    println!("\n=== 库内回查 ===");
    println!("assets:           {n_assets}");
    println!("folders:          {n_folders}");
    println!("asset_folders:    {n_af}");
    println!("asset_colors:     {n_colors}");
    println!("assets_fts:       {n_fts}");
    println!("不同哈希数:        {distinct_hash}");
    println!("宽度为 0 的素材:   {w_sum}");
    println!("宽高比非法的素材:  {ar_bad}  ← 必须为 0");
    println!("文件夹最大深度:    {max_depth} 层");
    println!("第一个顶层文件夹:  {top_folder}");

    // 抽查 3 个素材的路径与文件是否真实存在
    println!("\n=== 抽查原文件可达性 ===");
    let mut stmt = conn
        .prepare(
            "SELECT r.root_path, a.rel_path, a.natural_width, a.natural_height, a.aspect_ratio
             FROM assets a JOIN library_roots r ON r.id = a.root_id
             ORDER BY a.rel_path LIMIT 3",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, f64>(4)?,
            ))
        })
        .unwrap();
    for row in rows {
        let (root, rel, w, h, ar) = row.unwrap();
        let full = PathBuf::from(&root).join(&rel);
        let exists = full.is_file();
        println!(
            "  {} {w}x{h} ar={ar:.3}\n    {root} + {rel}\n    exists={exists}",
            if exists { "OK " } else { "MISS" },
        );
    }

    println!("\n=== 全部完成 ===");
    println!("数据库: {}", db_path.display());
}
