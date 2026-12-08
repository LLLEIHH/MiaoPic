//! 版本化迁移引擎。
//!
//! 策略：
//! - `schema.sql` 在编译期嵌入二进制（`include_str!`），发布后无需随包携带文件。
//! - 迁移按 `schema_migrations.version` 递增执行，已应用的版本跳过。
//! - 每个版本在**单个事务**内执行，失败整体回滚，不会留下半截 schema。
//! - 执行前 `PRAGMA foreign_keys = OFF`，结束后恢复并用 `foreign_key_check` 校验，
//!   避免建表顺序导致的临时外键违规阻断迁移。
//!
//! 注意：业务代码不应直接调用 `execute_batch(schema.sql)`，一律走 [`migrate`]。

use rusqlite::Connection;

use crate::error::{MiaoError, MiaoResult};

/// 当前 schema 版本。新增变更时递增并往 [`MIGRATIONS`] 里追加一条。
pub const CURRENT_SCHEMA_VERSION: i64 = 6;

/// 初始 schema：直接复用仓库根目录的 schema.sql（唯一事实来源）。
pub const BASELINE_SQL: &str = include_str!("../../../../schema.sql");

/// v2：中文检索启用 jieba 分词（Step 1.4）。
///
/// ## 为什么需要一次「空迁移」
///
/// 表结构**没有任何变化** —— 变的是 `assets_fts` 里**存的内容形态**：
/// 从「原文」变成「jieba 切好的 token 串」。旧索引里的「赛博朋克风格」
/// 是一个 token，而新查询会切出「赛博朋克 / 风格」两个 token，
/// 两者永远匹配不上 → 老素材全部搜不到。
///
/// 因此 v2 的唯一动作是**重建索引**。这一步放在 Rust 里做（见
/// [`apply_data_migrations`]），不能用 SQL 表达（需要调用 jieba）。
///
/// 用一个显式版本号而不是「启动时发现行数不对就重建」：
/// 后者会让每次启动都跑一遍全量重建（3700 条约 1.2 秒），
/// 且掩盖了「索引真的坏了」这种需要排查的问题。
pub const V2_REBUILD_FTS_SQL: &str = "-- no-op: 实际重建在 Rust 侧执行（需 jieba 分词）";

/// v3：HDR 元数据列 `assets.hdr_type` 与部分索引（幂等补列，兼容全新库与 v2 升级库）。
pub const V3_HDR_TYPE_SQL: &str = "-- no-op: 幂等补列在 Rust 侧执行（兼容 schema.sql 基线）";

/// v4：图像空间图钉批注表 `asset_annotations`（幂等建表，兼容全新库与 v3 升级库）。
pub const V4_ANNOTATIONS_SQL: &str = "
CREATE TABLE IF NOT EXISTS asset_annotations (
    id          TEXT    PRIMARY KEY,
    asset_id    TEXT    NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    x_norm      REAL    NOT NULL,
    y_norm      REAL    NOT NULL,
    content     TEXT    NOT NULL,
    color       TEXT    NOT NULL DEFAULT '#FF5A1F',
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_asset_annotations_asset ON asset_annotations(asset_id, created_at);
";

/// v5：自动修复历史导入的 AVIF / HEIF / HEIC 错误缩放分辨率（纯 Rust 头部 `ispe`+`irot` 快速回填）。
pub const V5_REPAIR_ISOBMFF_DIMS_SQL: &str = "-- no-op: 由 Rust 侧读取 ISOBMFF 头部幂等修复";

/// v6：将 `assets_fts.rowid` 绑定至 `assets.rowid`、`board_text_fts.rowid` 绑定至 `board_nodes.rowid`，
/// 使 FTS5 删除与更新由全表扫描 `O(N)` 降至主键查找 `O(log N)`。
pub const V6_FTS_ROWID_SYNC_SQL: &str = "-- no-op: 由 Rust 侧重建并严格对齐 FTS5 rowid";

/// 迁移脚本条目。
pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub sql: &'static str,
}

/// 全部迁移，必须按 version 升序。
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "baseline_core_schema",
        sql: BASELINE_SQL,
    },
    Migration {
        version: 2,
        name: "assets_fts_jieba_tokens",
        sql: V2_REBUILD_FTS_SQL,
    },
    Migration {
        version: 3,
        name: "assets_hdr_type",
        sql: V3_HDR_TYPE_SQL,
    },
    Migration {
        version: 4,
        name: "asset_annotations_table",
        sql: V4_ANNOTATIONS_SQL,
    },
    Migration {
        version: 5,
        name: "repair_isobmff_dimensions",
        sql: V5_REPAIR_ISOBMFF_DIMS_SQL,
    },
    Migration {
        version: 6,
        name: "fts_rowid_sync",
        sql: V6_FTS_ROWID_SYNC_SQL,
    },
];

/// 迁移执行结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    /// 迁移前版本
    pub before: i64,
    /// 迁移后版本
    pub after: i64,
    /// 本次实际应用的版本号列表
    pub applied: Vec<i64>,
}

