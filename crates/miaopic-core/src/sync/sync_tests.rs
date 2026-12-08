use std::fs;
use std::path::Path;

use rusqlite::params;
use tempfile::TempDir;

use super::backend::FsSyncBackend;
use super::hlc::{system_now_ms, HlcClock, HlcTimestamp, MAX_FUTURE_DRIFT_MS};
use super::merge::{apply_op, apply_op_outcome, apply_remote_batch, ensure_sync_tables, ApplyOutcome};
use super::oplog::{AssetFieldValue, OpEntry, OpKind};
use super::*;
use crate::db::roots::{self, NewLibraryRoot, RootMode};
use crate::db::{annotations, folders, plugin_store, tags, LibrarySession, OpenOptions};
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
fn hlc_clock_is_monotonic_and_absorbs_remote_skew_with_drift_guard() {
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

    // 远端时钟设到公元 2099 年（远超 5 分钟漂移上限）时，try_receive 报错，receive 自动钳位防投毒
    let now = 1_750_000_000_000u64;
    let rogue_2099 = HlcTimestamp::new(4_070_908_800_000, 99, "dev_rogue");
    assert!(!rogue_2099.is_within_drift(now));
    assert!(clock_a.try_receive(&rogue_2099, now).is_err());
    let clamped = clock_a.receive(&rogue_2099, now);
    assert!(
        clamped.physical_ms <= now + MAX_FUTURE_DRIFT_MS,
        "受漂移保护后本地 HLC 不得跳升至 2099 年"
    );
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
            icc_profile: None,
            hdr_type: "none".into(),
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

    // 设备 A（全量台式机）：写入真实原图 + WebP 缩略图 + 素材元数据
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

    // 设备 B（瘦客户端笔记本）：仅拉取元数据 + 缩略图，不拉取原图，且不回声推送重复 OpLog
    let (session_b, _) = setup_managed_db(dev_b_dir.path(), "主库");
    let db_b_path = session_b.db_path().to_path_buf();
    session_b.close().unwrap();

    let rep_b = sync_now(&db_b_path, dev_b_cache.path(), &backend, "dev_laptop", true).unwrap();
    assert_eq!(rep_b.pulled_segments, 1);
    assert!(rep_b.applied_ops >= 3);
    assert_eq!(rep_b.pushed_ops, 0, "瘦客户端仅拉取远端变更后不得回声重推");
    assert_eq!(rep_b.thumbs_downloaded, 1, "瘦客户端必须同步 WebP 缩略图");
    assert_eq!(rep_b.blobs_downloaded, 0, "瘦客户端不得批量下载原图");

    let orig_b = dev_b_dir.path().join("images").join("demo.png");
    assert!(!orig_b.exists(), "同步后原图尚未落地到瘦客户端磁盘");

    // 瘦客户端双击查看原图 → 触发流式按需下载与 BLAKE3 校验
    let fetched = fetch_original_on_demand(&db_b_path, &backend, "a1").unwrap();
    assert!(fetched.downloaded);
    assert_eq!(fs::read(&orig_b).unwrap(), raw_bytes);

    // 再次调用直接命中本地缓存（downloaded = false）
    let cached_hit = fetch_original_on_demand(&db_b_path, &backend, "a1").unwrap();
    assert!(!cached_hit.downloaded);
}

