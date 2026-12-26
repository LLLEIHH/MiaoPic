//! 白板 SQLite 存储、`board_text_fts`、原图删除降级、反向引用与 `.mboard` 导出测试。

use std::fs;

use rusqlite::params;

use super::*;
use crate::db::asset_ops::{remove_assets, AssetRemoveMode};
use crate::db::{Db, OpenMode};

fn open_db() -> (Db, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("m.db"), OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    (db, tmp)
}

fn seed_asset(conn: &rusqlite::Connection, root_dir: &std::path::Path, name: &str) -> String {
    let root_id = crate::db::ids::new_id();
    let asset_id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms();
    let img_path = root_dir.join(format!("{name}.png"));
    fs::write(&img_path, b"\x89PNG\r\n\x1a\nfake-png-payload").unwrap();

    conn.execute(
        "INSERT OR IGNORE INTO library_roots
         (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
         VALUES (?1, '测试库', ?2, NULL, 'indexed', 0, ?3, ?3)",
        params![root_id, root_dir.to_string_lossy().as_ref(), now],
    )
    .unwrap();

    conn.execute(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash,
          natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
          rating, note, source_url, is_offline, is_trashed, mtime_ms,
          imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,'png',24,?5,1600,800,2.0,'RGB',8,0,'','',0,0,0,?6,?6,'')",
        params![
            asset_id,
            root_id,
            format!("{name}.png"),
            format!("{name}.png"),
            format!("hash_{asset_id}"),
            now
        ],
    )
    .unwrap();
    crate::db::fts::insert_row(conn, &asset_id, &format!("{name}.png"), "", "").unwrap();
    asset_id
}

#[test]
fn board_crud_and_single_transaction_patch_round_trip() {
    let (mut db, tmp) = open_db();
    let asset_id = seed_asset(db.conn(), tmp.path(), "hero");

    let meta = create_board(db.conn(), "氛围参考板", None, Some(BoardBgStyle::Grid)).unwrap();
    assert_eq!(meta.name, "氛围参考板");
    assert_eq!(meta.bg_style, BoardBgStyle::Grid);

    // 同一个 patch 同时创建 Frame + 组内图片（测试父先于子排序不违反 FK）+ 文字注释 + 更新视口
    let patch = BoardPatch {
        viewport: Some(Viewport {
            x: -120.0,
            y: 45.0,
            zoom: 1.5,
        }),
        bg_style: Some(BoardBgStyle::Dots),
        upserts: vec![
            // 故意把子节点排在 Frame 前面，验证事务内父优先排序
            BoardNodeUpsert {
                id: "n_img".into(),
                parent_id: Some(Some("n_frame".into())),
                node_type: Some(BoardNodeType::Image),
                asset_id: Some(Some(asset_id.clone())),
                x: Some(24.0),
                y: Some(56.0),
                width: Some(320.0),
                height: Some(160.0),
                z_index: Some("a1".into()),
                ..Default::default()
            },
            BoardNodeUpsert {
                id: "n_frame".into(),
                node_type: Some(BoardNodeType::Frame),
                x: Some(120.0),
                y: Some(80.0),
                width: Some(600.0),
                height: Some(420.0),
                z_index: Some("a0".into()),
                props_json: Some(r##"{"title":"赛博朋克主视觉","color":"#242424"}"##.into()),
                ..Default::default()
            },
            BoardNodeUpsert {
                id: "n_text".into(),
                parent_id: Some(Some("n_frame".into())),
                node_type: Some(BoardNodeType::Text),
                x: Some(360.0),
                y: Some(56.0),
                width: Some(200.0),
                height: Some(120.0),
                z_index: Some("a2".into()),
                props_json: Some(r#"{"text":"冷暖对比强烈，霓虹灯氛围"}"#.into()),
                ..Default::default()
            },
        ],
        delete_ids: vec![],
    };
    commit_patch(db.conn_mut(), &meta.id, &patch).unwrap();

    let (loaded, nodes) = load_board(db.conn(), &meta.id).unwrap();
    assert_eq!(loaded.viewport.zoom, 1.5);
    assert_eq!(loaded.bg_style, BoardBgStyle::Dots);
    assert_eq!(nodes.len(), 3);
    assert_eq!(nodes[0].id, "n_frame");
    assert_eq!(nodes[1].id, "n_img");
    assert_eq!(nodes[1].parent_id.as_deref(), Some("n_frame"));
    assert_eq!(nodes[1].asset.as_ref().unwrap().natural_width, 1600);
    assert_eq!(nodes[2].id, "n_text");

    // 列表摘要应报告 node_count == 3
    let summaries = list_boards(db.conn(), None).unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].node_count, 3);

    // 仅部分更新 n_img 坐标 + 拖出小画板（parent_id = Some(None)）
    commit_patch(
        db.conn_mut(),
        &meta.id,
        &BoardPatch {
            upserts: vec![BoardNodeUpsert {
                id: "n_img".into(),
                parent_id: Some(None),
                x: Some(144.0),
                y: Some(136.0),
                ..Default::default()
            }],
            ..Default::default()
        },
    )
    .unwrap();
    let (_, after_move) = load_board(db.conn(), &meta.id).unwrap();
    let img = after_move.iter().find(|n| n.id == "n_img").unwrap();
    assert_eq!(img.parent_id, None);
    assert_eq!(img.x, 144.0);
    assert_eq!(img.width, 320.0, "未传字段必须保持原值");

    // 重命名与删除白板
    rename_board(db.conn(), &meta.id, "新名字").unwrap();
    assert_eq!(load_board(db.conn(), &meta.id).unwrap().0.name, "新名字");

    delete_board(db.conn_mut(), &meta.id).unwrap();
    assert!(list_boards(db.conn(), None).unwrap().is_empty());
}

