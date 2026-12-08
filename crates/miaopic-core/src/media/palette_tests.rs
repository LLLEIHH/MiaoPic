//! `media::palette` 测试：提取的确定性、排序、透明处理、落库幂等。

use super::*;
use crate::db::{Db, OpenMode};
use crate::media::DecodedImage;

/// 造一张纯色图。
fn solid(w: u32, h: u32, rgb: [u8; 3]) -> DecodedImage {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..(w * h) {
        rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
    }
    DecodedImage::new(w, h, rgba).unwrap()
}

#[test]
fn solid_image_yields_one_dominant_color() {
    let img = solid(64, 64, [220, 38, 38]);
    let colors = extract(&img);

    assert_eq!(colors.len(), 1, "纯色图应只有一个色桶");
    assert_eq!(colors[0].hex, "#DC2626");
    assert!((colors[0].ratio - 1.0).abs() < 1e-9, "占比应为 100%");
}

#[test]
fn half_and_half_image_has_two_colors_in_ratio_order() {
    // 上半红、下半蓝
    let (w, h) = (64u32, 64u32);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let c = if y < h / 2 { [220, 38, 38] } else { [37, 99, 235] };
        for _ in 0..w {
            rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    let img = DecodedImage::new(w, h, rgba).unwrap();
    let colors = extract(&img);

    assert_eq!(colors.len(), 2, "两个色桶");
    // 两者等量，排序按桶键升序保证确定性 —— 只需断言两者都在且各占一半
    let total: f64 = colors.iter().map(|c| c.ratio).sum();
    assert!((total - 1.0).abs() < 1e-9, "占比之和应为 1");
    let hexes: Vec<&str> = colors.iter().map(|c| c.hex.as_str()).collect();
    assert!(hexes.contains(&"#DC2626"), "实际: {hexes:?}");
    assert!(hexes.contains(&"#2563EB"), "实际: {hexes:?}");
}

#[test]
fn dominant_color_comes_first() {
    // 3/4 红 + 1/4 蓝
    let (w, h) = (40u32, 40u32);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let c = if y < (h * 3) / 4 {
            [220, 38, 38]
        } else {
            [37, 99, 235]
        };
        for _ in 0..w {
            rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    let img = DecodedImage::new(w, h, rgba).unwrap();
    let colors = extract(&img);

    assert_eq!(colors[0].hex, "#DC2626", "占比最大的应排第一（rank 0）");
    assert!(colors[0].ratio > colors[1].ratio);
}

#[test]
fn transparent_pixels_are_ignored() {
    // 全透明图应提不出颜色（不能凭空造一个黑色）
    let (w, h) = (8u32, 8u32);
    let rgba = vec![0u8; (w * h * 4) as usize]; // 全 0 = 全透明黑
    let img = DecodedImage::new(w, h, rgba).unwrap();
    assert!(extract(&img).is_empty(), "全透明不该产出颜色");
}

#[test]
fn semi_transparent_pixels_still_count() {
    // alpha=128 仍是可见颜色
    let (w, h) = (8u32, 8u32);
    let mut rgba = Vec::new();
    for _ in 0..(w * h) {
        rgba.extend_from_slice(&[200, 30, 30, 128]);
    }
    let img = DecodedImage::new(w, h, rgba).unwrap();
    let colors = extract(&img);
    assert_eq!(colors.len(), 1);
    assert_eq!(colors[0].hex, "#C81E1E");
}

#[test]
fn extraction_is_deterministic() {
    // 同图两次提取必须逐字段相同 —— 缓存与测试都依赖这一点
    let img = solid(32, 32, [10, 200, 140]);
    let a = extract(&img);
    let b = extract(&img);
    assert_eq!(a, b);
}

#[test]
fn at_most_eight_colors_are_returned() {
    // 造一张 12 色的图（横条纹）
    let (w, h) = (12u32, 12u32);
    let mut rgba = Vec::new();
    for y in 0..h {
        let c = [(y * 20) as u8, (255 - y * 20) as u8, (y * 10) as u8];
        for _ in 0..w {
            rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    let img = DecodedImage::new(w, h, rgba).unwrap();
    let colors = extract(&img);
    assert!(colors.len() <= MAX_PALETTE, "最多 {MAX_PALETTE} 个，实际 {}", colors.len());
    assert!(colors.len() > 1, "多色图应产出多个桶");
}

#[test]
fn hex_is_uppercase_six_digit() {
    let img = solid(8, 8, [1, 2, 3]);
    let c = &extract(&img)[0];
    assert_eq!(c.hex.len(), 7, "应为 #RRGGBB");
    assert!(c.hex.starts_with('#'));
    assert_eq!(c.hex, c.hex.to_uppercase(), "十六进制大写");
}

#[test]
fn lab_matches_color_module_conversion() {
    // 提取出的 Lab 必须与 `color::rgb_to_lab` 一致（两处不能分叉）
    let img = solid(8, 8, [255, 85, 0]);
    let c = &extract(&img)[0];
    let expected = rgb_to_lab(255, 85, 0);
    assert!((c.lab_l - expected.l).abs() < 1e-9);
    assert!((c.lab_a - expected.a).abs() < 1e-9);
    assert!((c.lab_b - expected.b).abs() < 1e-9);
}

#[test]
fn sample_limit_does_not_break_large_images() {
    // 大图走抽样路径：结果仍应给出正确的代表色
    let img = solid(400, 400, [100, 150, 200]); // 16 万像素 > SAMPLE_LIMIT
    let colors = extract(&img);
    assert_eq!(colors.len(), 1);
    assert_eq!(colors[0].hex, "#6496C8");
    assert!((colors[0].ratio - 1.0).abs() < 1e-9);
}

// ---------- 落库 ----------

fn open_db() -> (Db, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("p.db"), OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    (db, tmp)
}

fn add_asset(conn: &rusqlite::Connection) -> String {
    let root_id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms();
    conn.execute(
        "INSERT INTO library_roots
         (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
         VALUES (?1,'库','D:/lib',NULL,'indexed',0,?2,?2)",
        rusqlite::params![root_id, now],
    )
    .unwrap();

    let id = crate::db::ids::new_id();
    conn.execute(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash,
          natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
          rating, note, source_url, is_offline, is_trashed, mtime_ms,
          imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,'a.png','a.png','png',1,?3,8,8,1.0,'RGB',8,0,'','',0,0,0,?4,?4,'')",
        rusqlite::params![id, root_id, id, now],
    )
    .unwrap();
    id
}

#[test]
fn store_writes_rows_with_rank_order() {
    let (db, _t) = open_db();
    let id = add_asset(db.conn());

    let colors = extract(&solid(16, 16, [220, 38, 38]));
    let n = store(db.conn(), &id, &colors).unwrap();
    assert_eq!(n, 1);

    let (rank, hex, l): (i64, String, f64) = db
        .conn()
        .query_row(
            "SELECT rank, hex, lab_l FROM asset_colors WHERE asset_id = ?1",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(rank, 0, "rank 0 是最主色");
    assert_eq!(hex, "#DC2626");
    assert!(l > 0.0);
}

#[test]
fn store_is_idempotent() {
    let (db, _t) = open_db();
    let id = add_asset(db.conn());
    let colors = extract(&solid(16, 16, [220, 38, 38]));

    store(db.conn(), &id, &colors).unwrap();
    store(db.conn(), &id, &colors).unwrap();

    let n: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM asset_colors WHERE asset_id = ?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1, "重复写入不能翻倍");
}

#[test]
fn store_replaces_old_palette() {
    let (db, _t) = open_db();
    let id = add_asset(db.conn());

    store(db.conn(), &id, &extract(&solid(16, 16, [220, 38, 38]))).unwrap();
    store(db.conn(), &id, &extract(&solid(16, 16, [37, 99, 235]))).unwrap();

    let hex: String = db
        .conn()
        .query_row(
            "SELECT hex FROM asset_colors WHERE asset_id = ?1 AND rank = 0",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hex, "#2563EB", "旧色卡必须被清掉");
}

#[test]
fn stored_palette_is_searchable_by_color() {
    // ★ 端到端：提取 → 落库 → 检索能命中
    let (db, _t) = open_db();
    let red = add_asset(db.conn());
    let blue = add_asset(db.conn());

    store(db.conn(), &red, &extract(&solid(16, 16, [220, 38, 38]))).unwrap();
    store(db.conn(), &blue, &extract(&solid(16, 16, [37, 99, 235]))).unwrap();

    let ast = crate::search::SearchAst::parse_query("C=红").unwrap();
    let mut spec =
        crate::db::query_spec::build_spec_for_search(db.conn(), &crate::db::AssetQuery::default())
            .unwrap();
    crate::search::sql::apply(&mut spec, db.conn(), &ast).unwrap();
    let cards =
        crate::db::query_spec::run_query(db.conn(), &spec, &crate::db::AssetQuery::default())
            .unwrap();

    assert_eq!(cards.len(), 1, "只有红色素材应命中");
    assert_eq!(cards[0].id, red);
}

#[test]
fn empty_palette_clears_previous_rows() {
    // 换了张全透明的图 → 旧色卡必须被清掉（否则 C= 会命中不存在的颜色）
    let (db, _t) = open_db();
    let id = add_asset(db.conn());

    store(db.conn(), &id, &extract(&solid(16, 16, [220, 38, 38]))).unwrap();
    store(db.conn(), &id, &[]).unwrap();

    let n: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM asset_colors WHERE asset_id = ?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 0);
}
