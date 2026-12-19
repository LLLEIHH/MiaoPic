//! `sql.rs` 测试的后半部分：标签 / 色彩 / 日期 / 边界。
//!
//! 从 `sql_tests.rs` 拆出（红线 8：单文件 400 行）。
//! 前半部分（`sql_tests.rs`）覆盖 W/H/S/R/F/* 与关键词；
//! 本文件覆盖 T/C/D 与边界用例 —— 这两组都需要额外的表（`tags` /
//! `asset_colors`）或时间构造，准备代码与前半部分不同。

use super::*;

// ---------- T（标签） ----------

fn tag_asset(conn: &rusqlite::Connection, asset: &str, tag: &str) {
    let tag_id: String = match conn
        .query_row("SELECT id FROM tags WHERE name = ?1", [tag], |r| r.get(0))
        .ok()
    {
        Some(id) => id,
        None => {
            let id = crate::db::ids::new_id();
            let now = crate::db::migrate::now_ms();
            conn.execute(
                "INSERT INTO tags (id, group_name, name, color, created_at, updated_at)
                 VALUES (?1,'',?2,NULL,?3,?3)",
                rusqlite::params![id, tag, now],
            )
            .unwrap();
            id
        }
    };
    conn.execute(
        "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1,?2,?3)",
        rusqlite::params![asset, tag_id, crate::db::migrate::now_ms()],
    )
    .unwrap();
}

#[test]
fn tag_equals_matches_by_name() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    let a = add_asset(db.conn(), &r, Spec { name: "ui", ..Default::default() });
    let b = add_asset(db.conn(), &r, Spec { name: "other", ..Default::default() });
    tag_asset(db.conn(), &a, "UI");
    tag_asset(db.conn(), &b, "废稿");

    assert_hits(db.conn(), "T=UI", &["ui.png"]);
}

#[test]
fn tag_matching_is_case_insensitive() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    let a = add_asset(db.conn(), &r, Spec { name: "ui", ..Default::default() });
    tag_asset(db.conn(), &a, "UI");

    // COLLATE NOCASE：`ui` 应命中 `UI`
    assert_hits(db.conn(), "T=ui", &["ui.png"]);
}

#[test]
fn tag_negation_excludes() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    let a = add_asset(db.conn(), &r, Spec { name: "draft", ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "final", ..Default::default() });
    tag_asset(db.conn(), &a, "废稿");

    assert_hits(db.conn(), "T!废稿", &["final.png"]);
}

#[test]
fn tag_that_does_not_exist_yields_no_hits() {
    // 关键不变量：不存在的标签名**不能**返回全库（那是数据泄漏）
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "a", ..Default::default() });

    assert_hits(db.conn(), "T=不存在的标签", &[]);
}

#[test]
fn tag_negation_of_missing_tag_returns_all() {
    // `T!不存在的标签` 恒为真：没有素材带这个标签
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "a", ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "b", ..Default::default() });

    assert_hits(db.conn(), "T!不存在的标签", &["a.png", "b.png"]);
}

// ---------- C（色彩） ----------

fn add_palette(conn: &rusqlite::Connection, asset: &str, hex: &str, rank: i64) {
    let lab = crate::color::parse_color(hex).expect("测试色值应可解析");
    conn.execute(
        "INSERT OR REPLACE INTO asset_colors (asset_id, rank, hex, lab_l, lab_a, lab_b, ratio)
         VALUES (?1,?2,?3,?4,?5,?6,1.0)",
        rusqlite::params![asset, rank, hex, lab.l, lab.a, lab.b],
    )
    .unwrap();
}

#[test]
fn color_near_matches_main_color() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    let red = add_asset(db.conn(), &r, Spec { name: "red", ..Default::default() });
    let blue = add_asset(db.conn(), &r, Spec { name: "blue", ..Default::default() });
    add_palette(db.conn(), &red, "#DC2626", 0);
    add_palette(db.conn(), &blue, "#2563EB", 0);

    // 搜「红」与英文「red」均应只命中红色素材
    assert_hits(db.conn(), "C=红", &["red.png"]);
    assert_hits(db.conn(), "C=red", &["red.png"]);
}

