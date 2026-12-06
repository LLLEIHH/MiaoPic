use std::fs;
use std::path::Path;

use rusqlite::params;
use tempfile::TempDir;

use super::backend::FsSyncBackend;
use super::hlc::{HlcClock, HlcTimestamp};
use super::merge::{apply_op, ensure_sync_tables};
use super::oplog::{AssetFieldValue, OpEntry, OpKind};
use super::*;
use crate::db::roots::{self, NewLibraryRoot, RootMode};
use crate::db::{LibrarySession, OpenOptions};
use crate::media::CacheStore;

fn setup_managed_db(dir: &Path, name: &str) -> (LibrarySession, String) {
    let mut session = LibrarySession::open(OpenOptions::new(dir)).unwrap();
    let root = roots::create(
        session.db_mut().conn(),
        NewLibraryRoot {
            name,
            root_path: &dir.to_string_lossy(),
            volume_id: None,
            mode: RootMode::Managed,
        },
    )
    .unwrap();
    (session, root.id)
}

#[test]
fn hlc_clock_is_monotonic_and_absorbs_remote_skew() {
    let mut clock_a = HlcClock::new("dev_a");
    let t1 = clock_a.tick(1000);
    let t2 = clock_a.tick(1000);
    let t3 = clock_a.tick(900); // 物理时钟回拨时逻辑计数器仍单调递增
    assert!(t1 < t2 && t2 < t3);
    assert!(t1.to_canonical() < t2.to_canonical());
    assert!(t2.to_canonical() < t3.to_canonical());

    // 吸收快进 10 秒的远端时钟后，本地后续时钟严格大于远端
    let remote = HlcTimestamp::new(11_000, 4, "dev_b");
    let merged = clock_a.receive(&remote, 1000);
    assert!(merged > remote);
    let parsed: HlcTimestamp = merged.to_canonical().parse().unwrap();
    assert_eq!(parsed, merged);
}

