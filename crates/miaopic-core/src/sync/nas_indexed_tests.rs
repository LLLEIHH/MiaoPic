use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};

use rusqlite::params;
use tempfile::TempDir;

use super::*;
use crate::db::{annotations, folders, plugin_store, tags, LibrarySession, OpenOptions};
use crate::sync::backend::{FsSyncBackend, SyncBackend};

fn tiny_png_bytes(r: u8, g: u8, b: u8) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(4, 4, image::Rgb([r, g, b]));
    let mut buf = Vec::new();
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
        .unwrap();
    buf
}

#[test]
fn two_colleagues_collaborate_on_shared_nas_indexed_library_without_lock_conflict() {
    let nas_dir = TempDir::new().unwrap();
    let alice_local = TempDir::new().unwrap();
    let alice_cache = TempDir::new().unwrap();
    let bob_local = TempDir::new().unwrap();
    let bob_cache = TempDir::new().unwrap();

    // NAS 上已有的真实目录和原始图片
    let char_dir = nas_dir.path().join("角色");
    fs::create_dir_all(&char_dir).unwrap();
    fs::write(char_dir.join("hero.png"), tiny_png_bytes(240, 80, 40)).unwrap();

    // 1. Alice 与 Bob 分别用各自本机 DB 同时打开并绑定同一个 NAS 文件夹（零锁冲突！）
    let alice_session = LibrarySession::open(OpenOptions::new(alice_local.path())).unwrap();
    let bob_session = LibrarySession::open(OpenOptions::new(bob_local.path())).unwrap();
    let alice_db = alice_session.db_path().to_path_buf();
    let bob_db = bob_session.db_path().to_path_buf();

    let init_a = init_nas_shared_library(&alice_db, nas_dir.path(), Some("团队素材")).unwrap();
    let init_b = init_nas_shared_library(&bob_db, nas_dir.path(), None).unwrap();
    assert_eq!(init_a.library_id, init_b.library_id, "双端必须共享同一 libraryId");
    assert_eq!(init_b.library_name, "团队素材");

    let backend = FsSyncBackend::new(&init_a.sync_dir_path).unwrap();

    // 2. 两人各自首次同步（同时打开，不释放各自的本地锁！）
    let rep_a1 = sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
    assert_eq!(rep_a1.disk_folders_added, 1);
    assert_eq!(rep_a1.disk_added, 1);

    let rep_b1 = sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();
    assert_eq!(rep_b1.pulled_segments, 1);
    assert!(rep_b1.applied_ops >= 2);
    assert_eq!(rep_b1.disk_added, 0, "Bob 已通过 OpLog 拿到 hero.png，扫盘不重复入库");

    // 3. Alice 给 hero.png 打标 + 5 星；Bob 同时给 hero.png 写备注 + 直接往 NAS 放第二张图
    let hero_id: String = alice_session
        .db()
        .conn()
        .query_row("SELECT id FROM assets WHERE file_name = 'hero.png'", [], |r| r.get(0))
        .unwrap();
    let tag_id = tags::find_or_create(alice_session.db().conn(), "主角").unwrap();
    alice_session
        .db()
        .conn()
        .execute(
            "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1, ?2, 100)",
            params![hero_id, tag_id],
        )
        .unwrap();
    alice_session
        .db()
        .conn()
        .execute("UPDATE assets SET rating = 5 WHERE id = ?1", params![hero_id])
        .unwrap();

    bob_session
        .db()
        .conn()
        .execute(
            "UPDATE assets SET note = '二稿光影不错' WHERE id = ?1",
            params![hero_id],
        )
        .unwrap();
    let scene_dir = nas_dir.path().join("场景");
    fs::create_dir_all(&scene_dir).unwrap();
    fs::write(scene_dir.join("forest.png"), tiny_png_bytes(40, 180, 90)).unwrap();

    // 双方同步：字段级 LWW 合并 + 增量发现新图
    let rep_a2 = sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
    assert!(rep_a2.pushed_ops >= 2);
    let rep_b2 = sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();
    assert!(rep_b2.applied_ops >= 2);
    let _rep_a3 = sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();

    // 验证双端最终完全一致：2 张图、2 个文件夹、5 星、备注、标签全部保留！
    for s in [&alice_session, &bob_session] {
        let count: i64 = s
            .db()
            .conn()
            .query_row("SELECT COUNT(*) FROM assets WHERE is_trashed = 0", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 2);
        let (rating, note): (i64, String) = s
            .db()
            .conn()
            .query_row(
                "SELECT rating, note FROM assets WHERE id = ?1",
                params![hero_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(rating, 5);
        assert_eq!(note, "二稿光影不错");
        let tag_list = tags::tags_of_asset(s.db().conn(), &hero_id).unwrap();
        assert_eq!(tag_list.len(), 1);
        assert_eq!(tag_list[0].name, "主角");
        assert_eq!(folders::list_all(s.db().conn()).unwrap().len(), 2);
    }

    // 4. Alice 移除标签“主角”，Bob 同步后该标签也同步消失；无变更再次同步推 0 条
    alice_session
        .db()
        .conn()
        .execute("DELETE FROM asset_tags WHERE asset_id = ?1", params![hero_id])
        .unwrap();
    let rep_a4 = sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
    assert_eq!(rep_a4.pushed_ops, 1, "只推送移除标签这 1 条增量");

    let rep_b3 = sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();
    assert!(rep_b3.applied_ops >= 1);
    assert!(tags::tags_of_asset(bob_session.db().conn(), &hero_id).unwrap().is_empty());

    let rep_noop = sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();
    assert_eq!(rep_noop.pushed_ops, 0, "无变更时应推送 0 条 OpLog");
    assert_eq!(rep_noop.pulled_segments, 0);

    alice_session.close().unwrap();
    bob_session.close().unwrap();
}

#[test]
fn concurrent_edit_lww_converges_and_canonical_folder_paths_and_sort_orders() {
    let nas_dir = TempDir::new().unwrap();
    let alice_local = TempDir::new().unwrap();
    let alice_cache = TempDir::new().unwrap();
    let bob_local = TempDir::new().unwrap();
    let bob_cache = TempDir::new().unwrap();

    // 创建 14 个子目录，验证扫盘生成的 folders.path 规范为 /{id}/ 且 sort_order 为严格递增 Base62 键
    for i in 0..14 {
        let sub = nas_dir.path().join(format!("dir_{i:02}"));
        fs::create_dir_all(&sub).unwrap();
        if i == 0 {
            fs::write(sub.join("shared.png"), tiny_png_bytes(100, 140, 200)).unwrap();
        }
    }

    let alice_session = LibrarySession::open(OpenOptions::new(alice_local.path())).unwrap();
    let bob_session = LibrarySession::open(OpenOptions::new(bob_local.path())).unwrap();
    let alice_db = alice_session.db_path().to_path_buf();
    let bob_db = bob_session.db_path().to_path_buf();

    let init_a = init_nas_shared_library(&alice_db, nas_dir.path(), Some("收敛测试")).unwrap();
    let _init_b = init_nas_shared_library(&bob_db, nas_dir.path(), None).unwrap();
    let backend = FsSyncBackend::new(&init_a.sync_dir_path).unwrap();

    sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
    sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();

    // 验证文件夹路径格式与 sort_order 单调唯一性（支持 >12 个目录）
    let all_folders = folders::list_children(alice_session.db().conn(), None).unwrap();
    assert_eq!(all_folders.len(), 14);
    let mut prev_sort = String::new();
    for f in &all_folders {
        assert_eq!(f.path, format!("/{}/", f.id), "文件夹 path 必须使用规范 /{{id}}/ 格式");
        assert!(
            f.sort_order > prev_sort,
            "sort_order 必须严格递增无冲突：prev={prev_sort:?}, cur={:?}",
            f.sort_order
        );
        prev_sort = f.sort_order.clone();
    }

    let asset_id: String = alice_session
        .db()
        .conn()
        .query_row("SELECT id FROM assets WHERE file_name = 'shared.png'", [], |r| r.get(0))
        .unwrap();

    // 并发编辑同一字段 note：Alice 先改并推送，15ms 后 Bob 本地改为更新值再同步
    alice_session
        .db()
        .conn()
        .execute(
            "UPDATE assets SET note = 'alice-older' WHERE id = ?1",
            params![asset_id],
        )
        .unwrap();
    sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();

    std::thread::sleep(std::time::Duration::from_millis(15));
    bob_session
        .db()
        .conn()
        .execute(
            "UPDATE assets SET note = 'bob-newer' WHERE id = ?1",
            params![asset_id],
        )
        .unwrap();

    // Bob 同步（拉取 Alice 较旧 Op，但本地 LWW 水位较新应保留并推送 bob-newer）
    sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();
    // Alice 再同步 -> 双方必须收敛到同一个最新值 'bob-newer'，绝不永久分叉
    sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();

    let alice_note: String = alice_session
        .db()
        .conn()
        .query_row("SELECT note FROM assets WHERE id = ?1", params![asset_id], |r| r.get(0))
        .unwrap();
    let bob_note: String = bob_session
        .db()
        .conn()
        .query_row("SELECT note FROM assets WHERE id = ?1", params![asset_id], |r| r.get(0))
        .unwrap();
    assert_eq!(bob_note, "bob-newer");
    assert_eq!(alice_note, "bob-newer", "双端并发编辑后 LWW 必须最终收敛一致");

    alice_session.close().unwrap();
    bob_session.close().unwrap();
}

#[test]
fn cross_os_deterministic_id_normalizes_case_and_separators() {
    let lib = "01JNASLIB00000000000000001";
    let a = deterministic_id(lib, "nasa", "Chars/Hero/Pose_01.PNG");
    let b = deterministic_id(lib, "nasa", "chars\\hero\\pose_01.png");
    let c = deterministic_id(lib, "nasa", "CHARS/HERO/POSE_01.png");
    assert_eq!(a, b, "Windows 反斜杠与大小写差异不得产生不同 ID");
    assert_eq!(a, c, "macOS/Linux 与 Windows 必须生成完全一致的确定性 ID");

    assert_eq!(
        normalize_rel_key("\\Chars\\Hero.PNG"),
        normalize_rel_key("chars/hero.png")
    );
}

#[test]
fn empty_unmounted_nas_mountpoint_does_not_mark_assets_offline() {
    let nas_dir = TempDir::new().unwrap();
    let local_dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();

    fs::write(nas_dir.path().join("shot.png"), tiny_png_bytes(10, 20, 30)).unwrap();

    let session = LibrarySession::open(OpenOptions::new(local_dir.path())).unwrap();
    let db_path = session.db_path().to_path_buf();
    let init = init_nas_shared_library(&db_path, nas_dir.path(), Some("挂盘测试")).unwrap();
    let backend = FsSyncBackend::new(&init.sync_dir_path).unwrap();

    let rep1 = sync_nas_indexed_now(&db_path, cache_dir.path(), &backend, "dev-a").unwrap();
    assert_eq!(rep1.disk_added, 1);

    // 模拟 NAS 挂载点断开：目录本身仍是空目录，但 .miaopic-sync/manifest.json 与素材文件均不可见
    let empty_mount = TempDir::new().unwrap();
    let stats = crate::db::pool::with_rw(&db_path, |db| {
        scan_nas_disk(db.conn_mut(), &init.root_id, empty_mount.path(), &init.library_id)
    })
    .unwrap();
    assert_eq!(stats.assets_marked_offline, 0, "空挂载点绝不得将全库误标离线");

    let offline_cnt: i64 = session
        .db()
        .conn()
        .query_row("SELECT COUNT(*) FROM assets WHERE is_offline = 1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(offline_cnt, 0);

    session.close().unwrap();
}

/// 包装后端：在 Pull (`list_prefix`) 与 Push (`put_atomic`) 期间注入真实并发 UI 写入，
/// 验证新同步内核绝不吞没并发 UI 编辑。
struct ConcurrentEditHookBackend {
    inner: FsSyncBackend,
    on_pull_db: std::path::PathBuf,
    on_push_db: std::path::PathBuf,
    asset_id: String,
    pull_fired: AtomicBool,
    push_fired: AtomicBool,
}

impl SyncBackend for ConcurrentEditHookBackend {
    fn put_atomic(&self, key: &str, data: &[u8]) -> crate::error::MiaoResult<()> {
        self.inner.put_atomic(key, data)?;
        if key.starts_with("oplogs/") && !self.push_fired.swap(true, Ordering::SeqCst) {
            // 模拟 Push 正在写网络时，UI 线程并发写入了新备注
            crate::db::pool::with_rw(&self.on_push_db, |db| {
                db.conn()
                    .execute(
                        "UPDATE assets SET source_url = 'https://concurrent-during-push.example' WHERE id = ?1",
                        params![self.asset_id],
                    )
                    .unwrap();
                Ok(())
            })?;
        }
        Ok(())
    }

    fn get(&self, key: &str) -> crate::error::MiaoResult<Option<Vec<u8>>> {
        self.inner.get(key)
    }

    fn exists(&self, key: &str) -> crate::error::MiaoResult<bool> {
        self.inner.exists(key)
    }

    fn list_prefix(&self, prefix: &str) -> crate::error::MiaoResult<Vec<String>> {
        let list = self.inner.list_prefix(prefix)?;
        if prefix == "oplogs" && !self.pull_fired.swap(true, Ordering::SeqCst) {
            // 模拟 Pull 正在拉远端分片时，UI 线程并发修改了备注
            crate::db::pool::with_rw(&self.on_pull_db, |db| {
                db.conn()
                    .execute(
                        "UPDATE assets SET note = 'concurrent-during-pull' WHERE id = ?1",
                        params![self.asset_id],
                    )
                    .unwrap();
                Ok(())
            })?;
        }
        Ok(list)
    }
}

#[test]
fn concurrent_ui_edits_during_pull_and_push_are_never_swallowed() {
    let nas_dir = TempDir::new().unwrap();
    let alice_local = TempDir::new().unwrap();
    let alice_cache = TempDir::new().unwrap();
    let bob_local = TempDir::new().unwrap();
    let bob_cache = TempDir::new().unwrap();

    fs::write(nas_dir.path().join("scene.png"), tiny_png_bytes(80, 120, 200)).unwrap();

    let alice_session = LibrarySession::open(OpenOptions::new(alice_local.path())).unwrap();
    let bob_session = LibrarySession::open(OpenOptions::new(bob_local.path())).unwrap();
    let alice_db = alice_session.db_path().to_path_buf();
    let bob_db = bob_session.db_path().to_path_buf();

    let init_a = init_nas_shared_library(&alice_db, nas_dir.path(), Some("并发测试")).unwrap();
    let _init_b = init_nas_shared_library(&bob_db, nas_dir.path(), None).unwrap();
    let plain_backend = FsSyncBackend::new(&init_a.sync_dir_path).unwrap();

    sync_nas_indexed_now(&alice_db, alice_cache.path(), &plain_backend, "dev-alice").unwrap();
    sync_nas_indexed_now(&bob_db, bob_cache.path(), &plain_backend, "dev-bob").unwrap();

    let asset_id: String = alice_session
        .db()
        .conn()
        .query_row("SELECT id FROM assets WHERE file_name = 'scene.png'", [], |r| r.get(0))
        .unwrap();

    // 触发 Alice 同步，在 Pull 期间修改 note，在 Push 期间修改 source_url
    let hooked = ConcurrentEditHookBackend {
        inner: plain_backend.clone(),
        on_pull_db: alice_db.clone(),
        on_push_db: alice_db.clone(),
        asset_id: asset_id.clone(),
        pull_fired: AtomicBool::new(false),
        push_fired: AtomicBool::new(false),
    };
    let rep1 = sync_nas_indexed_now(&alice_db, alice_cache.path(), &hooked, "dev-alice").unwrap();
    assert!(rep1.pushed_ops >= 1, "Pull 期间的并发 note 编辑必须立即在本轮推送");

    // 下一轮同步必须能拾取并推送 Push 期间发生的并发 source_url 编辑（绝不被吞没！）
    let rep2 = sync_nas_indexed_now(&alice_db, alice_cache.path(), &plain_backend, "dev-alice").unwrap();
    assert_eq!(rep2.pushed_ops, 1, "Push 期间发生的并发 source_url 编辑必须在下轮推送");

    sync_nas_indexed_now(&bob_db, bob_cache.path(), &plain_backend, "dev-bob").unwrap();
    let (bob_note, bob_url): (String, String) = bob_session
        .db()
        .conn()
        .query_row(
            "SELECT note, source_url FROM assets WHERE id = ?1",
            params![asset_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(bob_note, "concurrent-during-pull");
    assert_eq!(bob_url, "https://concurrent-during-push.example");

    alice_session.close().unwrap();
    bob_session.close().unwrap();
}

#[test]
fn board_delete_and_extended_metadata_sync_without_resurrection() {
    let nas_dir = TempDir::new().unwrap();
    let alice_local = TempDir::new().unwrap();
    let alice_cache = TempDir::new().unwrap();
    let bob_local = TempDir::new().unwrap();
    let bob_cache = TempDir::new().unwrap();

    fs::write(nas_dir.path().join("meta.png"), tiny_png_bytes(220, 60, 60)).unwrap();

    let mut alice_session = LibrarySession::open(OpenOptions::new(alice_local.path())).unwrap();
    let bob_session = LibrarySession::open(OpenOptions::new(bob_local.path())).unwrap();
    let alice_db = alice_session.db_path().to_path_buf();
    let bob_db = bob_session.db_path().to_path_buf();

    let init_a = init_nas_shared_library(&alice_db, nas_dir.path(), Some("扩展同步")).unwrap();
    let _init_b = init_nas_shared_library(&bob_db, nas_dir.path(), None).unwrap();
    let backend = FsSyncBackend::new(&init_a.sync_dir_path).unwrap();

    sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
    sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();

    let asset_id: String = alice_session
        .db()
        .conn()
        .query_row("SELECT id FROM assets WHERE file_name = 'meta.png'", [], |r| r.get(0))
        .unwrap();

    // Alice 创建白板、图钉批注与插件扩展元数据
    let board = crate::board::create_board(alice_session.db().conn(), "灵感板", None, None).unwrap();
    let pin = annotations::add_annotation(
        alice_session.db().conn(),
        &asset_id,
        0.4,
        0.6,
        "此处光影偏暗",
        Some("#FF5A1F"),
    )
    .unwrap();
    plugin_store::meta_set_batch(
        alice_session.db_mut().conn_mut(),
        "miaopic.exif-ai-inspector",
        &asset_id,
        &[plugin_store::PluginMetaUpsert {
            meta_key: "exif.iso".into(),
            meta_value: "800".into(),
            num_value: Some(800.0),
        }],
    )
    .unwrap();

    sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
    sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();

    // 验证 Bob 完整收到白板、图钉批注与插件扩展元数据
    assert_eq!(crate::board::list_boards(bob_session.db().conn(), None).unwrap().len(), 1);
    assert_eq!(annotations::list_annotations(bob_session.db().conn(), &asset_id).unwrap().len(), 1);
    let bob_iso: String = bob_session
        .db()
        .conn()
        .query_row(
            "SELECT meta_value FROM plugin_asset_meta WHERE asset_id = ?1 AND meta_key = 'exif.iso'",
            params![asset_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(bob_iso, "800");

    // Alice 删除白板与图钉批注 -> 同步到 Bob -> Bob 再同步回 Alice，均不得复活！
    crate::board::delete_board(alice_session.db_mut().conn_mut(), &board.id).unwrap();
    annotations::delete_annotation(alice_session.db().conn(), &pin.id).unwrap();

    sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
    sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();
    let rep_a_check = sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
    assert_eq!(rep_a_check.pushed_ops, 0);

    for s in [&alice_session, &bob_session] {
        assert!(
            crate::board::list_boards(s.db().conn(), None).unwrap().is_empty(),
            "已删除白板不得复活"
        );
        assert!(
            annotations::list_annotations(s.db().conn(), &asset_id)
                .unwrap()
                .is_empty(),
            "已删除图钉批注不得复活"
        );
    }

    alice_session.close().unwrap();
    bob_session.close().unwrap();
}

#[test]
fn nas_delete_then_recreate_same_path_resurrects_and_syncs_edits() {
    let nas_dir = TempDir::new().unwrap();
    let alice_local = TempDir::new().unwrap();
    let alice_cache = TempDir::new().unwrap();
    let bob_local = TempDir::new().unwrap();
    let bob_cache = TempDir::new().unwrap();

    let img_path = nas_dir.path().join("recreate.png");
    fs::write(&img_path, tiny_png_bytes(200, 50, 50)).unwrap();

    let mut alice = LibrarySession::open(OpenOptions::new(alice_local.path())).unwrap();
    let bob = LibrarySession::open(OpenOptions::new(bob_local.path())).unwrap();
    let alice_db = alice.db_path().to_path_buf();
    let bob_db = bob.db_path().to_path_buf();

    let init_a = init_nas_shared_library(&alice_db, nas_dir.path(), Some("复活测试")).unwrap();
    let _init_b = init_nas_shared_library(&bob_db, nas_dir.path(), None).unwrap();
    let backend = FsSyncBackend::new(&init_a.sync_dir_path).unwrap();

    sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
    sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();

    let asset_id: String = alice
        .db()
        .conn()
        .query_row("SELECT id FROM assets WHERE file_name = 'recreate.png'", [], |r| r.get(0))
        .unwrap();

    // Alice 彻底删除（移入 NAS 回收隔离区并删 DB 记录）→ 同步到 Bob
    crate::db::asset_ops::remove_assets(
        alice.db_mut().conn_mut(),
        std::slice::from_ref(&asset_id),
        crate::db::asset_ops::AssetRemoveMode::Permanent,
    )
    .unwrap();
    sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
    sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();
    assert!(!img_path.exists());

    // 随后磁盘同路径放入新图片（拥有相同确定性 ID），Alice 扫盘并打 5 星 → 同步给 Bob
    std::thread::sleep(std::time::Duration::from_millis(15));
    fs::write(&img_path, tiny_png_bytes(30, 210, 80)).unwrap();
    sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
    alice
        .db()
        .conn()
        .execute("UPDATE assets SET rating = 5, note = '新版重绘' WHERE id = ?1", params![asset_id])
        .unwrap();
    sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
    sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();

    let (bob_rating, bob_note): (i64, String) = bob
        .db()
        .conn()
        .query_row(
            "SELECT rating, note FROM assets WHERE id = ?1",
            params![asset_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("同路径重建的新文件必须在 Bob 端合法复活，绝不得被永久墓碑吞掉");
    assert_eq!(bob_rating, 5);
    assert_eq!(bob_note, "新版重绘");

    alice.close().unwrap();
    bob.close().unwrap();
}

#[test]
fn nas_renamed_folder_then_new_same_name_dir_does_not_collide() {
    let nas_dir = TempDir::new().unwrap();
    let local = TempDir::new().unwrap();
    let cache = TempDir::new().unwrap();

    let role_dir = nas_dir.path().join("角色");
    fs::create_dir_all(&role_dir).unwrap();
    fs::write(role_dir.join("a.png"), tiny_png_bytes(10, 20, 30)).unwrap();

    let session = LibrarySession::open(OpenOptions::new(local.path())).unwrap();
    let db_path = session.db_path().to_path_buf();
    let init = init_nas_shared_library(&db_path, nas_dir.path(), Some("改名碰撞")).unwrap();
    let backend = FsSyncBackend::new(&init.sync_dir_path).unwrap();

    sync_nas_indexed_now(&db_path, cache.path(), &backend, "dev-a").unwrap();
    let orig_fid: String = session
        .db()
        .conn()
        .query_row("SELECT id FROM folders WHERE name = '角色'", [], |r| r.get(0))
        .unwrap();

    // 文件夹改名为「人物」，然后磁盘新建同名「角色」并放新图
    folders::rename(session.db().conn(), &orig_fid, "人物").unwrap();
    let people_dir = nas_dir.path().join("人物");
    fs::rename(&role_dir, &people_dir).unwrap();
    fs::create_dir_all(&role_dir).unwrap();
    fs::write(role_dir.join("new_role.png"), tiny_png_bytes(90, 120, 240)).unwrap();

    sync_nas_indexed_now(&db_path, cache.path(), &backend, "dev-a").unwrap();

    let all = folders::list_all(session.db().conn()).unwrap();
    assert_eq!(all.len(), 2, "改名后的「人物」与新建的「角色」必须是两个独立文件夹");
    let new_role_fid: String = session
        .db()
        .conn()
        .query_row("SELECT id FROM folders WHERE name = '角色'", [], |r| r.get(0))
        .unwrap();
    assert_ne!(new_role_fid, orig_fid);

    let assigned_fid: String = session
        .db()
        .conn()
        .query_row(
            "SELECT af.folder_id FROM asset_folders af JOIN assets a ON a.id = af.asset_id WHERE a.file_name = 'new_role.png'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(assigned_fid, new_role_fid, "新「角色」目录的图片不得错归进「人物」");

    session.close().unwrap();
}

#[test]
fn nas_relocate_verifies_manifest_updates_remote_path_and_empty_mount_offline_preserves_missing_asset() {
    let nas_old = TempDir::new().unwrap();
    let nas_new = TempDir::new().unwrap();
    let wrong_dir = TempDir::new().unwrap();
    let empty_mount = TempDir::new().unwrap();
    let local = TempDir::new().unwrap();
    let cache = TempDir::new().unwrap();

    fs::write(nas_old.path().join("keep.png"), tiny_png_bytes(100, 150, 200)).unwrap();
    fs::write(nas_old.path().join("gone.png"), tiny_png_bytes(200, 100, 50)).unwrap();

    let mut session = LibrarySession::open(OpenOptions::new(local.path())).unwrap();
    let db_path = session.db_path().to_path_buf();
    let init = init_nas_shared_library(&db_path, nas_old.path(), Some("重定位闭环")).unwrap();
    let backend = FsSyncBackend::new(&init.sync_dir_path).unwrap();
    sync_nas_indexed_now(&db_path, cache.path(), &backend, "dev-a").unwrap();

    // 1. 删除 gone.png 后扫盘，将其单独标记为 is_offline = 1
    fs::remove_file(nas_old.path().join("gone.png")).unwrap();
    sync_nas_indexed_now(&db_path, cache.path(), &backend, "dev-a").unwrap();

    // 2. 模拟 NAS 变成空挂载点：refresh_offline 必须识别为离线，恢复后 gone.png 仍保持离线
    let empty_str = empty_mount.path().to_string_lossy().replace('\\', "/");
    session
        .db()
        .conn()
        .execute("UPDATE library_roots SET root_path = ?2 WHERE id = ?1", params![init.root_id, empty_str])
        .unwrap();
    let scan_off = crate::db::roots::refresh_offline(session.db_mut().conn_mut()).unwrap();
    assert_eq!(scan_off.offline, 1, "空挂载点缺少 manifest.json 必须判为离线");

    // 恢复原路径再探测：keep.png 恢复在线，gone.png 不得被误清离线标记
    session
        .db()
        .conn()
        .execute("UPDATE library_roots SET root_path = ?2 WHERE id = ?1", params![init.root_id, init.nas_root_path])
        .unwrap();
    let scan_rec = crate::db::roots::refresh_offline(session.db_mut().conn_mut()).unwrap();
    assert_eq!(scan_rec.recovered, 1);
    let (keep_off, gone_off): (i64, i64) = (
        session.db().conn().query_row("SELECT is_offline FROM assets WHERE file_name = 'keep.png'", [], |r| r.get(0)).unwrap(),
        session.db().conn().query_row("SELECT is_offline FROM assets WHERE file_name = 'gone.png'", [], |r| r.get(0)).unwrap(),
    );
    assert_eq!(keep_off, 0);
    assert_eq!(gone_off, 1, "单文件缺失的离线标记不得在卷恢复时被误清");

    // 3. 重定位到不含匹配 manifest 的目录必须被拒绝
    assert!(crate::db::roots::relocate(
        session.db_mut().conn_mut(),
        &init.root_id,
        &wrong_dir.path().to_string_lossy(),
    )
    .is_err());

    // 4. 复制整个 NAS 目录（含 .miaopic-sync/manifest.json）到新盘符路径，重定位必须成功并同步改写 remotePath
    let sync_dst = nas_new.path().join(NAS_SYNC_DIR_NAME);
    fs::create_dir_all(&sync_dst).unwrap();
    fs::copy(
        nas_old.path().join(NAS_SYNC_DIR_NAME).join(NAS_MANIFEST_NAME),
        sync_dst.join(NAS_MANIFEST_NAME),
    )
    .unwrap();
    fs::copy(nas_old.path().join("keep.png"), nas_new.path().join("keep.png")).unwrap();

    let new_str = nas_new.path().to_string_lossy().replace('\\', "/");
    crate::db::roots::relocate(session.db_mut().conn_mut(), &init.root_id, &new_str).unwrap();
    let raw_cfg = plugin_store::kv_get(session.db().conn(), "miaopic.sync", "config")
        .unwrap()
        .unwrap();
    let cfg_json: serde_json::Value = serde_json::from_str(&raw_cfg).unwrap();
    assert_eq!(
        cfg_json["remotePath"].as_str().unwrap(),
        format!("{new_str}/{NAS_SYNC_DIR_NAME}")
    );

    // 5. 同 libraryId 再次以新挂载路径调用 init_nas_shared_library 必须复用既有根而不新建重复根
    session.close().unwrap();
    let reinit = init_nas_shared_library(&db_path, nas_old.path(), None).unwrap();
    assert_eq!(reinit.root_id, init.root_id);
}

#[test]
fn nas_permanent_delete_uses_hidden_trash_and_empty_clears_it() {
    let nas_dir = TempDir::new().unwrap();
    let local = TempDir::new().unwrap();
    let cache = TempDir::new().unwrap();

    let file = nas_dir.path().join("to_trash.png");
    fs::write(&file, tiny_png_bytes(12, 34, 56)).unwrap();

    let mut session = LibrarySession::open(OpenOptions::new(local.path())).unwrap();
    let db_path = session.db_path().to_path_buf();
    let init = init_nas_shared_library(&db_path, nas_dir.path(), Some("隔离区测试")).unwrap();
    let backend = FsSyncBackend::new(&init.sync_dir_path).unwrap();
    sync_nas_indexed_now(&db_path, cache.path(), &backend, "dev-a").unwrap();

    let aid: String = session
        .db()
        .conn()
        .query_row("SELECT id FROM assets WHERE file_name = 'to_trash.png'", [], |r| r.get(0))
        .unwrap();
    let res = crate::db::asset_ops::remove_assets(
        session.db_mut().conn_mut(),
        std::slice::from_ref(&aid),
        crate::db::asset_ops::AssetRemoveMode::Permanent,
    )
    .unwrap();
    assert_eq!(res.affected, 1);
    assert!(res.file_errors.is_empty());
    assert!(!file.exists(), "原位置文件应已移走");

    let summary = crate::sync::nas_trash::inspect_nas_trash(nas_dir.path()).unwrap();
    assert_eq!(summary.file_count, 1, "应原子移入 .miaopic-sync/.trash/");
    assert!(summary.total_bytes > 0);

    let emptied = crate::sync::nas_trash::empty_nas_trash(nas_dir.path()).unwrap();
    assert_eq!(emptied.removed_files, 1);
    assert!(emptied.errors.is_empty());
    assert_eq!(crate::sync::nas_trash::inspect_nas_trash(nas_dir.path()).unwrap().file_count, 0);

    // Watch Inbox 在 NAS 共享库中必须拒绝 index_in_place
    let inbox_dir = TempDir::new().unwrap();
    fs::write(inbox_dir.path().join("x.png"), tiny_png_bytes(1, 2, 3)).unwrap();
    let rule = crate::db::watch_inboxes::create_rule(
        session.db().conn(),
        &crate::db::watch_inboxes::WatchInboxUpsert {
            name: "非法就地索引".into(),
            watch_path: inbox_dir.path().to_string_lossy().into_owned(),
            import_mode: "index_in_place".into(),
            target_folder_id: None,
            auto_tags: vec![],
            auto_parse_ai: false,
            auto_stack_batch: false,
            enabled: true,
        },
    )
    .unwrap();
    session.close().unwrap();

    let err = crate::watcher::inbox::scan_rule_now(
        &db_path,
        false,
        &rule.id,
        std::time::Duration::from_millis(5),
    )
    .unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);
}

#[test]
fn disk_scan_fast_modes_and_merge_anti_clobber_for_skeleton_assets() {
    use crate::sync::disk_scan::{scan_disk_pooled, DiskScanIngestMode, DiskScanOptions};
    use crate::sync::hlc::{system_now_ms, HlcTimestamp};
    use crate::sync::merge::apply_op;
    use crate::sync::oplog::{OpEntry, OpKind};

    let tmp = TempDir::new().unwrap();
    let local_idx_dir = tmp.path().join("local_idx");
    let nas_dir = tmp.path().join("nas_skel");
    let local_meta_dir = tmp.path().join("nas_local_meta");
    fs::create_dir_all(local_idx_dir.join("壁纸")).unwrap();
    fs::create_dir_all(nas_dir.join("原画")).unwrap();
    fs::create_dir_all(&local_meta_dir).unwrap();

    let img_1 = {
        let img = image::RgbImage::from_pixel(64, 32, image::Rgb([200, 90, 40]));
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    };
    fs::write(local_idx_dir.join("壁纸/wide.png"), &img_1).unwrap();
    fs::write(nas_dir.join("原画/concept.png"), &img_1).unwrap();

    // 1) 本地索引库 FastHeaderOnly：立即建目录、64KB 探测准确宽高、免全文件哈希
    let local_sess = LibrarySession::open(OpenOptions::new(&local_idx_dir)).unwrap();
    let local_db = local_sess.db_path().to_path_buf();
    let local_root = crate::db::roots::create(
        local_sess.db().conn(),
        crate::db::roots::NewLibraryRoot {
            name: "local",
            root_path: &local_idx_dir.to_string_lossy().replace('\\', "/"),
            volume_id: None,
            mode: crate::db::roots::RootMode::Indexed,
        },
    )
    .unwrap();
    let mut local_opts = DiskScanOptions::local_indexed();
    local_opts.ingest_mode = DiskScanIngestMode::FastHeaderOnly;
    let saw_folders_ready = std::sync::Arc::new(AtomicBool::new(false));
    let saw_clone = std::sync::Arc::clone(&saw_folders_ready);
    let progress_cb = move |p: &crate::sync::disk_scan::DiskScanProgress| {
        if p.folders_ready {
            saw_clone.store(true, Ordering::Relaxed);
        }
    };
    local_opts.progress = Some(&progress_cb);
    let st_local = scan_disk_pooled(&local_db, &local_root.id, &local_idx_dir, &mut local_opts).unwrap();
    assert_eq!(st_local.assets_added, 1);
    assert!(saw_folders_ready.load(Ordering::Relaxed), "扫盘必须先发出 folders_ready");
    let (lh, lw, lh_px): (String, i64, i64) = local_sess
        .db()
        .conn()
        .query_row(
            "SELECT file_hash, natural_width, natural_height FROM assets WHERE file_name = 'wide.png'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert!(lh.is_empty(), "FastHeaderOnly 新图入库应免全文件哈希");
    assert_eq!((lw, lh_px), (64, 32));
    local_sess.close().unwrap();

    // 2) NAS 共享库 FastSkeletonOnly：零文件打开，写入 0×0 骨架 + 1:1 占位宽高比
    let nas_sess = LibrarySession::open(OpenOptions::new(&local_meta_dir)).unwrap();
    let nas_db = nas_sess.db_path().to_path_buf();
    let init = init_nas_shared_library(&nas_db, &nas_dir, Some("骨架防覆盖库")).unwrap();
    let mut nas_opts = DiskScanOptions::nas_shared(init.library_id.clone());
    nas_opts.ingest_mode = DiskScanIngestMode::FastSkeletonOnly;
    let st_nas = scan_disk_pooled(&nas_db, &init.root_id, &nas_dir, &mut nas_opts).unwrap();
    assert_eq!(st_nas.assets_added, 1);

    let (aid, rel_path, file_size, mtime_ms, skel_hash, skel_w, skel_ar): (
        String,
        String,
        i64,
        i64,
        String,
        i64,
        f64,
    ) = nas_sess
        .db()
        .conn()
        .query_row(
            "SELECT id, rel_path, file_size, mtime_ms, file_hash, natural_width, aspect_ratio
             FROM assets WHERE file_name = 'concept.png'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
        )
        .unwrap();
    assert!(skel_hash.is_empty());
    assert_eq!(skel_w, 0);
    assert!((skel_ar - 1.0).abs() < 1e-6);

    // 3) 模拟本端完成富化，随后远端推来一条 HLC 更新的同版本骨架 Upsert -> 绝不得覆盖已富化字段！
    let enriched_hash = "ab".repeat(32);
    nas_sess
        .db()
        .conn()
        .execute(
            "UPDATE assets
             SET file_hash = ?2, natural_width = 320, natural_height = 240,
                 aspect_ratio = 1.3333333333333333, color_mode = 'CMYK', bit_depth = 16
             WHERE id = ?1",
            params![&aid, &enriched_hash],
        )
        .unwrap();

    let newer_hlc = HlcTimestamp {
        physical_ms: system_now_ms() + 50,
        logical: 1,
        device_id: "dev-remote".into(),
    }
    .to_string();
    let skeleton_op = OpEntry {
        op_id: "op-skel-1".into(),
        hlc: newer_hlc,
        device_id: "dev-remote".into(),
        kind: OpKind::AssetUpsert {
            id: aid.clone(),
            rel_path: rel_path.clone(),
            file_name: "concept.png".into(),
            ext: "png".into(),
            file_size,
            file_hash: String::new(),
            phash: None,
            natural_width: 0,
            natural_height: 0,
            aspect_ratio: 1.0,
            color_mode: "RGB".into(),
            bit_depth: 8,
            icc_profile: None,
            hdr_type: "none".into(),
            imported_at: 1000,
            mtime_ms,
        },
    };
    apply_op(nas_sess.db().conn(), &init.root_id, &skeleton_op).unwrap();

    let (h_after, w_after, ht_after, cm_after, bd_after): (String, i64, i64, String, i64) =
        nas_sess
            .db()
            .conn()
            .query_row(
                "SELECT file_hash, natural_width, natural_height, color_mode, bit_depth
                 FROM assets WHERE id = ?1",
                params![&aid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
    assert_eq!(h_after, enriched_hash, "同版本骨架 Upsert 绝不得覆盖已富化 file_hash");
    assert_eq!((w_after, ht_after), (320, 240), "同版本骨架 Upsert 绝不得把宽高清零");
    assert_eq!(cm_after, "CMYK");
    assert_eq!(bd_after, 16);

    // 4) 若文件真实被修改（新 file_size / mtime_ms + 新哈希与宽高），Upsert 必须正常更新
    let edited_hash = "cd".repeat(32);
    let edited_hlc = HlcTimestamp {
        physical_ms: system_now_ms() + 100,
        logical: 2,
        device_id: "dev-remote".into(),
    }
    .to_string();
    let edited_op = OpEntry {
        op_id: "op-edit-2".into(),
        hlc: edited_hlc,
        device_id: "dev-remote".into(),
        kind: OpKind::AssetUpsert {
            id: aid.clone(),
            rel_path,
            file_name: "concept.png".into(),
            ext: "png".into(),
            file_size: file_size + 123,
            file_hash: edited_hash.clone(),
            phash: None,
            natural_width: 640,
            natural_height: 480,
            aspect_ratio: 640.0 / 480.0,
            color_mode: "RGB".into(),
            bit_depth: 8,
            icc_profile: None,
            hdr_type: "none".into(),
            imported_at: 1000,
            mtime_ms: mtime_ms + 5000,
        },
    };
    apply_op(nas_sess.db().conn(), &init.root_id, &edited_op).unwrap();
    let (h_edit, w_edit, ht_edit): (String, i64, i64) = nas_sess
        .db()
        .conn()
        .query_row(
            "SELECT file_hash, natural_width, natural_height FROM assets WHERE id = ?1",
            params![&aid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(h_edit, edited_hash);
    assert_eq!((w_edit, ht_edit), (640, 480));

    nas_sess.close().unwrap();
}

fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let ty = entry.file_type().unwrap();
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

#[test]
fn first_nas_connect_seeds_folder_order_multi_refs_and_metadata_from_converted_indexed_db() {
    use crate::library_convert::{
        convert_external_library, LibraryConvertOptions, TargetLibraryKind,
    };
    use crate::sync::{sync_now_with_policy, SyncScanPolicy};

    // 1. 构造含自定义非字典序层级 + 一图多文件夹引用 + 标签/评分/注释/链接/颜色的 Eagle 库
    let eagle_root = TempDir::new().unwrap();
    let eagle_lib = eagle_root.path().join("StudioRef.library");
    fs::create_dir_all(eagle_lib.join("images").join("ITEM1.info")).unwrap();
    let metadata_json = serde_json::json!({
        "applicationVersion": "4.0.0",
        "folders": [
            {
                "id": "F_Z",
                "name": "Z_重点参考",
                "iconColor": "#FF5733",
                "children": [
                    { "id": "F_Z_99", "name": "99_终稿", "children": [] },
                    { "id": "F_Z_00", "name": "00_线稿", "children": [] }
                ]
            },
            { "id": "F_A", "name": "A_角色设定", "children": [] },
            { "id": "F_01", "name": "01_草图", "children": [] }
        ]
    });
    fs::write(
        eagle_lib.join("metadata.json"),
        serde_json::to_vec_pretty(&metadata_json).unwrap(),
    )
    .unwrap();
    let item_dir = eagle_lib.join("images").join("ITEM1.info");
    fs::write(item_dir.join("hero.png"), tiny_png_bytes(220, 90, 40)).unwrap();
    let item_meta = serde_json::json!({
        "id": "ITEM1",
        "name": "hero",
        "ext": "png",
        "size": 128,
        "width": 4,
        "height": 4,
        "star": 5,
        "annotation": "主视觉设定",
        "url": "https://example.com/hero",
        "tags": ["赛博", "主角"],
        "folders": ["F_Z_99", "F_A", "F_01"],
        "isDeleted": false
    });
    fs::write(
        item_dir.join("metadata.json"),
        serde_json::to_vec_pretty(&item_meta).unwrap(),
    )
    .unwrap();

    // 2. 先转换为本地索引库，再整体拷贝到另一个路径模拟“从本地拷到 NAS 目录”
    let converted_tmp = TempDir::new().unwrap();
    let out = convert_external_library(
        &LibraryConvertOptions {
            source_dir: eagle_lib,
            output_parent_dir: converted_tmp.path().to_path_buf(),
            target_kind: TargetLibraryKind::Indexed,
            library_name: Some("StudioConverted".into()),
            include_deleted: false,
        },
        None,
        None,
    )
    .unwrap();
    assert_eq!(out.folders_created, 5);
    assert_eq!(out.assets_converted, 1);
    assert_eq!(out.multi_folder_assets, 1);
    let converted_dir = std::path::PathBuf::from(&out.output_dir);

    let nas_tmp = TempDir::new().unwrap();
    let nas_dir = nas_tmp.path().join("NAS_Studio");
    copy_dir_recursive(&converted_dir, &nas_dir);
    let orig_nas_db_bytes = fs::read(nas_dir.join("library.db")).unwrap();

    // 3. 设备 A 首次作为 NAS 共享库接入：先 MetadataOnly（阶段 1）再 WithDiskScan（阶段 2）
    let alice_local = TempDir::new().unwrap();
    let alice_cache = TempDir::new().unwrap();
    let mut alice_sess = LibrarySession::open(OpenOptions::new(alice_local.path())).unwrap();
    let alice_db = alice_sess.db_path().to_path_buf();

    let init_a = init_nas_shared_library(&alice_db, &nas_dir, Some("NAS_Studio")).unwrap();
    assert!(init_a.seeded_from_local_db, "首次接入含本地索引库 library.db 的目录应自动生成初始快照");
    assert!(nas_dir.join(NAS_SYNC_DIR_NAME).join("snapshots/checkpoint.json").is_file());
    assert_eq!(
        fs::read(nas_dir.join("library.db")).unwrap(),
        orig_nas_db_bytes,
        "不得修改 NAS 原目录的 library.db"
    );
    assert!(!nas_dir.join("library.db-wal").exists(), "不得在 NAS 目录残留 WAL 文件");
    assert!(!nas_dir.join("library.db-shm").exists(), "不得在 NAS 目录残留 SHM 文件");

    let backend = FsSyncBackend::new(&init_a.sync_dir_path).unwrap();
    let rep_p1 = sync_now_with_policy(
        &alice_db,
        alice_cache.path(),
        &backend,
        "dev-alice",
        false,
        SyncScanPolicy::MetadataOnly,
    )
    .unwrap();
    assert!(rep_p1.applied_ops >= 8, "阶段 1 应直接从初始 checkpoint 拉取全部目录、素材与多文件夹关联");
    assert!(!rep_p1.disk_scanned);

    // 阶段 2 完整扫盘对账：不得覆盖顺序、不得重复建目录或重复入库
    let rep_p2 = sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
    assert_eq!(rep_p2.disk_folders_added, 0, "已有目录应全部复用，不重复新建");
    assert_eq!(rep_p2.disk_added, 0, "已有素材应全部复用，不重复入库");

    let assert_library_matches_eagle = |sess: &LibrarySession| {
        let top = folders::list_children(sess.db().conn(), None).unwrap();
        let top_names: Vec<&str> = top.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            top_names,
            vec!["Z_重点参考", "A_角色设定", "01_草图"],
            "顶层文件夹必须严格保持 Eagle 原始顺序而非字典序"
        );
        assert_eq!(top[0].color.as_deref(), Some("#FF5733"), "文件夹颜色应完整保留");

        let sub = folders::list_children(sess.db().conn(), Some(&top[0].id)).unwrap();
        let sub_names: Vec<&str> = sub.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(sub_names, vec!["99_终稿", "00_线稿"], "子文件夹顺序同样必须保持 Eagle 顺序");

        let asset_cnt: i64 = sess
            .db()
            .conn()
            .query_row("SELECT COUNT(*) FROM assets WHERE is_trashed = 0", [], |r| r.get(0))
            .unwrap();
        assert_eq!(asset_cnt, 1);

        let (aid, rating, note, url): (String, i64, String, String) = sess
            .db()
            .conn()
            .query_row(
                "SELECT id, rating, note, source_url FROM assets WHERE file_name = 'hero.png'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(rating, 5);
        assert_eq!(note, "主视觉设定");
        assert_eq!(url, "https://example.com/hero");

        let folder_ref_cnt: i64 = sess
            .db()
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM asset_folders WHERE asset_id = ?1",
                params![&aid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(folder_ref_cnt, 3, "一张图在 3 个文件夹的引用关系必须全部保留");

        let mut tag_names: Vec<String> = tags::tags_of_asset(sess.db().conn(), &aid)
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect();
        tag_names.sort();
        assert_eq!(tag_names, vec!["主角".to_string(), "赛博".to_string()]);
    };

    assert_library_matches_eagle(&alice_sess);

    // 4. 设备 B 加入同一 NAS 共享库：不得重复 seed，且应直接拿到完全一致的顺序与元数据
    let bob_local = TempDir::new().unwrap();
    let bob_cache = TempDir::new().unwrap();
    let bob_sess = LibrarySession::open(OpenOptions::new(bob_local.path())).unwrap();
    let bob_db = bob_sess.db_path().to_path_buf();

    let init_b = init_nas_shared_library(&bob_db, &nas_dir, None).unwrap();
    assert!(!init_b.seeded_from_local_db, "已有 checkpoint 时第二台设备不得覆盖重导");
    assert_eq!(init_b.library_id, init_a.library_id);

    let rep_b = sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();
    assert_eq!(rep_b.disk_folders_added, 0);
    assert_eq!(rep_b.disk_added, 0);
    assert_library_matches_eagle(&bob_sess);

    // 5. Alice 在 NAS 共享库中手动调整文件夹顺序（把 01_草图 拖到最前），同步后 Bob 必须收敛到新顺序
    let alice_top = folders::list_children(alice_sess.db().conn(), None).unwrap();
    folders::reorder(
        alice_sess.db_mut().conn_mut(),
        &alice_top[2].id,
        Some(&alice_top[0].id),
    )
    .unwrap();
    let rep_a_move = sync_nas_indexed_now(&alice_db, alice_cache.path(), &backend, "dev-alice").unwrap();
    assert!(rep_a_move.pushed_ops >= 1);
    let rep_b_move = sync_nas_indexed_now(&bob_db, bob_cache.path(), &backend, "dev-bob").unwrap();
    assert!(rep_b_move.applied_ops >= 1);

    let bob_top_after: Vec<String> = folders::list_children(bob_sess.db().conn(), None)
        .unwrap()
        .into_iter()
        .map(|f| f.name)
        .collect();
    assert_eq!(
        bob_top_after,
        vec!["01_草图".to_string(), "Z_重点参考".to_string(), "A_角色设定".to_string()],
        "初始 seed 之后的手动排序变更必须以更新 HLC 胜出并同步到其他设备"
    );

    alice_sess.close().unwrap();
    bob_sess.close().unwrap();
}

#[test]
fn nas_seed_skips_managed_library_and_existing_oplogs() {
    // 1) 同目录存在托管库 library.db 时不得误当作 NAS 索引库继承
    let managed_dir = TempDir::new().unwrap();
    {
        let sess = LibrarySession::open(OpenOptions::new(managed_dir.path())).unwrap();
        let root_str = managed_dir.path().to_string_lossy().replace('\\', "/");
        let _root = crate::db::roots::create(
            sess.db().conn(),
            crate::db::roots::NewLibraryRoot {
                name: "ManagedLib",
                root_path: &root_str,
                volume_id: None,
                mode: crate::db::roots::RootMode::Managed,
            },
        )
        .unwrap();
        crate::db::indexed_fs::persist_library_kind(
            sess.db().conn(),
            crate::db::indexed_fs::LibraryKind::Managed,
            None,
        )
        .unwrap();
        folders::create(sess.db().conn(), None, "虚拟目录").unwrap();
        sess.close().unwrap();
    }
    let work1 = TempDir::new().unwrap();
    let work1_sess = LibrarySession::open(OpenOptions::new(work1.path())).unwrap();
    let init1 =
        init_nas_shared_library(work1_sess.db_path(), managed_dir.path(), Some("Managed")).unwrap();
    assert!(!init1.seeded_from_local_db, "托管库 library.db 不得被 NAS 索引库继承");
    assert!(!managed_dir.path().join(NAS_SYNC_DIR_NAME).join("snapshots/checkpoint.json").exists());
    work1_sess.close().unwrap();

    // 2) 若 .miaopic-sync/oplogs 已有历史同步分片，不得从同目录旧 library.db 覆盖生成 checkpoint
    let existing_nas = TempDir::new().unwrap();
    {
        let sess = LibrarySession::open(OpenOptions::new(existing_nas.path())).unwrap();
        let root_str = existing_nas.path().to_string_lossy().replace('\\', "/");
        let r = crate::db::roots::create(
            sess.db().conn(),
            crate::db::roots::NewLibraryRoot {
                name: "OldLocal",
                root_path: &root_str,
                volume_id: None,
                mode: crate::db::roots::RootMode::Indexed,
            },
        )
        .unwrap();
        crate::db::indexed_fs::persist_library_kind(
            sess.db().conn(),
            crate::db::indexed_fs::LibraryKind::LocalIndexed,
            Some(&r.id),
        )
        .unwrap();
        folders::create(sess.db().conn(), None, "Z_旧目录").unwrap();
        sess.close().unwrap();
    }
    let oplog_dir = existing_nas.path().join(NAS_SYNC_DIR_NAME).join("oplogs").join("dev-old");
    fs::create_dir_all(&oplog_dir).unwrap();
    fs::write(oplog_dir.join("0000000000001-0001.jsonl"), "").unwrap();

    let work2 = TempDir::new().unwrap();
    let work2_sess = LibrarySession::open(OpenOptions::new(work2.path())).unwrap();
    let init2 =
        init_nas_shared_library(work2_sess.db_path(), existing_nas.path(), Some("Existing")).unwrap();
    assert!(!init2.seeded_from_local_db, "已有 oplogs 的共享库严禁再用旧 library.db 生成初始快照");
    assert!(!existing_nas.path().join(NAS_SYNC_DIR_NAME).join("snapshots/checkpoint.json").exists());
    work2_sess.close().unwrap();
}


