//! `watcher/mod.rs` 单元测试。
//!
//! 重点验证三件事：
//! 1. **静默窗口合批**：一次批量操作只产生一次回调，不是几千次
//! 2. **`stop()` 真的等待线程退出**：关库流程依赖这个保证
//! 3. **事件过滤**：无关事件（Access/Open）不得触发回调

use super::*;
use std::sync::atomic::AtomicUsize;
use std::sync::Mutex;
use std::time::Duration;

/// 记录回调次数与最后一次事件。
#[derive(Clone, Default)]
struct Recorder {
    calls: Arc<AtomicUsize>,
    events: Arc<Mutex<Vec<WatchEvent>>>,
}

impl Recorder {
    fn new() -> Self {
        Self::default()
    }

    fn callback(&self) -> ChangeCallback {
        let calls = self.calls.clone();
        let events = self.events.clone();
        Arc::new(move |ev: &WatchEvent| {
            calls.fetch_add(1, Ordering::SeqCst);
            events.lock().unwrap().push(ev.clone());
        })
    }

    fn count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn last(&self) -> Option<WatchEvent> {
        self.events.lock().unwrap().last().cloned()
    }
}

struct TmpLib {
    root: PathBuf,
}

impl TmpLib {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "miaopic-watch-test-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("images")).unwrap();
        std::fs::write(root.join("metadata.json"), r#"{"folders":[]}"#).unwrap();
        Self { root }
    }

    /// 造一个 `.info` 目录（含 metadata.json 与一张 png）。
    fn make_info(&self, id: &str) {
        let dir = self.root.join("images").join(format!("{id}.info"));
        std::fs::create_dir_all(&dir).unwrap();
        let png = crate::media::testdata::solid_png(8, 8, [1, 2, 3, 255]);
        std::fs::write(dir.join("x.png"), &png).unwrap();
        std::fs::write(
            dir.join("metadata.json"),
            format!(
                r#"{{"id":"{id}","name":"{id}","ext":"png","width":8,"height":8,"size":0}}"#
            ),
        )
        .unwrap();
    }
}

impl Drop for TmpLib {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// 等待条件成立，最多等 `timeout`。返回是否成立。
fn wait_until(timeout: Duration, mut f: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    f()
}

#[test]
fn config_prefers_images_subdir_when_present() {
    let lib = TmpLib::new("dir-images");
    let cfg = WatcherConfig::new("r1", &lib.root);
    assert_eq!(cfg.watch_dir(), lib.root.join("images"), "应优先监听 images/");
}

#[test]
fn config_falls_back_to_root_when_no_images_dir() {
    let lib = TmpLib::new("dir-root");
    std::fs::remove_dir_all(lib.root.join("images")).unwrap();

    let cfg = WatcherConfig::new("r1", &lib.root);
    assert_eq!(cfg.watch_dir(), lib.root, "没有 images/ 时应监听库根");
}

#[test]
fn start_rejects_nonexistent_root() {
    let cfg = WatcherConfig::new("r1", std::env::temp_dir().join("definitely-not-here-xyz"));
    let rec = Recorder::new();
    let err = Watcher::start(cfg, rec.callback()).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_VOLUME_OFFLINE);
}

#[test]
fn start_succeeds_on_valid_dir_and_reports_path() {
    let lib = TmpLib::new("start-ok");
    let cfg = WatcherConfig::new("root-abc", &lib.root);
    let rec = Recorder::new();

    let w = Watcher::start(cfg, rec.callback()).unwrap();
    assert_eq!(w.root_id(), "root-abc");
    assert!(w.watch_dir().is_dir());
    w.stop();
}

#[test]
fn created_dir_triggers_exactly_one_batched_callback() {
    let lib = TmpLib::new("batch");
    let mut cfg = WatcherConfig::new("r1", &lib.root);
    // 缩短静默窗口让测试快
    cfg.debounce = Duration::from_millis(150);

    let rec = Recorder::new();
    let w = Watcher::start(cfg, rec.callback()).unwrap();

    // 一次性造 3 个目录（模拟批量导入）
    for i in 0..3 {
        lib.make_info(&format!("B{i}"));
    }

    // 合批：500ms 内应该只回调一次
    assert!(
        wait_until(Duration::from_secs(5), || rec.count() >= 1),
        "应收到至少一次回调"
    );
    // 再等一段时间，确认没有后续的碎片回调
    std::thread::sleep(Duration::from_millis(400));

    let count = rec.count();
    assert!(
        count <= 2,
        "3 个目录应被合批成 1~2 次回调（收到 {count} 次）"
    );

    let last = rec.last().expect("应记录事件");
    assert_eq!(last.root_id, "r1");
    assert!(last.added + last.removed >= 1);
    assert!(!last.sample.is_empty(), "摘要不应为空");

    w.stop();
}

