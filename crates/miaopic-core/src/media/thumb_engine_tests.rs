use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::time::Duration;

use super::*;
use crate::media::testdata;

fn make_engine() -> (tempfile::TempDir, Arc<ThumbEngine>) {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = ThumbEngine::new(tmp.path().join("cache"), ThumbEngineConfig::default()).unwrap();
    (tmp, engine)
}

#[test]
fn bucket_layout_passthrough_skip_and_premultiplied_output() {
    let (tmp, engine) = make_engine();

    // 1) 大 PNG (1600×900) -> 必生成磁盘 WebP，位于 thumbs/512/<h0..2>/<hash>.webp
    let big_src = tmp.path().join("big.png");
    std::fs::write(&big_src, testdata::solid_png(1600, 900, [200, 100, 50, 128])).unwrap();

    let req = ThumbRequest {
        asset_id: "asset/big1".into(),
        source_path: big_src.clone(),
        known_file_hash: None,
        bucket: 512,
        tier: ThumbTier::Speed,
        display_tier: DisplayTier::L,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: false,
    };
    let cancel = AtomicBool::new(false);
    let out = engine.resolve_blocking(&req, &cancel).unwrap();
    assert!(!out.from_cache);
    assert!(!out.upgrade_pending);
    let expected = crate::media::plan_thumb_geometry(1600, 900, 512, ThumbTier::Speed);
    assert_eq!((out.pixels.width, out.pixels.height), (expected.target_w, expected.target_h));
    assert!(
        out.pixels.cache_path.to_string_lossy().contains("512"),
        "路径应落入 512 像素桶: {}",
        out.pixels.cache_path.display()
    );
    // 验证预乘 Alpha：a ≈ 128 -> R ≈ 200 * 128 / 255 ≈ 100（显著低于直通 200）
    let r0 = out.pixels.rgba_premul[0];
    let a0 = out.pixels.rgba_premul[3];
    assert!(a0 > 100 && a0 < 155, "alpha 异常: {a0}");
    assert!(r0 < 130, "应为预乘 Alpha 像素，实际 R={r0} A={a0}");

    // 二次走内存 LRU 0ms 零拷贝命中
    let hit = engine.try_memory_hit(&req).expect("应命中 Rust 内存 LRU");
    assert!(hit.from_cache);
    assert!(Arc::ptr_eq(&hit.pixels.rgba_premul, &out.pixels.rgba_premul));

    // 2) 小 PNG (120×80, <512KB) -> 命中直通跳过规则，不写磁盘缩略图
    let small_src = tmp.path().join("icon.png");
    std::fs::write(&small_src, testdata::solid_png(120, 80, [10, 20, 30, 255])).unwrap();
    let before_files = engine.stats().disk.file_count;
    let small_req = ThumbRequest {
        asset_id: "asset/small1".into(),
        source_path: small_src,
        known_file_hash: None,
        bucket: 512,
        tier: ThumbTier::Quality,
        display_tier: DisplayTier::L,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: false,
    };
    let small_out = engine.resolve_blocking(&small_req, &cancel).unwrap();
    assert_eq!((small_out.pixels.width, small_out.pixels.height), (120, 80));
    assert_eq!(
        engine.stats().disk.file_count,
        before_files,
        "小位图应直通原图、不写磁盘 WebP 缓存"
    );
}

#[test]
fn lazy_upgrade_returns_old_thumb_immediately_and_notifies_when_upgraded() {
    let (tmp, engine) = make_engine();
    let src = tmp.path().join("poster.png");
    std::fs::write(&src, testdata::solid_png(1600, 1200, [40, 120, 220, 255])).unwrap();

    let (tx, rx) = mpsc::channel();
    engine.set_upgrade_listener(Some(Arc::new(move |ev| {
        let _ = tx.send(ev);
    })));

    // 1) 先用性能档 384 落盘
    let speed_req = ThumbRequest {
        asset_id: "asset/lazy1".into(),
        source_path: src.clone(),
        known_file_hash: None,
        bucket: 384,
        tier: ThumbTier::Speed,
        display_tier: DisplayTier::S,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: false,
    };
    let cancel = AtomicBool::new(false);
    let expected_speed = crate::media::plan_thumb_geometry(1600, 1200, 384, ThumbTier::Speed);
    let expected_quality = crate::media::plan_thumb_geometry(1600, 1200, 768, ThumbTier::Quality);
    let r1 = engine.resolve_blocking(&speed_req, &cancel).unwrap();
    assert_eq!(r1.pixels.width, expected_speed.target_w);
    assert!(!r1.upgrade_pending);

    // 2) 切到质量档 768（不清空缓存！）-> 立刻返回 384 占位图 + 后台触发懒升级
    engine.reconfigure(ThumbEngineConfig {
        tier: ThumbTier::Quality,
        display_tier: DisplayTier::L,
        ..Default::default()
    });
    let quality_req = ThumbRequest {
        asset_id: "asset/lazy1".into(),
        source_path: src,
        known_file_hash: None,
        bucket: 768,
        tier: ThumbTier::Quality,
        display_tier: DisplayTier::L,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: false,
    };
    let r2 = engine.resolve_blocking(&quality_req, &cancel).unwrap();
    assert!(r2.from_cache, "切换档位应立即复用旧缩略图占位");
    assert!(r2.upgrade_pending, "应投递后台懒升级任务");
    assert_eq!(r2.pixels.width, expected_speed.target_w);

    // 3) 等待低优后台懒升级完成并收到精准单卡片通知
    let ev = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("应收到 thumb:upgraded 懒升级完成事件");
    assert_eq!(ev.asset_id, "asset/lazy1");
    assert_eq!(ev.bucket, 768);
    assert_eq!(ev.tier, ThumbTier::Quality);
    assert_eq!(ev.thumb_width, expected_quality.target_w);

    // 4) 单卡片刷新版本后直接 0ms 命中新质量档内存 LRU
    let r3 = engine
        .try_memory_hit(&quality_req)
        .expect("升级后应直接命中新质量档内存缓存");
    assert_eq!(r3.pixels.width, expected_quality.target_w);
    assert_eq!(r3.pixels.tier, ThumbTier::Quality);
}

#[test]
fn extreme_long_image_sets_cropped_flag_and_persists_to_sqlite() {
    let (tmp, engine) = make_engine();
    let src = tmp.path().join("tall.png");
    // 200×2400 (R = 0.083 < 0.4), bucket=512 -> short=200 (不放大), scaled_h=2400 > 1600 (Speed) -> 顶部裁切!
    std::fs::write(&src, testdata::solid_png(200, 2400, [80, 180, 90, 255])).unwrap();

    let req = ThumbRequest {
        asset_id: "asset/tall1".into(),
        source_path: src,
        known_file_hash: None,
        bucket: 512,
        tier: ThumbTier::Speed,
        display_tier: DisplayTier::L,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: false,
    };
    let cancel = AtomicBool::new(false);
    let out = engine.resolve_blocking(&req, &cancel).unwrap();
    assert!(out.pixels.is_cropped, "超长图超出性能档硬上限应标记 is_cropped");
    assert_eq!((out.pixels.width, out.pixels.height), (200, 1600));
}

#[test]
fn quality_idle_lod_does_not_overwrite_disk_thumb() {
    let (tmp, engine) = make_engine();
    let src = tmp.path().join("hd.png");
    std::fs::write(&src, testdata::solid_png(2000, 1000, [15, 95, 195, 255])).unwrap();

    let cancel = AtomicBool::new(false);
    let lod_req = ThumbRequest {
        asset_id: "asset/hd1".into(),
        source_path: src,
        known_file_hash: None,
        bucket: 512,
        tier: ThumbTier::Quality,
        display_tier: DisplayTier::L,
        priority: ThumbPriority::High,
        lod_max_edge: 1280,
        requested_edge: 0,
        cache_only: false,
    };
    let out = engine.resolve_blocking(&lod_req, &cancel).unwrap();
    assert_eq!((out.pixels.width, out.pixels.height), (1280, 640));
    assert_eq!(engine.stats().disk.file_count, 0, "静止 LOD 不得污染磁盘缩略图");
}

#[test]
fn lifo_scheduler_cancels_preempted_task_cleanly() {
    let (_tmp, engine) = make_engine();
    let cancel = AtomicBool::new(true);
    let req = ThumbRequest {
        asset_id: "asset/cancel1".into(),
        source_path: PathBuf::from("nonexistent.png"),
        known_file_hash: None,
        bucket: 512,
        tier: ThumbTier::Speed,
        display_tier: DisplayTier::L,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: false,
    };
    let err = engine.resolve_blocking(&req, &cancel).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_CANCELLED);
}

#[test]
fn disk_lru_evicts_old_low_tier_entries_first() {
    let (tmp, engine) = make_engine();
    let cancel = AtomicBool::new(false);
    for i in 0..4u8 {
        let p = tmp.path().join(format!("img_{i}.png"));
        // 构造含渐变纹理的大图确保 WebP 文件体积非微不足道
        let mut rgba = Vec::with_capacity(1024 * 1024 * 4);
        for y in 0..1024u32 {
            for x in 0..1024u32 {
                rgba.extend_from_slice(&[
                    ((x.wrapping_mul(3) + u32::from(i) * 40) % 256) as u8,
                    ((y.wrapping_mul(5) + x) % 256) as u8,
                    ((x ^ y) % 256) as u8,
                    255,
                ]);
            }
        }
        let img = image::RgbaImage::from_raw(1024, 1024, rgba).unwrap();
        let mut png_buf = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png_buf), image::ImageFormat::Png)
            .unwrap();
        std::fs::write(&p, png_buf).unwrap();

        let req = ThumbRequest {
            asset_id: format!("asset/evict_{i}"),
            source_path: p,
            known_file_hash: None,
            bucket: if i < 2 { 384 } else { 768 },
            tier: if i < 2 {
                ThumbTier::Speed
            } else {
                ThumbTier::Quality
            },
            display_tier: DisplayTier::L,
            priority: ThumbPriority::High,
            lod_max_edge: 0,
            requested_edge: 0,
            cache_only: false,
        };
        engine.resolve_blocking(&req, &cancel).unwrap();
    }

    let before = engine.stats().disk;
    assert_eq!(before.file_count, 4);
    assert!(before.total_bytes > 0);

    // 用底层 index 直接触发极小配额淘汰，验证低档位旧桶优先淘汰
    let report = engine
        .index
        .evict_to_quota(&engine.cache, before.total_bytes / 2, 768, ThumbTier::Quality)
        .unwrap();
    assert!(report.evicted_files >= 1);
    assert!(report.remaining_bytes < before.total_bytes);
}

