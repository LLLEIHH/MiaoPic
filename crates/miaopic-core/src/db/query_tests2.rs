//! 素材查询层测试（第二部分）。
//!
//! 从 `query_tests.rs` 拆出（红线 8：单文件 ≤ 400 行）。
//! 覆盖：多文件夹去重、孤儿统计、分页、字段映射、库信息。

use super::*;
use crate::db::{Db, OpenMode};

fn open_db() -> (Db, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join("q2.db");
    let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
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

#[allow(clippy::too_many_arguments)]
fn add_asset(
    conn: &rusqlite::Connection,
    root_id: &str,
    name: &str,
    hash: &str,
    w: i64,
    h: i64,
    folders: &[&str],
) -> String {
    let id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms();
    let ar = if w > 0 && h > 0 { w as f64 / h as f64 } else { 1.0 };
    conn.execute(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash,
          natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
          rating, note, source_url, is_offline, is_trashed, mtime_ms,
          imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,'png',1,?5,?6,?7,?8,'RGB',8,0,'','',0,0,0,?9,?9,'')",
        rusqlite::params![id, root_id, format!("images/{name}.png"), name, hash, w, h, ar, now],
    )
    .unwrap();
    for f in folders {
        conn.execute(
            "INSERT INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1,?2,?3)",
            rusqlite::params![id, f, now],
        )
        .unwrap();
    }
    id
}

