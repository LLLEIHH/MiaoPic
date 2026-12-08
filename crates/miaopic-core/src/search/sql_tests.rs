//! `sql.rs` 测试：AST → SQL 条件的语义（用真实 SQLite 验证结果集）。
//!
//! ## 为什么不测试生成的 SQL 字符串
//!
//! 断言「SQL 里有没有 `BETWEEN ?1 AND ?2`」只能证明代码没被改坏，
//! 不能证明**语义正确**。因此这里全部走「造数据 → 查询 → 断言命中集」
//! —— 与 `db/query_tests.rs` 的做法一致。
//!
//! 覆盖的口径对齐设计文档六.3/六.4 的每个操作符与边界：
//! `=` `+` `-` `~` `!` 在 `W/H/R/S/F/T/*/D/C` 上的行为。

use super::*;
use crate::db::{AssetQuery, Db, OpenMode};
use crate::search::SearchAst;

fn open_db() -> (Db, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("s.db"), OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    (db, tmp)
}

fn add_root(conn: &rusqlite::Connection) -> String {
    let id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms();
    conn.execute(
        "INSERT INTO library_roots
         (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
         VALUES (?1,'测试库','D:/lib',NULL,'indexed',0,?2,?2)",
        rusqlite::params![id, now],
    )
    .unwrap();
    id
}

/// 造一张素材，返回 ID。
struct Spec<'a> {
    name: &'a str,
    ext: &'a str,
    size: i64,
    w: i64,
    h: i64,
    rating: i64,
    note: &'a str,
    /// 相对现在的导入时间偏移（毫秒，负数 = 更早）
    imported_offset_ms: i64,
}

impl<'a> Default for Spec<'a> {
    fn default() -> Self {
        Self {
            name: "a",
            ext: "png",
            size: 1024,
            w: 100,
            h: 100,
            rating: 0,
            note: "",
            imported_offset_ms: 0,
        }
    }
}

fn add_asset(conn: &rusqlite::Connection, root: &str, s: Spec<'_>) -> String {
    let id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms() + s.imported_offset_ms;
    let ar = if s.w > 0 && s.h > 0 {
        s.w as f64 / s.h as f64
    } else {
        1.0
    };
    conn.execute(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash,
          natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
          rating, note, source_url, is_offline, is_trashed, mtime_ms,
          imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'RGB',8,?11,?12,'',0,0,0,?13,?13,'')",
        rusqlite::params![
            id,
            root,
            format!("images/{}.{}", s.name, s.ext),
            format!("{}.{}", s.name, s.ext),
            s.ext,
            s.size,
            format!("hash-{id}"),
            s.w,
            s.h,
            ar,
            s.rating,
            s.note,
            now,
        ],
    )
    .unwrap();

    // FTS 也写一份（关键词条件要用）
    crate::db::fts::insert_row(conn, &id, &format!("{}.{}", s.name, s.ext), s.note, "").unwrap();
    id
}

/// 执行一次查询，返回命中的文件名集合（排序后，便于断言）。
fn run(conn: &rusqlite::Connection, query_text: &str) -> Vec<String> {
    let ast = SearchAst::parse_query(query_text).unwrap();
    let mut spec = crate::db::query_spec::build_spec_for_search(
        conn,
        &AssetQuery::default(),
    )
    .unwrap();
    apply(&mut spec, conn, &ast).unwrap();
    let cards = crate::db::query_spec::run_query(conn, &spec, &AssetQuery::default()).unwrap();
    let mut names: Vec<String> = cards.into_iter().map(|c| c.file_name).collect();
    names.sort();
    names
}

#[track_caller]
fn assert_hits(conn: &rusqlite::Connection, query: &str, expected: &[&str]) {
    let mut want: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
    want.sort();
    assert_eq!(
        run(conn, query),
        want,
        "查询 {query:?} 的命中集不符"
    );
}

// ---------- W / H ----------

#[test]
fn width_equals() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "w2000", w: 2000, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "w1999", w: 1999, ..Default::default() });

    assert_hits(db.conn(), "W=2000", &["w2000.png"]);
}

#[test]
fn width_greater_is_strict() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "a", w: 2000, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "b", w: 2001, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "c", w: 999, ..Default::default() });

    // 设计文档：`W+2000` = 宽 > 2000，**不含 2000**
    assert_hits(db.conn(), "W+2000", &["b.png"]);
}

#[test]
fn width_less_is_strict() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "a", w: 2000, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "b", w: 1999, ..Default::default() });

    assert_hits(db.conn(), "W-2000", &["b.png"]);
}

#[test]
fn width_range_is_inclusive() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "lo", w: 1000, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "mid", w: 1500, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "hi", w: 2000, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "out", w: 2001, ..Default::default() });

    // 设计文档：区间「含边界」
    assert_hits(db.conn(), "W=1000~2000", &["lo.png", "mid.png", "hi.png"]);
    // 简写等价
    assert_hits(db.conn(), "W1000~2000", &["lo.png", "mid.png", "hi.png"]);
}

#[test]
fn width_not_equal() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "a", w: 2000, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "b", w: 100, ..Default::default() });

    assert_hits(db.conn(), "W!2000", &["b.png"]);
}

#[test]
fn height_greater() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "tall", h: 3000, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "short", h: 500, ..Default::default() });

    assert_hits(db.conn(), "H+2000", &["tall.png"]);
}

// ---------- 组合 ----------