impl MigrationReport {
    pub fn changed(&self) -> bool {
        !self.applied.is_empty()
    }
}

/// 确保 `schema_migrations` 表存在。
///
/// 该表由 schema.sql 定义，但首次建库时 schema.sql 还没跑，
/// 所以这里先手建一份等价结构用于记录版本。
fn ensure_migration_table(conn: &Connection) -> MiaoResult<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
             version     INTEGER PRIMARY KEY,
             name        TEXT    NOT NULL,
             applied_at  INTEGER NOT NULL
         );",
    )
    .map_err(|e| MiaoError::DbMigration(format!("创建 schema_migrations 失败: {e}")))?;
    Ok(())
}

/// 读取当前已应用的最大版本号。空库返回 0。
pub fn current_version(conn: &Connection) -> MiaoResult<i64> {
    let exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='schema_migrations'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| MiaoError::DbMigration(e.to_string()))?;

    if exists == 0 {
        return Ok(0);
    }

    let v: Option<i64> = conn
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
            r.get(0)
        })
        .map_err(|e| MiaoError::DbMigration(e.to_string()))?;

    Ok(v.unwrap_or(0))
}

/// 列出已应用的版本号（升序）。
pub fn applied_versions(conn: &Connection) -> MiaoResult<Vec<i64>> {
    let exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='schema_migrations'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| MiaoError::DbMigration(e.to_string()))?;
    if exists == 0 {
        return Ok(Vec::new());
    }

    let mut stmt = conn
        .prepare("SELECT version FROM schema_migrations ORDER BY version ASC")
        .map_err(|e| MiaoError::DbMigration(e.to_string()))?;
    let rows = stmt
        .query_map([], |r| r.get::<_, i64>(0))
        .map_err(|e| MiaoError::DbMigration(e.to_string()))?;

    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| MiaoError::DbMigration(e.to_string()))?);
    }
    Ok(out)
}

/// 执行所有尚未应用的迁移。
///
/// 单版本事务：任一版本失败则回滚该版本并立即返回错误，
/// 已成功的历史版本保持已应用状态（不会重复执行）。
pub fn migrate(conn: &mut Connection) -> MiaoResult<MigrationReport> {
    // 迁移期间关闭外键，避免表创建顺序造成的临时违规
    let fk_before: i64 = conn
        .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
        .map_err(|e| MiaoError::DbMigration(e.to_string()))?;
    conn.pragma_update(None, "foreign_keys", "OFF")
        .map_err(|e| MiaoError::DbMigration(e.to_string()))?;

    let result = migrate_inner(conn);

    // 无论成败都恢复外键设置
    conn.pragma_update(None, "foreign_keys", if fk_before == 1 { "ON" } else { "OFF" })
        .map_err(|e| MiaoError::DbMigration(e.to_string()))?;

    let report = result?;

    // 迁移后校验外键完整性，尽早暴露 schema 不一致
    if fk_before == 1 {
        verify_foreign_keys(conn)?;
    }

    Ok(report)
}

fn migrate_inner(conn: &mut Connection) -> MiaoResult<MigrationReport> {
    ensure_migration_table(conn)?;
    let before = current_version(conn)?;
    let mut applied = Vec::new();

    for m in MIGRATIONS.iter().filter(|m| m.version > before) {
        let tx = conn
            .transaction()
            .map_err(|e| MiaoError::DbMigration(format!("开启迁移事务失败: {e}")))?;

        tx.execute_batch(m.sql).map_err(|e| {
            MiaoError::DbMigration(format!("迁移 v{} ({}) 执行失败: {e}", m.version, m.name))
        })?;

        // 数据迁移必须在**同一事务内、提交版本号之前**完成：
        // 否则数据迁移中途崩溃或失败时，schema_migrations 已写完新版本号，
        // 重启不会重试，导致索引永久残缺。
        apply_data_migration(&tx, m.version)?;

        // schema.sql 自身不含版本记录（首次建库时它才是基线），此处补写
        let now = now_ms();
        tx.execute(
            "INSERT OR REPLACE INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
            rusqlite::params![m.version, m.name, now],
        )
        .map_err(|e| MiaoError::DbMigration(format!("写入迁移记录失败: {e}")))?;

        tx.commit()
            .map_err(|e| MiaoError::DbMigration(format!("提交迁移 v{} 失败: {e}", m.version)))?;

        applied.push(m.version);
    }

    let after = current_version(conn)?;

    if after != CURRENT_SCHEMA_VERSION {
        return Err(MiaoError::DbMigration(format!(
            "schema 版本不一致：期望 {CURRENT_SCHEMA_VERSION}，实际 {after}"
        )));
    }

    Ok(MigrationReport {
        before,
        after,
        applied,
    })
}