#[test]
fn color_search_orders_results_by_ascending_delta_e() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    let far = add_asset(db.conn(), &r, Spec { name: "far", imported_offset_ms: 1000, ..Default::default() });
    let exact = add_asset(db.conn(), &r, Spec { name: "exact", imported_offset_ms: -1000, ..Default::default() });
    add_palette(db.conn(), &far, "#C81E1E", 0);
    add_palette(db.conn(), &exact, "#DC2626", 0);

    let res = crate::search::search(
        db.conn(),
        &crate::search::SearchRequest {
            query_text: "C=#DC2626".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(res.total, 2);
    assert_eq!(res.cards[0].file_name, "exact.png", "ΔE 更小的色彩必须排在前面");
    assert_eq!(res.cards[1].file_name, "far.png");
}

#[test]
fn color_hex_matches_same_hue_family() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    let a = add_asset(db.conn(), &r, Spec { name: "a", ..Default::default() });
    add_palette(db.conn(), &a, "#DC2626", 0);

    // 大红与砖红是同一族，ΔE < 15
    assert_hits(db.conn(), "C=#C81E1E", &["a.png"]);
}

#[test]
fn color_does_not_match_different_hue() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    let red = add_asset(db.conn(), &r, Spec { name: "red", ..Default::default() });
    add_palette(db.conn(), &red, "#DC2626", 0);

    // 绿色与红色跨色相，ΔE 远大于 15
    assert_hits(db.conn(), "C=绿", &[]);
}

#[test]
fn color_negation_excludes_matching() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    let red = add_asset(db.conn(), &r, Spec { name: "red", ..Default::default() });
    let gray = add_asset(db.conn(), &r, Spec { name: "gray", ..Default::default() });
    add_palette(db.conn(), &red, "#DC2626", 0);
    add_palette(db.conn(), &gray, "#808080", 0);

    // 排除红色 → 只剩灰
    assert_hits(db.conn(), "C!红", &["gray.png"]);
}

#[test]
fn color_only_matches_rank_zero() {
    // rank 1 是次要色，不应让「白底 + 一点红 logo」在搜红时出现
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    let a = add_asset(db.conn(), &r, Spec { name: "whiteRed", ..Default::default() });
    add_palette(db.conn(), &a, "#F6F6F6", 0);
    add_palette(db.conn(), &a, "#DC2626", 1);

    assert_hits(db.conn(), "C=红", &[]);
}

#[test]
fn unknown_color_name_errors() {
    let (db, _t) = open_db();
    let ast = SearchAst::parse_query("C=这不是颜色").unwrap();
    let mut spec =
        crate::db::query_spec::build_spec_for_search(db.conn(), &AssetQuery::default()).unwrap();
    let err = apply(&mut spec, db.conn(), &ast).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_QUERY_SYNTAX);
}

// ---------- D（日期） ----------

const DAY: i64 = 86_400_000;

#[test]
fn relative_date_less_means_recent() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(
        db.conn(),
        &r,
        Spec { name: "recent", imported_offset_ms: -2 * DAY, ..Default::default() },
    );
    add_asset(
        db.conn(),
        &r,
        Spec { name: "old", imported_offset_ms: -30 * DAY, ..Default::default() },
    );

    // 设计文档：`D-7d` = 最近 7 天内
    assert_hits(db.conn(), "D-7d", &["recent.png"]);
}

#[test]
fn relative_date_greater_means_older() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(
        db.conn(),
        &r,
        Spec { name: "recent", imported_offset_ms: -2 * DAY, ..Default::default() },
    );
    add_asset(
        db.conn(),
        &r,
        Spec { name: "old", imported_offset_ms: -30 * DAY, ..Default::default() },
    );

    // 设计文档：`D+30d` = 超过 30 天前
    assert_hits(db.conn(), "D+30d", &["old.png"]);
}

#[test]
fn absolute_date_greater_means_after() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    // 2026-01-01 之后 / 之前
    let after = crate::search::value::ymd_to_ms(2026, 6, 1) - crate::db::migrate::now_ms();
    let before = crate::search::value::ymd_to_ms(2025, 1, 1) - crate::db::migrate::now_ms();

    add_asset(db.conn(), &r, Spec { name: "new", imported_offset_ms: after, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "old", imported_offset_ms: before, ..Default::default() });

    assert_hits(db.conn(), "D+20260301", &["new.png"]);
    assert_hits(db.conn(), "D-20250301", &["old.png"]);
}

// ---------- 边界 ----------

