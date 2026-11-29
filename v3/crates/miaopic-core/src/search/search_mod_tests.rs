//! `search` 模块入口测试：作用域翻译、总数一致性、错误路径。
//!
//! 这些用例守的是**跨模块不变量**（作用域 → AssetQuery 的映射、
//! 列表与计数的一致性），单文件测试覆盖不到。

use super::*;
use crate::db::{AssetQuery, Db, OpenMode};

fn open_db() -> (Db, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("m.db"), OpenMode::ReadWrite).unwrap();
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

fn add_asset(conn: &rusqlite::Connection, root: &str, name: &str) -> String {
    let id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms();
    conn.execute(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash,
          natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
          rating, note, source_url, is_offline, is_trashed, mtime_ms,
          imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,'png',1024,?5,100,100,1.0,'RGB',8,0,'','',0,0,0,?6,?6,'')",
        rusqlite::params![id, root, format!("images/{name}.png"), format!("{name}.png"), id, now],
    )
    .unwrap();
    crate::db::fts::insert_row(conn, &id, &format!("{name}.png"), "", "").unwrap();
    id
}

fn put_in_folder(conn: &rusqlite::Connection, asset: &str, folder: &str) {
    conn.execute(
        "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1,?2,?3)",
        rusqlite::params![asset, folder, crate::db::migrate::now_ms()],
    )
    .unwrap();
}

#[test]
fn global_scope_ignores_current_folder() {
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    let f = crate::db::folders::create(db.conn(), None, "人像").unwrap();
    let inside = add_asset(db.conn(), &root, "inside");
    let outside = add_asset(db.conn(), &root, "outside");
    put_in_folder(db.conn(), &inside, &f.id);

    // `A/` 应查到全库
    let r = search(
        db.conn(),
        &SearchRequest {
            query_text: "A/png".into(),
            current_folder_id: Some(f.id.clone()),
            ..Default::default()
        },
    )
    .unwrap();

    let names: Vec<&str> = r.cards.iter().map(|c| c.file_name.as_str()).collect();
    assert!(names.contains(&"inside.png"));
    assert!(names.contains(&"outside.png"), "A/ 应忽略当前文件夹");
    assert_eq!(r.scope, Scope::Global);
    let _ = outside;
}

