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