#[test]
fn field_level_lww_preserves_concurrent_rating_and_note_commutatively() {
    let tmp_ab = TempDir::new().unwrap();
    let tmp_ba = TempDir::new().unwrap();
    let (mut s_ab, root_ab) = setup_managed_db(tmp_ab.path(), "LibA");
    let (mut s_ba, root_ba) = setup_managed_db(tmp_ba.path(), "LibB");

    ensure_sync_tables(s_ab.db().conn()).unwrap();
    ensure_sync_tables(s_ba.db().conn()).unwrap();

    let base_op = OpEntry {
        op_id: "op0".into(),
        hlc: HlcTimestamp::new(1000, 0, "dev_a").to_canonical(),
        device_id: "dev_a".into(),
        kind: OpKind::AssetUpsert {
            id: "asset_1".into(),
            rel_path: "images/a.png".into(),
            file_name: "hero".into(),
            ext: "png".into(),
            file_size: 128,
            file_hash: "a".repeat(64),
            natural_width: 800,
            natural_height: 600,
            aspect_ratio: 1.333,
            color_mode: "RGB".into(),
            bit_depth: 8,
            imported_at: 1000,
            mtime_ms: 1000,
        },
    };
    let op_rating = OpEntry {
        op_id: "op1".into(),
        hlc: HlcTimestamp::new(2000, 0, "dev_a").to_canonical(),
        device_id: "dev_a".into(),
        kind: OpKind::AssetSetField {
            asset_id: "asset_1".into(),
            change: AssetFieldValue::Rating(5),
        },
    };
    let op_note = OpEntry {
        op_id: "op2".into(),
        hlc: HlcTimestamp::new(1999, 0, "dev_b").to_canonical(),
        device_id: "dev_b".into(),
        kind: OpKind::AssetSetField {
            asset_id: "asset_1".into(),
            change: AssetFieldValue::Note("赛博朋克主图".into()),
        },
    };

    // 顺序 1: base → rating → note
    apply_op(s_ab.db_mut().conn(), &root_ab, &base_op).unwrap();
    apply_op(s_ab.db_mut().conn(), &root_ab, &op_rating).unwrap();
    apply_op(s_ab.db_mut().conn(), &root_ab, &op_note).unwrap();

    // 顺序 2: base → note → rating
    apply_op(s_ba.db_mut().conn(), &root_ba, &base_op).unwrap();
    apply_op(s_ba.db_mut().conn(), &root_ba, &op_note).unwrap();
    apply_op(s_ba.db_mut().conn(), &root_ba, &op_rating).unwrap();

    for s in [&s_ab, &s_ba] {
        let (rating, note): (i64, String) = s
            .db()
            .conn()
            .query_row(
                "SELECT rating, note FROM assets WHERE id = 'asset_1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(rating, 5, "A 端星标必须保留");
        assert_eq!(note, "赛博朋克主图", "B 端备注必须同时保留（字段级 LWW）");
    }
}

#[test]
fn multi_device_sync_and_thin_client_on_demand_cas_fetch() {
    let remote_dir = TempDir::new().unwrap();
    let dev_a_dir = TempDir::new().unwrap();
    let dev_a_cache = TempDir::new().unwrap();
    let dev_b_dir = TempDir::new().unwrap();
    let dev_b_cache = TempDir::new().unwrap();

    let backend = FsSyncBackend::new(remote_dir.path()).unwrap();

    // 设备 A（全量台式机）：写入真实原图 + WebP 缩略图 + 素材元数据 + 标签
    let raw_bytes = b"fake-png-binary-payload-for-cas-integrity-check";
    let hash = blake3::hash(raw_bytes).to_hex().to_string();
    let orig_rel = "images/demo.png";
    let orig_a = dev_a_dir.path().join("images").join("demo.png");
    fs::create_dir_all(orig_a.parent().unwrap()).unwrap();
    fs::write(&orig_a, raw_bytes).unwrap();

    let thumb_a = CacheStore::new(dev_a_cache.path())
        .path_for(crate::media::CacheKind::Thumb, &hash)
        .unwrap();
    fs::create_dir_all(thumb_a.parent().unwrap()).unwrap();
    fs::write(&thumb_a, b"RIFF....WEBPthumb").unwrap();

    let (session_a, root_a) = setup_managed_db(dev_a_dir.path(), "主库");
    session_a
        .db()
        .conn()
        .execute(
            "INSERT INTO assets
               (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                rating, note, source_url, is_offline, is_trashed, imported_at, mtime_ms, updated_at)
             VALUES ('a1', ?1, ?2, 'demo', 'png', ?3, ?4,
                     1920, 1080, 1.777, 'RGB', 8,
                     4, '光影参考', '', 0, 0, 100, 100, 100)",
            params![root_a, orig_rel, raw_bytes.len() as i64, hash],
        )
        .unwrap();
    let db_a_path = session_a.db_path().to_path_buf();
    session_a.close().unwrap();

    // 设备 A 推送到远端
    let rep_a = sync_now(&db_a_path, dev_a_cache.path(), &backend, "dev_desktop", false).unwrap();
    assert!(rep_a.pushed_ops >= 3);
    assert_eq!(rep_a.blobs_uploaded, 1);
    assert_eq!(rep_a.thumbs_uploaded, 1);

    // 设备 B（瘦客户端笔记本）：仅拉取元数据 + 缩略图，不拉取原图
    let (session_b, _) = setup_managed_db(dev_b_dir.path(), "主库");
    let db_b_path = session_b.db_path().to_path_buf();
    session_b.close().unwrap();

    let rep_b = sync_now(&db_b_path, dev_b_cache.path(), &backend, "dev_laptop", true).unwrap();
    assert_eq!(rep_b.pulled_segments, 1);
    assert!(rep_b.applied_ops >= 3);
    assert_eq!(rep_b.thumbs_downloaded, 1, "瘦客户端必须同步 WebP 缩略图");
    assert_eq!(rep_b.blobs_downloaded, 0, "瘦客户端不得批量下载原图");

    let orig_b = dev_b_dir.path().join("images").join("demo.png");
    assert!(!orig_b.exists(), "同步后原图尚未落地到瘦客户端磁盘");

    // 瘦客户端双击查看原图 → 触发按需下载与 BLAKE3 校验
    let fetched = fetch_original_on_demand(&db_b_path, &backend, "a1").unwrap();
    assert!(fetched.downloaded);
    assert_eq!(fs::read(&orig_b).unwrap(), raw_bytes);

    // 再次调用直接命中本地缓存（downloaded = false）
    let cached_hit = fetch_original_on_demand(&db_b_path, &backend, "a1").unwrap();
    assert!(!cached_hit.downloaded);
}

#[test]
fn indexed_library_is_rejected_by_sync_mode_boundary() {
    let remote = TempDir::new().unwrap();
    let lib_dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let backend = FsSyncBackend::new(remote.path()).unwrap();

    let mut session = LibrarySession::open(OpenOptions::new(lib_dir.path())).unwrap();
    roots::create(
        session.db_mut().conn(),
        NewLibraryRoot {
            name: "本地索引库",
            root_path: &lib_dir.path().to_string_lossy(),
            volume_id: None,
            mode: RootMode::Indexed,
        },
    )
    .unwrap();
    let db_path = session.db_path().to_path_buf();
    session.close().unwrap();

    let err = sync_now(&db_path, cache_dir.path(), &backend, "dev_1", false).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);
}