/// 执行某个版本附带的数据迁移（SQL 表达不了的部分）。
///
/// 为什么需要这一层：迁移版本里既有「改 schema」的（纯 SQL 就够），
/// 也有「改数据形态」的（要调用 Rust 逻辑，如 jieba 分词）。
/// 后者塞进 SQL 只能靠触发器或临时表，可读性与可测性都很差。
fn apply_data_migration(conn: &Connection, version: i64) -> MiaoResult<()> {
    // v1 只有 schema（纯 SQL），无需数据迁移
    if version == 2 {
        let n = crate::db::fts::rebuild_index(conn)?;
        if n > 0 {
            eprintln!("[migrate] v2: 已用 jieba 分词重建 {n} 条 FTS 索引");
        }
    } else if version == 3 {
        let mut stmt = conn
            .prepare("PRAGMA table_info(assets)")
            .map_err(|e| MiaoError::DbMigration(e.to_string()))?;
        let has_hdr_type = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|e| MiaoError::DbMigration(e.to_string()))?
            .filter_map(Result::ok)
            .any(|col| col == "hdr_type");
        if !has_hdr_type {
            conn.execute_batch(
                "ALTER TABLE assets ADD COLUMN hdr_type TEXT NOT NULL DEFAULT 'none';",
            )
            .map_err(|e| MiaoError::DbMigration(format!("v3 补加 hdr_type 列失败: {e}")))?;
        }
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_assets_hdr ON assets(hdr_type) WHERE is_trashed = 0 AND hdr_type != 'none';",
        )
        .map_err(|e| MiaoError::DbMigration(format!("v3 创建 idx_assets_hdr 失败: {e}")))?;
    } else if version == 5 {
        let mut stmt = conn
            .prepare(
                "SELECT a.id, r.root_path, a.rel_path, a.natural_width, a.natural_height
                 FROM assets a
                 JOIN library_roots r ON r.id = a.root_id
                 WHERE LOWER(a.ext) IN ('avif', 'heif', 'heic', 'hif')",
            )
            .map_err(|e| MiaoError::DbMigration(e.to_string()))?;
        let rows: Vec<(String, String, String, i64, i64)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .map_err(|e| MiaoError::DbMigration(e.to_string()))?
            .flatten()
            .collect();
        drop(stmt);

        const ISOBMFF_HEADER_LIMIT: usize = 64 * 1024;
        let mut fixed = 0usize;
        for (id, root_path, rel_path, cur_w, cur_h) in rows {
            let abs = crate::db::asset_ctx::join_root_rel(&root_path, &rel_path);
            let Ok(bytes) = read_file_prefix(&abs, ISOBMFF_HEADER_LIMIT) else {
                continue;
            };
            let probe = crate::media::hdr::isobmff::probe_isobmff(&bytes);
            if let Some((w, h)) = probe.effective_dimensions() {
                let nw = i64::from(w);
                let nh = i64::from(h);
                if nw != cur_w || nh != cur_h {
                    let ar = f64::from(w) / f64::from(h);
                    let _ = conn.execute(
                        "UPDATE assets SET natural_width = ?1, natural_height = ?2, aspect_ratio = ?3 WHERE id = ?4",
                        rusqlite::params![nw, nh, ar, id],
                    );
                    fixed += 1;
                }
            }
        }
        if fixed > 0 {
            eprintln!("[migrate] v5: 已自动修复 {fixed} 张 AVIF/HEIF 图片的原图分辨率");
        }
    } else if version == 6 {
        // 统一将历史大小写混杂的扩展名规范为小写，确保 query_spec 去掉 LOWER(a.ext) 后稳定命中 idx_assets_ext
        let _ = conn.execute(
            "UPDATE assets SET ext = LOWER(ext) WHERE ext != LOWER(ext)",
            [],
        );
        let n_assets = crate::db::fts::rebuild_index(conn)?;
        let n_board = crate::board::fts::rebuild_board_fts(conn)?;
        if n_assets > 0 || n_board > 0 {
            eprintln!(
                "[migrate] v6: 已按 rowid 对齐重建 FTS5 索引（assets={n_assets}, board_nodes={n_board}）"
            );
        }
    }
    Ok(())
}

fn read_file_prefix(path: &std::path::Path, max_bytes: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::with_capacity(max_bytes.min(64 * 1024));
    file.take(max_bytes as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

/// 校验全库外键完整性。返回首个违规详情（若有）。
pub fn verify_foreign_keys(conn: &Connection) -> MiaoResult<()> {
    let mut stmt = conn
        .prepare("PRAGMA foreign_key_check")
        .map_err(|e| MiaoError::DbMigration(e.to_string()))?;
    let mut rows = stmt.query([]).map_err(|e| MiaoError::DbMigration(e.to_string()))?;

    if let Some(row) = rows.next().map_err(|e| MiaoError::DbMigration(e.to_string()))? {
        let table: String = row.get(0).unwrap_or_else(|_| "?".into());
        let parent: String = row.get(2).unwrap_or_else(|_| "?".into());
        return Err(MiaoError::DbMigration(format!(
            "外键完整性校验失败：表 {table} 引用了不存在的 {parent}"
        )));
    }
    Ok(())
}

/// 当前 Unix 毫秒时间戳。
pub fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "migrate_tests.rs"]
mod tests;