#[test]
fn stop_returns_quickly_and_no_more_callbacks_after() {
    let lib = TmpLib::new("stop");
    let mut cfg = WatcherConfig::new("r1", &lib.root);
    cfg.debounce = Duration::from_millis(100);

    let rec = Recorder::new();
    let w = Watcher::start(cfg, rec.callback()).unwrap();

    let t0 = std::time::Instant::now();
    w.stop();
    let elapsed = t0.elapsed();

    // 聚合线程的 recv_timeout 粒度是 50ms，stop 应在几百毫秒内返回
    assert!(
        elapsed < Duration::from_secs(2),
        "stop() 应快速返回，实际 {elapsed:?}"
    );

    let after_stop = rec.count();
    // 停止后再造变更，不应再有回调
    lib.make_info("AFTER");
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(
        rec.count(),
        after_stop,
        "stop() 之后不得再有回调（线程必须已退出）"
    );
}

#[test]
fn removed_dir_is_reported_as_removal() {
    let lib = TmpLib::new("removal");
    // 先建好，再交给监听器
    lib.make_info("GONE");

    let mut cfg = WatcherConfig::new("r1", &lib.root);
    cfg.debounce = Duration::from_millis(150);
    let rec = Recorder::new();
    let w = Watcher::start(cfg, rec.callback()).unwrap();

    // 删掉
    std::fs::remove_dir_all(lib.root.join("images").join("GONE.info")).unwrap();

    assert!(
        wait_until(Duration::from_secs(5), || {
            rec.last().map(|e| e.removed > 0).unwrap_or(false)
        }),
        "应上报删除事件，实际: {:?}",
        rec.last()
    );

    let last = rec.last().unwrap();
    assert!(last.removed >= 1);
    assert!(
        last.sample.iter().any(|s| s.starts_with('-')),
        "摘要应带 - 前缀: {:?}",
        last.sample
    );

    w.stop();
}

#[test]
fn is_relevant_accepts_create_remove_rename_close_write() {
    use notify::event::{AccessKind, CreateKind, ModifyKind, RemoveKind, RenameMode};

    let mk = |kind| Event {
        kind,
        paths: vec![PathBuf::from("/x")],
        attrs: Default::default(),
    };

    assert!(is_relevant(&mk(EventKind::Create(CreateKind::Folder))));
    assert!(is_relevant(&mk(EventKind::Create(CreateKind::File))));
    assert!(is_relevant(&mk(EventKind::Remove(RemoveKind::Folder))));
    assert!(is_relevant(&mk(EventKind::Modify(ModifyKind::Name(
        RenameMode::Both
    )))));
    assert!(is_relevant(&mk(EventKind::Access(AccessKind::Close(
        notify::event::AccessMode::Write
    )))));

    // 不关心的：打开文件、属性变化
    assert!(!is_relevant(&mk(EventKind::Access(AccessKind::Open(
        notify::event::AccessMode::Read
    )))));
    assert!(!is_relevant(&mk(EventKind::Modify(ModifyKind::Metadata(
        notify::event::MetadataKind::Any
    )))));
}

#[test]
fn summarize_counts_creates_and_removes_by_path() {
    use notify::event::{CreateKind, RemoveKind};

    let ev = |kind, p: &str| Event {
        kind,
        paths: vec![PathBuf::from(p)],
        attrs: Default::default(),
    };

    let events = vec![
        ev(EventKind::Create(CreateKind::Folder), "/lib/images/A.info"),
        // 同一路径的重复 Create 只算一次
        ev(EventKind::Create(CreateKind::Folder), "/lib/images/A.info"),
        ev(EventKind::Create(CreateKind::Folder), "/lib/images/B.info"),
        ev(EventKind::Remove(RemoveKind::Folder), "/lib/images/C.info"),
    ];

    let out = summarize(&events, "root-x").expect("应产出摘要");
    assert_eq!(out.added, 2, "A 与 B");
    assert_eq!(out.removed, 1, "C");
    assert_eq!(out.root_id, "root-x");
    assert!(out.sample.len() >= 3);
    assert!(out.sample.iter().any(|s| s == "+A.info"));
    assert!(out.sample.iter().any(|s| s == "-C.info"));
}