#[test]
fn default_scope_restricts_to_current_folder_tree() {
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    let f = crate::db::folders::create(db.conn(), None, "人像").unwrap();
    let inside = add_asset(db.conn(), &root, "inside");
    add_asset(db.conn(), &root, "outside");
    put_in_folder(db.conn(), &inside, &f.id);

    let r = search(
        db.conn(),
        &SearchRequest {
            query_text: "png".into(),
            current_folder_id: Some(f.id.clone()),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(r.cards.len(), 1, "无前缀应限定在当前文件夹");
    assert_eq!(r.cards[0].file_name, "inside.png");
    assert_eq!(r.scope, Scope::CurrentTree);
}

#[test]
fn layer_scope_excludes_descendants() {
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    let parent = crate::db::folders::create(db.conn(), None, "父").unwrap();
    let child = crate::db::folders::create(db.conn(), Some(&parent.id), "子").unwrap();

    let direct = add_asset(db.conn(), &root, "direct");
    let nested = add_asset(db.conn(), &root, "nested");
    put_in_folder(db.conn(), &direct, &parent.id);
    put_in_folder(db.conn(), &nested, &child.id);

    // 无前缀（含子孙）→ 两张
    let tree = search(
        db.conn(),
        &SearchRequest {
            query_text: "png".into(),
            current_folder_id: Some(parent.id.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(tree.cards.len(), 2, "默认作用域应含子孙");

    // `./`（仅当前层）→ 一张
    let layer = search(
        db.conn(),
        &SearchRequest {
            query_text: "./png".into(),
            current_folder_id: Some(parent.id.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(layer.cards.len(), 1, "./ 应排除子孙");
    assert_eq!(layer.cards[0].file_name, "direct.png");
    assert_eq!(layer.scope, Scope::CurrentOnly);
}

#[test]
fn board_scope_searches_assets_referenced_in_boards_and_board_text_fts() {
    let (mut db, _t) = open_db();
    let root = add_root(db.conn());
    let on_board = add_asset(db.conn(), &root, "poster_a");
    let _off_board = add_asset(db.conn(), &root, "poster_b");

    let board = crate::board::create_board(db.conn(), "配色板", None, None).unwrap();
    crate::board::commit_patch(
        db.conn_mut(),
        &board.id,
        &crate::board::BoardPatch {
            upserts: vec![
                crate::board::BoardNodeUpsert {
                    id: "n_img".into(),
                    node_type: Some(crate::board::BoardNodeType::Image),
                    asset_id: Some(Some(on_board.clone())),
                    ..Default::default()
                },
                crate::board::BoardNodeUpsert {
                    id: "n_note".into(),
                    node_type: Some(crate::board::BoardNodeType::Text),
                    props_json: Some(r#"{"text":"配色参考霓虹氛围"}"#.into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    )
    .unwrap();

    // `B/配色参考` 命中白板文字注释并定位该白板里的素材
    let r = search(
        db.conn(),
        &SearchRequest {
            query_text: "B/配色参考".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r.scope, Scope::Board);
    assert_eq!(r.total, 1);
    assert_eq!(r.cards[0].id, on_board);
}

#[test]
fn total_is_not_affected_by_limit() {
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    for i in 0..10 {
        add_asset(db.conn(), &root, &format!("img{i}"));
    }

    let r = search(
        db.conn(),
        &SearchRequest {
            query_text: "png".into(),
            limit: Some(3),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(r.cards.len(), 3, "limit 应限制返回的卡片数");
    assert_eq!(r.total, 10, "total 必须是满足条件的总数");
}

#[test]
fn count_channel_matches_list_total() {
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    add_asset(db.conn(), &root, "alpha");
    add_asset(db.conn(), &root, "beta");

    let r = search(
        db.conn(),
        &SearchRequest {
            query_text: "alpha".into(),
            ..Default::default()
        },
    )
    .unwrap();

    // 与 `search_count` 走同一条纯计数路径，因此必然相等
    let cnt = count(
        db.conn(),
        &SearchRequest {
            query_text: "alpha".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r.total, cnt);
    assert_eq!(cnt, 1);
}

#[test]
fn empty_query_returns_everything() {
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    add_asset(db.conn(), &root, "a");
    add_asset(db.conn(), &root, "b");

    let r = search(db.conn(), &SearchRequest::default()).unwrap();
    assert_eq!(r.cards.len(), 2, "空查询 = 无筛选");
}

#[test]
fn search_respects_trash_baseline() {
    // 回收站素材永不进搜索结果（与 query_assets 共用 where_clause 基线）
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    let a = add_asset(db.conn(), &root, "keep");
    let b = add_asset(db.conn(), &root, "trashed");
    db.conn()
        .execute("UPDATE assets SET is_trashed = 1 WHERE id = ?1", [&b])
        .unwrap();

    let r = search(db.conn(), &SearchRequest::default()).unwrap();
    assert_eq!(r.cards.len(), 1);
    assert_eq!(r.cards[0].id, a);
}

#[test]
fn issues_are_surfaced_but_not_fatal() {
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    add_asset(db.conn(), &root, "详情页");

    // 一个笔误 + 一个有效关键词：应出结果，同时报告 issue。
    // 注意关键词必须加引号 —— `详情页` 以 `详` 开头（非字段前缀）本身
    // 就是纯关键词，但这里想同时验证引号语义，故显式引用。
    let r = search(
        db.conn(),
        &SearchRequest {
            query_text: "W= \"详情页\"".into(),
            ..Default::default()
        },
    )
    .unwrap();

    assert!(!r.issues.is_empty(), "降级说明应回传给 UI");
    assert!(!r.cards.is_empty(), "有效部分仍应执行");
}

#[test]
fn pure_syntax_error_is_rejected() {
    let (db, _t) = open_db();
    let err = search(
        db.conn(),
        &SearchRequest {
            query_text: "W=".into(),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_QUERY_SYNTAX);
}

#[test]
fn parse_only_does_not_touch_db() {
    // 纯解析不应需要连接：这里直接验证它给出与 token 层一致的结果
    let ast = parse_only("A/W+2000 F=PSD").unwrap();
    assert_eq!(ast.parsed_scope(), Scope::Global);
    assert_eq!(ast.filters.len(), 2);
}

#[test]
fn search_ast_bypasses_reparsing() {
    // `smart_folders` 走这条路：AST 已存好，直接执行
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    add_asset(db.conn(), &root, "target");

    // 注意 `target` 以 `t` 开头，会被词法层当成 `T`（标签）字段并降级 ——
    // 要按关键词搜必须加引号（强制纯文本），这里正好顺带验证引号语义
    let ast = SearchAst::parse_query("\"target\"").unwrap();
    let r = search_ast(db.conn(), &ast, &SearchRequest::default()).unwrap();
    assert_eq!(r.cards.len(), 1);
}

#[test]
fn search_and_query_assets_agree_on_folder_semantics() {
    // 不变量：同一作用域下，search 与 query_assets 返回同一批素材
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    let f = crate::db::folders::create(db.conn(), None, "组").unwrap();
    let child = crate::db::folders::create(db.conn(), Some(&f.id), "子组").unwrap();
    let a = add_asset(db.conn(), &root, "a");
    let b = add_asset(db.conn(), &root, "b");
    put_in_folder(db.conn(), &a, &f.id);
    put_in_folder(db.conn(), &b, &child.id);

    let via_query = crate::db::query_assets(
        db.conn(),
        &AssetQuery {
            folder_id: Some(f.id.clone()),
            ..Default::default()
        },
    )
    .unwrap();

    // 空查询 + 同一文件夹：搜索结果应等价于 query_assets
    let via_search = search(
        db.conn(),
        &SearchRequest {
            query_text: String::new(),
            current_folder_id: Some(f.id.clone()),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(via_query.len(), via_search.cards.len());
    assert_eq!(via_query.len(), 2);
}