#[test]
fn managed_multi_device_deletions_never_resurrect() {
    let remote_dir = TempDir::new().unwrap();
    let dev_a_dir = TempDir::new().unwrap();
    let dev_a_cache = TempDir::new().unwrap();
    let dev_b_dir = TempDir::new().unwrap();
    let dev_b_cache = TempDir::new().unwrap();
    let backend = FsSyncBackend::new(remote_dir.path()).unwrap();

    let (session_a, root_a) = setup_managed_db(dev_a_dir.path(), "LibA");
    let (session_b, _) = setup_managed_db(dev_b_dir.path(), "LibB");
    let db_a = session_a.db_path().to_path_buf();
    let db_b = session_b.db_path().to_path_buf();

    // 首次建表并同步空库以激活触发器
    sync_now(&db_a, dev_a_cache.path(), &backend, "dev_a", true).unwrap();
    sync_now(&db_b, dev_b_cache.path(), &backend, "dev_b", true).unwrap();

    // 设备 A 创建文件夹、白板、素材与标签并同步给 B
    let f = folders::create(session_a.db().conn(), None, "草稿箱").unwrap();
    let b = crate::board::create_board(session_a.db().conn(), "旧白板", Some(&f.id), None).unwrap();
    let hash = "b".repeat(64);
    session_a
        .db()
        .conn()
        .execute(
            "INSERT INTO assets
               (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                rating, note, source_url, is_offline, is_trashed, imported_at, mtime_ms, updated_at)
             VALUES ('a_del', ?1, 'images/x.png', 'x.png', 'png', 100, ?2,
                     100, 100, 1.0, 'RGB', 8, 5, '待删备注', '', 0, 0, 100, 100, 100)",
            params![root_a, hash],
        )
        .unwrap();
    let tid = tags::find_or_create(session_a.db().conn(), "临时").unwrap();
    session_a
        .db()
        .conn()
        .execute(
            "INSERT INTO asset_tags (asset_id, tag_id, added_at) VALUES ('a_del', ?1, 100)",
            params![tid],
        )
        .unwrap();

    sync_now(&db_a, dev_a_cache.path(), &backend, "dev_a", true).unwrap();
    sync_now(&db_b, dev_b_cache.path(), &backend, "dev_b", true).unwrap();
    assert_eq!(folders::list_all(session_b.db().conn()).unwrap().len(), 1);
    assert_eq!(crate::board::list_boards(session_b.db().conn(), None).unwrap().len(), 1);
    assert_eq!(tags::tags_of_asset(session_b.db().conn(), "a_del").unwrap().len(), 1);

    // 设备 A 删除文件夹、删除白板、移除标签、清零评分与备注
    session_a
        .db()
        .conn()
        .execute("DELETE FROM boards WHERE id = ?1", params![b.id])
        .unwrap();
    session_a
        .db()
        .conn()
        .execute("DELETE FROM folders WHERE id = ?1", params![f.id])
        .unwrap();
    session_a
        .db()
        .conn()
        .execute("DELETE FROM asset_tags WHERE asset_id = 'a_del'", [])
        .unwrap();
    session_a
        .db()
        .conn()
        .execute("UPDATE assets SET rating = 0, note = '' WHERE id = 'a_del'", [])
        .unwrap();

    sync_now(&db_a, dev_a_cache.path(), &backend, "dev_a", true).unwrap();
    let rep_b_del = sync_now(&db_b, dev_b_cache.path(), &backend, "dev_b", true).unwrap();
    assert_eq!(rep_b_del.pushed_ops, 0, "B 同步删除后不得反向重推导致复活");

    // A 再次同步验证零复活
    let rep_a_again = sync_now(&db_a, dev_a_cache.path(), &backend, "dev_a", true).unwrap();
    assert_eq!(rep_a_again.pushed_ops, 0);
    assert_eq!(rep_a_again.applied_ops, 0);

    for s in [&session_a, &session_b] {
        assert!(folders::list_all(s.db().conn()).unwrap().is_empty(), "文件夹不得复活");
        assert!(crate::board::list_boards(s.db().conn(), None).unwrap().is_empty(), "白板不得复活");
        assert!(tags::tags_of_asset(s.db().conn(), "a_del").unwrap().is_empty(), "标签不得复活");
        let (r, n): (i64, String) = s
            .db()
            .conn()
            .query_row("SELECT rating, note FROM assets WHERE id = 'a_del'", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(r, 0, "清零的星标不得复活");
        assert_eq!(n, "", "清空的备注不得复活");
    }

    session_a.close().unwrap();
    session_b.close().unwrap();
}

#[test]
fn dup_by_path_migration_preserves_colors_phash_annotations_and_plugin_meta() {
    let tmp = TempDir::new().unwrap();
    let (mut session, root_id) = setup_managed_db(tmp.path(), "PathMigrate");
    let conn = session.db_mut().conn_mut();
    ensure_sync_tables(conn).unwrap();

    // 本地旧 ID 资产拥有 phash、色板、图钉批注、插件扩展元数据与 HDR 字段
    conn.execute(
        "INSERT INTO assets
           (id, root_id, rel_path, file_name, ext, file_size, file_hash, phash,
            natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
            icc_profile, hdr_type, rating, note, source_url, is_offline, is_trashed,
            imported_at, mtime_ms, updated_at)
         VALUES ('local_old', ?1, 'images/shared.png', 'shared.png', 'png', 2048, ?2, 123456789,
                 1920, 1080, 1.777, 'HDR', 16, 'Display P3', 'pq', 5, '本地备注', '', 0, 0, 100, 100, 100)",
        params![root_id, "c".repeat(64)],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO asset_colors (asset_id, rank, hex, lab_l, lab_a, lab_b, ratio)
         VALUES ('local_old', 0, '#DC2626', 50.0, 68.0, 45.0, 0.8)",
        [],
    )
    .unwrap();
    annotations::add_annotation(conn, "local_old", 0.5, 0.5, "保留批注", None).unwrap();
    plugin_store::meta_set_batch(
        conn,
        "miaopic.exif-ai-inspector",
        "local_old",
        &[plugin_store::PluginMetaUpsert {
            meta_key: "ai.model".into(),
            meta_value: "flux".into(),
            num_value: None,
        }],
    )
    .unwrap();

    let remote_upsert = OpEntry {
        op_id: "op_dup".into(),
        hlc: HlcTimestamp::new(5000, 0, "dev_remote").to_canonical(),
        device_id: "dev_remote".into(),
        kind: OpKind::AssetUpsert {
            id: "remote_canonical".into(),
            rel_path: "images/shared.png".into(),
            file_name: "shared.png".into(),
            ext: "png".into(),
            file_size: 2048,
            file_hash: "c".repeat(64),
            natural_width: 1920,
            natural_height: 1080,
            aspect_ratio: 1.777,
            color_mode: "HDR".into(),
            bit_depth: 16,
            icc_profile: None,
            hdr_type: "none".into(),
            imported_at: 100,
            mtime_ms: 100,
        },
    };
    assert!(apply_op(conn, &root_id, &remote_upsert).unwrap());

    // 验证所有关联元数据均已无损迁移至 remote_canonical
    let (phash, icc, hdr, rating): (Option<i64>, Option<String>, String, i64) = conn
        .query_row(
            "SELECT phash, icc_profile, hdr_type, rating FROM assets WHERE id = 'remote_canonical'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(phash, Some(123456789));
    assert_eq!(icc.as_deref(), Some("Display P3"));
    assert_eq!(hdr, "pq");
    assert_eq!(rating, 5);

    let color_cnt: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM asset_colors WHERE asset_id = 'remote_canonical'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(color_cnt, 1, "asset_colors 不得因级联删除丢失");
    assert_eq!(
        annotations::list_annotations(conn, "remote_canonical").unwrap().len(),
        1,
        "asset_annotations 不得丢失"
    );
    let meta_val: String = conn
        .query_row(
            "SELECT meta_value FROM plugin_asset_meta WHERE asset_id = 'remote_canonical' AND meta_key = 'ai.model'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(meta_val, "flux", "plugin_asset_meta 不得丢失");
}

#[test]
fn out_of_order_fk_ops_do_not_burn_watermarks_and_converge_when_parent_arrives() {
    let tmp = TempDir::new().unwrap();
    let (mut session, root_id) = setup_managed_db(tmp.path(), "FkDefer");
    let conn = session.db_mut().conn();
    ensure_sync_tables(conn).unwrap();

    let now = system_now_ms();
    let op_tag_early = OpEntry {
        op_id: "op_tag".into(),
        hlc: HlcTimestamp::new(now, 2, "dev_b").to_canonical(),
        device_id: "dev_b".into(),
        kind: OpKind::AssetTagSet {
            asset_id: "a_late".into(),
            tag_name: "精选".into(),
            present: true,
        },
    };
    let op_rating_early = OpEntry {
        op_id: "op_rating".into(),
        hlc: HlcTimestamp::new(now, 3, "dev_b").to_canonical(),
        device_id: "dev_b".into(),
        kind: OpKind::AssetSetField {
            asset_id: "a_late".into(),
            change: AssetFieldValue::Rating(5),
        },
    };
    let op_asset_late = OpEntry {
        op_id: "op_asset".into(),
        hlc: HlcTimestamp::new(now, 1, "dev_a").to_canonical(),
        device_id: "dev_a".into(),
        kind: OpKind::AssetUpsert {
            id: "a_late".into(),
            rel_path: "images/late.png".into(),
            file_name: "late.png".into(),
            ext: "png".into(),
            file_size: 100,
            file_hash: "d".repeat(64),
            natural_width: 100,
            natural_height: 100,
            aspect_ratio: 1.0,
            color_mode: "RGB".into(),
            bit_depth: 8,
            icc_profile: None,
            hdr_type: "none".into(),
            imported_at: now as i64,
            mtime_ms: now as i64,
        },
    };

    // 1. 单条乱序调用必须返回 Deferred 且绝对不燃烧 sync_field_hlc 水位
    assert_eq!(
        apply_op_outcome(conn, &root_id, &op_tag_early).unwrap(),
        ApplyOutcome::Deferred
    );
    let burned: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sync_field_hlc WHERE entity_id = 'a_late'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(burned, 0, "父实体缺失时绝不得提前燃烧 sync_field_hlc 水位");

    // 2. 分两批到达（先到子操作，下轮才到父 AssetUpsert）自动经 sync_deferred_ops 收敛
    let mut clock = HlcClock::new("dev_local");
    let applied_1 = apply_remote_batch(
        conn,
        &root_id,
        vec![op_tag_early, op_rating_early],
        &mut clock,
        now,
    )
    .unwrap();
    assert_eq!(applied_1, 0);

    let applied_2 =
        apply_remote_batch(conn, &root_id, vec![op_asset_late], &mut clock, now).unwrap();
    assert_eq!(applied_2, 3, "父实体到达后应自动回放全部延迟子操作");

    let rating: i64 = conn
        .query_row("SELECT rating FROM assets WHERE id = 'a_late'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rating, 5);
    let asset_tags = tags::tags_of_asset(conn, "a_late").unwrap();
    assert_eq!(asset_tags.len(), 1);
    assert_eq!(asset_tags[0].name, "精选");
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
                icc_profile: None,
                hdr_type: "none".into(),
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