#[test]
fn unknown_field_in_handmade_ast_is_skipped() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "a", ..Default::default() });

    let json = r#"{"scope":"all","filters":[{"field":"Z","op":"=","value":"1"}],"keywords":[]}"#;
    let ast = SearchAst::from_json(json).unwrap();
    let mut spec =
        crate::db::query_spec::build_spec_for_search(db.conn(), &AssetQuery::default()).unwrap();
    // 未知字段应被静默跳过（旧 AST 兼容），不报错也不过滤
    apply(&mut spec, db.conn(), &ast).unwrap();
    let cards =
        crate::db::query_spec::run_query(db.conn(), &spec, &AssetQuery::default()).unwrap();
    assert_eq!(cards.len(), 1);
}

#[test]
fn reversed_range_is_normalized() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "mid", w: 1500, ..Default::default() });

    // 用户写成 2000~1000 时自动交换，而不是返回空
    assert_hits(db.conn(), "W=2000~1000", &["mid.png"]);
}

#[test]
fn split_list_normalizes_values() {
    assert_eq!(
        split_list(" PNG , .jpg ,png", true),
        vec!["png".to_string(), "jpg".to_string()],
        "格式列表应去空白、去点、转小写、去重"
    );
    assert_eq!(
        split_list(" .NET , ui ", false),
        vec![".net".to_string(), "ui".to_string()],
        "标签列表应保留前导点"
    );
}

#[test]
fn size_range_parses_size_units() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "small", size: 500 * 1024, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "mid", size: 2 * 1024 * 1024, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "huge", size: 10 * 1024 * 1024, ..Default::default() });

    assert_hits(db.conn(), "S=1M~5M", &["mid.png"]);
}

#[test]
fn tag_or_list_survives_missing_sibling() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    let a = add_asset(db.conn(), &r, Spec { name: "ui", ..Default::default() });
    let b = add_asset(db.conn(), &r, Spec { name: "dotnet", ..Default::default() });
    tag_asset(db.conn(), &a, "UI");
    tag_asset(db.conn(), &b, ".NET");

    // 逗号为 OR：其中一个不存在不应让存在的标签一起失效
    assert_hits(db.conn(), "T=UI,不存在的标签", &["ui.png"]);
    // 前导点标签名可命中
    assert_hits(db.conn(), "T=.NET", &["dotnet.png"]);
}

#[test]
fn tag_and_color_reject_unsupported_operators() {
    let (db, _t) = open_db();
    for bad in ["T+不存在的标签", "C+红", "W!1000~2000"] {
        let ast = SearchAst::parse_query(bad).unwrap();
        let mut spec =
            crate::db::query_spec::build_spec_for_search(db.conn(), &AssetQuery::default()).unwrap();
        let err = apply(&mut spec, db.conn(), &ast).unwrap_err();
        assert_eq!(err.code(), crate::error::ERR_QUERY_SYNTAX, "应拒绝 {bad}");
    }
}

#[test]
fn star_range_works_end_to_end() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "s1", rating: 1, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "s3", rating: 3, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "s5", rating: 5, ..Default::default() });

    assert_hits(db.conn(), "*=2~4", &["s3.png"]);
}

#[test]
fn absolute_date_equals_matches_whole_day_and_combines_range() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    let now = crate::db::migrate::now_ms();
    let noon_jan15 = crate::search::value::ymd_to_ms(2026, 1, 15) + 12 * 3_600_000;
    let feb20 = crate::search::value::ymd_to_ms(2026, 2, 20) + 3_600_000;
    let mar25 = crate::search::value::ymd_to_ms(2026, 3, 25) + 3_600_000;

    add_asset(db.conn(), &r, Spec { name: "jan", imported_offset_ms: noon_jan15 - now, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "feb", imported_offset_ms: feb20 - now, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "mar", imported_offset_ms: mar25 - now, ..Default::default() });

    // `D=20260115` 应命中该自然日内任意时刻
    assert_hits(db.conn(), "D=20260115", &["jan.png"]);
    // 组合日期范围：两条 D 条件同时生效
    assert_hits(db.conn(), "D+20260115 D-20260301", &["feb.png"]);
    // 非法公历日（2 月 31 日）应拒绝
    assert!(SearchAst::parse_query("D=20260231").is_err());
}