#[test]
fn board_text_fts_supports_chinese_jieba_search_and_syncs_on_edit_and_delete() {
    let (mut db, _tmp) = open_db();
    let meta = create_board(db.conn(), "配色板", None, None).unwrap();

    commit_patch(
        db.conn_mut(),
        &meta.id,
        &BoardPatch {
            upserts: vec![
                BoardNodeUpsert {
                    id: "f1".into(),
                    node_type: Some(BoardNodeType::Frame),
                    props_json: Some(r#"{"title":"霓虹赛博朋克风格"}"#.into()),
                    ..Default::default()
                },
                BoardNodeUpsert {
                    id: "t1".into(),
                    node_type: Some(BoardNodeType::Text),
                    props_json: Some(r#"{"text":"高对比度光影构图参考"}"#.into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    )
    .unwrap();

    // 中文切词命中 Frame 标题
    let hits = search_board_text(db.conn(), "赛博朋克", None).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].node_id, "f1");
    assert_eq!(hits[0].content, "霓虹赛博朋克风格");

    // 命中文字注释
    let hits2 = search_board_text(db.conn(), "光影", None).unwrap();
    assert_eq!(hits2.len(), 1);
    assert_eq!(hits2[0].node_id, "t1");

    // 编辑注释后旧词不再命中，新词命中
    commit_patch(
        db.conn_mut(),
        &meta.id,
        &BoardPatch {
            upserts: vec![BoardNodeUpsert {
                id: "t1".into(),
                props_json: Some(r#"{"text":"极简留白排版"}"#.into()),
                ..Default::default()
            }],
            ..Default::default()
        },
    )
    .unwrap();
    assert!(search_board_text(db.conn(), "光影", None).unwrap().is_empty());
    assert_eq!(search_board_text(db.conn(), "留白", None).unwrap().len(), 1);

    // 删除节点后 FTS 同步清空
    commit_patch(
        db.conn_mut(),
        &meta.id,
        &BoardPatch {
            delete_ids: vec!["t1".into()],
            ..Default::default()
        },
    )
    .unwrap();
    assert!(search_board_text(db.conn(), "留白", None).unwrap().is_empty());
}

#[test]
fn deleting_asset_reports_referenced_boards_and_downgrades_node_to_placeholder() {
    let (mut db, tmp) = open_db();
    let asset_id = seed_asset(db.conn(), tmp.path(), "deleted_target");
    let meta = create_board(db.conn(), "设计参考", None, None).unwrap();

    commit_patch(
        db.conn_mut(),
        &meta.id,
        &BoardPatch {
            upserts: vec![BoardNodeUpsert {
                id: "img_node".into(),
                node_type: Some(BoardNodeType::Image),
                asset_id: Some(Some(asset_id.clone())),
                x: Some(88.0),
                y: Some(99.0),
                width: Some(240.0),
                height: Some(120.0),
                ..Default::default()
            }],
            ..Default::default()
        },
    )
    .unwrap();

    // 1. 删除素材时返回反向引用白板 ID
    let rm = remove_assets(
        db.conn_mut(),
        std::slice::from_ref(&asset_id),
        AssetRemoveMode::IndexOnly,
    )
    .unwrap();
    assert_eq!(rm.affected, 1);
    assert_eq!(rm.referenced_boards, vec![meta.id.clone()]);

    // 2. 白板节点必须保留原位，仅 asset_id 降级为 None（占位符）
    let (_, nodes) = load_board(db.conn(), &meta.id).unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].id, "img_node");
    assert_eq!(nodes[0].x, 88.0);
    assert_eq!(nodes[0].y, 99.0);
    assert_eq!(nodes[0].asset_id, None);
    assert_eq!(nodes[0].asset, None);
}

#[test]
fn export_mboard_writes_valid_zip_with_manifest_and_optional_originals() {
    let (mut db, tmp) = open_db();
    let asset_id = seed_asset(db.conn(), tmp.path(), "poster");
    let meta = create_board(db.conn(), "导出测试", None, None).unwrap();

    commit_patch(
        db.conn_mut(),
        &meta.id,
        &BoardPatch {
            upserts: vec![BoardNodeUpsert {
                id: "img1".into(),
                node_type: Some(BoardNodeType::Image),
                asset_id: Some(Some(asset_id.clone())),
                x: Some(10.0),
                y: Some(20.0),
                width: Some(300.0),
                height: Some(150.0),
                ..Default::default()
            }],
            ..Default::default()
        },
    )
    .unwrap();

    // 含原图导出
    let out_with = tmp.path().join("with_originals.mboard");
    let res = export_mboard(db.conn(), &meta.id, &out_with, true).unwrap();
    assert_eq!(res.node_count, 1);
    assert_eq!(res.bundled_assets, 1);
    assert!(res.missing_assets.is_empty());

    let bytes = fs::read(&out_with).unwrap();
    assert_eq!(&bytes[0..4], b"PK\x03\x04", "必须是标准 ZIP Local File Header");
    assert!(
        bytes.windows(10).any(|w| w == b"board.json"),
        "ZIP 中必须包含 board.json"
    );
    let expected_asset = format!("assets/{asset_id}.png");
    assert!(
        bytes
            .windows(expected_asset.len())
            .any(|w| w == expected_asset.as_bytes()),
        "勾选原图时 ZIP 中必须包含原图条目"
    );
    // 校验标准 IEEE CRC32（"123456789" 的已知标准值 0xCBF43926）
    assert_eq!(export::crc32_ieee(b"123456789"), 0xCBF4_3926);

    // 用 ZipReader 完整验证归档结构、CRC-32 与条目内容一致性
    let mut zr = crate::pack::zip_io::ZipReader::open(&out_with).unwrap();
    assert!(zr.contains("board.json"));
    assert!(zr.contains(&expected_asset));
    let manifest_raw = zr.read_entry_bytes("board.json", 1024 * 1024).unwrap();
    let manifest_json: serde_json::Value = serde_json::from_slice(&manifest_raw).unwrap();
    assert_eq!(manifest_json["board"]["name"], "导出测试");
    assert_eq!(manifest_json["nodes"][0]["bundled_path"], expected_asset);
    let mut extracted_img = Vec::new();
    zr.extract_entry_to_writer(&expected_asset, &mut extracted_img).unwrap();
    assert_eq!(extracted_img, fs::read(tmp.path().join("poster.png")).unwrap());

    // 不含原图导出
    let out_light = tmp.path().join("light.mboard");
    let res_light = export_mboard(db.conn(), &meta.id, &out_light, false).unwrap();
    assert_eq!(res_light.bundled_assets, 0);
    assert!(res_light.total_bytes < res.total_bytes);
    let zr_light = crate::pack::zip_io::ZipReader::open(&out_light).unwrap();
    assert!(zr_light.contains("board.json"));
    assert!(!zr_light.contains(&expected_asset));
}

#[test]
fn board_patch_geometry_only_skips_fts_rewrite_and_keeps_rowid_aligned() {
    let (mut db, tmp) = open_db();
    let asset_id = seed_asset(db.conn(), tmp.path(), "canvas_img");
    let meta = create_board(db.conn(), "性能板", None, None).unwrap();

    commit_patch(
        db.conn_mut(),
        &meta.id,
        &BoardPatch {
            upserts: vec![
                BoardNodeUpsert {
                    id: "img_plain".into(),
                    node_type: Some(BoardNodeType::Image),
                    asset_id: Some(Some(asset_id)),
                    ..Default::default()
                },
                BoardNodeUpsert {
                    id: "txt_note".into(),
                    node_type: Some(BoardNodeType::Text),
                    props_json: Some(r##"{"text":"工业极简参考","color":"#ffffff"}"##.into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    )
    .unwrap();

    // 无 caption 的普通图片不应写入 board_text_fts；文字节点应严格对齐 board_nodes.rowid
    let fts_count: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM board_text_fts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(fts_count, 1);

    let node_rowid: i64 = db
        .conn()
        .query_row(
            "SELECT rowid FROM board_nodes WHERE id = 'txt_note'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let fts_rowid: i64 = db
        .conn()
        .query_row(
            "SELECT rowid FROM board_text_fts WHERE node_id = 'txt_note'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(node_rowid, fts_rowid);

    // 用手动修改 content 做探针：纯几何拖拽与仅改样式 color 不得触发 FTS 重写
    db.conn()
        .execute(
            "UPDATE board_text_fts SET content = 'sentinel_unchanged' WHERE rowid = ?1",
            [node_rowid],
        )
        .unwrap();

    commit_patch(
        db.conn_mut(),
        &meta.id,
        &BoardPatch {
            upserts: vec![BoardNodeUpsert {
                id: "txt_note".into(),
                x: Some(320.0),
                y: Some(180.0),
                ..Default::default()
            }],
            ..Default::default()
        },
    )
    .unwrap();
    let after_drag: String = db
        .conn()
        .query_row(
            "SELECT content FROM board_text_fts WHERE rowid = ?1",
            [node_rowid],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(after_drag, "sentinel_unchanged", "纯拖拽移动不得重写 FTS");

    commit_patch(
        db.conn_mut(),
        &meta.id,
        &BoardPatch {
            upserts: vec![BoardNodeUpsert {
                id: "txt_note".into(),
                props_json: Some(r##"{"text":"工业极简参考","color":"#000000"}"##.into()),
                ..Default::default()
            }],
            ..Default::default()
        },
    )
    .unwrap();
    let after_style: String = db
        .conn()
        .query_row(
            "SELECT content FROM board_text_fts WHERE rowid = ?1",
            [node_rowid],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(after_style, "sentinel_unchanged", "文本内容未变化时改样式不得重写 FTS");

    // 真正修改文本内容时才同步 FTS
    commit_patch(
        db.conn_mut(),
        &meta.id,
        &BoardPatch {
            upserts: vec![BoardNodeUpsert {
                id: "txt_note".into(),
                props_json: Some(r##"{"text":"柔和自然光影","color":"#000000"}"##.into()),
                ..Default::default()
            }],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(search_board_text(db.conn(), "光影", None).unwrap().len(), 1);

    // 整板删除通过 board_nodes(board_id) 索引精准清空 board_text_fts
    delete_board(db.conn_mut(), &meta.id).unwrap();
    let remain: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM board_text_fts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(remain, 0);
}

#[test]
fn commit_patch_toposorts_deep_nested_frames_and_lifts_orphaned_children_on_frame_delete() {
    let (mut db, _tmp) = open_db();
    let meta = create_board(db.conn(), "嵌套画板测试", None, None).unwrap();

    // 1) 逆序传入 3 级嵌套 Frame + 叶子节点，验证 Kahn 拓扑排序严格先父后子落库
    commit_patch(
        db.conn_mut(),
        &meta.id,
        &BoardPatch {
            upserts: vec![
                BoardNodeUpsert {
                    id: "leaf".into(),
                    parent_id: Some(Some("f3".into())),
                    node_type: Some(BoardNodeType::Text),
                    x: Some(5.0),
                    y: Some(6.0),
                    ..Default::default()
                },
                BoardNodeUpsert {
                    id: "f3".into(),
                    parent_id: Some(Some("f2".into())),
                    node_type: Some(BoardNodeType::Frame),
                    x: Some(30.0),
                    y: Some(40.0),
                    ..Default::default()
                },
                BoardNodeUpsert {
                    id: "f2".into(),
                    parent_id: Some(Some("f1".into())),
                    node_type: Some(BoardNodeType::Frame),
                    x: Some(20.0),
                    y: Some(25.0),
                    ..Default::default()
                },
                BoardNodeUpsert {
                    id: "f1".into(),
                    parent_id: Some(None),
                    node_type: Some(BoardNodeType::Frame),
                    x: Some(100.0),
                    y: Some(200.0),
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    )
    .unwrap();

    // 2) 仅删除中间层 f3（不删 leaf 且不在 upserts 中重挂 leaf）：
    // leaf 原世界坐标为 (100+20+30+5, 200+25+40+6) = (155, 271)，删除 f3 后应提升到该世界坐标而非瞬移到 (5, 6)
    commit_patch(
        db.conn_mut(),
        &meta.id,
        &BoardPatch {
            delete_ids: vec!["f3".into()],
            ..Default::default()
        },
    )
    .unwrap();

    let (_, nodes) = load_board(db.conn(), &meta.id).unwrap();
    let leaf = nodes.iter().find(|n| n.id == "leaf").expect("leaf 必须存活");
    assert_eq!(leaf.parent_id, None);
    assert!((leaf.x - 155.0).abs() < 1e-6, "leaf.x 应提升至世界坐标 155，实际: {}", leaf.x);
    assert!((leaf.y - 271.0).abs() < 1e-6, "leaf.y 应提升至世界坐标 271，实际: {}", leaf.y);
}

#[test]
fn export_mboard_deduplicates_missing_assets() {
    let (mut db, tmp) = open_db();
    let asset_id = seed_asset(db.conn(), tmp.path(), "gone_img");
    // 删除磁盘文件模拟离线丢失
    fs::remove_file(tmp.path().join("gone_img.png")).unwrap();

    let meta = create_board(db.conn(), "缺图去重", None, None).unwrap();
    commit_patch(
        db.conn_mut(),
        &meta.id,
        &BoardPatch {
            upserts: vec![
                BoardNodeUpsert {
                    id: "n1".into(),
                    node_type: Some(BoardNodeType::Image),
                    asset_id: Some(Some(asset_id.clone())),
                    ..Default::default()
                },
                BoardNodeUpsert {
                    id: "n2".into(),
                    node_type: Some(BoardNodeType::Image),
                    asset_id: Some(Some(asset_id)),
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    )
    .unwrap();

    let out = tmp.path().join("dedup_missing.mboard");
    let res = export_mboard(db.conn(), &meta.id, &out, true).unwrap();
    assert_eq!(res.missing_assets, vec!["gone_img.png".to_string()]);
}

#[test]
fn board_fts_needs_rebuild_detects_empty_fts_with_text_or_frame_nodes() {
    let (mut db, tmp) = open_db();
    let asset_id = seed_asset(db.conn(), tmp.path(), "plain_img");
    let meta = create_board(db.conn(), "FTS 检测", None, None).unwrap();

    // 仅含无 caption 的普通图片节点且 FTS 为空：不需要重建
    commit_patch(
        db.conn_mut(),
        &meta.id,
        &BoardPatch {
            upserts: vec![BoardNodeUpsert {
                id: "img_only".into(),
                node_type: Some(BoardNodeType::Image),
                asset_id: Some(Some(asset_id)),
                ..Default::default()
            }],
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!fts::needs_rebuild(db.conn()).unwrap());

    // 加入文字与分组框节点后清空 FTS 模拟旧库/损坏表：needs_rebuild 必须返回 true
    commit_patch(
        db.conn_mut(),
        &meta.id,
        &BoardPatch {
            upserts: vec![
                BoardNodeUpsert {
                    id: "txt_1".into(),
                    node_type: Some(BoardNodeType::Text),
                    props_json: Some(r#"{"text":"赛博都市参考"}"#.into()),
                    ..Default::default()
                },
                BoardNodeUpsert {
                    id: "frm_1".into(),
                    node_type: Some(BoardNodeType::Frame),
                    props_json: Some(r#"{"title":"角色区"}"#.into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    )
    .unwrap();
    db.conn().execute("DELETE FROM board_text_fts", []).unwrap();
    assert!(
        fts::needs_rebuild(db.conn()).unwrap(),
        "FTS 表为空但存在 text/frame 节点时 needs_rebuild 必须返回 true"
    );

    let rebuilt = fts::rebuild_board_fts(db.conn()).unwrap();
    assert_eq!(rebuilt, 2);
    assert!(!fts::needs_rebuild(db.conn()).unwrap());
}

#[test]
fn commit_patch_degrades_stale_deleted_asset_id_to_none_without_fk_failure() {
    let (mut db, tmp) = open_db();
    let asset_id = seed_asset(db.conn(), tmp.path(), "ephemeral");
    let meta = create_board(db.conn(), "外键容错测试板", None, None).unwrap();

    commit_patch(
        db.conn_mut(),
        &meta.id,
        &BoardPatch {
            upserts: vec![BoardNodeUpsert {
                id: "n_img".into(),
                node_type: Some(BoardNodeType::Image),
                asset_id: Some(Some(asset_id.clone())),
                x: Some(10.0),
                y: Some(20.0),
                ..Default::default()
            }],
            ..Default::default()
        },
    )
    .unwrap();

    // 永久删除素材，模拟白板前端脏队列仍残留陈旧 asset_id 并发起更新 + 复制粘贴新建节点
    remove_assets(
        db.conn_mut(),
        std::slice::from_ref(&asset_id),
        AssetRemoveMode::Permanent,
    )
    .unwrap();

    commit_patch(
        db.conn_mut(),
        &meta.id,
        &BoardPatch {
            upserts: vec![
                BoardNodeUpsert {
                    id: "n_img".into(),
                    asset_id: Some(Some(asset_id.clone())),
                    x: Some(150.0),
                    y: Some(260.0),
                    ..Default::default()
                },
                BoardNodeUpsert {
                    id: "n_pasted_stale".into(),
                    node_type: Some(BoardNodeType::Image),
                    asset_id: Some(Some(asset_id)),
                    x: Some(300.0),
                    y: Some(400.0),
                    ..Default::default()
                },
                BoardNodeUpsert {
                    id: "n_txt_ok".into(),
                    node_type: Some(BoardNodeType::Text),
                    props_json: Some(r#"{"text":"同批次其他编辑不得丢失"}"#.into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    )
    .expect("引用已删 asset_id 的脏补丁应自动降级为占位节点，不得外键报错毒化批次");

    let (_, nodes) = load_board(db.conn(), &meta.id).unwrap();
    assert_eq!(nodes.len(), 3);
    let n1 = nodes.iter().find(|n| n.id == "n_img").unwrap();
    assert_eq!(n1.asset_id, None);
    assert_eq!((n1.x, n1.y), (150.0, 260.0));
    let n2 = nodes.iter().find(|n| n.id == "n_pasted_stale").unwrap();
    assert_eq!(n2.asset_id, None);
    assert!(nodes.iter().any(|n| n.id == "n_txt_ok"));
}
