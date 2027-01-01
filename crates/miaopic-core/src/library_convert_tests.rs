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

fn build_rich_billfish_v3_library(root: &Path) -> PathBuf {
    let lib = root.join("BFDesignLib");
    let bf_dir = lib.join(".bf");
    fs::create_dir_all(bf_dir.join(".recycle")).unwrap();
    fs::create_dir_all(bf_dir.join(".ui_config")).unwrap();
    fs::create_dir_all(lib.join("角色").join("立绘")).unwrap();
    fs::create_dir_all(lib.join("参考")).unwrap();

    fs::write(
        bf_dir.join(".ui_config").join("lib_info.json"),
        serde_json::to_vec_pretty(&json!({ "libraryName": "BFDesignLib" })).unwrap(),
    )
    .unwrap();

    // 纯红 (255, 20, 10)、暖黄 (240, 200, 40)、冷蓝 (20, 80, 230)
    let red_bytes = make_png_bytes(80, 60, [255, 20, 10, 255]);
    let yellow_bytes = make_png_bytes(48, 48, [240, 200, 40, 255]);
    let blue_bytes = make_png_bytes(64, 64, [20, 80, 230, 255]);

    fs::write(lib.join("角色").join("立绘").join("红衣立绘.png"), &red_bytes).unwrap();
    fs::write(lib.join("角色").join("隐藏原画.png"), &blue_bytes).unwrap();
    fs::write(lib.join("未分类速写.png"), &yellow_bytes).unwrap();
    fs::write(bf_dir.join(".recycle").join("回收废稿.png"), &blue_bytes).unwrap();

    let conn = Connection::open(bf_dir.join("billfish.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE library (id INTEGER PRIMARY KEY AUTOINCREMENT, version INTEGER, platform TEXT);
         CREATE TABLE bf_type (id INTEGER PRIMARY KEY AUTOINCREMENT, tid INTEGER, name TEXT, gid INTEGER, can_analyze INTEGER);
         CREATE TABLE bf_folder (id INTEGER PRIMARY KEY AUTOINCREMENT, born INTEGER, pid INTEGER NOT NULL, name TEXT, desc TEXT, cover_tid INTEGER, hide INTEGER, seq REAL, color INTEGER, is_recycle INTEGER);
         CREATE TABLE bf_file (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT, pid INTEGER NOT NULL, is_hide INTEGER, is_link INTEGER, file_size INTEGER, ctime INTEGER, mtime INTEGER, md5 TEXT, tid INTEGER, born INTEGER, ttid INTEGER);
         CREATE TABLE bf_material_v2 (file_id INTEGER PRIMARY KEY, status INTEGER, thumb_tid INTEGER, image_tid INTEGER, w INTEGER, h INTEGER, is_recycle INTEGER, colors TEXT);
         CREATE TABLE bf_material_userdata (id INTEGER PRIMARY KEY AUTOINCREMENT, file_id INTEGER NOT NULL, comments_summary TEXT, comments_count INTEGER, comments_detail TEXT, note TEXT, origin TEXT, score INTEGER, rotation INTEGER, hflip INTEGER, vflip INTEGER, cover_tid TEXT);
         CREATE TABLE bf_recycle (id INTEGER PRIMARY KEY AUTOINCREMENT, file_id INTEGER, folder_id INTEGER, born INTEGER, original_name TEXT, recycle_name TEXT);
         CREATE TABLE bf_tag_v2 (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT, pid INTEGER, seq REAL, icon INTEGER, color INTEGER, born INTEGER);
         CREATE TABLE bf_tag_join_file (id INTEGER PRIMARY KEY AUTOINCREMENT, file_id INTEGER, tag_id INTEGER, born INTEGER);",
    )
    .unwrap();

    conn.execute("INSERT INTO library (version, platform) VALUES (41, 'win')", []).unwrap();
    conn.execute("INSERT INTO bf_type (tid, name, gid, can_analyze) VALUES (10, 'png', 0, 1)", [])
        .unwrap();

    // 文件夹：按 seq 升序应为 角色(绿=4) -> [立绘(紫=7)]，参考(黄=3)；另加 1 个回收站文件夹及其子目录
    conn.execute_batch(
        "INSERT INTO bf_folder (id, born, pid, name, desc, cover_tid, hide, seq, color, is_recycle) VALUES
           (2, 1798796447, 0, '角色', '角色目录备注', 0, 0, 0.2, 4, 0),
           (3, 1798796475, 0, '参考', '', 0, 0, 0.9, 3, 0),
           (4, 1798807471, 2, '立绘', '', 0, 0, 0.5, 7, 0),
           (5, 1798807500, -1, '已删目录', '', 0, 0, 0.1, 1, 1),
           (6, 1798807501, 5, '已删子目录', '', 0, 0, 0.1, 0, 0);",
    )
    .unwrap();

    // 标签：黑丝(根标签, 紫=7) -> 60D(子标签)；女性角色(根标签, 无色=0)
    conn.execute_batch(
        "INSERT INTO bf_tag_v2 (id, name, pid, seq, icon, color, born) VALUES
           (1, '黑丝', 0, 0.1, 0, 7, 1798807691),
           (2, '女性角色', 0, 0.2, 0, 0, 1798807724),
           (3, '60D', 1, 0.1, 0, 0, 1798807754);",
    )
    .unwrap();

    // 文件：1=二级目录正常图，2=一级目录隐藏图(is_hide=1 仍应保留)，3=根目录未分类(pid=0)，4=回收站(pid=-1, is_recycle=1)
    conn.execute(
        "INSERT INTO bf_file (id, name, pid, is_hide, is_link, file_size, ctime, mtime, md5, tid, born, ttid)
         VALUES (1, '红衣立绘.png', 4, 0, 0, ?1, 1798807597, 1798807597, '', 10, 1798807597, 0)",
        [red_bytes.len() as i64],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO bf_file (id, name, pid, is_hide, is_link, file_size, ctime, mtime, md5, tid, born, ttid)
         VALUES (2, '隐藏原画.png', 2, 1, 0, ?1, 1798807862, 1798807862, '', 10, 1798807862, 0)",
        [blue_bytes.len() as i64],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO bf_file (id, name, pid, is_hide, is_link, file_size, ctime, mtime, md5, tid, born, ttid)
         VALUES (3, '未分类速写.png', 0, 0, 0, ?1, 1798809315, 1798809315, '', 10, 1798809315, 0)",
        [yellow_bytes.len() as i64],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO bf_file (id, name, pid, is_hide, is_link, file_size, ctime, mtime, md5, tid, born, ttid)
         VALUES (4, '回收废稿.png', -1, 0, 0, ?1, 1798810681, 1798810681, '', 10, 1798810681, 0)",
        [blue_bytes.len() as i64],
    )
    .unwrap();

    // BGR COLORREF 编码验证：RGB(255, 20, 10) -> 0x0A14FF = 660735；RGB(20, 80, 230) -> 0xE65014 = 15093780
    let red_bgr: i64 = 255 | (20 << 8) | (10 << 16);
    let blue_bgr: i64 = 20 | (80 << 8) | (230 << 16);
    conn.execute(
        "INSERT INTO bf_material_v2 (file_id, status, thumb_tid, image_tid, w, h, is_recycle, colors)
         VALUES (1, 1, 60, 0, 80, 60, 0, ?1)",
        [format!("82.50,{red_bgr}|17.50,{blue_bgr}")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO bf_material_v2 (file_id, status, thumb_tid, image_tid, w, h, is_recycle, colors)
         VALUES (2, 1, 60, 0, 64, 64, 0, ?1)",
        [format!("95.00,{blue_bgr}")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO bf_material_v2 (file_id, status, thumb_tid, image_tid, w, h, is_recycle, colors)
         VALUES (3, 1, 60, 0, 48, 48, 0, '')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO bf_material_v2 (file_id, status, thumb_tid, image_tid, w, h, is_recycle, colors)
         VALUES (4, 1, 60, 0, 64, 64, 1, '')",
        [],
    )
    .unwrap();

    conn.execute_batch(
        "INSERT INTO bf_material_userdata (file_id, comments_summary, comments_count, comments_detail, note, origin, score, rotation, hflip, vflip, cover_tid) VALUES
           (1, '肩部高光参考', 1, '', '鸣潮角色参考', 'https://www.pinterest.com/pin/818247826084025898/', 5, 0, 0, 0, '0'),
           (2, '', 0, '', '', 'https://example.com/hidden', 4, 0, 0, 0, '0');
         INSERT INTO bf_tag_join_file (file_id, tag_id, born) VALUES
           (1, 1, 1798807691),
           (1, 3, 1798807948),
           (2, 2, 1798807952);
         INSERT INTO bf_recycle (file_id, folder_id, born, original_name, recycle_name) VALUES
           (4, 0, 1798810691, '参考/回收废稿.png', '回收废稿.png');",
    )
    .unwrap();

    lib
}

#[test]
fn convert_billfish_v3_to_managed_preserves_hierarchy_colors_tags_metadata_and_skips_recycle() {
    let tmp = tempdir().unwrap();
    let bf_dir = build_rich_billfish_v3_library(tmp.path());
    let out_parent = tmp.path().join("out_bf_managed");
    fs::create_dir_all(&out_parent).unwrap();

    let inspect = inspect_external_library(&bf_dir).unwrap();
    assert_eq!(inspect.format, ExternalLibraryFormat::Billfish);
    assert!(inspect.supported);
    assert_eq!(inspect.library_name, "BFDesignLib");
    assert_eq!(inspect.folder_count, 3); // 角色, 立绘, 参考（回收站目录与子目录自动排除）
    assert_eq!(inspect.estimated_item_count, 3); // 不含 1 项回收站素材
    assert!(inspect.app_version.contains("41"));

    let outcome = convert_external_library(
        &LibraryConvertOptions {
            source_dir: bf_dir.clone(),
            target_kind: TargetLibraryKind::Managed,
            output_parent_dir: out_parent,
            library_name: None,
            include_deleted: false,
        },
        None,
        None,
    )
    .unwrap();

    assert_eq!(outcome.source_format, "billfish");
    assert_eq!(outcome.target_kind, "managed");
    assert_eq!(outcome.folders_created, 3);
    assert_eq!(outcome.assets_converted, 3);
    assert_eq!(outcome.orphan_assets, 1);
    assert_eq!(outcome.assets_skipped_deleted, 1);
    assert_eq!(outcome.assets_skipped_invalid, 0);
    assert_eq!(outcome.tags_created, 3);

    let db_path = PathBuf::from(&outcome.output_db_path);
    let db = Db::open(&db_path, crate::db::OpenMode::ReadOnly).unwrap();
    assert_eq!(detect_library_kind(db.conn()).unwrap(), LibraryKind::Managed);

    // 验证文件夹层级、顺序（seq 升序）与精确色板映射（绿=4, 紫=7, 黄=3）
    let tree = folder_tree(db.conn()).unwrap();
    assert_eq!(tree.len(), 2);
    assert_eq!(tree[0].name, "角色");
    assert_eq!(tree[0].color.as_deref(), Some("#34A86C"));
    assert_eq!(tree[0].children.len(), 1);
    assert_eq!(tree[0].children[0].name, "立绘");
    assert_eq!(tree[0].children[0].color.as_deref(), Some("#7C5CE6"));
    assert_eq!(tree[1].name, "参考");
    assert_eq!(tree[1].color.as_deref(), Some("#DCA82B"));

    // 验证红衣立绘元数据：评分 5、备注+批注合并、来源 URL、秒级时间戳转毫秒
    let (hero_id, rating, note, url, mtime_ms): (String, i64, String, String, i64) = db
        .conn()
        .query_row(
            "SELECT id, rating, note, source_url, mtime_ms FROM assets WHERE file_name = '红衣立绘.png'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    assert_eq!(rating, 5);
    assert!(note.contains("鸣潮角色参考"));
    assert!(note.contains("肩部高光参考"));
    assert_eq!(url, "https://www.pinterest.com/pin/818247826084025898/");
    assert_eq!(mtime_ms, 1798807597000);

    // 验证 BGR COLORREF 主色调精确还原为 #FF140A（R=255, G=20, B=10，非 BGR 颠倒）
    let top_hex: String = db
        .conn()
        .query_row(
            "SELECT hex FROM asset_colors WHERE asset_id = ?1 ORDER BY rank ASC LIMIT 1",
            [&hero_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(top_hex, "#FF140A");

    // 验证多级标签分组与标签颜色完整迁移：黑丝(紫 #7C5CE6)，60D(group_name = '黑丝')
    let (black_group, black_color): (String, Option<String>) = db
        .conn()
        .query_row("SELECT group_name, color FROM tags WHERE name = '黑丝'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(black_group, "");
    assert_eq!(black_color.as_deref(), Some("#7C5CE6"));

    let child_group: String = db
        .conn()
        .query_row("SELECT group_name FROM tags WHERE name = '60D'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(child_group, "黑丝");

    // 验证隐藏素材（is_hide=1）未被误丢弃，且保留 4 星评分
    let hidden_rating: i64 = db
        .conn()
        .query_row("SELECT rating FROM assets WHERE file_name = '隐藏原画.png'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(hidden_rating, 4);

    // 验证 include_deleted=true 时可从 .bf/.recycle 找回回收站文件
    let out_with_rec = tmp.path().join("out_bf_with_recycle");
    fs::create_dir_all(&out_with_rec).unwrap();
    let outcome_rec = convert_external_library(
        &LibraryConvertOptions {
            source_dir: bf_dir,
            target_kind: TargetLibraryKind::Managed,
            output_parent_dir: out_with_rec,
            library_name: Some("含回收站".into()),
            include_deleted: true,
        },
        None,
        None,
    )
    .unwrap();
    assert_eq!(outcome_rec.assets_converted, 4);
    assert_eq!(outcome_rec.assets_skipped_deleted, 0);
}

#[test]
fn convert_billfish_v3_to_indexed_materializes_dirs_and_survives_disk_scan() {
    let tmp = tempdir().unwrap();
    let bf_dir = build_rich_billfish_v3_library(tmp.path());
    let out_parent = tmp.path().join("out_bf_indexed");
    fs::create_dir_all(&out_parent).unwrap();

    let outcome = convert_external_library(
        &LibraryConvertOptions {
            source_dir: bf_dir,
            target_kind: TargetLibraryKind::Indexed,
            output_parent_dir: out_parent,
            library_name: Some("BF索引库".into()),
            include_deleted: false,
        },
        None,
        None,
    )
    .unwrap();

    assert_eq!(outcome.source_format, "billfish");
    assert_eq!(outcome.target_kind, "indexed");
    assert_eq!(outcome.folders_created, 3);
    assert_eq!(outcome.assets_converted, 3);

    let out_root = PathBuf::from(&outcome.output_dir);
    assert!(out_root.join("角色/立绘/红衣立绘.png").is_file());
    assert!(out_root.join("角色/隐藏原画.png").is_file());
    assert!(out_root.join("参考").is_dir());
    assert!(out_root.join("未分类速写.png").is_file());

    let db_path = PathBuf::from(&outcome.output_db_path);
    let mut db = Db::open(&db_path, crate::db::OpenMode::ReadWrite).unwrap();
    assert_eq!(detect_library_kind(db.conn()).unwrap(), LibraryKind::LocalIndexed);
    let idx_root = primary_indexed_root(db.conn(), &db_path).unwrap().unwrap();

    let mut scan_opts = DiskScanOptions {
        mode: DiskScanMode::LocalIndexed,
        ..DiskScanOptions::local_indexed()
    };
    let scan_stats = scan_disk(db.conn_mut(), &idx_root.id, &out_root, &mut scan_opts).unwrap();
    assert_eq!(scan_stats.assets_added, 0);
    assert_eq!(scan_stats.assets_updated, 0);
    assert_eq!(scan_stats.assets_marked_offline, 0);
}

#[test]
fn convert_billfish_v2_legacy_schema_fallback() {
    let tmp = tempdir().unwrap();
    let lib = tmp.path().join("LegacyBF.billfish");
    fs::create_dir_all(lib.join(".bf")).unwrap();
    fs::create_dir_all(lib.join("素材")).unwrap();
    let img_bytes = make_png_bytes(32, 32, [30, 180, 90, 255]);
    fs::write(lib.join("素材").join("旧版图.png"), &img_bytes).unwrap();

    let conn = Connection::open(lib.join(".bf").join("billfish.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE bf_folder (id INTEGER PRIMARY KEY, pid INTEGER NOT NULL, name TEXT, seq REAL, color INTEGER, is_recycle INTEGER);
         CREATE TABLE bf_file (id INTEGER PRIMARY KEY, name TEXT, pid INTEGER NOT NULL, file_size INTEGER, mtime INTEGER, tid INTEGER);
         CREATE TABLE bf_material (id INTEGER PRIMARY KEY, file_id INTEGER NOT NULL, w INTEGER, h INTEGER, is_recycle INTEGER);
         CREATE TABLE bf_material_color (id INTEGER PRIMARY KEY, file_id INTEGER NOT NULL, idx INTEGER, percent INTEGER, color INTEGER, r INTEGER, g INTEGER, b INTEGER);
         CREATE TABLE bf_tag (id INTEGER PRIMARY KEY, name TEXT, color INTEGER);
         CREATE TABLE bf_tag_group (id INTEGER PRIMARY KEY, name TEXT);
         CREATE TABLE bf_tag_join_group (gid INTEGER, tag_id INTEGER);
         CREATE TABLE bf_tag_join_file (file_id INTEGER, tag_id INTEGER);
         INSERT INTO bf_folder VALUES (1, 0, '素材', 1.0, 6, 0);
         INSERT INTO bf_file VALUES (10, '旧版图.png', 1, 123, 1700000000, 10);
         INSERT INTO bf_material VALUES (1, 10, 32, 32, 0);
         INSERT INTO bf_material_color VALUES (1, 10, 0, 88, 0, 30, 180, 90);
         INSERT INTO bf_tag VALUES (7, '复古', 2);
         INSERT INTO bf_tag_group VALUES (1, '风格组');
         INSERT INTO bf_tag_join_group VALUES (1, 7);
         INSERT INTO bf_tag_join_file VALUES (10, 7);",
    )
    .unwrap();
    drop(conn);

    let out_parent = tmp.path().join("out_v2");
    fs::create_dir_all(&out_parent).unwrap();
    let outcome = convert_external_library(
        &LibraryConvertOptions {
            source_dir: lib,
            target_kind: TargetLibraryKind::Managed,
            output_parent_dir: out_parent,
            library_name: None,
            include_deleted: false,
        },
        None,
        None,
    )
    .unwrap();

    assert_eq!(outcome.library_name, "LegacyBF");
    assert_eq!(outcome.assets_converted, 1);
    assert_eq!(outcome.tags_created, 1);
    assert_eq!(outcome.colors_created, 1);

    let db = Db::open(Path::new(&outcome.output_db_path), crate::db::OpenMode::ReadOnly).unwrap();
    let (grp, col): (String, Option<String>) = db
        .conn()
        .query_row("SELECT group_name, color FROM tags WHERE name = '复古'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(grp, "风格组");
    assert_eq!(col.as_deref(), Some("#E8703A"));

    let hex: String = db
        .conn()
        .query_row("SELECT hex FROM asset_colors LIMIT 1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(hex, "#1EB45A");
}

#[test]
fn inspect_handles_billfish_dot_bf_subdir_and_rejects_overlapping_output() {
    let tmp = tempdir().unwrap();

    // 1. 直接选中 .bf 目录时自动回退至父级 Billfish 库根目录
    let bf_dir = build_rich_billfish_v3_library(tmp.path());
    let bf_sub = bf_dir.join(".bf");
    let info = inspect_external_library(&bf_sub).unwrap();
    assert_eq!(info.format, ExternalLibraryFormat::Billfish);
    assert!(info.supported);
    assert_eq!(info.library_name, "BFDesignLib");
    assert_eq!(info.folder_count, 3);

    // 2. 拒绝把转换结果保存到 Billfish 源库内部（即使传入 .bf 子目录）
    let bf_inside = bf_dir.join("nested_out");
    fs::create_dir_all(&bf_inside).unwrap();
    let bf_overlap = convert_external_library(
        &LibraryConvertOptions {
            source_dir: bf_sub,
            target_kind: TargetLibraryKind::Indexed,
            output_parent_dir: bf_inside,
            library_name: None,
            include_deleted: false,
        },
        None,
        None,
    )
    .unwrap_err();
    assert!(bf_overlap.to_string().contains("不能"));

    // 3. 仅有空 .bf 目录缺少 billfish.db 时返回明确错误
    let broken_bf = tmp.path().join("Broken.billfish");
    fs::create_dir_all(broken_bf.join(".bf")).unwrap();
    let broken_err = inspect_external_library(&broken_bf).unwrap_err();
    assert!(broken_err.to_string().contains("billfish.db"));

    // 4. 拒绝把转换结果保存到源 Eagle 目录内部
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

#[test]
#[ignore = "手工真库烟测：设置 MIAOPIC_REAL_BILLFISH_LIB=<真实Billfish目录> 后运行"]
fn real_billfish_library_env_smoke_test() {
    let raw = std::env::var("MIAOPIC_REAL_BILLFISH_LIB")
        .expect("请设置环境变量 MIAOPIC_REAL_BILLFISH_LIB");
    let src = PathBuf::from(raw);
    let inspect = inspect_external_library(&src).unwrap();
    assert_eq!(inspect.format, ExternalLibraryFormat::Billfish);
    assert!(inspect.supported);
    println!("[INSPECT] {:?}", inspect);

    let tmp = tempdir().unwrap();
    let out_m = tmp.path().join("managed");
    let out_i = tmp.path().join("indexed");
    fs::create_dir_all(&out_m).unwrap();
    fs::create_dir_all(&out_i).unwrap();

    let om = convert_external_library(
        &LibraryConvertOptions {
            source_dir: src.clone(),
            target_kind: TargetLibraryKind::Managed,
            output_parent_dir: out_m,
            library_name: None,
            include_deleted: false,
        },
        None,
        None,
    )
    .unwrap();
    println!("[MANAGED] {:?}", om);

    // 校验托管库 DB 可读、所有文件夹/标签/素材/色卡完整
    {
        let db = Db::open(Path::new(&om.output_db_path), crate::db::OpenMode::ReadOnly).unwrap();
        let tree = folder_tree(db.conn()).unwrap();
        println!("[MANAGED TREE] top_folders={}", tree.len());
        let mut f_stmt = db
            .conn()
            .prepare("SELECT name, color, path FROM folders ORDER BY path")
            .unwrap();
        for row in f_stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .unwrap()
        {
            let (name, color, path) = row.unwrap();
            println!("  FOLDER: name={name} color={color:?} path={path}");
        }
        let mut t_stmt = db
            .conn()
            .prepare("SELECT name, group_name, color FROM tags ORDER BY name")
            .unwrap();
        for row in t_stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })
            .unwrap()
        {
            let (name, grp, color) = row.unwrap();
            println!("  TAG: name={name} group={grp:?} color={color:?}");
        }
        let mut a_stmt = db
            .conn()
            .prepare(
                "SELECT a.file_name, a.rating, a.note, a.source_url, a.rel_path,
                        (SELECT COUNT(*) FROM asset_colors c WHERE c.asset_id = a.id),
                        (SELECT hex FROM asset_colors c WHERE c.asset_id = a.id ORDER BY rank ASC LIMIT 1),
                        (SELECT COUNT(*) FROM asset_folders af WHERE af.asset_id = a.id)
                 FROM assets a ORDER BY a.file_name",
            )
            .unwrap();
        for row in a_stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, i64>(7)?,
                ))
            })
            .unwrap()
        {
            let (fn_, rating, note, url, rel, ccnt, top_hex, fcnt) = row.unwrap();
            assert!(
                Path::new(&om.output_dir).join(&rel).is_file(),
                "托管文件缺失: {rel}"
            );
            println!(
                "  ASSET: {fn_} rating={rating} note={note:?} url={url:?} colors={ccnt} top={top_hex:?} folders={fcnt}"
            );
        }
    }

    let oi = convert_external_library(
        &LibraryConvertOptions {
            source_dir: src,
            target_kind: TargetLibraryKind::Indexed,
            output_parent_dir: out_i,
            library_name: None,
            include_deleted: false,
        },
        None,
        None,
    )
    .unwrap();
    println!("[INDEXED] {:?}", oi);
    assert_eq!(oi.assets_converted, om.assets_converted);
    assert_eq!(oi.folders_created, om.folders_created);

    // 校验索引库重扫零增量、零离线
    let out_root = PathBuf::from(&oi.output_dir);
    let db_path = PathBuf::from(&oi.output_db_path);
    let mut db = Db::open(&db_path, crate::db::OpenMode::ReadWrite).unwrap();
    let idx_root = primary_indexed_root(db.conn(), &db_path).unwrap().unwrap();
    let mut scan_opts = DiskScanOptions {
        mode: DiskScanMode::LocalIndexed,
        ..DiskScanOptions::local_indexed()
    };
    let scan_stats = scan_disk(db.conn_mut(), &idx_root.id, &out_root, &mut scan_opts).unwrap();
    println!("[INDEXED RESCAN] {:?}", scan_stats);
    assert_eq!(scan_stats.assets_added, 0);
    assert_eq!(scan_stats.assets_updated, 0);
    assert_eq!(scan_stats.assets_marked_offline, 0);
}
