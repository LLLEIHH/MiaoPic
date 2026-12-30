use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use image::{ImageBuffer, Rgba};
use serde_json::json;
use tempfile::tempdir;

use super::*;
use crate::db::indexed_fs::{detect_library_kind, folder_disk_dir, primary_indexed_root, LibraryKind};
use crate::db::query::{folder_tree, query_assets, AssetQuery};
use crate::db::sync_safety;
use crate::sync::disk_scan::{scan_disk, DiskScanMode, DiskScanOptions};

fn make_png_bytes(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
    let img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_pixel(w, h, Rgba(rgba));
    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    img.write_to(&mut cursor, image::ImageFormat::Png).unwrap();
    out
}

fn build_rich_eagle_library(root: &Path) -> PathBuf {
    let lib = root.join("灵感参考.library");
    fs::create_dir_all(lib.join("images")).unwrap();

    // 3 级嵌套 + 刻意包含同级重名文件夹「立绘」以验证索引库防目录碰撞
    let root_meta = json!({
        "applicationVersion": "4.0.0",
        "folders": [
            {
                "id": "F_CHAR",
                "name": "角色",
                "icon": "star",
                "iconColor": "#ff5500",
                "children": [
                    {
                        "id": "F_PORTRAIT_1",
                        "name": "立绘",
                        "children": [
                            {
                                "id": "F_CYBER",
                                "name": "赛博朋克",
                                "children": []
                            }
                        ]
                    },
                    {
                        "id": "F_PORTRAIT_2",
                        "name": "立绘",
                        "children": []
                    }
                ]
            },
            {
                "id": "F_COLOR",
                "name": "配色参考",
                "iconColor": "#22aaff",
                "children": []
            }
        ]
    });
    fs::write(lib.join("metadata.json"), serde_json::to_vec_pretty(&root_meta).unwrap()).unwrap();

    let hero_bytes = make_png_bytes(64, 48, [230, 80, 40, 255]);
    let orphan_bytes = make_png_bytes(40, 40, [40, 120, 240, 255]);

    // 1) 一图归属 3 个文件夹（跨层级 + 跨分支），带标签/星级/备注/URL/主色调
    let info1 = lib.join("images").join("ITEM_HERO.info");
    fs::create_dir_all(&info1).unwrap();
    fs::write(info1.join("赛博主角.png"), &hero_bytes).unwrap();
    fs::write(
        info1.join("metadata.json"),
        serde_json::to_vec_pretty(&json!({
            "id": "ITEM_HERO",
            "name": "赛博主角",
            "ext": "png",
            "size": hero_bytes.len(),
            "width": 64,
            "height": 48,
            "star": 5,
            "isDeleted": false,
            "url": "https://example.com/hero",
            "annotation": "重点光影参考",
            "tags": ["立绘", "主视觉"],
            "folders": ["F_CYBER", "F_COLOR", "F_CHAR"],
            "palettes": [
                { "color": [230, 80, 40], "ratio": 75.0 },
                { "color": [30, 40, 60], "ratio": 25.0 }
            ],
            "mtime": 1710000000000i64
        }))
        .unwrap(),
    )
    .unwrap();

    // 2) 未分类（孤儿）图片
    let info2 = lib.join("images").join("ITEM_ORPHAN.info");
    fs::create_dir_all(&info2).unwrap();
    fs::write(info2.join("随手涂鸦.png"), &orphan_bytes).unwrap();
    fs::write(
        info2.join("metadata.json"),
        serde_json::to_vec_pretty(&json!({
            "id": "ITEM_ORPHAN",
            "name": "随手涂鸦",
            "ext": "png",
            "size": orphan_bytes.len(),
            "width": 40,
            "height": 40,
            "star": 2,
            "isDeleted": false,
            "tags": ["灵感"],
            "folders": []
        }))
        .unwrap(),
    )
    .unwrap();

    // 3) Eagle 回收站条目（默认跳过）
    let info3 = lib.join("images").join("ITEM_TRASH.info");
    fs::create_dir_all(&info3).unwrap();
    fs::write(info3.join("废稿.png"), &orphan_bytes).unwrap();
    fs::write(
        info3.join("metadata.json"),
        serde_json::to_vec_pretty(&json!({
            "id": "ITEM_TRASH",
            "name": "废稿",
            "ext": "png",
            "size": orphan_bytes.len(),
            "width": 40,
            "height": 40,
            "isDeleted": true,
            "folders": ["F_COLOR"]
        }))
        .unwrap(),
    )
    .unwrap();

    // 4) 与 ITEM_HERO 字节完全相同的另一条独立素材（验证托管库 UNIQUE(root_id, rel_path) 不冲突）
    let info4 = lib.join("images").join("ITEM_DUPBYTES.info");
    fs::create_dir_all(&info4).unwrap();
    fs::write(info4.join("同图副本.png"), &hero_bytes).unwrap();
    fs::write(
        info4.join("metadata.json"),
        serde_json::to_vec_pretty(&json!({
            "id": "ITEM_DUPBYTES",
            "name": "同图副本",
            "ext": "png",
            "size": hero_bytes.len(),
            "width": 64,
            "height": 48,
            "isDeleted": false,
            "folders": ["F_PORTRAIT_2"]
        }))
        .unwrap(),
    )
    .unwrap();

    lib
}

