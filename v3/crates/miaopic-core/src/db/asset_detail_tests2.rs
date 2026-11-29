//! 素材详情与元信息写入测试（第二部分：FTS 同步与辅助函数）。
//!
//! 从 `asset_detail_tests.rs` 拆出（红线 8）。
//! 第一部分定义的 `open_db` / `add_root` / `add_asset` 通过 `super::tests::*` 引入。

use super::tests::{add_asset, add_root, open_db};
use super::*;

#[test]
fn note_update_refreshes_fts() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "searchable");

    // 先插一条初始 FTS 行（模拟导入时的行为）
    db.conn()
        .execute(
            "INSERT INTO assets_fts (asset_id, file_name, note, tags_text)
             VALUES (?1, 'searchable', '', '')",
            [&id],
        )
        .unwrap();

    update_meta(
        db.conn_mut(),
        std::slice::from_ref(&id),
        &AssetMetaPatch {
            note: Some("赛博朋克风格".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // 新备注应能搜到。
    //
    // ## Step 1.4 起查询必须切词
    //
    // `assets_fts` 里存的是 **jieba 切好的 token 串**，不再是原文：
    // 「赛博朋克风格」→ `赛 博 朋克 风格`。因此 `MATCH '赛博朋克风格'`
    // 这种「整串未切词」的查询反而匹配不到 —— 索引里没有这个 token。
    //
    // 正确做法是与索引侧用同一个分词函数构造短语表达式
    // （`build_match_expr` 内部就是这么做的）。
    let expr = crate::search::fts::build_match_expr(&["赛博朋克风格".to_string()]).unwrap();
    let hit: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM assets_fts WHERE assets_fts MATCH ?1",
            [&expr],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hit, 1, "备注更新后 FTS 应立即可搜");

    // 不应有重复行
    let total: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM assets_fts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(total, 1, "重建 FTS 不能产生重复行");

    // 关键不变量：FTS 内容必须跟着 assets 表变，且分列存储（防止跨列短语误命中）。
    let indexed: String = db
        .conn()
        .query_row(
            "SELECT note FROM assets_fts WHERE asset_id = ?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        indexed.contains("赛 博 朋克"),
        "FTS note 列必须与备注同步（分词后），实际: {indexed:?}"
    );
}

#[test]
fn tag_add_refreshes_fts_tags_text() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "t");
    db.conn()
        .execute(
            "INSERT INTO assets_fts (asset_id, file_name, note, tags_text)
             VALUES (?1, 't', '', '')",
            [&id],
        )
        .unwrap();

    update_meta(
        db.conn_mut(),
        std::slice::from_ref(&id),
        &AssetMetaPatch {
            add_tags: vec!["景观".into()],
            ..Default::default()
        },
    )
    .unwrap();

    // tags_text 列写入分词后的标签文本
    let indexed: String = db
        .conn()
        .query_row("SELECT tags_text FROM assets_fts WHERE asset_id = ?1", [&id], |r| r.get(0))
        .unwrap();
    assert!(indexed.contains("景观"), "标签应进入 tags_text 索引列，实际: {indexed:?}");

    let expr = crate::search::fts::build_match_expr(&["景观".to_string()]).unwrap();
    let hit: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM assets_fts WHERE assets_fts MATCH ?1",
            [&expr],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hit, 1, "标签应能通过 FTS 搜到");
}

#[test]
fn multi_tag_is_indexed_together() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "m");
    db.conn()
        .execute(
            "INSERT INTO assets_fts (asset_id, file_name, note, tags_text)
             VALUES (?1, 'm', '', '')",
            [&id],
        )
        .unwrap();

    update_meta(
        db.conn_mut(),
        std::slice::from_ref(&id),
        &AssetMetaPatch {
            add_tags: vec!["卧室".into(), "暖色".into()],
            ..Default::default()
        },
    )
    .unwrap();

    let indexed: String = db
        .conn()
        .query_row("SELECT tags_text FROM assets_fts WHERE asset_id = ?1", [&id], |r| r.get(0))
        .unwrap();
    assert!(indexed.contains("卧室"), "实际: {indexed:?}");
    assert!(indexed.contains("暖色"), "实际: {indexed:?}");

    // 两个标签都应能被搜到（分别验证，避免一个成功掩盖另一个失败）
    for tag in ["卧室", "暖色"] {
        let expr = crate::search::fts::build_match_expr(&[tag.to_string()]).unwrap();
        let hit: i64 = db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM assets_fts WHERE assets_fts MATCH ?1",
                [&expr],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hit, 1, "标签 {tag:?} 应可检索");
    }
}