#[test]
fn nas_l25_hydrates_without_decoding_original_and_writes_back_async() {
    let tmp = tempfile::TempDir::new().unwrap();
    let nas_sync_dir = tmp.path().join("nas_sync");
    std::fs::create_dir_all(&nas_sync_dir).unwrap();

    // 1) 老成员 Alice 浏览 NAS 大图 -> 生成本地 768px Quality 并异步回传到 NAS L2.5
    let alice_engine = ThumbEngine::new(
        tmp.path().join("alice_cache"),
        ThumbEngineConfig {
            tier: ThumbTier::Quality,
            display_tier: DisplayTier::L,
            sync_thumbs_dir: Some(nas_sync_dir.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let nas_orig = tmp.path().join("nas_poster.png");
    let orig_bytes = testdata::solid_png(1600, 1000, [90, 140, 210, 255]);
    let known_hash = crate::media::cache::content_hash(&orig_bytes);
    std::fs::write(&nas_orig, &orig_bytes).unwrap();

    let cancel = AtomicBool::new(false);
    let alice_out = alice_engine
        .resolve_blocking(
            &ThumbRequest {
                asset_id: "asset/nas1".into(),
                source_path: nas_orig.clone(),
                known_file_hash: Some(known_hash.clone()),
                bucket: 768,
                tier: ThumbTier::Quality,
                display_tier: DisplayTier::L,
                priority: ThumbPriority::High,
                lod_max_edge: 0,
                requested_edge: 0,
                cache_only: false,
            },
            &cancel,
        )
        .unwrap();
    let expected_nas = crate::media::plan_thumb_geometry(1600, 1000, 768, ThumbTier::Quality);
    assert_eq!((alice_out.pixels.width, alice_out.pixels.height), (expected_nas.target_w, expected_nas.target_h));

    // 等待异步低优回传落盘到 NAS L2.5
    let nas_cache = CacheStore::new(&nas_sync_dir);
    for _ in 0..100 {
        if nas_cache.contains_bucket_thumb(768, &known_hash) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        nas_cache.contains_bucket_thumb(768, &known_hash),
        "Alice 生成的缩略图应异步回传至 NAS L2.5 768 桶"
    );
    assert!(alice_engine.stats().shared.nas_uploaded >= 1);

    // 2) 新成员 Bob 使用坏字节假原图路径（仅保留有效 mtime）+ 已知 known_file_hash：
    // 若走 L3 读原图必然解码失败；命中 NAS L2.5 则完全免读原图直接拷贝回填本机 SSD 并出图！
    let decoy_orig = tmp.path().join("decoy_unreadable_orig.psd");
    std::fs::write(&decoy_orig, b"NOT_A_VALID_IMAGE_AT_ALL").unwrap();

    let bob_engine = ThumbEngine::new(
        tmp.path().join("bob_cache"),
        ThumbEngineConfig {
            tier: ThumbTier::Quality,
            display_tier: DisplayTier::L,
            sync_thumbs_dir: Some(nas_sync_dir.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let bob_out = bob_engine
        .resolve_blocking(
            &ThumbRequest {
                asset_id: "asset/nas1".into(),
                source_path: decoy_orig,
                known_file_hash: Some(known_hash.clone()),
                bucket: 768,
                tier: ThumbTier::Quality,
                display_tier: DisplayTier::L,
                priority: ThumbPriority::High,
                lod_max_edge: 0,
                requested_edge: 0,
                cache_only: false,
            },
            &cancel,
        )
        .unwrap();
    assert!(bob_out.from_cache, "Bob 应直接命中 NAS L2.5 共享缩略图");
    assert!(!bob_out.upgrade_pending);
    assert_eq!((bob_out.pixels.width, bob_out.pixels.height), (expected_nas.target_w, expected_nas.target_h));
    assert!(bob_engine.cache.contains_bucket_thumb(768, &known_hash));
    assert_eq!(bob_engine.stats().shared.nas_hydrated, 1);
    assert_eq!(bob_engine.stats().disk.file_count, 1);

    alice_engine.shutdown();
    bob_engine.shutdown();
}

#[test]
fn nas_l25_low_bucket_placeholder_triggers_lazy_upgrade_and_writes_high_bucket_back() {
    let tmp = tempfile::TempDir::new().unwrap();
    let nas_sync_dir = tmp.path().join("nas_sync");
    std::fs::create_dir_all(&nas_sync_dir).unwrap();

    let nas_orig = tmp.path().join("shared_art.png");
    let orig_bytes = testdata::solid_png(1600, 1200, [210, 80, 60, 255]);
    let known_hash = crate::media::cache::content_hash(&orig_bytes);
    std::fs::write(&nas_orig, &orig_bytes).unwrap();

    // 1) 1080p 性能档同事先上传 384px 共享缩略图到 NAS
    let fhd_engine = ThumbEngine::new(
        tmp.path().join("fhd_cache"),
        ThumbEngineConfig {
            tier: ThumbTier::Speed,
            display_tier: DisplayTier::S,
            sync_thumbs_dir: Some(nas_sync_dir.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let cancel = AtomicBool::new(false);
    fhd_engine
        .resolve_blocking(
            &ThumbRequest {
                asset_id: "asset/art1".into(),
                source_path: nas_orig.clone(),
                known_file_hash: Some(known_hash.clone()),
                bucket: 384,
                tier: ThumbTier::Speed,
                display_tier: DisplayTier::S,
                priority: ThumbPriority::High,
                lod_max_edge: 0,
                requested_edge: 0,
                cache_only: false,
            },
            &cancel,
        )
        .unwrap();

    let nas_cache = CacheStore::new(&nas_sync_dir);
    for _ in 0..100 {
        if nas_cache.contains_bucket_thumb(384, &known_hash) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(nas_cache.contains_bucket_thumb(384, &known_hash));

    // 2) 4K 质量档新同事请求 768px -> 立刻返回 384px 占位 + 后台懒升级至 768px 并回传 NAS 768 桶
    let uhd_engine = ThumbEngine::new(
        tmp.path().join("uhd_cache"),
        ThumbEngineConfig {
            tier: ThumbTier::Quality,
            display_tier: DisplayTier::L,
            sync_thumbs_dir: Some(nas_sync_dir.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let (tx, rx) = mpsc::channel();
    uhd_engine.set_upgrade_listener(Some(Arc::new(move |ev| {
        let _ = tx.send(ev);
    })));

    let r1 = uhd_engine
        .resolve_blocking(
            &ThumbRequest {
                asset_id: "asset/art1".into(),
                source_path: nas_orig,
                known_file_hash: Some(known_hash.clone()),
                bucket: 768,
                tier: ThumbTier::Quality,
                display_tier: DisplayTier::L,
                priority: ThumbPriority::High,
                lod_max_edge: 0,
                requested_edge: 0,
                cache_only: false,
            },
            &cancel,
        )
        .unwrap();
    assert!(r1.from_cache);
    assert!(r1.upgrade_pending);
    let expected_s = crate::media::plan_thumb_geometry(1600, 1200, 384, ThumbTier::Speed);
    assert_eq!(r1.pixels.width, expected_s.target_w);

    let ev = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("应完成 384 -> 768 懒升级通知");
    assert_eq!(ev.bucket, 768);
    assert_eq!(ev.tier, ThumbTier::Quality);

    for _ in 0..100 {
        if nas_cache.contains_bucket_thumb(768, &known_hash) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        nas_cache.contains_bucket_thumb(768, &known_hash),
        "升级后的 768px Quality 应回传至 NAS 供后续同事直接命中"
    );

    fhd_engine.shutdown();
    uhd_engine.shutdown();
}

#[test]
fn nas_prewarm_hydrates_local_ssd_and_registers_sqlite() {
    let tmp = tempfile::TempDir::new().unwrap();
    let nas_root = tmp.path().join("nas_root");
    let nas_sync = nas_root.join(".miaopic-sync");
    std::fs::create_dir_all(&nas_sync).unwrap();

    // 准备真实 NAS 共享库（Alice 初始化 + 扫盘 + 生成 NAS L2.5 WebP）
    let img_path = nas_root.join("hero.png");
    let img_bytes = testdata::solid_png(1400, 900, [30, 170, 120, 255]);
    let hash = crate::media::cache::content_hash(&img_bytes);
    std::fs::write(&img_path, &img_bytes).unwrap();

    let bob_local = tmp.path().join("bob_local");
    std::fs::create_dir_all(&bob_local).unwrap();
    let sess = crate::db::LibrarySession::open(crate::db::OpenOptions::new(&bob_local)).unwrap();
    let bob_db = sess.db_path().to_path_buf();
    let _ = sess.close();
    let init = crate::sync::nas_indexed::init_nas_shared_library(&bob_db, &nas_root, Some("团队库"))
        .unwrap();
    {
        let mut db = crate::db::Db::open(&bob_db, crate::db::OpenMode::ReadWrite).unwrap();
        crate::sync::nas_indexed::scan_nas_disk(
            db.conn_mut(),
            &init.root_id,
            &nas_root,
            &init.library_id,
        )
        .unwrap();
    }

    // 在 NAS L2.5 放入一份 768px WebP 缩略图
    let decoded = crate::media::decode::decode(crate::media::ImageFormat::Png, &img_bytes).unwrap();
    let plan = crate::media::plan_thumb_geometry(decoded.width, decoded.height, 768, ThumbTier::Quality);
    let resized = crate::media::resize::resize_for_thumb(&decoded, &plan, ThumbTier::Quality).unwrap();
    let webp = crate::media::resize::encode_webp_with_config(&resized, ThumbTier::Quality.webp_config());
    CacheStore::new(&nas_sync)
        .write_bucket_thumb(768, &hash, &webp, true)
        .unwrap();

    // Bob 启动后台预热 -> 应拷贝到 Bob 本机 SSD 并写入 thumb_cache.db
    let bob_engine = ThumbEngine::new(
        tmp.path().join("bob_cache"),
        ThumbEngineConfig {
            tier: ThumbTier::Quality,
            display_tier: DisplayTier::L,
            disk_quota_mb: 1024,
            sync_thumbs_dir: Some(nas_sync.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    bob_engine.start_nas_prewarm(bob_db, nas_sync);

    for _ in 0..150 {
        let st = bob_engine.stats();
        if !st.shared.prewarm_active && st.shared.prewarm_total > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    let st = bob_engine.stats();
    assert!(!st.shared.prewarm_active);
    assert_eq!(st.shared.prewarm_total, 1);
    assert_eq!(st.shared.prewarm_done, 1);
    assert_eq!(st.shared.nas_hydrated, 1);
    assert_eq!(st.disk.file_count, 1);
    assert!(bob_engine.cache.contains_bucket_thumb(768, &hash));

    bob_engine.shutdown();
}

#[test]
fn extreme_portrait_requested_edge_preserves_short_edge_crispness() {
    let tmp = tempfile::TempDir::new().unwrap();
    let img_path = tmp.path().join("tall_banner.png");
    std::fs::write(&img_path, testdata::solid_png(600, 2400, [40, 120, 220, 255])).unwrap();

    let engine = ThumbEngine::new(
        tmp.path().join("cache"),
        ThumbEngineConfig {
            tier: ThumbTier::Quality,
            display_tier: DisplayTier::L,
            disk_quota_mb: 256,
            sync_thumbs_dir: None,
            ..Default::default()
        },
    )
    .unwrap();
    let cancel = AtomicBool::new(false);
    let r = engine
        .resolve_blocking(
            &ThumbRequest {
                asset_id: "asset/tall".into(),
                source_path: img_path,
                known_file_hash: None,
                bucket: 768,
                tier: ThumbTier::Quality,
                display_tier: DisplayTier::L,
                priority: ThumbPriority::High,
                lod_max_edge: 0,
                requested_edge: 384,
                cache_only: false,
            },
            &cancel,
        )
        .unwrap();

    // 极端长图 (600x2400) 传入 requested_edge=384 时不得按长边压扁成 96x384，短边必须保持清晰 (0.72×384=276 >= 270px)
    assert!(
        r.pixels.width >= 270,
        "长图短边被过度压扁：得到 {}x{}",
        r.pixels.width,
        r.pixels.height
    );
    engine.shutdown();
}

#[test]
fn external_edit_with_stale_known_hash_regenerates_without_poisoning_db() {
    let tmp = tempfile::TempDir::new().unwrap();
    let img_path = tmp.path().join("editable.png");
    let red_bytes = testdata::solid_png(320, 240, [240, 20, 20, 255]);
    let old_hash = crate::media::cache::content_hash(&red_bytes);
    std::fs::write(&img_path, &red_bytes).unwrap();

    let engine = ThumbEngine::new(
        tmp.path().join("cache"),
        ThumbEngineConfig {
            tier: ThumbTier::Quality,
            display_tier: DisplayTier::L,
            disk_quota_mb: 256,
            sync_thumbs_dir: None,
            ..Default::default()
        },
    )
    .unwrap();
    let cancel = AtomicBool::new(false);

    let r1 = engine
        .resolve_blocking(
            &ThumbRequest {
                asset_id: "asset/edit1".into(),
                source_path: img_path.clone(),
                known_file_hash: Some(old_hash.clone()),
                bucket: 512,
                tier: ThumbTier::Quality,
                display_tier: DisplayTier::M,
                priority: ThumbPriority::High,
                lod_max_edge: 0,
                requested_edge: 0,
                cache_only: false,
            },
            &cancel,
        )
        .unwrap();
    assert!(
        r1.pixels.rgba_premul[0] > 180 && r1.pixels.rgba_premul[1] < 80,
        "首次应输出红色缩略图"
    );

    // 外部工具原地覆写文件内容并推进 mtime，但调用方仍传入过时的 known_file_hash
    let green_bytes = testdata::solid_png(320, 240, [20, 230, 40, 255]);
    let new_hash = crate::media::cache::content_hash(&green_bytes);
    assert_ne!(old_hash, new_hash);
    std::fs::write(&img_path, &green_bytes).unwrap();
    let future_time = std::time::SystemTime::now() + Duration::from_secs(10);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&img_path)
        .unwrap()
        .set_modified(future_time)
        .unwrap();

    let r2 = engine
        .resolve_blocking(
            &ThumbRequest {
                asset_id: "asset/edit1".into(),
                source_path: img_path,
                known_file_hash: Some(old_hash),
                bucket: 512,
                tier: ThumbTier::Quality,
                display_tier: DisplayTier::M,
                priority: ThumbPriority::High,
                lod_max_edge: 0,
                requested_edge: 0,
                cache_only: false,
            },
            &cancel,
        )
        .unwrap();
    assert!(
        r2.pixels.rgba_premul[1] > 180 && r2.pixels.rgba_premul[0] < 80,
        "mtime 变更后必须跳过过时 known_file_hash 并重生成新绿色缩略图，实际 RGB=({},{},{})",
        r2.pixels.rgba_premul[0],
        r2.pixels.rgba_premul[1],
        r2.pixels.rgba_premul[2]
    );
    assert_eq!(r2.pixels.source_hash, new_hash);
    engine.shutdown();
}

#[test]
fn shared_hash_quota_eviction_preserves_disk_file_for_other_asset() {
    let tmp = tempfile::TempDir::new().unwrap();
    let cache = CacheStore::new(tmp.path().join("cache"));
    let db = crate::media::thumb_db::ThumbCacheIndex::open(
        &tmp.path().join("cache").join("thumb_cache.db"),
    )
    .unwrap();

    let shared_hash = "deadbeef0123456789abcdef01234567";
    let other_hash = "cafebabe0123456789abcdef01234567";
    let payload = vec![0x52u8; 4096];
    let thumb_path = cache
        .write_bucket_thumb(768, shared_hash, &payload, true)
        .unwrap();
    let other_path = cache
        .write_bucket_thumb(768, other_hash, &payload, true)
        .unwrap();
    assert!(thumb_path.exists());
    assert!(other_path.exists());

    // 两个重复素材共享同一个 (bucket=768, source_hash) 磁盘文件，另加一个独立文件
    db.upsert(&crate::media::thumb_db::ThumbCacheRecord {
        asset_id: "asset/dup1".into(),
        file_mtime_ns: 1000,
        bucket_size: 768,
        tier: ThumbTier::Quality,
        thumb_width: 768,
        thumb_height: 576,
        is_cropped: false,
        byte_size: payload.len() as u64,
        last_accessed_at: 100,
        source_hash: shared_hash.into(),
        color_pipe_ver: crate::media::thumb_db::COLOR_PIPE_VERSION,
    })
    .unwrap();
    db.upsert(&crate::media::thumb_db::ThumbCacheRecord {
        asset_id: "asset/other".into(),
        file_mtime_ns: 1500,
        bucket_size: 768,
        tier: ThumbTier::Quality,
        thumb_width: 768,
        thumb_height: 576,
        is_cropped: false,
        byte_size: payload.len() as u64,
        last_accessed_at: 150,
        source_hash: other_hash.into(),
        color_pipe_ver: crate::media::thumb_db::COLOR_PIPE_VERSION,
    })
    .unwrap();
    db.upsert(&crate::media::thumb_db::ThumbCacheRecord {
        asset_id: "asset/dup2".into(),
        file_mtime_ns: 2000,
        bucket_size: 768,
        tier: ThumbTier::Quality,
        thumb_width: 768,
        thumb_height: 576,
        is_cropped: false,
        byte_size: payload.len() as u64,
        last_accessed_at: 200,
        source_hash: shared_hash.into(),
        color_pipe_ver: crate::media::thumb_db::COLOR_PIPE_VERSION,
    })
    .unwrap();

    // 共享 source_hash 不得重复计费：3 条资产记录仅占用 2 个物理文件（8192B 而非 12288B）
    let st = db.disk_stats();
    assert_eq!(st.file_count, 2);
    assert_eq!(st.total_bytes, 8192);

    // 配额 5000B（目标 4500B）刚好只容 1 个 4096B 物理文件：
    // 先删最旧的 dup1（引用计数 2->1，不删共享文件、不释放字节），再删 other（释放 4096B -> 4096 <= 4500）
    let rep = db
        .evict_to_quota(&cache, 5000, 768, ThumbTier::Quality)
        .unwrap();
    assert_eq!(rep.evicted_files, 1);
    assert_eq!(rep.freed_bytes, 4096);
    assert_eq!(rep.remaining_bytes, 4096);
    assert!(db.get("asset/dup1").is_none());
    assert!(db.get("asset/other").is_none());
    assert!(db.get("asset/dup2").is_some());
    assert!(!other_path.exists(), "无引用的独立缩略图文件应被删除");
    assert!(
        thumb_path.exists(),
        "仍有另一条资产引用相同 (bucket, source_hash)，LRU 淘汰不得删除共享磁盘缩略图"
    );
}

#[test]
fn bg_pregen_generates_disk_thumbs_without_polluting_lru_and_cache_only_hits() {
    let tmp = tempfile::TempDir::new().unwrap();
    let lib_dir = tmp.path().join("lib");
    std::fs::create_dir_all(&lib_dir).unwrap();

    // 准备真实素材库并插入 2 张大图（超出直通跳过阈值，必落盘 WebP）
    let img_a = lib_dir.join("a.png");
    let img_b = lib_dir.join("b.png");
    let bytes_a = testdata::solid_png(1600, 1200, [220, 60, 40, 255]);
    let bytes_b = testdata::solid_png(1400, 1000, [40, 140, 220, 255]);
    std::fs::write(&img_a, &bytes_a).unwrap();
    std::fs::write(&img_b, &bytes_b).unwrap();

    let sess = crate::db::LibrarySession::open(crate::db::OpenOptions::new(&lib_dir)).unwrap();
    let db_path = sess.db_path().to_path_buf();
    let _ = sess.close();
    {
        let db = crate::db::Db::open(&db_path, crate::db::OpenMode::ReadWrite).unwrap();
        let root = crate::db::roots::create(
            db.conn(),
            crate::db::roots::NewLibraryRoot {
                name: "测试库",
                root_path: &lib_dir.to_string_lossy().replace('\\', "/"),
                volume_id: None,
                mode: crate::db::roots::RootMode::Indexed,
            },
        )
        .unwrap();
        for (idx, (name, bytes)) in [("a.png", &bytes_a), ("b.png", &bytes_b)]
            .into_iter()
            .enumerate()
        {
            let h = crate::media::cache::content_hash(bytes);
            db.conn()
                .execute(
                    "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, mtime_ms, file_hash, natural_width, natural_height, aspect_ratio, imported_at, updated_at, is_trashed, is_offline)
                     VALUES (?1, ?2, ?3, ?3, 'png', ?4, 0, ?5, 1600, 1200, 1.333, ?6, ?6, 0, 0)",
                    rusqlite::params![
                        format!("id_{idx}"),
                        root.id,
                        name,
                        bytes.len() as i64,
                        h,
                        1000 + idx as i64
                    ],
                )
                .unwrap();
        }
        let _ = db.close();
    }

    let engine = ThumbEngine::new(
        tmp.path().join("cache"),
        ThumbEngineConfig {
            tier: ThumbTier::Quality,
            display_tier: DisplayTier::L,
            disk_quota_mb: 1024,
            sync_thumbs_dir: None,
            ..Default::default()
        },
    )
    .unwrap();

    // 1) 预生成前 cache_only 必为快速未命中（不读原图）
    let cancel = AtomicBool::new(false);
    let miss_req = ThumbRequest {
        asset_id: "asset/id_0".into(),
        source_path: img_a.clone(),
        known_file_hash: None,
        bucket: 512,
        tier: ThumbTier::Quality,
        display_tier: DisplayTier::L,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: true,
    };
    assert_eq!(
        engine.resolve_blocking(&miss_req, &cancel).unwrap_err().code(),
        crate::error::ERR_CANCELLED
    );

    // 2) 启动后台低占用预生成，等待完成
    engine.start_bg_pregen(db_path.clone(), 512);
    for _ in 0..200 {
        let st = engine.stats();
        if !st.pregen.active && st.pregen.total > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let st = engine.stats();
    assert!(!st.pregen.active);
    assert_eq!(st.pregen.total, 2);
    assert_eq!(st.pregen.done, 2);
    assert_eq!(st.pregen.generated, 2);
    assert!(!st.pregen.quota_reached);
    assert_eq!(st.disk.file_count, 2);
    assert_eq!(
        st.memory.entries, 0,
        "后台预生成绝不得写入内存 LRU 污染当前视口缓存"
    );

    // 3) 预生成后 cache_only 直接命中本机 SSD WebP，无需读取原图即可滚动出图
    let hit = engine
        .resolve_blocking(&miss_req, &cancel)
        .expect("预生成后 cache_only 应直接命中 SSD WebP");
    assert!(hit.from_cache);
    let expected_pregen = crate::media::plan_thumb_geometry(1600, 1200, 512, ThumbTier::Quality);
    assert_eq!(hit.pixels.width, expected_pregen.target_w);

    // 4) 再次触发后台预生成应 100% 跳过已就绪素材（generated == 0）
    engine.start_bg_pregen(db_path, 512);
    for _ in 0..100 {
        let st2 = engine.stats();
        if !st2.pregen.active && st2.pregen.total > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let st2 = engine.stats();
    assert_eq!(st2.pregen.total, 2);
    assert_eq!(st2.pregen.done, 2);
    assert_eq!(st2.pregen.generated, 0);

    engine.shutdown();
}

#[test]
fn startup_prewarm_cached_batch_populates_lru_without_raising_memory_budget() {
    let tmp = tempfile::TempDir::new().unwrap();
    let cache_dir = tmp.path().join("cache");
    let img1 = tmp.path().join("cached_1.png");
    let img2 = tmp.path().join("cached_2.png");
    // 超过 DisplayTier::L 直通跳过阈值 (1024px)，确保首次解析生成本地 SSD WebP 缓存
    let bytes1 = testdata::solid_png(1400, 1050, [180, 90, 40, 255]);
    let bytes2 = testdata::solid_png(1400, 1050, [40, 140, 210, 255]);
    let hash1 = crate::media::cache::content_hash(&bytes1);
    let hash2 = crate::media::cache::content_hash(&bytes2);
    std::fs::write(&img1, &bytes1).unwrap();
    std::fs::write(&img2, &bytes2).unwrap();

    // 1) 上次运行生成本地 SSD WebP 缩略图缓存
    {
        let warm_engine = ThumbEngine::new(
            &cache_dir,
            ThumbEngineConfig {
                tier: ThumbTier::Quality,
                display_tier: DisplayTier::L,
                disk_quota_mb: 256,
                sync_thumbs_dir: None,
                ..Default::default()
            },
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        for (aid, src, h) in [
            ("asset/p1", img1.clone(), hash1.clone()),
            ("asset/p2", img2.clone(), hash2.clone()),
        ] {
            warm_engine
                .resolve_blocking(
                    &ThumbRequest {
                        asset_id: aid.into(),
                        source_path: src,
                        known_file_hash: Some(h),
                        bucket: 512,
                        tier: ThumbTier::Quality,
                        display_tier: DisplayTier::L,
                        priority: ThumbPriority::High,
                        lod_max_edge: 0,
                        requested_edge: 0,
                        cache_only: false,
                    },
                    &cancel,
                )
                .unwrap();
        }
        assert_eq!(warm_engine.stats().disk.file_count, 2);
        warm_engine.shutdown();
    }

    // 2) 冷启动新建引擎（内存 LRU 为空），触发首屏批量预热（含一张未缓存素材）
    let cold_engine = ThumbEngine::new(
        &cache_dir,
        ThumbEngineConfig {
            tier: ThumbTier::Quality,
            display_tier: DisplayTier::L,
            disk_quota_mb: 256,
            sync_thumbs_dir: None,
            ..Default::default()
        },
    )
    .unwrap();
    let max_bytes_before = cold_engine.stats().memory.max_bytes;
    assert_eq!(cold_engine.stats().memory.entries, 0);

    let submitted = cold_engine.prewarm_cached_batch(
        vec![
            ("asset/p1".into(), Some(hash1.clone())),
            ("asset/p2".into(), Some(hash2.clone())),
            ("asset/uncached".into(), Some("deadbeefcafebabe".into())),
        ],
        512,
        ThumbTier::Quality,
        DisplayTier::L,
    );
    assert_eq!(submitted, 3);

    let probe1 = ThumbRequest {
        asset_id: "asset/p1".into(),
        source_path: img1,
        known_file_hash: Some(hash1),
        bucket: 512,
        tier: ThumbTier::Quality,
        display_tier: DisplayTier::L,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: false,
    };
    let probe2 = ThumbRequest {
        asset_id: "asset/p2".into(),
        source_path: img2,
        known_file_hash: Some(hash2),
        bucket: 512,
        tier: ThumbTier::Quality,
        display_tier: DisplayTier::L,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: false,
    };
    let probe_uncached = ThumbRequest {
        asset_id: "asset/uncached".into(),
        source_path: tmp.path().join("nonexistent.png"),
        known_file_hash: Some("deadbeefcafebabe".into()),
        bucket: 512,
        tier: ThumbTier::Quality,
        display_tier: DisplayTier::L,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: false,
    };

    for _ in 0..150 {
        if cold_engine.try_memory_hit(&probe1).is_some()
            && cold_engine.try_memory_hit(&probe2).is_some()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    let hit1 = cold_engine
        .try_memory_hit(&probe1)
        .expect("首屏预热后 asset/p1 应 0ms 命中内存 LRU");
    let hit2 = cold_engine
        .try_memory_hit(&probe2)
        .expect("首屏预热后 asset/p2 应 0ms 命中内存 LRU");
    assert!(hit1.from_cache && hit2.from_cache);
    assert!(
        cold_engine.try_memory_hit(&probe_uncached).is_none(),
        "未缓存素材不应被预热或占位写入内存 LRU"
    );
    let st_after = cold_engine.stats();
    assert_eq!(
        st_after.memory.max_bytes, max_bytes_before,
        "首屏预热严禁扩大内存 LRU 上限"
    );
    assert_eq!(st_after.memory.entries, 2);

    cold_engine.shutdown();
}

#[test]
fn thumb_cache_index_concurrent_wal_readers_with_writer() {
    use crate::media::thumb_db::{ThumbCacheIndex, ThumbCacheRecord};

    let tmp = tempfile::TempDir::new().unwrap();
    let idx = Arc::new(ThumbCacheIndex::open(tmp.path()).unwrap());

    for i in 0..32u32 {
        idx.upsert(&ThumbCacheRecord {
            asset_id: format!("asset/item_{i}"),
            source_hash: format!("hash_{i:016x}"),
            bucket_size: 512,
            tier: ThumbTier::Quality,
            thumb_width: 512,
            thumb_height: 384,
            is_cropped: false,
            file_mtime_ns: 1_700_000_000_000_000_000 + i64::from(i),
            byte_size: 12_345,
            last_accessed_at: 1_700_000_000_000,
            color_pipe_ver: crate::media::thumb_db::COLOR_PIPE_VERSION,
        })
        .unwrap();
    }

    let mut handles = Vec::new();
    for t in 0..4 {
        let reader = Arc::clone(&idx);
        handles.push(std::thread::spawn(move || {
            for round in 0..40 {
                let id = format!("asset/item_{}", (t * 7 + round) % 32);
                let rec = reader.get(&id).expect("并发 WAL 只读池必须稳定命中已写入记录");
                assert_eq!(rec.bucket_size, 512);
            }
        }));
    }

    // 主线程同时写入新记录验证读写不互斥阻塞
    for i in 32..64u32 {
        idx.upsert(&ThumbCacheRecord {
            asset_id: format!("asset/item_{i}"),
            source_hash: format!("hash_{i:016x}"),
            bucket_size: 768,
            tier: ThumbTier::Quality,
            thumb_width: 768,
            thumb_height: 512,
            is_cropped: false,
            file_mtime_ns: 1_700_000_000_000_000_000 + i64::from(i),
            byte_size: 20_000,
            last_accessed_at: 1_700_000_000_500,
            color_pipe_ver: crate::media::thumb_db::COLOR_PIPE_VERSION,
        })
        .unwrap();
    }

    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(idx.get("asset/item_63").unwrap().bucket_size, 768);
}

#[test]
fn evict_queries_use_idx_thumb_lru_without_temp_btree() {
    use crate::media::thumb_db::{
        ThumbCacheIndex, ThumbCacheRecord, SQL_EVICT_ACTIVE_CANDIDATES, SQL_EVICT_STALE_CANDIDATES,
    };

    let tmp = tempfile::TempDir::new().unwrap();
    let idx = ThumbCacheIndex::open(tmp.path()).unwrap();

    // 插入旧档位/小桶（较新访问）与当前档位（更旧访问），验证淘汰仍严格优先旧档位
    idx.upsert(&ThumbCacheRecord {
        asset_id: "asset/active_old".into(),
        file_mtime_ns: 1,
        bucket_size: 1024,
        tier: ThumbTier::Quality,
        thumb_width: 1024,
        thumb_height: 768,
        is_cropped: false,
        byte_size: 4000,
        last_accessed_at: 10,
        source_hash: "aaaa1111bbbb2222".into(),
        color_pipe_ver: crate::media::thumb_db::COLOR_PIPE_VERSION,
    })
    .unwrap();
    idx.upsert(&ThumbCacheRecord {
        asset_id: "asset/stale_newer".into(),
        file_mtime_ns: 1,
        bucket_size: 768,
        tier: ThumbTier::Quality,
        thumb_width: 768,
        thumb_height: 576,
        is_cropped: false,
        byte_size: 4000,
        last_accessed_at: 500,
        source_hash: "cccc3333dddd4444".into(),
        color_pipe_ver: crate::media::thumb_db::COLOR_PIPE_VERSION,
    })
    .unwrap();

    let conn = rusqlite::Connection::open(idx.db_path()).unwrap();
    for (name, sql) in [
        ("stale", SQL_EVICT_STALE_CANDIDATES),
        ("active", SQL_EVICT_ACTIVE_CANDIDATES),
    ] {
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let details: Vec<String> = stmt
            .query_map(rusqlite::params![1i64, 1024i64, 256i64], |r| {
                r.get::<_, String>(3)
            })
            .unwrap()
            .flatten()
            .collect();
        let joined = details.join(" | ");
        assert!(
            joined.contains("idx_thumb_lru"),
            "{name} 淘汰查询未命中 idx_thumb_lru：{joined}"
        );
        assert!(
            !joined.to_ascii_uppercase().contains("TEMP B-TREE"),
            "{name} 淘汰查询不得退化为 TEMP B-TREE 排序：{joined}"
        );
    }

    // active_bucket = 1024（4K@200% Quality）下，768px 虽更新近仍须优先于 1024px 被淘汰
    let cache = CacheStore::new(tmp.path());
    let rep = idx
        .evict_to_quota(&cache, 5000, 1024, ThumbTier::Quality)
        .unwrap();
    assert_eq!(rep.evicted_files, 1);
    assert!(idx.get("asset/stale_newer").is_none());
    assert!(idx.get("asset/active_old").is_some());
}

#[test]
fn fast_scrolling_pauses_lazy_upgrade_until_scrolling_stops() {
    let (tmp, engine) = make_engine();
    let src = tmp.path().join("scroll_poster.png");
    std::fs::write(&src, testdata::solid_png(1600, 1200, [90, 140, 200, 255])).unwrap();

    let (tx, rx) = mpsc::channel();
    engine.set_upgrade_listener(Some(Arc::new(move |ev| {
        let _ = tx.send(ev);
    })));

    let cancel = AtomicBool::new(false);
    let speed_req = ThumbRequest {
        asset_id: "asset/scroll_lazy".into(),
        source_path: src.clone(),
        known_file_hash: None,
        bucket: 384,
        tier: ThumbTier::Speed,
        display_tier: DisplayTier::S,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: false,
    };
    engine.resolve_blocking(&speed_req, &cancel).unwrap();

    // 进入高速滚动状态后再切到质量档 768：应立刻返回 384 占位图，但低优懒升级暂停让行不解码
    engine.set_fast_scrolling(true);
    engine.reconfigure(ThumbEngineConfig {
        tier: ThumbTier::Quality,
        display_tier: DisplayTier::L,
        ..Default::default()
    });
    let quality_req = ThumbRequest {
        asset_id: "asset/scroll_lazy".into(),
        source_path: src,
        known_file_hash: None,
        bucket: 768,
        tier: ThumbTier::Quality,
        display_tier: DisplayTier::L,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: false,
    };
    let r = engine.resolve_blocking(&quality_req, &cancel).unwrap();
    assert!(r.from_cache && r.upgrade_pending);
    assert!(
        rx.recv_timeout(Duration::from_millis(120)).is_err(),
        "高速滚动期间低优懒升级必须暂停让行，不得立即消耗解码线程"
    );

    // 停止高速滚动后，挂起的懒升级应自动恢复并完成通知
    engine.set_fast_scrolling(false);
    let ev = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("停止滚动后懒升级应自动恢复完成");
    assert_eq!(ev.asset_id, "asset/scroll_lazy");
    assert_eq!(ev.bucket, 768);
    engine.shutdown();
}

#[test]
fn unc_path_detection_and_nas_zero_stat_cache_hit() {
    assert!(is_unc_path(Path::new(r"\\nas-server\share\art.psd")));
    assert!(!is_unc_path(Path::new(r"C:\Photos\art.psd")));

    let tmp = tempfile::TempDir::new().unwrap();
    let nas_sync_dir = tmp.path().join("nas_sync");
    std::fs::create_dir_all(&nas_sync_dir).unwrap();
    let img_path = tmp.path().join("nas_cached.png");
    std::fs::write(&img_path, testdata::solid_png(1400, 900, [200, 40, 40, 255])).unwrap();

    let engine = ThumbEngine::new(
        tmp.path().join("cache"),
        ThumbEngineConfig {
            tier: ThumbTier::Quality,
            display_tier: DisplayTier::L,
            sync_thumbs_dir: Some(nas_sync_dir),
            ..Default::default()
        },
    )
    .unwrap();
    let cancel = AtomicBool::new(false);
    let req = ThumbRequest {
        asset_id: "asset/nas_zero_stat".into(),
        source_path: img_path.clone(),
        known_file_hash: None,
        bucket: 512,
        tier: ThumbTier::Quality,
        display_tier: DisplayTier::L,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: false,
    };
    let first = engine.resolve_blocking(&req, &cancel).unwrap();
    assert!(!first.from_cache);

    // 清空内存 LRU 并替换原文件（含新 mtime）：NAS 模式下 L2 SQLite 命中走零 stat 快路径，不触发 SMB stat
    engine.trim_memory(0);
    std::fs::write(&img_path, testdata::solid_png(1400, 900, [20, 220, 20, 255])).unwrap();
    let future_time = std::time::SystemTime::now() + Duration::from_secs(15);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&img_path)
        .unwrap()
        .set_modified(future_time)
        .unwrap();

    let hit = engine.resolve_blocking(&req, &cancel).unwrap();
    assert!(hit.from_cache, "NAS 模式下 L2 SQLite 缓存命中应零 stat 直接出图");
    assert!(hit.pixels.rgba_premul[0] > 150, "应直接返回已缓存的红色缩略图");
    engine.shutdown();
}

#[test]
fn flush_touches_is_monotonic_and_never_regresses_last_accessed_at() {
    use crate::media::thumb_db::{ThumbCacheIndex, ThumbCacheRecord};

    let tmp = tempfile::TempDir::new().unwrap();
    let idx = ThumbCacheIndex::open(tmp.path()).unwrap();
    idx.upsert(&ThumbCacheRecord {
        asset_id: "asset/mono".into(),
        file_mtime_ns: 1,
        bucket_size: 512,
        tier: ThumbTier::Quality,
        thumb_width: 512,
        thumb_height: 384,
        is_cropped: false,
        byte_size: 1024,
        last_accessed_at: 5_000,
        source_hash: "1122334455667788".into(),
        color_pipe_ver: crate::media::thumb_db::COLOR_PIPE_VERSION,
    })
    .unwrap();

    // 旧时间戳 touch 不得覆盖更新的 last_accessed_at
    idx.touch_accessed("asset/mono", 1_000);
    idx.flush_touches();
    assert_eq!(idx.get("asset/mono").unwrap().last_accessed_at, 5_000);

    // 较新时间戳 touch 必须正常推进
    idx.touch_accessed("asset/mono", 9_000);
    idx.flush_touches();
    assert_eq!(idx.get("asset/mono").unwrap().last_accessed_at, 9_000);
}

#[test]
fn singleflight_propagates_leader_error_and_clear_all_fences_stale_writes() {
    // 1) Singleflight：leader 失败时应直接将错误透传给等待方，不得返回 None 触发惊群重试
    let slot = Arc::new(InflightResolve::new());
    let waiter_slot = Arc::clone(&slot);
    let waiter = std::thread::spawn(move || {
        let cancel = AtomicBool::new(false);
        waiter_slot.wait(&cancel)
    });
    std::thread::sleep(Duration::from_millis(15));
    slot.finish(InflightOutcome::Err(MiaoError::DecodeFailed("corrupt stream".into())));
    let waiter_res = waiter.join().unwrap();
    match waiter_res {
        Err(MiaoError::DecodeFailed(msg)) => assert!(msg.contains("corrupt stream")),
        other => panic!("等待方必须直接收到 leader 的 DecodeFailed 错误，实际 {other:?}"),
    }

    // 2) clear_all() 世代屏障：clear_all 前捕获的旧世代写入必须被拦截，禁止回填已清空的缓存
    let (tmp, engine) = make_engine();
    let src = tmp.path().join("fence_img.png");
    std::fs::write(&src, testdata::solid_png(1400, 1000, [100, 150, 200, 255])).unwrap();
    let cancel = AtomicBool::new(false);
    let req = ThumbRequest {
        asset_id: "asset/fence1".into(),
        source_path: src,
        known_file_hash: None,
        bucket: 512,
        tier: ThumbTier::Quality,
        display_tier: DisplayTier::L,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: false,
    };
    engine.resolve_blocking(&req, &cancel).unwrap();
    assert_eq!(engine.stats().disk.file_count, 1);

    let stale_gen = engine.clear_fence().current();
    engine.clear_all().unwrap();
    assert_eq!(engine.stats().disk.file_count, 0);
    assert_eq!(engine.stats().memory.entries, 0);

    let ran = engine.clear_fence().run_if_current(stale_gen, || {
        panic!("旧世代写入闭包在 clear_all() 之后绝不得被执行");
    });
    assert!(ran.is_none());
    engine.shutdown();
}

#[test]
fn infer_shared_tier_aligns_with_display_tier_in_three_bucket_policy() {
    use crate::media::thumb_shared::{infer_shared_tier, infer_shared_tier_for};

    // 三档封顶 768 下：无显示档位上下文时 512 可能是 L/XL + Speed，不能盲判为 Quality；768 及历史 1024 恒为 Quality
    assert_eq!(infer_shared_tier(512), ThumbTier::Speed);
    assert_eq!(infer_shared_tier(768), ThumbTier::Quality);
    assert_eq!(infer_shared_tier(1024), ThumbTier::Quality);

    // 结合 DisplayTier 时严格对齐三档 ThumbPolicy::base_bucket
    assert_eq!(infer_shared_tier_for(512, DisplayTier::XL), ThumbTier::Speed);
    assert_eq!(infer_shared_tier_for(768, DisplayTier::XL), ThumbTier::Quality);
    assert_eq!(infer_shared_tier_for(768, DisplayTier::L), ThumbTier::Quality);
    assert_eq!(infer_shared_tier_for(512, DisplayTier::M), ThumbTier::Quality);
    assert_eq!(infer_shared_tier_for(384, DisplayTier::M), ThumbTier::Speed);
    assert_eq!(infer_shared_tier_for(512, DisplayTier::S), ThumbTier::Quality);
    assert_eq!(infer_shared_tier_for(384, DisplayTier::S), ThumbTier::Speed);
}

#[test]
fn decode_gate_reserves_foreground_permit_against_background_saturation() {
    let gate = Arc::new(DecodeGate::new(2));
    let cancel = AtomicBool::new(false);

    // 1 个后台任务占满全部后台配额 (max_bg_permits = 1)
    let bg1 = gate.acquire_background(&cancel).unwrap();

    // 第二个后台任务在 bg1 释放前不得抢占为前景预留的第 2 个名额
    let gate_bg2 = Arc::clone(&gate);
    let bg2_cancel = Arc::new(AtomicBool::new(false));
    let bg2_cancel_t = Arc::clone(&bg2_cancel);
    let bg2_acquired = Arc::new(AtomicBool::new(false));
    let bg2_acquired_t = Arc::clone(&bg2_acquired);
    let bg2_handle = std::thread::spawn(move || {
        if gate_bg2.acquire_background(&bg2_cancel_t).is_ok() {
            bg2_acquired_t.store(true, Ordering::Release);
        }
    });
    std::thread::sleep(Duration::from_millis(35));
    assert!(
        !bg2_acquired.load(Ordering::Acquire),
        "后台任务不得占满全部 DecodeGate 名额导致前景饥饿"
    );

    // 前景 High 请求必须立刻拿到预留的第 2 个名额（零等待）
    let fg = gate.acquire_foreground(&cancel).unwrap();
    drop(fg);
    bg2_cancel.store(true, Ordering::Release);
    drop(bg1);
    bg2_handle.join().unwrap();
}

#[test]
fn cached_webp_decode_preserves_extreme_portrait_and_compatible_lru_reuse() {
    let tmp = tempfile::TempDir::new().unwrap();
    let cache_dir = tmp.path().join("cache");
    let tall_path = tmp.path().join("tall_cached.png");
    let tall_bytes = testdata::solid_png(600, 2400, [50, 160, 230, 255]);
    let tall_hash = crate::media::cache::content_hash(&tall_bytes);
    std::fs::write(&tall_path, &tall_bytes).unwrap();

    // 1) 首次解码生成 768 像素桶 SSD WebP 缓存
    {
        let warm = ThumbEngine::new(
            &cache_dir,
            ThumbEngineConfig {
                tier: ThumbTier::Quality,
                display_tier: DisplayTier::L,
                disk_quota_mb: 256,
                sync_thumbs_dir: None,
                ..Default::default()
            },
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let r = warm
            .resolve_blocking(
                &ThumbRequest {
                    asset_id: "asset/tall_c".into(),
                    source_path: tall_path.clone(),
                    known_file_hash: Some(tall_hash.clone()),
                    bucket: 768,
                    tier: ThumbTier::Quality,
                    display_tier: DisplayTier::L,
                    priority: ThumbPriority::High,
                    lod_max_edge: 0,
                    requested_edge: 0,
                    cache_only: false,
                },
                &cancel,
            )
            .unwrap();
        assert!(r.pixels.width >= 500);
        warm.shutdown();
    }

    // 2) 冷启动引擎：使用 prewarm_cached_window(requested_edge=512, Medium, replace_group=2) 预热缓存
    let cold = ThumbEngine::new(
        &cache_dir,
        ThumbEngineConfig {
            tier: ThumbTier::Quality,
            display_tier: DisplayTier::L,
            disk_quota_mb: 256,
            sync_thumbs_dir: None,
            ..Default::default()
        },
    )
    .unwrap();
    let submitted = cold.prewarm_cached_window(
        vec![("asset/tall_c".into(), Some(tall_hash.clone()))],
        768,
        ThumbTier::Quality,
        DisplayTier::L,
        512,
        ThumbPriority::Medium,
        2,
        48,
    );
    assert_eq!(submitted, 1);

    for _ in 0..150 {
        if cold
            .try_memory_hit_borrowed("asset/tall_c", 768, ThumbTier::Quality, 0, 512)
            .is_some()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    // 缓存 WebP 命中 + requested_edge=512 必须同样按短边 0.75*512=384 保护极端长图清晰度
    let hit_512 = cold
        .try_memory_hit_borrowed("asset/tall_c", 768, ThumbTier::Quality, 0, 512)
        .expect("预热后应 0ms 命中 requested_edge=512 内存 LRU");
    assert!(
        hit_512.pixels.width >= 360,
        "缓存 WebP 缩放不得压扁长图短边：实际 {}x{}",
        hit_512.pixels.width,
        hit_512.pixels.height
    );

    // 兼容复用：文件夹封面/详情面板请求 (384, Speed, edge=0) 应直接 0ms 复用内存中 (768, Quality, edge=512)
    let folder_hit = cold
        .try_memory_hit_borrowed("asset/tall_c", 384, ThumbTier::Speed, 0, 0)
        .expect("384 Speed 应直接兼容命中内存中 768 Quality edge=512 条目");
    assert_eq!(folder_hit.pixels.width, hit_512.pixels.width);

    // 升格请求：当内存中仅有 edge=512 时，请求全桶 (768, Quality, edge=0) 不得被低边长误短路
    assert!(
        cold.try_memory_hit_borrowed("asset/tall_c", 768, ThumbTier::Quality, 0, 0).is_none(),
        "edge=512 不得误短路全尺寸 edge=0 请求"
    );

    cold.shutdown();
}

#[test]
fn lod_reuses_cached_ssd_quality_webp_without_redecoding_original() {
    let (tmp, engine) = make_engine();
    let src = tmp.path().join("portrait_lod.png");
    // 1080×1920 (9:16) 在 768 质量桶下等面积+短边保护生成 553×983 WebP
    std::fs::write(&src, testdata::solid_png(1080, 1920, [90, 150, 210, 255])).unwrap();
    let cancel = AtomicBool::new(false);

    // 1) 首次按 edge=512 加载画廊缩略图：落盘 768 桶 553×983，内存写入 edge=512 降采样图
    let base_req = ThumbRequest {
        asset_id: "asset/lod_reuse".into(),
        source_path: src.clone(),
        known_file_hash: None,
        bucket: 768,
        tier: ThumbTier::Quality,
        display_tier: DisplayTier::L,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 512,
        cache_only: false,
    };
    let base_out = engine.resolve_blocking(&base_req, &cancel).unwrap();
    assert_eq!((base_out.pixels.width, base_out.pixels.height), (369, 656));

    // 清空内存 LRU 后，请求 lod_max_edge=768（SSD 上已存在 553×983 未裁切 Quality WebP >= 768）：
    // 必须直接复用 SSD WebP（from_cache == true），避免回源重解原图！
    engine.trim_memory(0);
    let lod_req = ThumbRequest {
        lod_max_edge: 768,
        requested_edge: 0,
        ..base_req.clone()
    };
    let lod_out = engine.resolve_blocking(&lod_req, &cancel).unwrap();
    assert!(lod_out.from_cache, "SSD 已有 >= lod_max_edge 的未裁切 Quality WebP 时应直接命中缓存");
    assert_eq!((lod_out.pixels.width, lod_out.pixels.height), (553, 983));

    // 2) 当 LOD 目标超出 SSD WebP 长边（如 lod_max_edge=1280 > 983）时，仍正常回源原图降采样
    let lod_hi_req = ThumbRequest {
        lod_max_edge: 1280,
        requested_edge: 0,
        ..base_req
    };
    let lod_hi_out = engine.resolve_blocking(&lod_hi_req, &cancel).unwrap();
    assert!(!lod_hi_out.from_cache);
    assert_eq!((lod_hi_out.pixels.width, lod_hi_out.pixels.height), (720, 1280));
    engine.shutdown();
}

#[test]
fn passthrough_skip_respects_bucket_ceiling_for_speed_tier() {
    let (tmp, engine) = make_engine();
    let src = tmp.path().join("mid_500.png");
    // 500×500 (<128KB) 在 L 档虽 <= skip_threshold(512)，但若请求 bucket=384，不得跳过落盘以防超尺寸塞入 LRU
    std::fs::write(&src, testdata::solid_png(500, 500, [100, 110, 120, 255])).unwrap();
    let cancel = AtomicBool::new(false);
    let req = ThumbRequest {
        asset_id: "asset/mid_500".into(),
        source_path: src,
        known_file_hash: None,
        bucket: 384,
        tier: ThumbTier::Speed,
        display_tier: DisplayTier::L,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: false,
    };
    let out = engine.resolve_blocking(&req, &cancel).unwrap();
    assert_eq!(out.pixels.width, 338);
    assert_eq!(engine.stats().disk.file_count, 1, "超出请求 bucket 的图必须正常生成磁盘 WebP");
    engine.shutdown();
}

#[test]
fn cancelled_heavy_handoff_clears_pending_high_yield_and_handoff_map() {
    let (tmp, engine) = make_engine();
    let src = tmp.path().join("handoff.png");
    std::fs::write(&src, testdata::solid_png(1600, 900, [80, 140, 200, 255])).unwrap();

    // 1) 占满前景原图解码闸门（2/2），满足 is_saturated_foreground() == true
    let no_cancel = AtomicBool::new(false);
    let permit1 = engine.decode_gate.acquire_foreground(&no_cancel).unwrap();
    let permit2 = engine.decode_gate.acquire_foreground(&no_cancel).unwrap();

    // 2) 占满 heavy_scheduler 全部工作线程，使移交后的重型任务保持在排队态
    let heavy_gate = Arc::new((Mutex::new(false), Condvar::new()));
    let heavy_workers = engine.heavy_scheduler.stats().worker_count;
    for _ in 0..heavy_workers {
        let g = Arc::clone(&heavy_gate);
        engine.heavy_scheduler.submit(ThumbPriority::High, move |_, _| {
            let mut open = g.0.lock();
            while !*open {
                g.1.wait(&mut open);
            }
        });
    }

    // 3) 占满主 scheduler 全部工作线程（保留受控释放计数），并在栈底垫一个待执行的 High 任务以维持 has_foreground_work() == true
    let sched_gate = Arc::new((Mutex::new(0usize), Condvar::new()));
    let main_workers = engine.scheduler.stats().worker_count;
    for _ in 0..main_workers {
        let g = Arc::clone(&sched_gate);
        engine.scheduler.submit(ThumbPriority::High, move |_, _| {
            let mut permits = g.0.lock();
            while *permits == 0 {
                g.1.wait(&mut permits);
            }
            *permits -= 1;
        });
    }
    std::thread::sleep(Duration::from_millis(25));

    let filler_id = engine.scheduler.submit(ThumbPriority::High, |_, _| {});

    // 4) 投递目标 High 缩略图任务（LIFO 栈顶），释放 1 个主工作线程使其弹出并确定性移交到 heavy_scheduler
    let (tx, rx) = mpsc::channel();
    let req = ThumbRequest {
        asset_id: "asset/handoff_cancel".into(),
        source_path: src,
        known_file_hash: None,
        bucket: 512,
        tier: ThumbTier::Speed,
        display_tier: DisplayTier::L,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: false,
    };
    let task_id = engine.submit_async_with_id(req, move |_tid, res| {
        let _ = tx.send(res);
    });

    {
        let mut permits = sched_gate.0.lock();
        *permits += 1;
        sched_gate.1.notify_one();
    }

    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        let handed = engine.handoff_cancels.lock().contains_key(&task_id);
        let heavy_pending = engine.heavy_scheduler.stats().pending_high;
        if handed && heavy_pending >= 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        engine.handoff_cancels.lock().contains_key(&task_id),
        "任务应已移交并登记到 handoff_cancels"
    );
    assert_eq!(engine.heavy_scheduler.stats().pending_high, 1);
    assert!(engine.should_yield_background());

    // 5) 通过 ThumbEngine::cancel 取消已移交任务，随后放行两个队列与闸门
    assert!(engine.cancel(task_id));
    engine.scheduler.cancel(filler_id);
    {
        let mut permits = sched_gate.0.lock();
        *permits += main_workers;
        sched_gate.1.notify_all();
    }
    {
        let mut open = heavy_gate.0.lock();
        *open = true;
        heavy_gate.1.notify_all();
    }
    drop(permit1);
    drop(permit2);

    let res = rx
        .recv_timeout(Duration::from_secs(3))
        .expect("取消后的移交任务必须触发回调");
    assert!(matches!(res, Err(MiaoError::Cancelled(_))), "应返回 Cancelled，实际: {res:?}");

    // 等待两个调度器完全排空
    let drain_deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < drain_deadline
        && (engine.heavy_scheduler.stats().pending_high != 0
            || engine.should_yield_background()
            || !engine.handoff_cancels.lock().is_empty())
    {
        std::thread::sleep(Duration::from_millis(5));
    }

    assert_eq!(
        engine.heavy_scheduler.stats().pending_high,
        0,
        "取消移交任务后 heavy_scheduler.pending_high 不得永久泄漏"
    );
    assert!(
        !engine.should_yield_background(),
        "排空后 should_yield_background 必须回落为 false，避免永久饿死 thumb_pregen"
    );
    assert!(
        engine.handoff_cancels.lock().is_empty(),
        "handoff_cancels 映射不得泄漏"
    );
    engine.shutdown();
}

#[test]
fn webp_lru_serves_compressed_ram_hit_after_rgba_eviction() {
    let tmp = tempfile::TempDir::new().unwrap();
    let cache_dir = tmp.path().join("cache");
    let src_path = tmp.path().join("photo.png");
    std::fs::write(&src_path, testdata::solid_png(1200, 900, [90, 140, 210, 255])).unwrap();

    let engine = ThumbEngine::new(
        &cache_dir,
        ThumbEngineConfig {
            tier: ThumbTier::Quality,
            display_tier: DisplayTier::L,
            disk_quota_mb: 256,
            sync_thumbs_dir: None,
            ..Default::default()
        },
    )
    .unwrap();
    let cancel = AtomicBool::new(false);
    let req = ThumbRequest {
        asset_id: "asset/webp_l1b".into(),
        source_path: src_path,
        known_file_hash: None,
        bucket: 768,
        tier: ThumbTier::Quality,
        display_tier: DisplayTier::L,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: false,
    };

    let first = engine.resolve_blocking(&req, &cancel).unwrap();
    assert!(!first.from_cache);
    assert!(engine.webp_lru.stats().entries >= 1, "首次落盘后应填充 L1B 压缩 WebP 缓存");

    // 仅清空未压缩 RGBA8 LRU 并删除磁盘 WebP 文件，验证回滚请求直接命中 L1B 内存 WebP 缓存零磁盘读
    engine.lru.clear();
    assert_eq!(engine.stats().memory.entries, 0);
    let cache_path = first.pixels.cache_path.clone();
    assert!(cache_path.exists());
    std::fs::remove_file(&cache_path).unwrap();

    let second = engine
        .resolve_blocking(&ThumbRequest { cache_only: true, ..req.clone() }, &cancel)
        .expect("RGBA8 淘汰后应直接命中 L1B 压缩 WebP 内存缓存并 SIMD 解码");
    assert!(second.from_cache);
    assert_eq!((second.pixels.width, second.pixels.height), (first.pixels.width, first.pixels.height));

    // trim_memory(0) 同步收缩两级内存池
    engine.trim_memory(0);
    assert_eq!(engine.stats().memory.entries, 0);
    assert_eq!(engine.webp_lru.stats().entries, 0);
    engine.shutdown();
}

#[test]
fn speed_mode_scales_down_existing_quality_disk_webp_to_target_bucket() {
    let tmp = tempfile::TempDir::new().unwrap();
    let cache_dir = tmp.path().join("cache");
    let src_path = tmp.path().join("landscape.png");
    std::fs::write(&src_path, testdata::solid_png(1600, 1200, [180, 120, 60, 255])).unwrap();

    let engine = ThumbEngine::new(
        &cache_dir,
        ThumbEngineConfig {
            tier: ThumbTier::Quality,
            display_tier: DisplayTier::L,
            disk_quota_mb: 256,
            sync_thumbs_dir: None,
            ..Default::default()
        },
    )
    .unwrap();
    let cancel = AtomicBool::new(false);

    // 1) 先在 Quality (bucket=768) 生成 768 桶 WebP（4:3 -> 780×585）
    let qual = engine
        .resolve_blocking(
            &ThumbRequest {
                asset_id: "asset/speed_downscale".into(),
                source_path: src_path.clone(),
                known_file_hash: None,
                bucket: 768,
                tier: ThumbTier::Quality,
                display_tier: DisplayTier::L,
                priority: ThumbPriority::High,
                lod_max_edge: 0,
                requested_edge: 0,
                cache_only: false,
            },
            &cancel,
        )
        .unwrap();
    assert!(qual.pixels.width >= 700, "Quality 768 桶宽度应 >= 700，实测 {}", qual.pixels.width);

    // 2) 切到 Speed (bucket=512, requested_edge=0) 并清空 RGBA8 缓存后复用已有 768 盘缓存：
    //    必须在 libwebp 解码期直接缩放到 512 桶，而不是解出完整 780×585
    engine.lru.clear();
    let speed = engine
        .resolve_blocking(
            &ThumbRequest {
                asset_id: "asset/speed_downscale".into(),
                source_path: src_path,
                known_file_hash: None,
                bucket: 512,
                tier: ThumbTier::Speed,
                display_tier: DisplayTier::L,
                priority: ThumbPriority::High,
                lod_max_edge: 0,
                requested_edge: 0,
                cache_only: false,
            },
            &cancel,
        )
        .unwrap();
    assert!(speed.from_cache);
    assert!(
        speed.pixels.width <= 540 && speed.pixels.height <= 420,
        "Speed 512 桶命中 768 磁盘 WebP 时应降采样至 512 规格，实测 {}x{}",
        speed.pixels.width,
        speed.pixels.height
    );
    engine.shutdown();
}

#[test]
fn invalidate_asset_bare_id_unlinks_orphan_webp_and_clears_both_lrus() {
    let (dir, engine) = make_engine();
    let src_path = dir.path().join("inv_src.png");
    fs::write(&src_path, testdata::solid_png(1200, 900, [200, 60, 40, 255])).unwrap();

    let cancel = AtomicBool::new(false);
    let out = engine
        .resolve_blocking(
            &ThumbRequest {
                asset_id: "asset/aid_gc_1".into(),
                source_path: src_path,
                known_file_hash: None,
                bucket: 512,
                tier: ThumbTier::Quality,
                display_tier: DisplayTier::L,
                priority: ThumbPriority::High,
                lod_max_edge: 0,
                requested_edge: 0,
                cache_only: false,
            },
            &cancel,
        )
        .unwrap();
    let disk_webp = out.pixels.cache_path.clone();
    let src_hash = out.pixels.source_hash.clone();
    assert!(disk_webp.exists(), "生成后磁盘 WebP 应存在");
    assert!(engine.webp_lru.contains_borrowed(512, &src_hash));

    // 以不带前缀的裸 ID 失效（模拟 asset_ctx::refresh_asset_thumbs_pooled 调用），应同时清理 asset/aid_gc_1、磁盘孤儿与 L1B WebP LRU
    engine.invalidate_asset("aid_gc_1");
    assert!(!disk_webp.exists(), "唯一引用失效后磁盘孤儿 .webp 应被同步删除");
    assert!(!engine.webp_lru.contains_borrowed(512, &src_hash), "L1B WebP LRU 应同步失效");
    assert_eq!(engine.lru.stats().entries, 0, "L1A RGBA8 LRU 应同步清空");
    engine.shutdown();
}

#[test]
fn legacy_1024_bucket_thumb_is_reused_and_cleanly_unlinked_on_quota_eviction() {
    let tmp = tempfile::TempDir::new().unwrap();
    let cache_root = tmp.path().join("cache");
    let cache = CacheStore::new(&cache_root);

    // 构造模拟升级前遗留在 thumbs/1024/<d1>/<hash>.webp 的历史缓存文件
    let legacy_img = crate::media::decode::DecodedImage::new_opaque(
        900,
        900,
        vec![180u8; 900 * 900 * 4],
    )
    .unwrap();
    let legacy_webp = crate::media::resize::encode_webp(&legacy_img, 82);
    let legacy_hash = "aa11bb22cc33dd44ee55ff6677889900aa11bb22cc33dd44ee55ff6677889900";
    let legacy_path = cache.bucket_thumb_path(1024, legacy_hash).unwrap();
    fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
    fs::write(&legacy_path, &legacy_webp).unwrap();
    assert!(legacy_path.exists());

    let active_src = tmp.path().join("active_768.png");
    fs::write(&active_src, testdata::solid_png(1200, 1200, [30, 140, 220, 255])).unwrap();

    let engine = ThumbEngine::new(
        &cache_root,
        ThumbEngineConfig {
            tier: ThumbTier::Quality,
            display_tier: DisplayTier::L,
            preferred_bucket: 768,
            disk_quota_mb: 256,
            sync_thumbs_dir: None,
            ..Default::default()
        },
    )
    .unwrap();
    let cancel = AtomicBool::new(false);

    // 1) 原图离线但携带 known_file_hash：应零原图读取直接复用历史 1024 WebP 并在解码期缩至 768 桶尺寸
    let hit = engine
        .resolve_blocking(
            &ThumbRequest {
                asset_id: "asset/legacy_1024".into(),
                source_path: tmp.path().join("offline_missing.png"),
                known_file_hash: Some(legacy_hash.into()),
                bucket: 768,
                tier: ThumbTier::Quality,
                display_tier: DisplayTier::L,
                priority: ThumbPriority::High,
                lod_max_edge: 0,
                requested_edge: 0,
                cache_only: false,
            },
            &cancel,
        )
        .unwrap();
    assert!(hit.from_cache);
    assert!(
        hit.pixels.width <= 700 && hit.pixels.height <= 700,
        "1024 历史缓存应在解码期缩至 768 等面积规格，实测 {}x{}",
        hit.pixels.width,
        hit.pixels.height
    );
    // 手动登记入 thumb_cache 表以模拟存量升级记录
    engine
        .index
        .upsert(&crate::media::ThumbCacheRecord {
            asset_id: "asset/legacy_1024".into(),
            file_mtime_ns: 100,
            bucket_size: 1024,
            tier: ThumbTier::Quality,
            thumb_width: 900,
            thumb_height: 900,
            is_cropped: false,
            byte_size: legacy_webp.len() as u64,
            last_accessed_at: 9_999_999,
            source_hash: legacy_hash.into(),
            color_pipe_ver: crate::media::thumb_db::COLOR_PIPE_VERSION,
        })
        .unwrap();

    // 生成一条更旧时间戳但属于当前活跃 768 桶的记录
    let act = engine
        .resolve_blocking(
            &ThumbRequest {
                asset_id: "asset/active_768".into(),
                source_path: active_src,
                known_file_hash: None,
                bucket: 768,
                tier: ThumbTier::Quality,
                display_tier: DisplayTier::L,
                priority: ThumbPriority::High,
                lod_max_edge: 0,
                requested_edge: 0,
                cache_only: false,
            },
            &cancel,
        )
        .unwrap();
    let act_bytes = fs::metadata(&act.pixels.cache_path).unwrap().len();

    // 2) 配额淘汰（目标水位 90% >= act_bytes，总和 > quota）：非当前活跃桶 (1024 != 768) 必须优先被淘汰并物理删除 thumbs/1024 文件
    let quota_for_active_only = (act_bytes * 10) / 9 + 64;
    assert!(act_bytes + (legacy_webp.len() as u64) > quota_for_active_only);
    let rep = engine
        .index
        .evict_to_quota(&engine.cache, quota_for_active_only, 768, ThumbTier::Quality)
        .unwrap();
    assert!(rep.evicted_files >= 1);
    assert!(engine.index.get("asset/legacy_1024").is_none());
    assert!(!legacy_path.exists(), "退役的 thumbs/1024 物理文件应被 GC 干净删除，不留孤儿");
    assert!(engine.index.get("asset/active_768").is_some());
    engine.shutdown();
}

#[test]
fn extreme_tall_lod_never_downgrades_short_edge_below_base_thumb() {
    let (dir, engine) = make_engine();
    let tall_path = dir.path().join("webtoon_1000x6000.png");
    fs::write(&tall_path, testdata::solid_png(1000, 6000, [90, 170, 240, 255])).unwrap();
    let cancel = AtomicBool::new(false);

    let base = engine
        .resolve_blocking(
            &ThumbRequest {
                asset_id: "asset/webtoon".into(),
                source_path: tall_path.clone(),
                known_file_hash: None,
                bucket: 768,
                tier: ThumbTier::Quality,
                display_tier: DisplayTier::L,
                priority: ThumbPriority::High,
                lod_max_edge: 0,
                requested_edge: 0,
                cache_only: false,
            },
            &cancel,
        )
        .unwrap();
    assert_eq!((base.pixels.width, base.pixels.height), (553, 3072));
    assert!(base.pixels.is_cropped);

    let lod = engine
        .resolve_blocking(
            &ThumbRequest {
                asset_id: "asset/webtoon".into(),
                source_path: tall_path,
                known_file_hash: None,
                bucket: 768,
                tier: ThumbTier::Quality,
                display_tier: DisplayTier::L,
                priority: ThumbPriority::High,
                lod_max_edge: 1408,
                requested_edge: 0,
                cache_only: false,
            },
            &cancel,
        )
        .unwrap();
    assert!(
        lod.pixels.width >= base.pixels.width,
        "超长竖图静止 LOD 不得把短边压得比基础缩略图 (553px) 更糊，实测 {}x{}",
        lod.pixels.width,
        lod.pixels.height
    );
    assert!(lod.pixels.height <= 3072);
    engine.shutdown();
}

#[test]
fn high_res_jpeg_thumb_uses_idct_prescale_and_preserves_natural_dims() {
    let (dir, engine) = make_engine();
    let jpg_path = dir.path().join("photo_3200x2400.jpg");
    let raw_jpg = testdata::solid_jpeg(3200, 2400, [210, 95, 45]);
    // 验证 IDCT 预缩放比例计算：3200x2400 -> bucket 512 (target 520x390, min 1040x780) -> 应启用 1/2 IDCT
    let prescale = crate::media::decode::jpeg_idct_prescale_min_dims(
        3200,
        2400,
        ThumbTier::Quality,
        Some(512),
    );
    assert_eq!(prescale.map(|(_, _, div)| div), Some(2));
    fs::write(&jpg_path, raw_jpg).unwrap();

    let cancel = AtomicBool::new(false);
    let out = engine
        .resolve_blocking(
            &ThumbRequest {
                asset_id: "asset/hi_jpg".into(),
                source_path: jpg_path,
                known_file_hash: None,
                bucket: 512,
                tier: ThumbTier::Quality,
                display_tier: DisplayTier::L,
                priority: ThumbPriority::High,
                lod_max_edge: 0,
                requested_edge: 0,
                cache_only: false,
            },
            &cancel,
        )
        .unwrap();
    assert_eq!((out.pixels.natural_width, out.pixels.natural_height), (3200, 2400));
    assert_eq!((out.pixels.width, out.pixels.height), (520, 390));
    assert!(out.pixels.rgba_premul[0] > 180 && out.pixels.rgba_premul[2] < 80);
    engine.shutdown();
}

#[test]
fn quality_requested_edge_deadband_skips_near_1_to_1_resampling() {
    use crate::media::thumb_generate::compute_requested_scale_dims;
    // 540x405 小图在 Quality 模式下请求 edge=512（目标 520x390，比值 1.038 < 1.28）应跳过二次缩放防糊
    assert_eq!(
        compute_requested_scale_dims(540, 405, 512, ThumbTier::Quality),
        None
    );
    // 标准跨桶缩放 768->512 (780x585 -> 520x390, 1.50x) 与 512->384 (520x390 -> 391x293, 1.33x) 必须正常缩放
    assert_eq!(
        compute_requested_scale_dims(780, 585, 512, ThumbTier::Quality),
        Some((520, 390))
    );
    assert_eq!(
        compute_requested_scale_dims(520, 390, 384, ThumbTier::Quality),
        Some((391, 293))
    );
}

#[test]
fn viewport_single_pass_enrichment_and_priority_folder_bg_pregen() {
    let tmp = tempfile::TempDir::new().unwrap();
    let lib_dir = tmp.path().join("enrich_lib");
    fs::create_dir_all(&lib_dir).unwrap();

    // 3 张测试图：1 张大图走前景视口解码单遍富化，1 张活跃目录骨架图 + 1 张非活跃目录极小直通图走后台预生成富化
    let vp_img = lib_dir.join("vp_wide.png");
    let active_img = lib_dir.join("active_tall.png");
    let tiny_img = lib_dir.join("tiny_other.png");
    let vp_bytes = testdata::solid_png(640, 320, [210, 60, 40, 255]);
    let active_bytes = testdata::solid_png(300, 600, [40, 160, 220, 255]);
    let tiny_bytes = testdata::solid_png(32, 24, [80, 200, 90, 255]);
    fs::write(&vp_img, &vp_bytes).unwrap();
    fs::write(&active_img, &active_bytes).unwrap();
    fs::write(&tiny_img, &tiny_bytes).unwrap();

    let db_path = lib_dir.join("library.db");
    let (active_fid, _other_fid) = {
        let mut db = crate::db::Db::open(&db_path, crate::db::OpenMode::ReadWrite).unwrap();
        crate::db::migrate::migrate(db.conn_mut()).unwrap();
        let root = crate::db::roots::create(
            db.conn(),
            crate::db::roots::NewLibraryRoot {
                name: "enrich",
                root_path: &lib_dir.to_string_lossy().replace('\\', "/"),
                volume_id: None,
                mode: crate::db::roots::RootMode::Indexed,
            },
        )
        .unwrap();
        let f_active = crate::db::folders::create(db.conn(), None, "当前活跃目录").unwrap();
        let f_other = crate::db::folders::create(db.conn(), None, "其他目录").unwrap();
        for (idx, (id, name, len, fid)) in [
            ("id_vp", "vp_wide.png", vp_bytes.len() as i64, &f_other.id),
            ("id_act", "active_tall.png", active_bytes.len() as i64, &f_active.id),
            ("id_tiny", "tiny_other.png", tiny_bytes.len() as i64, &f_other.id),
        ]
        .into_iter()
        .enumerate()
        {
            db.conn()
                .execute(
                    "INSERT INTO assets
                       (id, root_id, rel_path, file_name, ext, file_size, mtime_ms, file_hash,
                        natural_width, natural_height, aspect_ratio, imported_at, updated_at,
                        is_trashed, is_offline)
                     VALUES (?1, ?2, ?3, ?3, 'png', ?4, 0, '', 0, 0, 1.0, ?5, ?5, 0, 0)",
                    rusqlite::params![id, root.id, name, len, 1000 + idx as i64],
                )
                .unwrap();
            db.conn()
                .execute(
                    "INSERT INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, 1000)",
                    rusqlite::params![id, fid],
                )
                .unwrap();
        }
        let _ = db.close();
        (f_active.id, f_other.id)
    };

    let engine = ThumbEngine::new(
        tmp.path().join("cache"),
        ThumbEngineConfig {
            tier: ThumbTier::Quality,
            display_tier: DisplayTier::L,
            disk_quota_mb: 1024,
            sync_thumbs_dir: None,
            ..Default::default()
        },
    )
    .unwrap();
    let events = Arc::new(parking_lot::Mutex::new(Vec::<ThumbUpgradeEvent>::new()));
    let ev_clone = Arc::clone(&events);
    engine.set_upgrade_listener(Some(Arc::new(move |ev| {
        ev_clone.lock().push(ev);
    })));
    engine.set_library_context(Some(db_path.clone()), Some(active_fid));

    // 1) 视口前景解码 id_vp -> 同步返回像素，同时异步 EnrichWriter 回写哈希/宽高/dHash/主色调并触发 dims_updated 事件
    let cancel = AtomicBool::new(false);
    let out = engine
        .resolve_blocking(
            &ThumbRequest {
                asset_id: "asset/id_vp".into(),
                source_path: vp_img,
                known_file_hash: None,
                bucket: 512,
                tier: ThumbTier::Quality,
                display_tier: DisplayTier::L,
                priority: ThumbPriority::High,
                lod_max_edge: 0,
                requested_edge: 0,
                cache_only: false,
            },
            &cancel,
        )
        .unwrap();
    assert_eq!((out.pixels.natural_width, out.pixels.natural_height), (640, 320));

    for _ in 0..80 {
        if events.lock().iter().any(|e| e.asset_id == "asset/id_vp") {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    {
        let evs = events.lock();
        let vp_ev = evs
            .iter()
            .find(|e| e.asset_id == "asset/id_vp")
            .expect("前景视口单遍解码后必须推送 asset/id_vp 的富化事件");
        assert!(vp_ev.dims_updated);
        assert!(!vp_ev.visual_upgrade);
        assert_eq!((vp_ev.natural_width, vp_ev.natural_height), (640, 320));
        assert_eq!(vp_ev.file_hash.len(), 64);
    }

    // 2) 后台预生成按当前活跃目录优先补齐剩余全部骨架素材（含 <128KB 极小直通图）
    engine.start_bg_pregen(db_path.clone(), 512);
    for _ in 0..200 {
        let st = engine.stats();
        if !st.pregen.active && st.pregen.total > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    // 校验活跃目录的 id_act 排在非活跃目录 id_tiny 之前完成富化
    {
        let evs = events.lock();
        let pos_act = evs.iter().position(|e| e.asset_id == "asset/id_act");
        let pos_tiny = evs.iter().position(|e| e.asset_id == "asset/id_tiny");
        assert!(
            pos_act.is_some() && pos_tiny.is_some() && pos_act.unwrap() < pos_tiny.unwrap(),
            "活跃目录素材必须优先于非活跃目录完成后台富化: events={evs:?}"
        );
    }

    // 校验主库 3 条记录的 file_hash、真实宽高、phash 与 asset_colors 已 100% 回填
    crate::db::pool::with_ro(&db_path, |db| {
        for (id, exp_w, exp_h) in [("id_vp", 640, 320), ("id_act", 300, 600), ("id_tiny", 32, 24)] {
            let (hlen, w, h, has_phash, color_cnt): (i64, i64, i64, i64, i64) = db
                .conn()
                .query_row(
                    "SELECT length(file_hash), natural_width, natural_height,
                            CASE WHEN phash IS NOT NULL THEN 1 ELSE 0 END,
                            (SELECT COUNT(*) FROM asset_colors WHERE asset_id = a.id)
                     FROM assets a WHERE a.id = ?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )?;
            assert_eq!(hlen, 64, "{id} file_hash 必须回填完成");
            assert_eq!((w, h), (exp_w, exp_h), "{id} 自然宽高必须回填准确");
            assert_eq!(has_phash, 1, "{id} dHash 必须回填完成");
            assert!(color_cnt > 0, "{id} 主色调必须回填完成");
        }
        Ok(())
    })
    .unwrap();

    engine.shutdown();
    crate::db::pool::evict(&db_path);
}

