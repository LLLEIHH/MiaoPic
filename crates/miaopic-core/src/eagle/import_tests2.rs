//! Eagle 落库层测试（第二部分：主色调、FTS、哈希、幂等）。
//!
//! 从 `import_tests.rs` 拆出（红线 8：单文件 ≤ 400 行）。
//! 复用第一部分定义的 `FakeLib` / `open_db` / `make_scan` / `palette`，
//! 避免重复 150 行构造代码。

use super::tests::{make_scan, open_db, palette, FakeLib};
use super::*;

#[test]
fn palettes_are_ranked_desc_by_ratio_and_capped_at_8() {
    let lib = FakeLib::new("palettes");
    let mut scan = make_scan(&lib);
    // 给第一个素材塞 11 个色（超过 schema 的 8 上限）
    scan.items[0].palettes = (0..11)
        .map(|i| palette((i * 10) as u8, 0, 0, f64::from(i)))
        .collect();
    let (mut db, _tmp) = open_db();
    let out = import_library(db.conn_mut(), &scan, &ImportOptions::new("x")).unwrap();

    assert_eq!(out.colors_created, 8, "schema 只允许 8 个 rank");

    let mut stmt = db
        .conn()
        .prepare("SELECT rank, ratio FROM asset_colors ORDER BY rank ASC")
        .unwrap();
    let rows: Vec<(i64, f64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();

    assert_eq!(rows.len(), 8);
    // rank 0 必须是占比最高的（原始 ratio=10 → 0.10）
    assert!((rows[0].1 - 0.10).abs() < 1e-9, "rank0 ratio={}", rows[0].1);
    // 占比必须单调不增
    for w in rows.windows(2) {
        assert!(w[0].1 >= w[1].1, "rank 顺序错误: {:?}", rows);
    }
    // rank 必须连续 0..7
    for (i, r) in rows.iter().enumerate() {
        assert_eq!(r.0, i as i64);
    }
}

#[test]
fn palette_ratio_percentage_is_converted_to_fraction() {
    let lib = FakeLib::new("ratio");
    let mut scan = make_scan(&lib);
    scan.items[0].palettes = vec![palette(1, 2, 3, 60.0)];
    let (mut db, _tmp) = open_db();
    import_library(db.conn_mut(), &scan, &ImportOptions::new("x")).unwrap();

    let ratio: f64 = db
        .conn()
        .query_row("SELECT ratio FROM asset_colors LIMIT 1", [], |r| r.get(0))
        .unwrap();
    assert!((ratio - 0.6).abs() < 1e-9, "60% 应存为 0.6，实际 {ratio}");
}

#[test]
fn palette_hex_and_lab_are_valid() {
    let lib = FakeLib::new("lab");
    let mut scan = make_scan(&lib);
    // 纯白 #FFFFFF → Lab ≈ (100, 0, 0)
    scan.items[0].palettes = vec![palette(255, 255, 255, 50.0)];
    let (mut db, _tmp) = open_db();
    import_library(db.conn_mut(), &scan, &ImportOptions::new("x")).unwrap();

    let (hex, l, a, b): (String, f64, f64, f64) = db
        .conn()
        .query_row(
            "SELECT hex, lab_l, lab_a, lab_b FROM asset_colors LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();

    assert_eq!(hex, "#FFFFFF");
    assert!((l - 100.0).abs() < 0.5, "白点 L 应接近 100，实际 {l}");
    assert!(a.abs() < 1.0, "白点 a 应接近 0，实际 {a}");
    assert!(b.abs() < 1.0, "白点 b 应接近 0，实际 {b}");
}

#[test]
fn black_and_red_lab_are_reasonable() {
    // 纯黑 → L=0
    let (l, _, _) = super::rgb_to_lab(0, 0, 0);
    assert!(l.abs() < 0.01, "纯黑 L={l}");
    // 纯红 #FF0000 → L≈53.24, a≈80.09, b≈67.20
    let (l, a, b) = super::rgb_to_lab(255, 0, 0);
    assert!((l - 53.24).abs() < 0.5, "红 L={l}");
    assert!((a - 80.09).abs() < 0.5, "红 a={a}");
    assert!((b - 67.20).abs() < 0.5, "红 b={b}");
}

#[test]
fn fts_row_is_written_for_full_text_search() {
    let lib = FakeLib::new("fts");
    let scan = make_scan(&lib);
    let (mut db, _tmp) = open_db();
    import_library(db.conn_mut(), &scan, &ImportOptions::new("x")).unwrap();

    let n: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM assets_fts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 2, "每个入库素材都要有 FTS 行");

    // 能真的搜到
    let hit: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM assets_fts WHERE assets_fts MATCH '卧室'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(hit >= 1, "FTS 应能搜到标签中的中文");
}

#[test]
fn missing_source_file_is_skipped_not_fatal() {
    let lib = FakeLib::new("missingfile");
    let scan = make_scan(&lib);
    // 删掉第一个素材的文件，模拟 Eagle 里已被外部删除
    std::fs::remove_file(&scan.items[0].file_path).unwrap();

    let (mut db, _tmp) = open_db();
    let out = import_library(db.conn_mut(), &scan, &ImportOptions::new("x")).unwrap();

    assert_eq!(out.assets_created, 1, "只应导入仍存在的那个");
    assert_eq!(out.assets_skipped_invalid, 1, "缺失文件要计入跳过");
}

#[test]
fn content_hash_differs_for_different_content() {
    let lib = FakeLib::new("hash");
    let scan = make_scan(&lib);
    let (mut db, _tmp) = open_db();
    import_library(db.conn_mut(), &scan, &ImportOptions::new("x")).unwrap();

    let hashes: Vec<String> = db
        .conn()
        .prepare("SELECT file_hash FROM assets ORDER BY rel_path")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();

    assert_eq!(hashes.len(), 2);
    assert_ne!(hashes[0], hashes[1], "不同内容必须不同哈希");
    for h in &hashes {
        assert_eq!(h.len(), 64, "BLAKE3 十六进制应为 64 字符，实际 {}", h.len());
    }
}

#[test]
fn duplicate_hash_does_not_block_insert() {
    // 两个文件内容相同 → 同哈希。索引模式下允许（不同路径就是不同素材），
    // 验证不会因 idx_assets_hash 的唯一性假设而失败。
    let lib = FakeLib::new("duphash");
    let scan = make_scan(&lib);
    std::fs::write(&scan.items[1].file_path, b"content-ID1").unwrap();
    let (mut db, _tmp) = open_db();
    let out = import_library(db.conn_mut(), &scan, &ImportOptions::new("x")).unwrap();
    assert_eq!(out.assets_created, 2);

    let n: i64 = db
        .conn()
        .query_row("SELECT COUNT(DISTINCT file_hash) FROM assets", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1, "两份内容应产生同一个哈希");
}

#[test]
fn import_is_idempotent_per_call_but_creates_new_root() {
    // 重复导入会建第二个 root —— 这是**刻意**的：用户可能同时导入
    // 多个 Eagle 库，每个应该是独立的 root。去重留给上层（按路径检查）。
    let lib = FakeLib::new("twice");
    let scan = make_scan(&lib);
    let (mut db, _tmp) = open_db();

    import_library(db.conn_mut(), &scan, &ImportOptions::new("第一次")).unwrap();
    import_library(db.conn_mut(), &scan, &ImportOptions::new("第二次")).unwrap();

    let roots = crate::db::roots::list(db.conn()).unwrap();
    assert_eq!(roots.len(), 2);
    let total: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0))
        .unwrap();
    assert_eq!(total, 4);
}