#[test]
fn convert_eagle_to_managed_preserves_hierarchy_multi_folder_and_metadata() {
    let tmp = tempdir().unwrap();
    let eagle_dir = build_rich_eagle_library(tmp.path());
    let out_parent = tmp.path().join("out_managed");
    fs::create_dir_all(&out_parent).unwrap();

    let inspect = inspect_external_library(&eagle_dir).unwrap();
    assert_eq!(inspect.format, ExternalLibraryFormat::Eagle);
    assert!(inspect.supported);
    assert_eq!(inspect.library_name, "灵感参考");
    assert_eq!(inspect.folder_count, 5);
    assert_eq!(inspect.estimated_item_count, 4);

    let outcome = convert_external_library(
        &LibraryConvertOptions {
            source_dir: eagle_dir,
            target_kind: TargetLibraryKind::Managed,
            output_parent_dir: out_parent.clone(),
            library_name: None,
            include_deleted: false,
        },
        None,
        None,
    )
    .unwrap();

    assert_eq!(outcome.target_kind, "managed");
    assert_eq!(outcome.library_name, "灵感参考");
    assert_eq!(outcome.folders_created, 5);
    assert_eq!(outcome.assets_converted, 3);
    assert_eq!(outcome.multi_folder_assets, 1);
    assert_eq!(outcome.multi_folder_links, 3);
    assert_eq!(outcome.orphan_assets, 1);
    assert_eq!(outcome.assets_skipped_deleted, 1);
    assert_eq!(outcome.assets_skipped_invalid, 0);

    let db_path = PathBuf::from(&outcome.output_db_path);
    assert!(db_path.is_file());
    let db = Db::open(&db_path, crate::db::OpenMode::ReadOnly).unwrap();
    assert_eq!(detect_library_kind(db.conn()).unwrap(), LibraryKind::Managed);

    // 验证 3 级文件夹树结构与颜色
    let tree = folder_tree(db.conn()).unwrap();
    assert_eq!(tree.len(), 2);
    assert_eq!(tree[0].name, "角色");
    assert_eq!(tree[0].color.as_deref(), Some("#ff5500"));
    assert_eq!(tree[0].children.len(), 2);
    assert_eq!(tree[0].children[0].children.len(), 1);
    assert_eq!(tree[0].children[0].children[0].name, "赛博朋克");
    assert_eq!(tree[1].name, "配色参考");

    // 验证「赛博主角.png」只有 1 条资产记录、归属 3 个文件夹、保留全部元数据与色卡
    let hero_id: String = db
        .conn()
        .query_row(
            "SELECT id FROM assets WHERE file_name = '赛博主角.png'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let folder_names: HashSet<String> = db
        .conn()
        .prepare(
            "SELECT f.name FROM asset_folders af JOIN folders f ON f.id = af.folder_id WHERE af.asset_id = ?1",
        )
        .unwrap()
        .query_map([&hero_id], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(folder_names.len(), 3);
    assert!(folder_names.contains("赛博朋克"));
    assert!(folder_names.contains("配色参考"));
    assert!(folder_names.contains("角色"));

    let (rating, note, url, rel_path, hash): (i64, String, String, String, String) = db
        .conn()
        .query_row(
            "SELECT rating, note, source_url, rel_path, file_hash FROM assets WHERE id = ?1",
            [&hero_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    assert_eq!(rating, 5);
    assert_eq!(note, "重点光影参考");
    assert_eq!(url, "https://example.com/hero");
    assert!(rel_path.starts_with("images/"));
    assert!(!hash.is_empty());
    assert!(Path::new(&outcome.output_dir).join(&rel_path).is_file());

    let color_cnt: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM asset_colors WHERE asset_id = ?1", [&hero_id], |r| r.get(0))
        .unwrap();
    assert_eq!(color_cnt, 2);

    let tag_cnt: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM asset_tags WHERE asset_id = ?1", [&hero_id], |r| r.get(0))
        .unwrap();
    assert_eq!(tag_cnt, 2);

    drop(db);
    // 可直接通过正式开库链路打开
    let opened = sync_safety::open_library_with_gen(&db_path, false, false, None, true).unwrap();
    assert!(!opened.read_only);
    let _ = sync_safety::close_library(Some(&db_path));
}

#[test]
fn convert_eagle_to_indexed_materializes_dirs_single_copy_and_survives_disk_scan() {
    let tmp = tempdir().unwrap();
    let eagle_dir = build_rich_eagle_library(tmp.path());
    let out_parent = tmp.path().join("out_indexed");
    fs::create_dir_all(&out_parent).unwrap();

    let outcome = convert_external_library(
        &LibraryConvertOptions {
            source_dir: eagle_dir,
            target_kind: TargetLibraryKind::Indexed,
            output_parent_dir: out_parent,
            library_name: Some("我的索引库".into()),
            include_deleted: false,
        },
        None,
        None,
    )
    .unwrap();

    assert_eq!(outcome.target_kind, "indexed");
    assert_eq!(outcome.library_name, "我的索引库");
    assert_eq!(outcome.folders_created, 5);
    assert_eq!(outcome.assets_converted, 3);
    assert_eq!(outcome.multi_folder_assets, 1);
    assert_eq!(outcome.multi_folder_links, 3);

    let out_root = PathBuf::from(&outcome.output_dir);
    let db_path = PathBuf::from(&outcome.output_db_path);
    let mut db = Db::open(&db_path, crate::db::OpenMode::ReadWrite).unwrap();
    assert_eq!(detect_library_kind(db.conn()).unwrap(), LibraryKind::LocalIndexed);
    let idx_root = primary_indexed_root(db.conn(), &db_path).unwrap().unwrap();
    assert_eq!(idx_root.id, outcome.root_id);

    // 验证所有 5 个文件夹在磁盘上均有 1:1 对应的真实目录（含同级重名去重「立绘 (2)」）
    let all_fids: Vec<(String, String)> = db
        .conn()
        .prepare("SELECT id, name FROM folders")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(all_fids.len(), 5);
    for (fid, _) in &all_fids {
        let d = folder_disk_dir(db.conn(), &out_root, Some(fid)).unwrap();
        assert!(d.is_dir(), "索引库文件夹目录应已物化在磁盘: {}", d.display());
    }
    assert!(all_fids.iter().any(|(_, n)| n == "立绘 (2)"));

    // 验证「赛博主角.png」在磁盘仅保存 1 份（位于其首个归属目录 角色/立绘/赛博朋克），且保留全部 3 个文件夹引用
    assert!(out_root.join("角色/立绘/赛博朋克/赛博主角.png").is_file());
    assert!(!out_root.join("配色参考/赛博主角.png").exists());
    assert!(!out_root.join("角色/赛博主角.png").exists());
    // 未分类图片落于根目录
    assert!(out_root.join("随手涂鸦.png").is_file());

    let hero_id: String = db
        .conn()
        .query_row("SELECT id FROM assets WHERE file_name = '赛博主角.png'", [], |r| r.get(0))
        .unwrap();
    let link_cnt_before: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM asset_folders WHERE asset_id = ?1",
            [&hero_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(link_cnt_before, 3);

    // 按不同文件夹筛选均可查出同一张图
    let color_fid: String = db
        .conn()
        .query_row("SELECT id FROM folders WHERE name = '配色参考'", [], |r| r.get(0))
        .unwrap();
    let in_color = query_assets(
        db.conn(),
        &AssetQuery { folder_exact_id: Some(color_fid), ..Default::default() },
    )
    .unwrap();
    assert_eq!(in_color.len(), 1);
    assert_eq!(in_color[0].id, hero_id);

    // 关键回归验证：转换后立刻执行索引库磁盘扫盘，应零冗余更新、零离线、且完整保留全部 3 个文件夹引用！
    let mut scan_opts = DiskScanOptions {
        mode: DiskScanMode::LocalIndexed,
        ..DiskScanOptions::local_indexed()
    };
    let scan_stats = scan_disk(db.conn_mut(), &idx_root.id, &out_root, &mut scan_opts).unwrap();
    assert_eq!(scan_stats.assets_added, 0);
    assert_eq!(scan_stats.assets_updated, 0);
    assert_eq!(scan_stats.assets_marked_offline, 0);

    let link_cnt_after: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM asset_folders WHERE asset_id = ?1",
            [&hero_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(link_cnt_after, 3, "索引库重扫后不得丢失一图多文件夹引用关系");
}

#[test]
fn inspect_detects_billfish_unsupported_and_rejects_overlapping_output() {
    let tmp = tempdir().unwrap();

    // 1. Billfish 目录识别并给出清晰提示
    let bf = tmp.path().join("MyAssets.billfish");
    fs::create_dir_all(bf.join(".bf")).unwrap();
    fs::write(bf.join(".bf").join("billfish.db"), b"sqlite").unwrap();
    let bf_info = inspect_external_library(&bf).unwrap();
    assert_eq!(bf_info.format, ExternalLibraryFormat::Billfish);
    assert!(!bf_info.supported);
    assert!(bf_info.message.contains("Billfish"));

    let bf_err = convert_external_library(
        &LibraryConvertOptions {
            source_dir: bf,
            target_kind: TargetLibraryKind::Managed,
            output_parent_dir: tmp.path().join("out"),
            library_name: None,
            include_deleted: false,
        },
        None,
        None,
    )
    .unwrap_err();
    assert!(bf_err.to_string().contains("Billfish"));

    // 2. 拒绝把转换结果保存到源 Eagle 目录内部
    let eagle_dir = build_rich_eagle_library(tmp.path());
    let inside = eagle_dir.join("nested_out");
    fs::create_dir_all(&inside).unwrap();
    let overlap_err = convert_external_library(
        &LibraryConvertOptions {
            source_dir: eagle_dir,
            target_kind: TargetLibraryKind::Indexed,
            output_parent_dir: inside,
            library_name: None,
            include_deleted: false,
        },
        None,
        None,
    )
    .unwrap_err();
    assert!(overlap_err.to_string().contains("不能"));
}