#[test]
fn summarize_returns_none_for_irrelevant_events() {
    use notify::event::AccessKind;

    let events = vec![Event {
        kind: EventKind::Access(AccessKind::Open(notify::event::AccessMode::Read)),
        paths: vec![PathBuf::from("/lib/images/A.info")],
        attrs: Default::default(),
    }];

    assert!(
        summarize(&events, "r").is_none(),
        "无增删语义的事件不应产出摘要"
    );
}

#[test]
fn summarize_caps_sample_at_ten() {
    use notify::event::CreateKind;

    let events: Vec<Event> = (0..40)
        .map(|i| Event {
            kind: EventKind::Create(CreateKind::Folder),
            paths: vec![PathBuf::from(format!("/lib/images/D{i}.info"))],
            attrs: Default::default(),
        })
        .collect();

    let out = summarize(&events, "r").unwrap();
    assert_eq!(out.added, 40, "计数应完整");
    assert!(out.sample.len() <= 20, "摘要应截断（10 条 × 最多 +- 两行）");
}

#[test]
fn drop_stops_the_thread() {
    let lib = TmpLib::new("drop");
    let mut cfg = WatcherConfig::new("r1", &lib.root);
    cfg.debounce = Duration::from_millis(100);

    let rec = Recorder::new();
    {
        let _w = Watcher::start(cfg, rec.callback()).unwrap();
        // 作用域结束 → Drop → 线程应被 join
    }

    let before = rec.count();
    lib.make_info("POST-DROP");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(rec.count(), before, "Drop 后不应再有回调");
}

#[test]
fn summarize_resolves_atomic_save_same_window_create_and_remove_by_disk_state() {
    use notify::event::{CreateKind, RemoveKind};

    let tmp = tempfile::TempDir::new().unwrap();
    let existing = tmp.path().join("saved.png");
    std::fs::write(&existing, b"new-content").unwrap();
    let deleted = tmp.path().join("gone.png");

    let events = vec![
        Event {
            kind: EventKind::Remove(RemoveKind::File),
            paths: vec![existing.clone()],
            attrs: Default::default(),
        },
        Event {
            kind: EventKind::Create(CreateKind::File),
            paths: vec![existing.clone()],
            attrs: Default::default(),
        },
        Event {
            kind: EventKind::Create(CreateKind::File),
            paths: vec![deleted.clone()],
            attrs: Default::default(),
        },
        Event {
            kind: EventKind::Remove(RemoveKind::File),
            paths: vec![deleted.clone()],
            attrs: Default::default(),
        },
    ];

    let out = summarize(&events, "r1").expect("应产出裁决后的摘要");
    assert_eq!(out.added, 1, "磁盘仍存在的原子保存文件只应算 Added");
    assert_eq!(out.removed, 1, "磁盘已消失的临时文件只应算 Removed");
    assert!(out
        .changes
        .iter()
        .any(|c| c.path == existing && c.kind == ChangeKind::Added));
    assert!(!out
        .changes
        .iter()
        .any(|c| c.path == existing && c.kind == ChangeKind::Removed));
    assert!(out
        .changes
        .iter()
        .any(|c| c.path == deleted && c.kind == ChangeKind::Removed));
}

#[test]
fn plain_indexed_root_watches_nested_subdirectories_recursively() {
    let tmp = tempfile::TempDir::new().unwrap();
    let nested = tmp.path().join("chars").join("portrait");
    std::fs::create_dir_all(&nested).unwrap();

    let mut cfg = WatcherConfig::new("r_plain", tmp.path());
    cfg.debounce = Duration::from_millis(120);
    assert!(!cfg.is_eagle_layout());

    let rec = Recorder::new();
    let w = Watcher::start(cfg, rec.callback()).unwrap();

    let img_path = nested.join("hero.png");
    let png = crate::media::testdata::solid_png(8, 8, [10, 20, 30, 255]);
    std::fs::write(&img_path, &png).unwrap();

    assert!(
        wait_until(Duration::from_secs(5), || {
            rec.last().is_some_and(|e| e.added > 0)
        }),
        "普通索引库应递归感知子目录内新增文件"
    );
    w.stop();
}

