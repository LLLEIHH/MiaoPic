//! 阶段 2 回归集成测试：统一扫盘（全量/迁移/重探/空目录清理/忽略名单）、Watcher 升级、
//! 文件夹全生命周期磁盘双向同步（重命名回滚/解散防误删/删除共享迁移/移动目录）与库内导入不重复复制。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;

use super::*;
use crate::db::asset_ops::{self, AssetRemoveMode, AssignMode};
use crate::db::{asset_detail, folders, roots, LibrarySession, OpenOptions};
use crate::import::{
    plan_import, run_import, DuplicatePolicy, ImportMode, ImportOptions, NoopSink,
};
use crate::sync::disk_scan::{scan_disk, DiskScanOptions};
use crate::watcher::{apply_changes, ChangeKind, FsChange};

fn write_png(path: &Path, w: u32, h: u32, rgba: [u8; 4]) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    let img = image::RgbaImage::from_pixel(w, h, image::Rgba(rgba));
    img.save(path).unwrap();
}

struct IndexedFixture {
    _tmp: TempDir,
    lib_dir: PathBuf,
    db_path: PathBuf,
    session: LibrarySession,
    root_id: String,
}

impl IndexedFixture {
    fn new(name: &str) -> Self {
        let tmp = TempDir::new().unwrap();
        let lib_dir = tmp.path().join(name);
        fs::create_dir_all(&lib_dir).unwrap();
        let session = LibrarySession::open(OpenOptions::new(&lib_dir)).unwrap();
        let db_path = session.db_path().to_path_buf();
        let root = roots::create(
            session.db().conn(),
            roots::NewLibraryRoot {
                name,
                root_path: &lib_dir.to_string_lossy().replace('\\', "/"),
                volume_id: None,
                mode: roots::RootMode::Indexed,
            },
        )
        .unwrap();
        persist_library_kind(session.db().conn(), LibraryKind::LocalIndexed, Some(&root.id))
            .unwrap();
        Self { _tmp: tmp, lib_dir, db_path, session, root_id: root.id }
    }
}