#[test]
fn skipped_invalid_count_reflects_scan_skips() {
    let lib = FakeLib::new("skips");
    let mut scan = make_scan(&lib);
    scan.skipped.push(crate::eagle::parse::EagleSkipped {
        id: "BAD1".into(),
        reason: "缺少 metadata.json".into(),
    });
    scan.skipped.push(crate::eagle::parse::EagleSkipped {
        id: "BAD2".into(),
        reason: "JSON 截断".into(),
    });

    let (mut db, _tmp) = open_db();
    let out = import_library(db.conn_mut(), &scan, &ImportOptions::new("x")).unwrap();
    assert_eq!(out.assets_skipped_invalid, 2);
}

#[test]
fn rel_path_of_handles_paths_outside_root() {
    // 防御：若传入的路径不在 root 下（不应发生），也要产出可用字符串而非 panic
    let r = super::rel_path_of(Path::new("D:/lib"), Path::new("E:/other/a.png"));
    assert!(!r.is_empty());
    assert!(!r.contains('\\'), "必须转成 POSIX 风格: {r}");
    // 绝对路径的盘符前缀不能出现在相对路径里
    assert!(!r.contains("E:"), "不应保留盘符: {r}");
}

#[test]
fn elapsed_ms_is_recorded() {
    let lib = FakeLib::new("timing");
    let scan = make_scan(&lib);
    let (mut db, _tmp) = open_db();
    let out = import_library(db.conn_mut(), &scan, &ImportOptions::new("x")).unwrap();
    // 只断言字段被填了（不断言具体耗时，那是环境相关的）
    assert!(out.elapsed_ms < 60_000, "耗时异常: {}", out.elapsed_ms);
}

