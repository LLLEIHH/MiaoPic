//! `db/stacks.rs` 单元测试：建叠、封面切换、衍生血缘自动入叠、画廊叠放折叠/平铺切换、解散与成员清理。

use crate::db::lineage;
use crate::db::migrate::migrate;
use crate::db::query::{self, AssetQuery};
use crate::db::roots::{self, NewLibraryRoot, RootMode};
use crate::db::{Db, OpenMode};

use super::*;

fn setup_db_with_assets(count: usize) -> (tempfile::TempDir, Db, Vec<String>) {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("stacks.db"), OpenMode::ReadWrite).unwrap();
    migrate(db.conn_mut()).unwrap();
    let root = roots::create(
        db.conn(),
        NewLibraryRoot {
            name: "main",
            root_path: "D:/test",
            volume_id: None,
            mode: RootMode::Managed,
        },
    )
    .unwrap();
    let mut ids = Vec::new();
    for i in 1..=count {
        let id = format!("a{i}");
        db.conn()
            .execute(
                "INSERT INTO assets
                 (id,root_id,rel_path,file_name,ext,file_size,file_hash,natural_width,natural_height,
                  aspect_ratio,color_mode,bit_depth,rating,note,source_url,is_offline,is_trashed,
                  mtime_ms,imported_at,updated_at,hlc_ts)
                 VALUES (?1,?2,?3,?4,'png',100,?5,512,512,1.0,'RGB',8,0,'','',0,0,?6,?6,?6,'')",
                params![id, root.id, format!("{i}.png"), format!("{i}.png"), format!("h{i}"), i as i64],
            )
            .unwrap();
        ids.push(id);
    }
    (tmp, db, ids)
}

#[test]
fn create_collapse_expand_and_switch_cover() {
    let (_tmp, db, ids) = setup_db_with_assets(4);

    let stack = create_stack(
        db.conn(),
        StackKind::Manual,
        "角色草图叠",
        &[ids[0].clone(), ids[1].clone(), ids[2].clone()],
        Some(&ids[1]),
    )
    .unwrap();
    assert_eq!(stack.item_count, 3);
    assert_eq!(stack.cover_asset_id.as_deref(), Some("a2"));

    // 平铺模式：返回全部 4 张
    let flat = query::query_assets(db.conn(), &AssetQuery { collapse_stacks: false, ..Default::default() }).unwrap();
    assert_eq!(flat.len(), 4);

    // 折叠模式：仅返回封面 a2 + 独立素材 a4（共 2 张）
    let collapsed = query::query_assets(db.conn(), &AssetQuery { collapse_stacks: true, ..Default::default() }).unwrap();
    assert_eq!(collapsed.len(), 2);
    let collapsed_ids: Vec<&str> = collapsed.iter().map(|c| c.id.as_str()).collect();
    assert!(collapsed_ids.contains(&"a2"));
    assert!(collapsed_ids.contains(&"a4"));
    let cover_card = collapsed.iter().find(|c| c.id == "a2").unwrap();
    assert_eq!(cover_card.stack_id.as_deref(), Some(stack.id.as_str()));
    assert_eq!(cover_card.stack_count, 3);
    assert_eq!(cover_card.stack_title, "角色草图叠");

    // 重命名素材叠，并验证折叠/平铺卡片均携带最新名称，且支持清空名称
    let renamed = rename_stack(db.conn(), &stack.id, "  新角色概念  ").unwrap();
    assert_eq!(renamed.title, "新角色概念");
    let after_rename = query::query_assets(db.conn(), &AssetQuery { collapse_stacks: false, ..Default::default() }).unwrap();
    for mid in ["a1", "a2", "a3"] {
        let card = after_rename.iter().find(|c| c.id == mid).unwrap();
        assert_eq!(card.stack_title, "新角色概念");
    }
    let cleared = rename_stack(db.conn(), &stack.id, "   ").unwrap();
    assert_eq!(cleared.title, "");
    let after_clear = query::query_assets(db.conn(), &AssetQuery { collapse_stacks: true, ..Default::default() }).unwrap();
    assert_eq!(after_clear.iter().find(|c| c.id == "a2").unwrap().stack_title, "");

    // 切换封面为 a3
    let updated = set_stack_cover(db.conn(), &stack.id, &ids[2]).unwrap();
    assert_eq!(updated.cover_asset_id.as_deref(), Some("a3"));

    // 移除 2 张后仅剩 1 张，自动解散
    remove_assets_from_stacks(db.conn(), &[ids[0].clone(), ids[1].clone()]).unwrap();
    assert!(get_stack_info(db.conn(), &stack.id).unwrap().is_none());
}

