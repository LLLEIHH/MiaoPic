//! 把指定文件名前缀的素材从库里删掉（开发/测试用）。
//!
//! ## 为什么需要这个工具
//!
//! `scripts/verify-step-1.2b.mjs` 会往**真实库**里导入几张测试图，
//! 跑完如果不清理，库里的素材数会一直增长，且污染用户的检索结果。
//!
//! 直接调 `sqlite3.exe` 不可行（本机没有该 CLI）。用这个 example
//! 走 Rust 侧连接，顺带验证「删除链路」本身能跑通。
//!
//! ## 用法
//!
//! ```powershell
//! cargo run --manifest-path crates/core-engine/Cargo.toml \
//!   --example cleanup_test_assets -- ".miaopic-lib/library.db" "verify-" "paste-"
//! ```
//!
//! ## 安全约束
//!
//! - 只删**文件名以给定前缀开头**的素材
//! - 必须显式传前缀，不存在「删全部」的用法
//! - 打印将删除的清单，删之前可核对

use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("用法: cleanup_test_assets <db路径> <文件名前缀> [更多前缀...]");
        return Ok(());
    }

    let db_path = Path::new(&args[0]);
    if !db_path.is_file() {
        return Err(format!("数据库不存在: {}", db_path.display()).into());
    }
    let prefixes = &args[1..];

    let mut db = miaopic_core::db::Db::open(
        db_path,
        miaopic_core::db::OpenMode::ReadWrite,
    )?;

    // ---- 1) 先列出将删除的内容 ----
    let mut ids: Vec<(String, String)> = Vec::new();
    {
        let mut stmt = db
            .conn()
            .prepare("SELECT id, file_name FROM assets WHERE is_trashed = 0")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (id, name) = row?;
            if prefixes.iter().any(|p| name.starts_with(p.as_str())) {
                ids.push((id, name));
            }
        }
    }

    if ids.is_empty() {
        println!("没有匹配的素材，无需清理。");
        return Ok(());
    }

    println!("将删除 {} 个素材:", ids.len());
    for (_, name) in ids.iter().take(20) {
        println!("  - {name}");
    }
    if ids.len() > 20 {
        println!("  … 还有 {} 个", ids.len() - 20);
    }

    // ---- 2) 事务内删除 ----
    // `assets_fts` 是虚拟表且没有外键，必须手动清理；
    // `asset_folders` / `asset_colors` / `asset_tags` 有 ON DELETE CASCADE。
    let tx = db.conn_mut().unchecked_transaction()?;
    let mut n = 0usize;
    for (id, _) in &ids {
        tx.execute("DELETE FROM assets_fts WHERE asset_id = ?1", [id])?;
        n += tx.execute("DELETE FROM assets WHERE id = ?1", [id])?;
    }
    tx.commit()?;

    println!("已删除 {n} 行。");
    let remaining: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0))?;
    println!("库内剩余素材: {remaining}");

    // ---- 3) 清理随之失去全部引用的标签 ----
    //
    // 删素材会让某些标签的引用数降到 0。左栏默认隐藏零引用标签
    // （设计如此），但残留记录会一直堆积。这里顺手清掉，
    // 让「跑完验收后库状态与跑之前一致」成为可能。
    let pruned = miaopic_core::db::prune_orphan_tags(db.conn())?;
    if pruned > 0 {
        println!("顺带清理了 {pruned} 个零引用标签");
    }

    // WAL 刷回主库，避免清理结果在进程退出前只存在于 WAL
    db.wal_checkpoint_truncate()?;
    Ok(())
}