#[test]
fn update_meta_on_unknown_id_returns_zero() {
    let (mut db, _tmp) = open_db();
    let patch = AssetMetaPatch {
        rating: Some(2),
        ..Default::default()
    };
    let n = update_meta(db.conn_mut(), &["NOT_EXIST".to_string()], &patch).unwrap();
    assert_eq!(n, 0, "不存在的 ID 不报错，只更新 0 行");
}

#[test]
fn placeholders_builder_is_correct() {
    assert_eq!(build_in_placeholders(1, 2), "?2");
    assert_eq!(build_in_placeholders(3, 2), "?2,?3,?4");
    assert_eq!(build_in_placeholders(0, 1), "");
}

#[test]
fn patch_is_empty_detects_all_none() {
    assert!(AssetMetaPatch::default().is_empty());
    assert!(!AssetMetaPatch {
        rating: Some(0),
        ..Default::default()
    }
    .is_empty());
    assert!(!AssetMetaPatch {
        note: Some(String::new()),
        ..Default::default()
    }
    .is_empty());
    assert!(!AssetMetaPatch {
        add_tags: vec!["a".into()],
        ..Default::default()
    }
    .is_empty());
    assert!(!AssetMetaPatch {
        remove_tags: vec!["a".into()],
        ..Default::default()
    }
    .is_empty());
}

#[test]
fn rating_zero_is_allowed() {
    // 0 星是合法值（清空星标），不能被当成「没传」而拒绝
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "z");
    db.conn()
        .execute("UPDATE assets SET rating = 5 WHERE id = ?1", [&id])
        .unwrap();

    let n = update_meta(
        db.conn_mut(),
        std::slice::from_ref(&id),
        &AssetMetaPatch {
            rating: Some(0),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(n, 1);
    assert_eq!(asset_detail(db.conn(), &id).unwrap().unwrap().rating, 0);
}

#[test]
fn note_can_be_cleared_to_empty() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "n");
    db.conn()
        .execute("UPDATE assets SET note = '有内容' WHERE id = ?1", [&id])
        .unwrap();

    update_meta(
        db.conn_mut(),
        std::slice::from_ref(&id),
        &AssetMetaPatch {
            note: Some(String::new()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(asset_detail(db.conn(), &id).unwrap().unwrap().note, "");
}

// ===========================================================================
// 离线卷标记（Step 1.2 剩余）
// ===========================================================================

#[test]
fn asset_detail_offline_false_when_both_online() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "online");

    let d = asset_detail(db.conn(), &id).unwrap().expect("素材应存在");
    assert!(!d.is_offline, "在线素材的详情应报告在线");
}

#[test]
fn asset_detail_offline_true_when_root_offline() {
    // 根目录离线时，检查器也必须显示离线 —— 否则用户点开一张图
    // 看到的还是「正常」，只是永远加载不出来。
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "root-off");
    db.conn()
        .execute("UPDATE library_roots SET is_offline = 1 WHERE id = ?1", [&root])
        .unwrap();

    let d = asset_detail(db.conn(), &id).unwrap().unwrap();
    assert!(d.is_offline);
}

#[test]
fn asset_detail_offline_true_when_asset_offline() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "asset-off");
    db.conn()
        .execute("UPDATE assets SET is_offline = 1 WHERE id = ?1", [&id])
        .unwrap();

    let d = asset_detail(db.conn(), &id).unwrap().unwrap();
    assert!(d.is_offline);
}

#[test]
fn asset_detail_offline_flag_does_not_block_metadata() {
    // 关键不变量：离线只影响「文件能否读」，元数据必须完整可查。
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "meta-intact");

    db.conn()
        .execute(
            "UPDATE assets SET is_offline = 1, rating = 4, note = '离线备注' WHERE id = ?1",
            [&id],
        )
        .unwrap();

    let d = asset_detail(db.conn(), &id).unwrap().unwrap();
    assert!(d.is_offline);
    assert_eq!(d.rating, 4, "星标不得因离线丢失");
    assert_eq!(d.note, "离线备注", "备注不得因离线丢失");
    assert!(!d.file_name.is_empty(), "文件名应可读");
}