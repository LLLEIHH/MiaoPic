//! `smart_folders` 测试：CRUD、AST 持久化、回退解析。

use super::*;
use crate::db::{Db, OpenMode};

fn open_db() -> (Db, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("sf.db"), OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    (db, tmp)
}

#[test]
fn create_persists_text_and_ast() {
    let (db, _t) = open_db();
    let f = create(db.conn(), "最近的 PSD", "D-7d F=PSD").unwrap();

    assert_eq!(f.name, "最近的 PSD");
    assert_eq!(f.query_text, "D-7d F=PSD");
    assert!(!f.ast_json.is_empty(), "必须同时存 AST");
    assert!(f.ast_json.contains("\"field\":\"F\""), "实际: {}", f.ast_json);
    assert!(f.created_at > 0);
}

#[test]
fn create_rejects_empty_name() {
    let (db, _t) = open_db();
    let err = create(db.conn(), "   ", "F=PNG").unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);
}

#[test]
fn create_rejects_unparseable_query() {
    // 存下一个永远返回空的视图没有意义 —— 保存时就拒绝
    let (db, _t) = open_db();
    let err = create(db.conn(), "坏查询", "W=").unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_QUERY_SYNTAX);
}

#[test]
fn create_allows_empty_query() {
    // 空查询 = 「全部素材」，是个合法视图（用户可先存个占位再编辑）
    let (db, _t) = open_db();
    let f = create(db.conn(), "全部", "").unwrap();
    let ast = resolvable_ast(&f).unwrap();
    assert!(ast.is_empty());
}

#[test]
fn list_is_ordered_by_sort_order() {
    let (db, _t) = open_db();
    for name in ["第一", "第二", "第三"] {
        create(db.conn(), name, "F=PNG").unwrap();
    }

    let all = list(db.conn()).unwrap();
    let names: Vec<&str> = all.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, vec!["第一", "第二", "第三"]);
}

#[test]
fn list_is_empty_on_fresh_db() {
    let (db, _t) = open_db();
    assert!(list(db.conn()).unwrap().is_empty());
}

#[test]
fn get_returns_none_for_missing() {
    let (db, _t) = open_db();
    assert!(get(db.conn(), "NOPE").unwrap().is_none());
}

#[test]
fn rename_changes_name_only() {
    let (db, _t) = open_db();
    let f = create(db.conn(), "旧名", "F=PNG").unwrap();

    rename(db.conn(), &f.id, "新名").unwrap();
    let after = get(db.conn(), &f.id).unwrap().unwrap();

    assert_eq!(after.name, "新名");
    assert_eq!(after.query_text, f.query_text, "重命名不应改查询");
    assert_eq!(after.ast_json, f.ast_json);
}

#[test]
fn rename_rejects_empty_name() {
    let (db, _t) = open_db();
    let f = create(db.conn(), "名", "F=PNG").unwrap();
    let err = rename(db.conn(), &f.id, "  ").unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);
}

#[test]
fn rename_missing_folder_errors() {
    let (db, _t) = open_db();
    let err = rename(db.conn(), "NOPE", "名").unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_ASSET_NOT_FOUND);
}

#[test]
fn update_query_reparses_ast() {
    let (db, _t) = open_db();
    let f = create(db.conn(), "视图", "F=PNG").unwrap();

    update_query(db.conn(), &f.id, "W+2000").unwrap();
    let after = get(db.conn(), &f.id).unwrap().unwrap();

    assert_eq!(after.query_text, "W+2000");
    assert!(after.ast_json.contains("\"field\":\"W\""), "AST 必须跟着更新");
    assert!(!after.ast_json.contains("\"field\":\"F\""));
}

#[test]
fn update_query_rejects_bad_syntax() {
    let (db, _t) = open_db();
    let f = create(db.conn(), "视图", "F=PNG").unwrap();
    let err = update_query(db.conn(), &f.id, "T=").unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_QUERY_SYNTAX);

    // 失败时不能改动原记录
    let after = get(db.conn(), &f.id).unwrap().unwrap();
    assert_eq!(after.query_text, "F=PNG");
}

#[test]
fn delete_removes_record() {
    let (db, _t) = open_db();
    let f = create(db.conn(), "删我", "F=PNG").unwrap();
    delete(db.conn(), &f.id).unwrap();
    assert!(get(db.conn(), &f.id).unwrap().is_none());
}

#[test]
fn delete_missing_errors() {
    let (db, _t) = open_db();
    let err = delete(db.conn(), "NOPE").unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_ASSET_NOT_FOUND);
}

#[test]
fn resolvable_ast_uses_stored_json() {
    let (db, _t) = open_db();
    let f = create(db.conn(), "视图", "A/W+2000").unwrap();
    let ast = resolvable_ast(&f).unwrap();
    assert_eq!(ast.parsed_scope(), crate::search::Scope::Global);
    assert_eq!(ast.filters.len(), 1);
}

#[test]
fn resolvable_ast_falls_back_to_query_text() {
    // 模拟「AST 格式过期」：json 坏了但 query_text 还在
    let (db, _t) = open_db();
    let f = create(db.conn(), "视图", "A/W+2000").unwrap();
    let broken = SmartFolder {
        ast_json: "{不是合法 json".to_string(),
        ..f
    };

    let ast = resolvable_ast(&broken).expect("应回退到 query_text 重新解析");
    assert_eq!(ast.parsed_scope(), crate::search::Scope::Global);
    assert_eq!(ast.filters.len(), 1);
}

#[test]
fn same_query_can_be_saved_under_multiple_names() {
    // 「最近的 PSD」与「本周待处理」可能用同一串条件 —— 不该去重
    let (db, _t) = open_db();
    create(db.conn(), "视角 A", "D-7d").unwrap();
    create(db.conn(), "视角 B", "D-7d").unwrap();
    assert_eq!(list(db.conn()).unwrap().len(), 2);
}

#[test]
fn query_text_with_unicode_survives_round_trip() {
    let (db, _t) = open_db();
    let f = create(db.conn(), "赛博朋克", "T=赛博朋克 F=PNG").unwrap();
    let after = get(db.conn(), &f.id).unwrap().unwrap();
    assert_eq!(after.query_text, "T=赛博朋克 F=PNG");
    assert_eq!(after.name, "赛博朋克");
}

#[test]
fn create_rejects_unexecutable_queries() {
    let (db, _t) = open_db();
    for bad in ["W=abc", "C=乱写颜色", "C+红"] {
        let err = create(db.conn(), "坏视图", bad).unwrap_err();
        assert_eq!(err.code(), crate::error::ERR_QUERY_SYNTAX, "应拒绝保存 {bad}");
    }
    // Step 1.6 起 B/ 白板作用域已开放，可保存为智能文件夹
    let board_sf = create(db.conn(), "白板视图", "B/白板").unwrap();
    assert_eq!(board_sf.query_text, "B/白板");
}