#[test]
fn disk_scan_local_indexed_full_relocate_reprobe_empty_dir_and_ignored() {
    let mut fx = IndexedFixture::new("scan_lib");
    write_png(&fx.lib_dir.join("角色/立绘/hero.png"), 32, 32, [220, 40, 40, 255]);
    write_png(&fx.lib_dir.join("场景/sky.png"), 24, 16, [40, 120, 240, 255]);
    write_png(&fx.lib_dir.join("忽略区/skip.png"), 16, 16, [10, 200, 10, 255]);
    // 隐藏目录与系统文件应被自动跳过
    write_png(&fx.lib_dir.join(".hidden/secret.png"), 10, 10, [1, 2, 3, 255]);

    // 1. 首次全量扫盘
    let mut opts = DiskScanOptions::local_indexed();
    let st1 = scan_disk(fx.session.db_mut().conn_mut(), &fx.root_id, &fx.lib_dir, &mut opts).unwrap();
    assert_eq!(st1.assets_added, 3, "应扫描 3 张有效图并跳过 .hidden");
    assert!(st1.folders_added >= 4, "应自动建立 角色/立绘/场景/忽略区 文件夹树");

    // 为 hero.png 写入星标/备注/标签，验证后续离线移动无损保留
    let hero_id: String = fx
        .session
        .db()
        .conn()
        .query_row("SELECT id FROM assets WHERE file_name = 'hero.png'", [], |r| r.get(0))
        .unwrap();
    asset_detail::update_meta(
        fx.session.db_mut().conn_mut(),
        std::slice::from_ref(&hero_id),
        &asset_detail::AssetMetaPatch {
            rating: Some(5),
            note: Some("主角原画".into()),
            source_url: None,
            add_tags: vec!["核心角色".into()],
            remove_tags: vec![],
        },
    )
    .unwrap();

    // 2. 外部移动+改名 hero.png -> 新目录/hero_v2.png，并删除原空目录「角色/立绘」和「角色」
    fs::create_dir_all(fx.lib_dir.join("新目录")).unwrap();
    fs::rename(
        fx.lib_dir.join("角色/立绘/hero.png"),
        fx.lib_dir.join("新目录/hero_v2.png"),
    )
    .unwrap();
    fs::remove_dir(fx.lib_dir.join("角色/立绘")).unwrap();
    fs::remove_dir(fx.lib_dir.join("角色")).unwrap();

    let st2 = scan_disk(fx.session.db_mut().conn_mut(), &fx.root_id, &fx.lib_dir, &mut opts).unwrap();
    assert_eq!(st2.assets_relocated, 1, "同内容移动/改名应触发无损原位迁移");
    assert_eq!(st2.assets_added, 0, "不应新增重复素材记录");
    assert!(st2.folders_removed >= 2, "已删空目录 角色/立绘 与 角色 应自动清理");

    let (rel_after, rating_after, note_after): (String, i64, String) = fx
        .session
        .db()
        .conn()
        .query_row(
            "SELECT rel_path, rating, note FROM assets WHERE id = ?1",
            [&hero_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(rel_after, "新目录/hero_v2.png");
    assert_eq!(rating_after, 5, "无损迁移必须保留星标");
    assert_eq!(note_after, "主角原画", "无损迁移必须保留备注");

    // 3. 离线恢复且内容被外部替换 -> 自动重探更新尺寸与哈希
    let sky_id: String = fx
        .session
        .db()
        .conn()
        .query_row("SELECT id FROM assets WHERE file_name = 'sky.png'", [], |r| r.get(0))
        .unwrap();
    fx.session
        .db()
        .conn()
        .execute("UPDATE assets SET is_offline = 1 WHERE id = ?1", [&sky_id])
        .unwrap();
    write_png(&fx.lib_dir.join("场景/sky.png"), 64, 48, [255, 255, 0, 255]);
    let st3 = scan_disk(fx.session.db_mut().conn_mut(), &fx.root_id, &fx.lib_dir, &mut opts).unwrap();
    assert_eq!(st3.assets_updated, 1);
    assert!(st3.updated_asset_ids.contains(&sky_id));
    let (w, h, off): (i64, i64, i64) = fx
        .session
        .db()
        .conn()
        .query_row(
            "SELECT natural_width, natural_height, is_offline FROM assets WHERE id = ?1",
            [&sky_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((w, h, off), (64, 48, 0));

    // 4. IndexOnly 写入忽略名单，重扫不得重新收录；恢复忽略名单后重扫恢复收录
    let skip_id: String = fx
        .session
        .db()
        .conn()
        .query_row("SELECT id FROM assets WHERE file_name = 'skip.png'", [], |r| r.get(0))
        .unwrap();
    asset_ops::remove_assets(
        fx.session.db_mut().conn_mut(),
        std::slice::from_ref(&skip_id),
        AssetRemoveMode::IndexOnly,
    )
    .unwrap();
    assert!(is_rel_path_ignored(fx.session.db().conn(), &fx.root_id, "忽略区/skip.png").unwrap());

    let st4 = scan_disk(fx.session.db_mut().conn_mut(), &fx.root_id, &fx.lib_dir, &mut opts).unwrap();
    assert_eq!(st4.assets_added, 0, "忽略名单中的文件不得被重扫重新收录");

    let restored_cnt = restore_ignored_paths(
        fx.session.db().conn(),
        &fx.db_path,
        &["忽略区/skip.png".into()],
    )
    .unwrap();
    assert_eq!(restored_cnt, 1);
    let st5 = scan_disk(fx.session.db_mut().conn_mut(), &fx.root_id, &fx.lib_dir, &mut opts).unwrap();
    assert_eq!(st5.assets_added, 1, "移出忽略名单后重扫应重新收录");
}

#[test]
fn watcher_folder_chain_dir_walk_modify_data_and_suppress_window() {
    let mut fx = IndexedFixture::new("watch_lib");

    // 1. 整目录复制（只报目录创建事件）应自动建文件夹链并递归收录图片
    let nested_dir = fx.lib_dir.join("灵感集/赛博");
    let img_path = nested_dir.join("neon.png");
    write_png(&img_path, 20, 20, [255, 0, 255, 255]);

    let out1 = apply_changes(
        fx.session.db_mut().conn_mut(),
        &fx.root_id,
        &fx.lib_dir,
        &[FsChange { kind: ChangeKind::Added, path: fx.lib_dir.join("灵感集") }],
    )
    .unwrap();
    assert_eq!(out1.created, 1);

    let (aid, folder_name): (String, String) = fx
        .session
        .db()
        .conn()
        .query_row(
            "SELECT a.id, f.name FROM assets a
             JOIN asset_folders af ON af.asset_id = a.id
             JOIN folders f ON f.id = af.folder_id
             WHERE a.file_name = 'neon.png'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(folder_name, "赛博", "Watcher 应按目录树自动创建并关联末端文件夹");

    // 2. 原地内容修改（Modify(Data)）应重算尺寸/哈希并回传 updated_asset_ids
    write_png(&img_path, 60, 40, [0, 255, 128, 255]);
    let out2 = apply_changes(
        fx.session.db_mut().conn_mut(),
        &fx.root_id,
        &fx.lib_dir,
        &[FsChange { kind: ChangeKind::Modified, path: img_path.clone() }],
    )
    .unwrap();
    assert_eq!(out2.updated, 1);
    assert_eq!(out2.updated_asset_ids, vec![aid.clone()]);
    let (nw, nh): (i64, i64) = fx
        .session
        .db()
        .conn()
        .query_row(
            "SELECT natural_width, natural_height FROM assets WHERE id = ?1",
            [&aid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((nw, nh), (60, 40));

    // 3. 抑制窗验证：精确路径与目录树均在 TTL 内被抑制
    let probe = fx.lib_dir.join("灵感集/赛博/temp_internal.png");
    crate::watcher::suppress_tree_for(&nested_dir, Duration::from_millis(800));
    assert!(crate::watcher::is_path_suppressed(&probe));
    assert!(!crate::watcher::is_path_suppressed(&fx.lib_dir.join("其他目录/a.png")));
}

#[test]
fn indexed_folder_lifecycle_rename_move_dissolve_and_delete_shared_migration() {
    let mut fx = IndexedFixture::new("lifecycle_lib");

    let f_parent = folders::create(fx.session.db().conn(), None, "项目A").unwrap();
    let f_child = folders::create(fx.session.db().conn(), Some(&f_parent.id), "角色").unwrap();
    let f_other = folders::create(fx.session.db().conn(), None, "收藏夹").unwrap();
    sync_folder_create_disk(fx.session.db().conn(), &fx.db_path, &f_parent.id).unwrap();
    sync_folder_create_disk(fx.session.db().conn(), &fx.db_path, &f_child.id).unwrap();
    sync_folder_create_disk(fx.session.db().conn(), &fx.db_path, &f_other.id).unwrap();

    // 在「项目A/角色」下放入两张受管图片 + 一个非受管私有文件
    write_png(&fx.lib_dir.join("项目A/角色/shared.png"), 16, 16, [10, 20, 30, 255]);
    write_png(&fx.lib_dir.join("项目A/角色/exclusive.png"), 16, 16, [200, 100, 50, 255]);
    fs::write(fx.lib_dir.join("项目A/readme_private.txt"), b"do not delete").unwrap();

    let mut opts = DiskScanOptions::local_indexed();
    scan_disk(fx.session.db_mut().conn_mut(), &fx.root_id, &fx.lib_dir, &mut opts).unwrap();

    // 1. 重命名冲突：目标目录已存在时必须报错且 DB 不改名
    fs::create_dir_all(fx.lib_dir.join("已占用")).unwrap();
    let rename_conflict = rename_folder_synced(
        fx.session.db_mut().conn_mut(),
        &fx.db_path,
        &f_parent.id,
        "已占用",
    );
    assert!(rename_conflict.is_err(), "磁盘目标目录冲突时应明确失败");
    assert_eq!(folders::get(fx.session.db().conn(), &f_parent.id).unwrap().unwrap().name, "项目A");

    // 正常重命名：项目A -> 项目B，磁盘与子树 rel_path 同步更新
    rename_folder_synced(fx.session.db_mut().conn_mut(), &fx.db_path, &f_parent.id, "项目B").unwrap();
    assert!(fx.lib_dir.join("项目B/角色/shared.png").is_file());
    let shared_id: String = fx
        .session
        .db()
        .conn()
        .query_row("SELECT id FROM assets WHERE file_name = 'shared.png'", [], |r| r.get(0))
        .unwrap();
    let rel_after_rename: String = fx
        .session
        .db()
        .conn()
        .query_row("SELECT rel_path FROM assets WHERE id = ?1", [&shared_id], |r| r.get(0))
        .unwrap();
    assert_eq!(rel_after_rename, "项目B/角色/shared.png");

    // 2. 解散「项目B」：子目录「角色」上移到根目录，但项目B含私有 readme_private.txt -> 必须保留目录与私有文件
    let diss = dissolve_folder_synced(fx.session.db_mut().conn_mut(), &fx.db_path, &f_parent.id).unwrap();
    assert_eq!(diss.moved_children, 1);
    assert_eq!(diss.preserved_unmanaged_files, 1, "应报告保留的 1 个非受管私有文件");
    assert!(fx.lib_dir.join("项目B/readme_private.txt").is_file(), "非受管私有文件绝不得删除");
    assert!(fx.lib_dir.join("角色/shared.png").is_file(), "子目录应上移至根层级");

    // 3. 移动文件夹「角色」进入「收藏夹」 -> 收藏夹/角色
    move_folder_synced(fx.session.db_mut().conn_mut(), &fx.db_path, &f_child.id, Some(&f_other.id)).unwrap();
    assert!(fx.lib_dir.join("收藏夹/角色/shared.png").is_file());

    // 移回根层级
    move_folder_synced(fx.session.db_mut().conn_mut(), &fx.db_path, &f_child.id, None).unwrap();
    assert!(fx.lib_dir.join("角色/shared.png").is_file());

    // 4. 删除文件夹（含独占与共享迁移）：将 shared.png 同时引用到「收藏夹」
    asset_ops::assign_folders(
        fx.session.db_mut().conn_mut(),
        std::slice::from_ref(&shared_id),
        std::slice::from_ref(&f_other.id),
        AssignMode::Add,
    )
    .unwrap();
    let del_plan = plan_folder_delete_synced(fx.session.db().conn(), &fx.db_path, &f_child.id).unwrap();
    assert_eq!(del_plan.shared_relocate_count, 1);
    assert_eq!(del_plan.default_relocate_target, "收藏夹");

    let del_out =
        delete_folder_with_assets_synced(fx.session.db_mut().conn_mut(), &fx.db_path, &f_child.id)
            .unwrap();
    assert_eq!(del_out.relocated_shared_assets, 1, "共享原图应先物理迁移至收藏夹");
    assert_eq!(del_out.deleted_exclusive_assets, 1);
    assert!(fx.lib_dir.join("收藏夹/shared.png").is_file(), "共享原图必须完整迁入收藏夹");
    let shared_rel: String = fx
        .session
        .db()
        .conn()
        .query_row("SELECT rel_path FROM assets WHERE id = ?1", [&shared_id], |r| r.get(0))
        .unwrap();
    assert_eq!(shared_rel, "收藏夹/shared.png");
}

#[test]
fn indexed_in_root_import_and_same_dir_keep_no_dup_or_crash() {
    let mut fx = IndexedFixture::new("import_lib");
    let sub_img = fx.lib_dir.join("插画/封面.png");
    write_png(&sub_img, 20, 20, [50, 100, 150, 255]);

    // 1. 导入位于本索引库内的子目录文件：原地按子目录建索引，绝不额外复制到根目录
    let plan = plan_import(&[sub_img.to_string_lossy().to_string()]).unwrap();
    let opts = ImportOptions {
        root_path: fx.lib_dir.clone(),
        root_id: fx.root_id.clone(),
        mode: ImportMode::Indexed,
        duplicate_policy: DuplicatePolicy::Skip,
        target_folder_id: None,
        preserve_folder_structure: false,
        copy_to_target_folder: true,
    };
    let out = run_import(fx.session.db_mut().conn_mut(), &plan, &opts, None, &NoopSink, "imp1").unwrap();
    assert_eq!(out.created, 1);
    assert!(!fx.lib_dir.join("封面.png").exists(), "库内文件不得被额外复制到根目录");
    assert!(sub_img.is_file());
    let (rel, fname): (String, String) = fx
        .session
        .db()
        .conn()
        .query_row(
            "SELECT a.rel_path, f.name FROM assets a
             JOIN asset_folders af ON af.asset_id = a.id
             JOIN folders f ON f.id = af.folder_id LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(rel, "插画/封面.png");
    assert_eq!(fname, "插画");

    // 2. 同目录 DuplicatePolicy::Keep 走 unique_dest_path 生成新文件名，不触发 UNIQUE 崩溃
    let f_illu_id: String = fx
        .session
        .db()
        .conn()
        .query_row("SELECT id FROM folders WHERE name = '插画'", [], |r| r.get(0))
        .unwrap();
    let keep_opts = ImportOptions {
        duplicate_policy: DuplicatePolicy::Keep,
        target_folder_id: Some(f_illu_id.clone()),
        ..opts
    };
    let out2 =
        run_import(fx.session.db_mut().conn_mut(), &plan, &keep_opts, None, &NoopSink, "imp2").unwrap();
    assert_eq!(out2.created, 1, "同目录 Keep 应生成新副本而不触发 UNIQUE 冲突");
    assert!(fx.lib_dir.join("插画/封面 (1).png").is_file());

    // 3. plan_indexed_assign：未分类资产归入单目标文件夹支持 3 选 1（can_move = true）
    let root_img = fx.lib_dir.join("uncat.png");
    write_png(&root_img, 12, 12, [99, 88, 77, 255]);
    let plan_u = plan_import(&[root_img.to_string_lossy().to_string()]).unwrap();
    let u_out = run_import(
        fx.session.db_mut().conn_mut(),
        &plan_u,
        &ImportOptions {
            root_path: fx.lib_dir.clone(),
            root_id: fx.root_id.clone(),
            mode: ImportMode::Indexed,
            duplicate_policy: DuplicatePolicy::Skip,
            target_folder_id: None,
            preserve_folder_structure: false,
            copy_to_target_folder: true,
        },
        None,
        &NoopSink,
        "imp3",
    )
    .unwrap();
    let f_dest = folders::create(fx.session.db().conn(), None, "归档").unwrap();
    let ap = plan_indexed_assign(
        fx.session.db().conn(),
        &fx.db_path,
        &u_out.asset_ids,
        std::slice::from_ref(&f_dest.id),
    )
    .unwrap();
    assert!(ap.needs_confirm);
    assert!(ap.can_move);
    assert_eq!(ap.uncategorized_count, 1);

    // 4. plan_indexed_delete_multi：多文件夹上下文移除时覆盖物理所在目录
    let f_extra = folders::create(fx.session.db().conn(), None, "备用").unwrap();
    let f_illu: String = fx
        .session
        .db()
        .conn()
        .query_row("SELECT id FROM folders WHERE name = '插画'", [], |r| r.get(0))
        .unwrap();
    let aid0 = out.asset_ids[0].clone();
    asset_ops::assign_folders(
        fx.session.db_mut().conn_mut(),
        std::slice::from_ref(&aid0),
        &[f_dest.id.clone(), f_extra.id.clone()],
        AssignMode::Add,
    )
    .unwrap();
    let dp = plan_indexed_delete_multi(
        fx.session.db().conn(),
        &fx.db_path,
        std::slice::from_ref(&aid0),
        &[f_illu.clone(), f_dest.id.clone()],
    )
    .unwrap();
    assert!(dp.needs_confirm, "批量移除包含物理所在目录时必须触发迁移预检");
    assert_eq!(dp.candidate_folders.len(), 1, "候选目标应排除正在被移出的文件夹");
    assert_eq!(dp.candidate_folders[0].id, f_extra.id);
}
