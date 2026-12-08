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