#[test]
fn asset_in_multiple_folders_is_not_duplicated() {
    let (db, _tmp) = open_db();
    let root = crate::db::folders::create(db.conn(), None, "人像").unwrap();
    let child = crate::db::folders::create(db.conn(), Some(&root.id), "卧室").unwrap();
    let root_id = add_root(db.conn());
    // 同一素材同时属于父与子 —— 查父时必须只有 1 条（不是 2 条）
    add_asset(db.conn(), &root_id, "multi", "h1", 100, 100, &[&root.id, &child.id]);

    let out = query_assets(
        db.conn(),
        &AssetQuery {
            folder_id: Some(root.id.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(out.len(), 1, "GROUP BY 必须去重");

    let n = count_assets(
        db.conn(),
        &AssetQuery {
            folder_id: Some(root.id.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(n, 1, "计数也必须去重");
}

#[test]
fn orphan_assets_query_and_count() {
    let (db, _tmp) = open_db();
    let root = crate::db::folders::create(db.conn(), None, "A").unwrap();
    let root_id = add_root(db.conn());
    add_asset(db.conn(), &root_id, "in", "h1", 100, 100, &[&root.id]);
    add_asset(db.conn(), &root_id, "out1", "h2", 100, 100, &[]);
    add_asset(db.conn(), &root_id, "out2", "h3", 100, 100, &[]);

    let out = query_assets(
        db.conn(),
        &AssetQuery {
            only_orphans: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(out.len(), 2);
    for c in &out {
        assert!(c.file_name.starts_with("out"), "不应含已归类的: {}", c.file_name);
    }

    assert_eq!(
        count_assets(
            db.conn(),
            &AssetQuery {
                only_orphans: true,
                ..Default::default()
            }
        )
        .unwrap(),
        2
    );
}

#[test]
fn query_all_when_no_filter() {
    let (db, _tmp) = open_db();
    let root = crate::db::folders::create(db.conn(), None, "A").unwrap();
    let root_id = add_root(db.conn());
    add_asset(db.conn(), &root_id, "a", "h1", 100, 100, &[&root.id]);
    add_asset(db.conn(), &root_id, "b", "h2", 100, 100, &[]);

    assert_eq!(
        query_assets(db.conn(), &AssetQuery::default()).unwrap().len(),
        2
    );
    assert_eq!(count_assets(db.conn(), &AssetQuery::default()).unwrap(), 2);
}

#[test]
fn trashed_assets_are_excluded() {
    let (db, _tmp) = open_db();
    let root = crate::db::folders::create(db.conn(), None, "A").unwrap();
    let root_id = add_root(db.conn());
    let a = add_asset(db.conn(), &root_id, "a", "h1", 100, 100, &[&root.id]);
    db.conn()
        .execute("UPDATE assets SET is_trashed = 1 WHERE id = ?1", [&a])
        .unwrap();

    assert!(query_assets(db.conn(), &AssetQuery::default())
        .unwrap()
        .is_empty());
    assert_eq!(count_assets(db.conn(), &AssetQuery::default()).unwrap(), 0);
    // 文件夹树里的计数也不应含已删除的
    let tree = folder_tree(db.conn()).unwrap();
    assert_eq!(tree[0].asset_count, 0);
}

#[test]
fn abs_path_is_posix_joined_from_root_and_rel() {
    let (db, _tmp) = open_db();
    let root_id = add_root(db.conn());
    add_asset(db.conn(), &root_id, "x", "h1", 100, 100, &[]);

    let out = query_assets(db.conn(), &AssetQuery::default()).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].abs_path, "D:/lib/images/x.png");
    assert!(!out[0].abs_path.contains('\\'));
}

#[test]
fn abs_path_handles_trailing_slash_in_root() {
    let (db, _tmp) = open_db();
    let id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms();
    // root_path 带尾斜杠（用户手输可能如此）
    db.conn()
        .execute(
            "INSERT INTO library_roots
             (id,name,root_path,volume_id,mode,is_offline,created_at,updated_at)
             VALUES (?1,'x','D:/lib/',NULL,'indexed',0,?2,?2)",
            rusqlite::params![id, now],
        )
        .unwrap();
    add_asset(db.conn(), &id, "y", "h1", 100, 100, &[]);

    let out = query_assets(db.conn(), &AssetQuery::default()).unwrap();
    // 不能出现 D:/lib//images/y.png 这种双斜杠
    assert_eq!(out[0].abs_path, "D:/lib/images/y.png");
}

#[test]
fn pagination_is_stable_and_has_no_gaps() {
    let (db, _tmp) = open_db();
    let root_id = add_root(db.conn());
    for i in 0..25 {
        add_asset(
            db.conn(),
            &root_id,
            &format!("f{i:02}"),
            &format!("h{i:02}"),
            100,
            100,
            &[],
        );
    }

    let mut seen: Vec<String> = Vec::new();
    let mut offset = 0;
    loop {
        let page = query_assets(
            db.conn(),
            &AssetQuery {
                limit: Some(7),
                offset: Some(offset),
                ..Default::default()
            },
        )
        .unwrap();
        if page.is_empty() {
            break;
        }
        seen.extend(page.into_iter().map(|c| c.id));
        offset += 7;
    }

    assert_eq!(seen.len(), 25, "分页不能漏也不能重复");
    let unique: std::collections::HashSet<&String> = seen.iter().collect();
    assert_eq!(unique.len(), 25);
}

#[test]
fn limit_is_clamped_to_sane_range() {
    let (db, _tmp) = open_db();
    let root_id = add_root(db.conn());
    add_asset(db.conn(), &root_id, "a", "h1", 100, 100, &[]);

    // limit=0 会被 clamp 到 1，不应返回空
    let out = query_assets(
        db.conn(),
        &AssetQuery {
            limit: Some(0),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(out.len(), 1);

    // 负数 offset 会被 clamp 到 0
    let out = query_assets(
        db.conn(),
        &AssetQuery {
            offset: Some(-5),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(out.len(), 1);
}

#[test]
fn asset_fields_are_flattened_correctly() {
    let (db, _tmp) = open_db();
    let root_id = add_root(db.conn());
    let id = add_asset(db.conn(), &root_id, "photo", "abc123", 800, 600, &[]);
    db.conn()
        .execute(
            "UPDATE assets SET rating = 4, note = '好看的图', source_url = 'https://x.com'
             WHERE id = ?1",
            [&id],
        )
        .unwrap();

    let out = query_assets(db.conn(), &AssetQuery::default()).unwrap();
    let c = &out[0];
    assert_eq!(c.file_name, "photo");
    assert_eq!(c.ext, "png");
    assert_eq!(c.file_hash, "abc123");
    assert_eq!((c.natural_width, c.natural_height), (800, 600));
    assert!((c.aspect_ratio - 800.0 / 600.0).abs() < 1e-9);
    assert_eq!(c.rating, 4);
    assert_eq!(c.note, "好看的图");
    assert_eq!(c.source_url, "https://x.com");
}

#[test]
fn library_info_reports_first_root_and_count() {
    let (db, _tmp) = open_db();
    let root_id = add_root(db.conn());
    add_asset(db.conn(), &root_id, "a", "h1", 100, 100, &[]);
    add_asset(db.conn(), &root_id, "b", "h2", 100, 100, &[]);

    let info = library_info(db.conn()).unwrap().expect("应有库信息");
    assert_eq!(info.name, "测试库");
    assert_eq!(info.root_path, "D:/lib");
    assert_eq!(info.mode, "indexed");
    assert_eq!(info.asset_count, 2);
}

#[test]
fn library_info_is_none_when_no_root() {
    let (db, _tmp) = open_db();
    assert!(library_info(db.conn()).unwrap().is_none());
}

// ===========================================================================
// 离线卷标记（Step 1.2 剩余）
// ===========================================================================

#[test]
fn asset_card_offline_flag_reflects_asset_marker() {
    let (db, _tmp) = open_db();
    let root_id = add_root(db.conn());
    let id = add_asset(db.conn(), &root_id, "off", "hoff", 10, 10, &[]);

    // 初始在线
    let cards = query_assets(db.conn(), &AssetQuery::default()).unwrap();
    assert_eq!(cards.len(), 1);
    assert!(!cards[0].is_offline);

    // 标记素材离线
    db.conn()
        .execute("UPDATE assets SET is_offline = 1 WHERE id = ?1", [&id])
        .unwrap();

    let cards = query_assets(db.conn(), &AssetQuery::default()).unwrap();
    assert!(cards[0].is_offline, "素材级离线标记应透传到卡片");
}

#[test]
fn asset_card_offline_flag_reflects_root_marker() {
    // 根目录离线时，即使素材自身标记为 0，卡片也必须报告离线 ——
    // 否则前端会在离线的卷上继续发缩略图请求。
    let (db, _tmp) = open_db();
    let root_id = add_root(db.conn());
    add_asset(db.conn(), &root_id, "a", "h", 10, 10, &[]);

    db.conn()
        .execute("UPDATE library_roots SET is_offline = 1 WHERE id = ?1", [&root_id])
        .unwrap();

    let cards = query_assets(db.conn(), &AssetQuery::default()).unwrap();
    assert!(cards[0].is_offline, "根目录离线应让所有素材报告离线");
}

#[test]
fn offline_flag_present_in_all_query_shapes() {
    // 三个查询分支（全库 / 按文件夹 / 孤儿）都要带上 is_offline。
    // 少写一个分支会让那条路径静默失去离线保护。
    let (db, _tmp) = open_db();
    let folder = crate::db::folders::create(db.conn(), None, "人像").unwrap();
    let root_id = add_root(db.conn());
    add_asset(db.conn(), &root_id, "in-folder", "h1", 10, 10, &[&folder.id]);
    add_asset(db.conn(), &root_id, "orphan", "h2", 10, 10, &[]);

    db.conn()
        .execute("UPDATE assets SET is_offline = 1", [])
        .unwrap();

    let all = query_assets(db.conn(), &AssetQuery::default()).unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|c| c.is_offline), "全库分支");

    let in_folder = query_assets(
        db.conn(),
        &AssetQuery {
            folder_id: Some(folder.id.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(in_folder.len(), 1);
    assert!(in_folder[0].is_offline, "按文件夹分支");

    let orphans = query_assets(
        db.conn(),
        &AssetQuery {
            only_orphans: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(orphans.len(), 1);
    assert!(orphans[0].is_offline, "孤儿分支");
}

#[test]
fn random_sort_is_globally_consistent_across_pages_and_truly_shuffled() {
    let (db, _tmp) = open_db();
    let root_id = add_root(db.conn());
    for i in 0..60i64 {
        let id = format!("asset_{i:03}");
        db.conn()
            .execute(
                "INSERT INTO assets
                 (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                  natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                  rating, note, source_url, is_offline, is_trashed, mtime_ms,
                  imported_at, updated_at, hlc_ts)
                 VALUES (?1,?2,?3,?4,'png',1,?5,100,100,1.0,'RGB',8,0,'','',0,0,0,?6,?6,'')",
                rusqlite::params![
                    id,
                    root_id,
                    format!("images/{i:03}.png"),
                    format!("img_{i:03}.png"),
                    format!("h_{i:03}"),
                    1_000 + i
                ],
            )
            .unwrap();
    }

    let seed = 2026_1207u64;
    let full = query_assets(
        db.conn(),
        &AssetQuery {
            sort_field: SortField::Random,
            random_seed: seed,
            limit: Some(60),
            offset: Some(0),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(full.len(), 60);

    // 按每页 10 条翻完 6 页：拼接后必须与全量顺序逐项一致，且零重复零遗漏
    let mut paged = Vec::new();
    for page in 0..6 {
        let slice = query_assets(
            db.conn(),
            &AssetQuery {
                sort_field: SortField::Random,
                random_seed: seed,
                limit: Some(10),
                offset: Some(page * 10),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(slice.len(), 10);
        paged.extend(slice.into_iter().map(|c| c.id));
    }
    let full_ids: Vec<String> = full.iter().map(|c| c.id.clone()).collect();
    assert_eq!(paged, full_ids, "Random 排序跨分页必须全局严格一致");

    // 首页 10 条不能局限于最新的 10 条（asset_050..asset_059）—— 证明已彻底修复旧版页内局部洗牌缺陷
    let top10_newest: std::collections::HashSet<String> =
        (50..60).map(|i| format!("asset_{i:03}")).collect();
    let page0_all_in_newest = paged[..10].iter().all(|id| top10_newest.contains(id));
    assert!(
        !page0_all_in_newest,
        "首页应从全库全局随机抽取，而非仅在最新 10 条内洗牌: {:?}",
        &paged[..10]
    );

    // 不同种子应产生不同排列
    let other_seed = query_assets(
        db.conn(),
        &AssetQuery {
            sort_field: SortField::Random,
            random_seed: seed + 1,
            limit: Some(60),
            offset: Some(0),
            ..Default::default()
        },
    )
    .unwrap();
    let other_ids: Vec<String> = other_seed.iter().map(|c| c.id.clone()).collect();
    assert_ne!(full_ids, other_ids, "不同 random_seed 应产生不同随机顺序");
}

#[test]
fn ext_filter_and_tag_filters_use_indexes() {
    let (db, _tmp) = open_db();
    let root_id = add_root(db.conn());
    let t1 = crate::db::tags::find_or_create(db.conn(), "人像").unwrap();
    let t2 = crate::db::tags::find_or_create(db.conn(), "夜景").unwrap();
    for i in 0..30 {
        let id = add_asset(
            db.conn(),
            &root_id,
            &format!("x{i}"),
            &format!("hx{i}"),
            100,
            100,
            &[],
        );
        if i % 3 == 0 {
            db.conn()
                .execute(
                    "INSERT INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1,?2,1)",
                    rusqlite::params![id, t1],
                )
                .unwrap();
        }
        if i % 6 == 0 {
            db.conn()
                .execute(
                    "INSERT INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1,?2,1)",
                    rusqlite::params![id, t2],
                )
                .unwrap();
        }
    }

    // 验证扩展名过滤（去掉 LOWER(a.ext) 后）查询计划命中 idx_assets_ext
    let plan_ext: String = db
        .conn()
        .query_row(
            "EXPLAIN QUERY PLAN SELECT a.id FROM assets a WHERE a.is_trashed = 0 AND a.ext IN ('png')",
            [],
            |r| r.get(3),
        )
        .unwrap();
    assert!(
        plan_ext.contains("idx_assets_ext"),
        "扩展名筛选应命中 idx_assets_ext，实际计划: {plan_ext}"
    );

    // 验证 OR / AND（含重复 tag_id 输入）均返回精确结果
    let or_res = query_assets(
        db.conn(),
        &AssetQuery {
            tag_ids: vec![t1.clone(), t2.clone()],
            tag_mode: TagMatchMode::Or,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(or_res.len(), 10);

    let and_res = query_assets(
        db.conn(),
        &AssetQuery {
            tag_ids: vec![t1.clone(), t2.clone(), t1.clone()],
            tag_mode: TagMatchMode::And,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(and_res.len(), 5);
}

#[test]
fn query_assets_by_ids_filtered_respects_only_trashed_and_preserves_order() {
    let (db, _tmp) = open_db();
    let root_id = add_root(db.conn());
    let live1 = add_asset(db.conn(), &root_id, "live1", "hl1", 100, 100, &[]);
    let trash1 = add_asset(db.conn(), &root_id, "trash1", "ht1", 100, 100, &[]);
    let trash2 = add_asset(db.conn(), &root_id, "trash2", "ht2", 100, 100, &[]);
    db.conn()
        .execute(
            "UPDATE assets SET is_trashed = 1, trashed_at = 1234 WHERE id IN (?1, ?2)",
            rusqlite::params![trash1, trash2],
        )
        .unwrap();

    let req_ids = vec![trash2.clone(), live1.clone(), trash1.clone()];

    let live_only = query_assets_by_ids(db.conn(), &req_ids).unwrap();
    assert_eq!(live_only.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec![live1.as_str()]);

    let trashed_only = query_assets_by_ids_filtered(db.conn(), &req_ids, true).unwrap();
    assert_eq!(
        trashed_only.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
        vec![trash2.as_str(), trash1.as_str()]
    );
}