#[test]
fn relative_date_neq_excludes_recent_window() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "recent", imported_offset_ms: -2 * DAY, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "old", imported_offset_ms: -20 * DAY, ..Default::default() });

    assert_hits(db.conn(), "D!7d", &["old.png"]);
}

#[test]
fn date_range_supports_absolute_and_relative_windows() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    let now = crate::db::migrate::now_ms();
    let jan15 = crate::search::value::ymd_to_ms(2026, 1, 15) + 3_600_000;
    let feb01 = crate::search::value::ymd_to_ms(2026, 2, 1) + 18 * 3_600_000;
    let mar05 = crate::search::value::ymd_to_ms(2026, 3, 5) + 3_600_000;

    add_asset(db.conn(), &r, Spec { name: "jan15", imported_offset_ms: jan15 - now, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "feb01", imported_offset_ms: feb01 - now, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "mar05", imported_offset_ms: mar05 - now, ..Default::default() });
    add_asset(db.conn(), &r, Spec { name: "days15", imported_offset_ms: -15 * DAY, ..Default::default() });

    // 绝对日期区间含起止两整天（反向输入自动交换）
    assert_hits(db.conn(), "D=20260115~20260201", &["feb01.png", "jan15.png"]);
    assert_hits(db.conn(), "D=20260201~20260115", &["feb01.png", "jan15.png"]);

    // 相对日期区间：7d~30d 命中 15 天前的素材
    assert_hits(db.conn(), "D=7d~30d", &["days15.png"]);

    // 混写绝对与相对日期应报错
    assert!(SearchAst::parse_query("D=20260101~7d").is_err());
}

#[test]
fn extreme_relative_date_does_not_overflow_or_panic() {
    let (db, _t) = open_db();
    let r = add_root(db.conn());
    add_asset(db.conn(), &r, Spec { name: "a", ..Default::default() });

    // 极大相对天数不得触发 i64 减法溢出 panic
    for q in ["D-999999999d", "D+999999999d", "D=1d~999999999d"] {
        let ast = SearchAst::parse_query(q).unwrap();
        let mut spec =
            crate::db::query_spec::build_spec_for_search(db.conn(), &AssetQuery::default()).unwrap();
        let _ = apply(&mut spec, db.conn(), &ast);
    }
}

#[test]
fn native_ai_model_lora_provenance_and_ocr_filters_work() {
    use crate::db::ai_meta::{self, AssetAiMetadata, LoraRef, ProvenanceType};

    let (db, _t) = open_db();
    let r = add_root(db.conn());
    let a1 = add_asset(db.conn(), &r, Spec { name: "ai_poster", ..Default::default() });
    let a2 = add_asset(db.conn(), &r, Spec { name: "raw_photo", ..Default::default() });
    let _a3 = add_asset(db.conn(), &r, Spec { name: "plain_ref", ..Default::default() });

    ai_meta::upsert_ai_metadata(
        db.conn(),
        &AssetAiMetadata {
            asset_id: a1.clone(),
            generator: "comfyui".into(),
            positive_prompt: "futuristic neon street".into(),
            base_model: "flux1-dev.safetensors".into(),
            loras: vec![LoraRef { name: "ghibli_style.safetensors".into(), weight: 0.8 }],
            provenance_type: ProvenanceType::AiGenerated,
            ocr_text: "限时新品发布".into(),
            ..Default::default()
        },
        true,
    )
    .unwrap();
    ai_meta::set_provenance_type(db.conn(), &a2, ProvenanceType::OriginalCommercial).unwrap();

    assert_hits(db.conn(), "MODEL=flux", &["ai_poster.png"]);
    assert_hits(db.conn(), "MODEL!flux", &["plain_ref.png", "raw_photo.png"]);
    assert_hits(db.conn(), "LORA=ghibli", &["ai_poster.png"]);
    assert_hits(db.conn(), "SRC=ai", &["ai_poster.png"]);
    assert_hits(db.conn(), "SRC=commercial", &["raw_photo.png"]);
    assert_hits(db.conn(), "SRC=unknown", &["plain_ref.png"]);
    assert_hits(db.conn(), "SRC!ai", &["plain_ref.png", "raw_photo.png"]);
    assert_hits(db.conn(), "OCR=新品", &["ai_poster.png"]);
    assert_hits(db.conn(), "OCR!新品", &["plain_ref.png", "raw_photo.png"]);
}