#[test]
fn local_watermarks_protect_newer_local_ops_against_stale_remote_ops() {
    let tmp = TempDir::new().unwrap();
    let (mut session, root_id) = setup_managed_db(tmp.path(), "LwwWatermark");
    let conn = session.db_mut().conn();
    ensure_sync_tables(conn).unwrap();

    let newer_hlc = HlcTimestamp::new(5000, 0, "dev_local").to_canonical();
    let older_hlc = HlcTimestamp::new(3000, 0, "dev_remote").to_canonical();

    let local_ops = vec![
        OpEntry {
            op_id: "l1".into(),
            hlc: newer_hlc.clone(),
            device_id: "dev_local".into(),
            kind: OpKind::AssetUpsert {
                id: "a1".into(),
                rel_path: "images/local.png".into(),
                file_name: "local.png".into(),
                ext: "png".into(),
                file_size: 10,
                file_hash: "h1".into(),
                natural_width: 100,
                natural_height: 100,
                aspect_ratio: 1.0,
                color_mode: "RGB".into(),
                bit_depth: 8,
                imported_at: 100,
                mtime_ms: 100,
            },
        },
        OpEntry {
            op_id: "l2".into(),
            hlc: newer_hlc.clone(),
            device_id: "dev_local".into(),
            kind: OpKind::AssetTagSet {
                asset_id: "a1".into(),
                tag_name: "Hero".into(),
                present: true,
            },
        },
        OpEntry {
            op_id: "l3".into(),
            hlc: newer_hlc.clone(),
            device_id: "dev_local".into(),
            kind: OpKind::FolderUpsert {
                id: "f1".into(),
                parent_id: None,
                name: "LocalDir".into(),
                path: "/f1/".into(),
                sort_order: "V".into(),
                color: None,
                icon: None,
            },
        },
        OpEntry {
            op_id: "l4".into(),
            hlc: newer_hlc.clone(),
            device_id: "dev_local".into(),
            kind: OpKind::AssetFolderSet {
                asset_id: "a1".into(),
                folder_id: "f1".into(),
                present: true,
            },
        },
        OpEntry {
            op_id: "l5".into(),
            hlc: newer_hlc.clone(),
            device_id: "dev_local".into(),
            kind: OpKind::BoardUpsert {
                id: "b1".into(),
                name: "LocalBoard".into(),
                folder_id: None,
                viewport_x: 0.0,
                viewport_y: 0.0,
                viewport_zoom: 1.0,
                bg_style: "dots".into(),
            },
        },
        OpEntry {
            op_id: "l6".into(),
            hlc: newer_hlc,
            device_id: "dev_local".into(),
            kind: OpKind::BoardNodeUpsert {
                id: "n1".into(),
                board_id: "b1".into(),
                parent_id: None,
                node_type: "text".into(),
                asset_id: None,
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 40.0,
                rotation: 0.0,
                z_index: "V".into(),
                props_json: "{}".into(),
            },
        },
    ];
    merge::record_local_op_watermarks(conn, &local_ops).unwrap();

    // 较旧的远端同键操作必须全部被 LWW 拒绝（返回 false）
    for mut stale in local_ops {
        stale.op_id.push_str("_old");
        stale.hlc = older_hlc.clone();
        stale.device_id = "dev_remote".into();
        let applied = apply_op(conn, &root_id, &stale).unwrap();
        assert!(!applied, "较旧远端 op {:?} 不得穿透本地水位", stale.kind);
    }
}