#[test]
fn multiple_conditions_are_and() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(
        db.conn(),
        &r,
        Spec { name: "match", w: 3000, h: 1000, ext: "png", ..Default::default() },
    );
    add_asset(
        db.conn(),
        &r,
        Spec { name: "wrongext", w: 3000, h: 1000, ext: "jpg", ..Default::default() },
    );
    add_asset(
        db.conn(),
        &r,
        Spec { name: "toosmall", w: 1000, h: 1000, ext: "png", ..Default::default() },
    );

    assert_hits(db.conn(), "W+2000 H-2000 F=PNG", &["match.png"]);
}

// ---------- S（文件大小） ----------

#[test]
fn size_units_compare_in_bytes() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "small", size: 1000, ..Default::default() });
    add_asset(
        db.conn(),
        &r,
        Spec { name: "big", size: 6 * 1024 * 1024, ..Default::default() },
    );

    assert_hits(db.conn(), "S+5M", &["big.png"]);
    assert_hits(db.conn(), "S-1M", &["small.png"]);
}

// ---------- R（宽高比） ----------

#[test]
fn ratio_16_9_matches_exactly_but_not_16_10() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(
        db.conn(),
        &r,
        Spec { name: "hd", w: 1920, h: 1080, ..Default::default() },
    );
    add_asset(
        db.conn(),
        &r,
        Spec { name: "wide", w: 1600, h: 1000, ..Default::default() },
    );

    assert_hits(db.conn(), "R=16:9", &["hd.png"]);
}

#[test]
fn ratio_greater_than_one_is_landscape() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "land", w: 200, h: 100, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "sq", w: 100, h: 100, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "port", w: 100, h: 200, ..Default::default() });

    assert_hits(db.conn(), "R+1", &["land.png"]);
}

#[test]
fn ratio_less_than_one_is_portrait() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "land", w: 200, h: 100, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "port", w: 100, h: 200, ..Default::default() });

    assert_hits(db.conn(), "R-1", &["port.png"]);
}

#[test]
fn ratio_equals_one_is_square() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "sq", w: 100, h: 100, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "off", w: 105, h: 100, ..Default::default() });

    // 1.05 与 1.0 相差 5%，超出 0.5% 容差
    assert_hits(db.conn(), "R=1", &["sq.png"]);
}

// ---------- F（格式） ----------

#[test]
fn format_equals_supports_or_list() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "a", ext: "psd", ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "b", ext: "ai", ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "c", ext: "png", ..Default::default() });

    assert_hits(db.conn(), "F=PSD,AI", &["a.psd", "b.ai"]);
}

#[test]
fn format_matching_is_case_and_dot_insensitive() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "a", ext: "png", ..Default::default() });

    // 库里存的是小写无点后缀
    assert_hits(db.conn(), "F=PNG", &["a.png"]);
    assert_hits(db.conn(), "F=.png", &["a.png"]);
}

#[test]
fn format_negation_excludes() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "a", ext: "gif", ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "b", ext: "png", ..Default::default() });

    assert_hits(db.conn(), "F!GIF", &["b.png"]);
}

#[test]
fn format_aliases_expand_consistently() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "photo1", ext: "jpg", ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "photo2", ext: "jpeg", ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "scan1", ext: "tif", ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "scan2", ext: "tiff", ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "cam", ext: "cr3", ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "heic_pic", ext: "heic", ..Default::default() });

    assert_hits(db.conn(), "F=JPG", &["photo1.jpg", "photo2.jpeg"]);
    assert_hits(db.conn(), "F=TIFF", &["scan1.tif", "scan2.tiff"]);
    assert_hits(db.conn(), "F=RAW", &["cam.cr3"]);
    assert_hits(db.conn(), "F=HEIF", &["heic_pic.heic"]);
}

// ---------- *（星级） ----------

#[test]
fn star_greater_includes_boundary() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    for (name, rating) in [("r3", 3), ("r4", 4), ("r5", 5)] {
        add_asset(db.conn(), &r, Spec { name, rating, ..Default::default() });
    }

    // 设计文档：`*+4` = 4 星以上 → **含 4 星**
    assert_hits(db.conn(), "*+4", &["r4.png", "r5.png"]);
}

#[test]
fn star_equals_is_exact() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    for (name, rating) in [("r4", 4), ("r5", 5)] {
        add_asset(db.conn(), &r, Spec { name, rating, ..Default::default() });
    }

    assert_hits(db.conn(), "*=5", &["r5.png"]);
}

#[test]
fn star_out_of_range_errors() {
    let (db, _t) = open_db();
    let ast = SearchAst::parse_query("*=9").unwrap();
    let mut spec =
        crate::db::query_spec::build_spec_for_search(db.conn(), &AssetQuery::default()).unwrap();
    let err = apply(&mut spec, db.conn(), &ast).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_QUERY_SYNTAX);
}

// ---------- 关键词（FTS） ----------

#[test]
fn keyword_matches_note_content() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(
        db.conn(),
        &r,
        Spec { name: "cyber", note: "赛博朋克风格", ..Default::default() },
    );
    add_asset(db.conn(), &r, Spec { name: "plain", note: "简约风格", ..Default::default() });

    // ★ Step 1.4 的核心验收：前缀词能命中长短语
    assert_hits(db.conn(), "赛博朋克", &["cyber.png"]);
}

#[test]
fn keyword_matches_file_name() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "详情页主图", ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "other", ..Default::default() });

    assert_hits(db.conn(), "详情页", &["详情页主图.png"]);
}

#[test]
fn multiple_keywords_are_and() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(
        db.conn(),
        &r,
        Spec { name: "both", note: "详情页 主图", ..Default::default() },
    );
    add_asset(db.conn(), &r, Spec { name: "onlyone", note: "详情页 其它", ..Default::default() });

    assert_hits(db.conn(), "详情页 主图", &["both.png"]);
}

#[cfg(test)]
#[path = "sql_tests2.rs"]
mod tests2;