#[test]
fn lineage_upsert_auto_creates_and_expands_stack_with_dag() {
    let (_tmp, db, ids) = setup_db_with_assets(3);

    // a1 -> a2 (img2img)，再 a2 -> a3 (upscale)
    lineage::upsert_lineage(
        db.conn(),
        &ids[1],
        &ids[0],
        "img2img",
        "comfyui",
        "flux",
        "wf1",
        "cyber cat",
        &serde_json::json!({ "denoise": 0.6 }),
    )
    .unwrap();
    lineage::upsert_lineage(
        db.conn(),
        &ids[2],
        &ids[1],
        "upscale",
        "comfyui",
        "4x-ultrasharp",
        "wf2",
        "",
        &serde_json::json!({ "scale": 2 }),
    )
    .unwrap();

    let detail = get_stack_detail_for_asset(db.conn(), &ids[0]).unwrap().unwrap();
    assert_eq!(detail.stack.kind, StackKind::Lineage);
    assert_eq!(detail.items.len(), 3);
    assert_eq!(detail.lineage_edges.len(), 2);
}

#[test]
fn collapse_stacks_handles_folders_filters_search_and_missing_cover() {
    use crate::db::folders;
    use crate::search::{self, SearchRequest};

    let (_tmp, db, ids) = setup_db_with_assets(4);
    for (i, aid) in ids.iter().enumerate() {
        crate::db::fts::insert_row(db.conn(), aid, &format!("{}.png", i + 1), "", "").unwrap();
    }
    let f_a = folders::create(db.conn(), None, "目录A").unwrap();
    let f_b = folders::create(db.conn(), None, "目录B").unwrap();
    db.conn()
        .execute(
            "INSERT INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, 1)",
            params![ids[0], f_a.id],
        )
        .unwrap();
    for aid in [&ids[1], &ids[2]] {
        db.conn()
            .execute(
                "INSERT INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, 1)",
                params![aid, f_b.id],
            )
            .unwrap();
        db.conn()
            .execute("UPDATE assets SET rating = 5 WHERE id = ?1", [aid])
            .unwrap();
    }

    // 建叠：[a1(封面, 目录A, 0星), a2(目录B, 5星), a3(目录B, 5星)]，独立素材 a4
    let stack = create_stack(
        db.conn(),
        StackKind::Manual,
        "跨目录叠",
        &[ids[0].clone(), ids[1].clone(), ids[2].clone()],
        Some(&ids[0]),
    )
    .unwrap();

    // 1) 全库折叠：仅返回封面 a1 与独立素材 a4（count_assets 严格一致）
    let q_all = AssetQuery { collapse_stacks: true, ..Default::default() };
    let all_cards = query::query_assets(db.conn(), &q_all).unwrap();
    assert_eq!(all_cards.len(), 2);
    assert_eq!(query::count_assets(db.conn(), &q_all).unwrap(), 2);

    // 2) 目录B 仅含非封面成员 a2/a3：折叠模式必须回退展示 1 张代表项（a2），不得全部消失也不得平铺出 2 张
    let q_fb = AssetQuery {
        folder_id: Some(f_b.id.clone()),
        collapse_stacks: true,
        ..Default::default()
    };
    let fb_cards = query::query_assets(db.conn(), &q_fb).unwrap();
    assert_eq!(fb_cards.len(), 1);
    assert_eq!(fb_cards[0].id, ids[1]);
    assert_eq!(fb_cards[0].stack_id.as_deref(), Some(stack.id.as_str()));
    assert_eq!(fb_cards[0].stack_count, 3);
    assert_eq!(query::count_assets(db.conn(), &q_fb).unwrap(), 1);

    // 3) 星级筛选（min_rating = 5）仅命中非封面成员 a2/a3：同样收拢为 1 张代表项
    let q_star = AssetQuery {
        min_rating: 5,
        collapse_stacks: true,
        ..Default::default()
    };
    let star_cards = query::query_assets(db.conn(), &q_star).unwrap();
    assert_eq!(star_cards.len(), 1);
    assert_eq!(star_cards[0].id, ids[1]);
    assert_eq!(query::count_assets(db.conn(), &q_star).unwrap(), 1);

    // 4) Omni-Bar 检索透传 collapse_stacks：全库 F=PNG 收拢为 2 张，精确搜非封面 "2.png" 仍可命中 a2
    let sr_all = search::search(
        db.conn(),
        &SearchRequest {
            query_text: "A/F=PNG".into(),
            collapse_stacks: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(sr_all.total, 2);
    assert_eq!(sr_all.cards.len(), 2);
    assert!(sr_all.cards.iter().any(|c| c.id == ids[0]));
    assert!(sr_all.cards.iter().any(|c| c.id == ids[3]));

    let sr_non_cover = search::search(
        db.conn(),
        &SearchRequest {
            query_text: "A/\"2.png\"".into(),
            collapse_stacks: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(sr_non_cover.total, 1);
    assert_eq!(sr_non_cover.cards.len(), 1);
    assert_eq!(sr_non_cover.cards[0].id, ids[1]);

    // 5) 历史旧库遗留 NULL 封面时，无筛选全库折叠仍自动回退展示首个活跃成员，绝不丢图
    db.conn()
        .execute("UPDATE asset_stacks SET cover_asset_id = NULL WHERE id = ?1", [&stack.id])
        .unwrap();
    let null_cover_cards = query::query_assets(db.conn(), &q_all).unwrap();
    assert_eq!(null_cover_cards.len(), 2);
    assert_eq!(query::count_assets(db.conn(), &q_all).unwrap(), 2);
    assert!(null_cover_cards.iter().any(|c| c.id == ids[0]));
}

#[test]
fn per_stack_inline_expand_and_collapse_preserves_adjacent_order_and_counts() {
    use crate::db::query::{SortField, SortOrder};
    use crate::search::{self, SearchRequest};

    let (_tmp, db, ids) = setup_db_with_assets(6);
    for (i, aid) in ids.iter().enumerate() {
        crate::db::fts::insert_row(db.conn(), aid, &format!("{}.png", i + 1), "", "").unwrap();
    }

    // Stack 1: 封面 a5 (imported_at=5)，成员 a2 (2) 与 a1 (1)
    let stack1 = create_stack(
        db.conn(),
        StackKind::Manual,
        "叠1",
        &[ids[4].clone(), ids[1].clone(), ids[0].clone()],
        Some(&ids[4]),
    )
    .unwrap();
    // Stack 2: 封面 a4 (4)，成员 a3 (3)
    let stack2 = create_stack(
        db.conn(),
        StackKind::Manual,
        "叠2",
        &[ids[3].clone(), ids[2].clone()],
        Some(&ids[3]),
    )
    .unwrap();

    // 1) 默认收拢：仅返回 [a6, a5, a4]
    let q_collapsed = AssetQuery {
        collapse_stacks: true,
        sort_field: SortField::ImportedAt,
        sort_order: SortOrder::Desc,
        ..Default::default()
    };
    let collapsed_ids: Vec<String> = query::query_assets(db.conn(), &q_collapsed)
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(collapsed_ids, vec!["a6", "a5", "a4"]);
    assert_eq!(query::count_assets(db.conn(), &q_collapsed).unwrap(), 3);

    // 2) 仅内联展开 Stack 1：a2/a1 紧贴封面 a5 原地展开为 [a6, a5, a2, a1, a4]，Stack 2 保持收拢
    let q_exp1 = AssetQuery {
        collapse_stacks: true,
        expanded_stack_ids: vec![stack1.id.clone()],
        sort_field: SortField::ImportedAt,
        sort_order: SortOrder::Desc,
        ..Default::default()
    };
    let exp1_ids: Vec<String> = query::query_assets(db.conn(), &q_exp1)
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(exp1_ids, vec!["a6", "a5", "a2", "a1", "a4"]);
    assert_eq!(query::count_assets(db.conn(), &q_exp1).unwrap(), 5);

    // 随机排序下，被展开的 Stack 1 成员依然紧邻封面连续排列
    let q_exp1_rand = AssetQuery {
        collapse_stacks: true,
        expanded_stack_ids: vec![stack1.id.clone()],
        sort_field: SortField::Random,
        random_seed: 12345,
        ..Default::default()
    };
    let rand_ids: Vec<String> = query::query_assets(db.conn(), &q_exp1_rand)
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(rand_ids.len(), 5);
    let pos_a5 = rand_ids.iter().position(|id| id == "a5").unwrap();
    assert_eq!(&rand_ids[pos_a5..pos_a5 + 3], &["a5", "a2", "a1"]);

    // 3) Omni-Bar 检索透传 expanded_stack_ids：Stack 1 展开、Stack 2 仍收拢，total == 5
    let sr = search::search(
        db.conn(),
        &SearchRequest {
            query_text: "A/F=PNG".into(),
            collapse_stacks: true,
            expanded_stack_ids: vec![stack1.id.clone()],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(sr.total, 5);
    let sr_ids: Vec<&str> = sr.cards.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(sr_ids, vec!["a6", "a5", "a2", "a1", "a4"]);

    // 4) 全局平铺 + 指定收拢 Stack 2：仅 Stack 2 收拢（a3 隐藏），其余平铺共 5 张
    let q_sel_col = AssetQuery {
        collapse_stacks: false,
        collapsed_stack_ids: vec![stack2.id.clone()],
        sort_field: SortField::ImportedAt,
        sort_order: SortOrder::Desc,
        ..Default::default()
    };
    let sel_col_ids: Vec<String> = query::query_assets(db.conn(), &q_sel_col)
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(sel_col_ids, vec!["a6", "a5", "a4", "a2", "a1"]);
    assert_eq!(query::count_assets(db.conn(), &q_sel_col).unwrap(), 5);
}