#[test]
fn is_eagle_layout_requires_both_images_dir_and_metadata_json() {
    let tmp = tempfile::TempDir::new().unwrap();

    // 1) 普通目录包含 images/ 子目录但缺少根 metadata.json：不得误判为 Eagle 库
    std::fs::create_dir_all(tmp.path().join("images")).unwrap();
    let cfg = WatcherConfig::new("r_plain_images", tmp.path());
    assert!(!cfg.is_eagle_layout(), "仅含 images/ 目录不得判为 Eagle 布局");
    assert_eq!(cfg.watch_dir(), tmp.path(), "普通库含 images/ 仍应监听库根目录");

    // 2) 补齐 metadata.json 后识别为 Eagle 布局
    std::fs::write(tmp.path().join("metadata.json"), r#"{"folders":[]}"#).unwrap();
    assert!(cfg.is_eagle_layout(), "同时存在 images/ 与 metadata.json 应判为 Eagle 布局");
    assert_eq!(cfg.watch_dir(), tmp.path().join("images"));

    // 3) 仅存在 metadata.json 无 images/ 目录：非 Eagle 布局
    std::fs::remove_dir_all(tmp.path().join("images")).unwrap();
    assert!(!cfg.is_eagle_layout(), "仅有 metadata.json 无 images/ 不得判为 Eagle 布局");
    assert_eq!(cfg.watch_dir(), tmp.path());
}

#[test]
fn internal_meta_filter_ignores_miaopic_db_wal_and_part_files() {
    assert!(is_internal_meta_path(Path::new("/lib/miaopic.db")));
    assert!(is_internal_meta_path(Path::new("/lib/miaopic.db-wal")));
    assert!(is_internal_meta_path(Path::new("/lib/miaopic.db-shm")));
    assert!(is_internal_meta_path(Path::new("/lib/miaopic.db-journal")));
    assert!(is_internal_meta_path(Path::new("/lib/images/ab/photo.png.part")));
    assert!(!is_internal_meta_path(Path::new("/lib/images/ab/photo.png")));
}

#[test]
fn remove_event_on_still_existing_path_degrades_to_modified_and_never_marks_offline() {
    use notify::event::RemoveKind;

    let tmp = tempfile::TempDir::new().unwrap();
    let live_img = tmp.path().join("recreated.png");
    let png = crate::media::testdata::solid_png(8, 8, [120, 80, 200, 255]);
    std::fs::write(&live_img, &png).unwrap();

    // 1) 防抖层：仅收到 Remove 但刷新时路径已重建存在，必须输出 Modified 而非 Removed
    let events = vec![Event {
        kind: EventKind::Remove(RemoveKind::File),
        paths: vec![live_img.clone()],
        attrs: Default::default(),
    }];
    let out = summarize(&events, "r_live").expect("应产出变更事件");
    assert_eq!(out.removed, 0);
    assert_eq!(out.added, 1);
    assert_eq!(out.changes[0].kind, ChangeKind::Modified);

    // 2) scan 层防御：即便外部直接传入针对在线路径的 ChangeKind::Removed，也不得将在线素材误标为离线
    let db_path = tmp.path().join("watch_live.db");
    let mut db = crate::db::Db::open(&db_path, crate::db::OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    let root = crate::db::roots::create(
        db.conn(),
        crate::db::roots::NewLibraryRoot {
            name: "idx",
            root_path: &tmp.path().to_string_lossy().replace('\\', "/"),
            volume_id: None,
            mode: crate::db::roots::RootMode::Indexed,
        },
    )
    .unwrap();
    let mut scan_opts = crate::sync::disk_scan::DiskScanOptions::local_indexed();
    crate::sync::disk_scan::scan_disk(db.conn_mut(), &root.id, tmp.path(), &mut scan_opts).unwrap();

    apply_changes(
        db.conn_mut(),
        &root.id,
        tmp.path(),
        &[FsChange {
            kind: ChangeKind::Removed,
            path: live_img,
        }],
    )
    .unwrap();

    let offline: i64 = db
        .conn()
        .query_row("SELECT is_offline FROM assets WHERE file_name = 'recreated.png'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(offline, 0, "磁盘仍存在的在线文件绝不得被误标为 is_offline = 1");
}