#[test]
fn eagle_star_rating_and_prependable_fractional_folder_sort_order() {
    let lib = FakeLib::new("star-sort");
    let mut scan = make_scan(&lib);
    // 再追加两个同级根文件夹以验证严格升序与可前插分数索引
    scan.folders.push(crate::eagle::parse::EagleFolder {
        eagle_id: "C".into(),
        name: "场景".into(),
        parent: None,
        sort_index: 1,
        icon: None,
        icon_color: None,
    });
    scan.folders.push(crate::eagle::parse::EagleFolder {
        eagle_id: "D".into(),
        name: "概念".into(),
        parent: None,
        sort_index: 2,
        icon: None,
        icon_color: None,
    });

    // 同时验证 parse_item_metadata 解析 Eagle star 字段并钳制在 0..=5
    let parsed_star = crate::eagle::parse::parse_item_metadata(
        r#"{"id":"S1","name":"rated","ext":"png","star":5,"width":100,"height":100}"#,
        &lib.path().join("images/S1.info"),
        &["rated.png".to_string()],
    )
    .unwrap();
    assert_eq!(parsed_star.rating, 5);
    let parsed_clamped = crate::eagle::parse::parse_item_metadata(
        r#"{"id":"S2","name":"rated","ext":"png","star":9,"width":100,"height":100}"#,
        &lib.path().join("images/S2.info"),
        &["rated.png".to_string()],
    )
    .unwrap();
    assert_eq!(parsed_clamped.rating, 5);

    let (mut db, _tmp) = open_db();
    import_library(db.conn_mut(), &scan, &ImportOptions::new("星级测试库")).unwrap();

    let ratings: Vec<i64> = db
        .conn()
        .prepare("SELECT rating FROM assets ORDER BY file_name ASC")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(ratings, vec![4, 0], "Eagle star=4 必须正确写入 assets.rating");

    let root_folders = crate::db::folders::list_children(db.conn(), None).unwrap();
    assert_eq!(root_folders.len(), 3);
    let sorts: Vec<String> = root_folders.iter().map(|f| f.sort_order.clone()).collect();
    assert!(
        crate::db::fractional::is_strictly_sorted(&sorts),
        "Eagle 文件夹 sort_order 必须严格升序: {sorts:?}"
    );
    // 关键回归：此前 format!("{:010}", 0) 会产出 "0000000000"，导致无法在其之前插入新键或退化
    let before_first = crate::db::fractional::between(None, Some(&sorts[0])).unwrap();
    assert!(
        before_first < sorts[0],
        "首目录 sort_order {:?} 必须支持安全前插，生成键 {:?}",
        sorts[0],
        before_first
    );
    assert_ne!(sorts[0], "0000000000");
}

#[test]
fn eagle_fast_import_creates_folders_immediately_and_skips_full_hash() {
    use std::sync::Mutex;
    use crate::import::types::{ImportProgress, ProgressSink};

    let lib = FakeLib::new("fast-dir");
    lib.write(
        "metadata.json",
        r#"{"applicationVersion":"4.0.0","folders":[{"id":"EF1","name":"角色设定","children":[{"id":"EF2","name":"草图","children":[]}]}]}"#.as_bytes(),
    );
    let png = {
        let img = image::RgbImage::from_pixel(80, 40, image::Rgb([180, 60, 100]));
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    };
    for (eid, name, fid) in [("IT01", "alpha", "EF1"), ("IT02", "beta", "EF2")] {
        lib.write(&format!("images/{eid}.info/{name}.png"), &png);
        let meta = format!(
            r#"{{"id":"{eid}","name":"{name}","ext":"png","width":80,"height":40,"size":{},"folders":["{fid}"],"tags":["概念"],"star":4,"palettes":[{{"color":[180,60,100],"ratio":80}}]}}"#,
            png.len()
        );
        lib.write(&format!("images/{eid}.info/metadata.json"), meta.as_bytes());
    }

    let (db, tmp) = open_db();
    let db_path = tmp.path().join("test.db");
    drop(db);

    struct CollectSink(Mutex<Vec<ImportProgress>>);
    impl ProgressSink for CollectSink {
        fn emit(&self, p: &ImportProgress) {
            self.0.lock().unwrap().push(p.clone());
        }
    }
    let sink = CollectSink(Mutex::new(Vec::new()));

    let out = import_library_dir_fast_pooled(
        &db_path,
        lib.path(),
        &ImportOptions::new("极速Eagle库"),
        None,
        &sink,
        "t-eagle-fast",
    )
    .unwrap();
    assert_eq!(out.folders_created, 2);
    assert_eq!(out.assets_created, 2);
    assert_eq!(out.colors_created, 2);

    let events = sink.0.lock().unwrap();
    assert!(
        events.iter().any(|e| e.folders_ready && e.done == 0),
        "Eagle 极速导入应在扫描资产前先发出 folders_ready 进度事件"
    );

    crate::db::pool::with_ro(&db_path, |db| {
        let mut stmt = db.conn().prepare(
            "SELECT file_name, file_hash, natural_width, natural_height, rating FROM assets ORDER BY file_name ASC",
        )?;
        let rows: Vec<(String, String, i64, i64, i64)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(rows.len(), 2);
        for (name, hash, w, h, rating) in rows {
            assert!(hash.is_empty(), "{name} Eagle 极速导入应跳过全文件哈希");
            assert_eq!((w, h), (80, 40), "{name} 应信任 Eagle 元数据宽高");
            assert_eq!(rating, 4);
        }
        Ok(())
    })
    .unwrap();
    crate::db::pool::evict(&db_path);
}
