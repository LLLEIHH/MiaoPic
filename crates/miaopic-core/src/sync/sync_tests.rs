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
            phash: None,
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
            phash: None,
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
            phash: None,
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
                phash: None,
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

#[test]
fn sync_rejects_path_traversal_and_absolute_rel_paths() {
    let tmp = TempDir::new().unwrap();
    let (session, root_id) = setup_managed_db(tmp.path(), "traversal_guard");
    let conn = session.db().conn();

    for bad in [
        "../secret.txt",
        "images/../../evil.png",
        "/etc/passwd",
        r"C:\Windows\win.ini",
        r"images\..\escape.png",
        "",
        "images/./a.png",
        "images//a.png",
    ] {
        assert!(
            super::validate_safe_rel_path(bad).is_err(),
            "应拒绝非法同步 rel_path: {bad:?}"
        );
        let op = OpEntry {
            op_id: "bad_path".into(),
            hlc: "9999999999999-000001-dev".into(),
            device_id: "dev".into(),
            kind: OpKind::AssetUpsert {
                id: "a_evil".into(),
                rel_path: bad.into(),
                file_name: "evil.png".into(),
                ext: "png".into(),
                file_size: 10,
                file_hash: "h".into(),
                natural_width: 10,
                natural_height: 10,
                aspect_ratio: 1.0,
                color_mode: "RGB".into(),
                bit_depth: 8,
                icc_profile: None,
                phash: None,
                hdr_type: "none".into(),
                imported_at: 1,
                mtime_ms: 1,
            },
        };
        assert!(
            apply_op(conn, &root_id, &op).is_err(),
            "apply_op 必须拒绝非法 rel_path: {bad:?}"
        );
    }

    assert!(super::validate_safe_rel_path("images/ab/sample.png").is_ok());
}

#[test]
fn delete_wins_tombstone_is_commutative_regardless_of_delivery_order() {
    let make_upsert = |hlc: &str| OpEntry {
        op_id: "op_up".into(),
        hlc: hlc.into(),
        device_id: "dev_a".into(),
        kind: OpKind::AssetUpsert {
            id: "a_dw".into(),
            rel_path: "images/dw.png".into(),
            file_name: "dw.png".into(),
            ext: "png".into(),
            file_size: 100,
            file_hash: "a".repeat(64),
            natural_width: 100,
            natural_height: 100,
            aspect_ratio: 1.0,
            color_mode: "RGB".into(),
            bit_depth: 8,
            icc_profile: None,
            phash: None,
            hdr_type: "none".into(),
            imported_at: 100,
            mtime_ms: 100,
        },
    };
    let make_delete = |hlc: &str| OpEntry {
        op_id: "op_del".into(),
        hlc: hlc.into(),
        device_id: "dev_b".into(),
        kind: OpKind::AssetDelete { id: "a_dw".into() },
    };

    let hlc_stale_up = HlcTimestamp::new(2000, 0, "dev_a").to_canonical();
    let hlc_del = HlcTimestamp::new(3000, 0, "dev_b").to_canonical();
    let hlc_resurrect = HlcTimestamp::new(4000, 0, "dev_a").to_canonical();

    let now_ms = 5_000u64;
    // 1) 较新 Delete@3000 压过旧 Upsert@2000，任意投递顺序均收敛为已删除
    let tmp1 = TempDir::new().unwrap();
    let (s1, r1) = setup_managed_db(tmp1.path(), "dw1");
    ensure_sync_tables(s1.db().conn()).unwrap();
    let mut c1 = HlcClock::new("dev_local");
    apply_remote_batch(s1.db().conn(), &r1, vec![make_upsert(&hlc_stale_up)], &mut c1, now_ms).unwrap();
    apply_remote_batch(s1.db().conn(), &r1, vec![make_delete(&hlc_del)], &mut c1, now_ms).unwrap();

    let tmp2 = TempDir::new().unwrap();
    let (s2, r2) = setup_managed_db(tmp2.path(), "dw2");
    ensure_sync_tables(s2.db().conn()).unwrap();
    let mut c2 = HlcClock::new("dev_local");
    apply_remote_batch(s2.db().conn(), &r2, vec![make_delete(&hlc_del)], &mut c2, now_ms).unwrap();
    apply_remote_batch(s2.db().conn(), &r2, vec![make_upsert(&hlc_stale_up)], &mut c2, now_ms).unwrap();

    for s in [&s1, &s2] {
        let cnt: i64 = s
            .db()
            .conn()
            .query_row("SELECT COUNT(*) FROM assets WHERE id = 'a_dw'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cnt, 0, "较新删除墓碑在任意投递顺序下都必须收敛为已删除");
    }

    // 2) 因果墓碑复活：严格更新的 Upsert@4000 在任意顺序下均压过 Delete@3000 并收敛为在线
    apply_remote_batch(s1.db().conn(), &r1, vec![make_upsert(&hlc_resurrect)], &mut c1, now_ms).unwrap();
    let tmp3 = TempDir::new().unwrap();
    let (s3, r3) = setup_managed_db(tmp3.path(), "dw3");
    ensure_sync_tables(s3.db().conn()).unwrap();
    let mut c3 = HlcClock::new("dev_local");
    apply_remote_batch(s3.db().conn(), &r3, vec![make_upsert(&hlc_resurrect)], &mut c3, now_ms).unwrap();
    apply_remote_batch(s3.db().conn(), &r3, vec![make_delete(&hlc_del)], &mut c3, now_ms).unwrap();

    for s in [&s1, &s3] {
        let cnt: i64 = s
            .db()
            .conn()
            .query_row("SELECT COUNT(*) FROM assets WHERE id = 'a_dw'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cnt, 1, "更新 HLC 的重建 Upsert 在任意投递顺序下均必须合法复活");
    }
}

#[test]
fn same_path_concurrent_ids_converge_deterministically_with_alias() {
    let make_upsert = |id: &str, hlc: &str, dev: &str| OpEntry {
        op_id: format!("op_{id}"),
        hlc: hlc.into(),
        device_id: dev.into(),
        kind: OpKind::AssetUpsert {
            id: id.into(),
            rel_path: "images/same.png".into(),
            file_name: "same.png".into(),
            ext: "png".into(),
            file_size: 256,
            file_hash: "b".repeat(64),
            natural_width: 64,
            natural_height: 64,
            aspect_ratio: 1.0,
            color_mode: "RGB".into(),
            bit_depth: 8,
            icc_profile: None,
            phash: None,
            hdr_type: "none".into(),
            imported_at: 100,
            mtime_ms: 100,
        },
    };
    let op_a = make_upsert("asset_aaa", &HlcTimestamp::new(1000, 0, "dev_a").to_canonical(), "dev_a");
    let op_z = make_upsert("asset_zzz", &HlcTimestamp::new(1000, 0, "dev_b").to_canonical(), "dev_b");
    let op_rate_z = OpEntry {
        op_id: "op_rate_z".into(),
        hlc: HlcTimestamp::new(1500, 0, "dev_b").to_canonical(),
        device_id: "dev_b".into(),
        kind: OpKind::AssetSetField {
            asset_id: "asset_zzz".into(),
            change: AssetFieldValue::Rating(4),
        },
    };
    let now_ms = 5_000u64;

    // 设备 1：先收 asset_aaa 再收 asset_zzz 与指向 loser 的改星标操作
    let tmp1 = TempDir::new().unwrap();
    let (s1, r1) = setup_managed_db(tmp1.path(), "conv1");
    ensure_sync_tables(s1.db().conn()).unwrap();
    let mut c1 = HlcClock::new("dev_1");
    apply_remote_batch(
        s1.db().conn(),
        &r1,
        vec![op_a.clone(), op_z.clone(), op_rate_z.clone()],
        &mut c1,
        now_ms,
    )
    .unwrap();

    // 设备 2：先收 asset_zzz 再收 asset_aaa 与改星标操作
    let tmp2 = TempDir::new().unwrap();
    let (s2, r2) = setup_managed_db(tmp2.path(), "conv2");
    ensure_sync_tables(s2.db().conn()).unwrap();
    let mut c2 = HlcClock::new("dev_2");
    apply_remote_batch(s2.db().conn(), &r2, vec![op_z, op_a, op_rate_z], &mut c2, now_ms).unwrap();

    for s in [&s1, &s2] {
        let (id, rating): (String, i64) = s
            .db()
            .conn()
            .query_row(
                "SELECT id, rating FROM assets WHERE rel_path = 'images/same.png'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(id, "asset_aaa", "同路径并发冲突必须按字典序确定性收敛至 min(id)");
        assert_eq!(rating, 4, "指向败者 ID 的后续字段操作必须通过 sync_id_aliases 路由到胜者");
    }
}

#[test]
fn cas_rejects_hash_mismatch_and_overwrites_stale_local_file() {
    let tmp = TempDir::new().unwrap();
    let remote_dir = tmp.path().join("remote");
    let backend = FsSyncBackend::new(&remote_dir).unwrap();

    let good_bytes = b"fresh-v2-image-content";
    let stale_bytes = b"stale-v1-image-content";
    let good_hash = blake3::hash(good_bytes).to_hex().to_string();

    let local_path = tmp.path().join("asset.png");
    fs::write(&local_path, stale_bytes).unwrap();

    // 1) 本地字节与声明的 file_hash 不符 -> 拒绝上传，避免毒化 CAS 不可变键
    let uploaded_bad = super::cas::upload_blob_if_missing(&backend, &good_hash, "png", &local_path).unwrap();
    assert!(!uploaded_bad, "本地文件哈希失配时绝不允许上传毒化远端 CAS");

    // 2) 合法文件正常上传至 CAS
    let src_good = tmp.path().join("good_src.png");
    fs::write(&src_good, good_bytes).unwrap();
    let uploaded_ok = super::cas::upload_blob_if_missing(&backend, &good_hash, "png", &src_good).unwrap();
    assert!(uploaded_ok);

    // 3) 本地存在陈旧同名文件时，download_blob_on_demand 不得盲目短路，必须原子覆盖为最新内容
    let downloaded = super::cas::download_blob_on_demand(&backend, &good_hash, "png", &local_path).unwrap();
    assert!(downloaded, "本地文件哈希与期望不符时必须下载覆盖");
    assert_eq!(fs::read(&local_path).unwrap(), good_bytes);

    // 4) 再次下载因哈希已匹配应 0 I/O 短路
    let downloaded_again =
        super::cas::download_blob_on_demand(&backend, &good_hash, "png", &local_path).unwrap();
    assert!(!downloaded_again);
}

#[test]
fn malformed_hlc_rejected_and_near_future_drift_is_deferred() {
    let tmp = TempDir::new().unwrap();
    let (session, root_id) = setup_managed_db(tmp.path(), "hlc_guard");
    let conn = session.db().conn();
    ensure_sync_tables(conn).unwrap();
    let mut clock = HlcClock::new("dev_local");

    // 畸形 HLC "zzzz" 不得作为高水位覆盖本地数据
    let bad_hlc_op = OpEntry {
        op_id: "op_bad_hlc".into(),
        hlc: "zzzz-not-an-hlc".into(),
        device_id: "dev_rogue".into(),
        kind: OpKind::AssetUpsert {
            id: "a_bad".into(),
            rel_path: "images/bad.png".into(),
            file_name: "bad.png".into(),
            ext: "png".into(),
            file_size: 10,
            file_hash: "d".repeat(64),
            natural_width: 10,
            natural_height: 10,
            aspect_ratio: 1.0,
            color_mode: "RGB".into(),
            bit_depth: 8,
            icc_profile: None,
            phash: None,
            hdr_type: "none".into(),
            imported_at: 1,
            mtime_ms: 1,
        },
    };
    // 适度未来偏差（+10 分钟，在 5m..24h 窗口内）：应暂存至 sync_deferred_ops 而非丢弃
    let future_ms = system_now_ms() + MAX_FUTURE_DRIFT_MS + 300_000;
    let drift_op = OpEntry {
        op_id: "op_drift".into(),
        hlc: HlcTimestamp::new(future_ms, 0, "dev_ahead").to_canonical(),
        device_id: "dev_ahead".into(),
        kind: OpKind::AssetUpsert {
            id: "a_future".into(),
            rel_path: "images/future.png".into(),
            file_name: "future.png".into(),
            ext: "png".into(),
            file_size: 10,
            file_hash: "e".repeat(64),
            natural_width: 10,
            natural_height: 10,
            aspect_ratio: 1.0,
            color_mode: "RGB".into(),
            bit_depth: 8,
            icc_profile: None,
            phash: None,
            hdr_type: "none".into(),
            imported_at: 1,
            mtime_ms: 1,
        },
    };

    let now_ms = system_now_ms();
    let applied =
        apply_remote_batch(conn, &root_id, vec![bad_hlc_op, drift_op], &mut clock, now_ms).unwrap();
    assert_eq!(applied, 0, "畸形 HLC 应被拒绝，未来偏差 op 应进入延迟队列");

    let bad_cnt: i64 = conn
        .query_row("SELECT COUNT(*) FROM assets WHERE id = 'a_bad'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(bad_cnt, 0);

    let deferred_cnt: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sync_deferred_ops WHERE op_id = 'op_drift'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(deferred_cnt, 1, "10 分钟时钟偏差操作应落入 sync_deferred_ops 等待追上");
}

#[test]
fn folder_merge_breaks_multihop_cycles_and_rewrites_descendant_paths() {
    let tmp = TempDir::new().unwrap();
    let (session, root_id) = setup_managed_db(tmp.path(), "folder_cycle");
    let conn = session.db().conn();
    ensure_sync_tables(conn).unwrap();

    let mk_folder = |op_id: &str, hlc_ms: u64, id: &str, parent: Option<&str>, name: &str, path: &str| OpEntry {
        op_id: op_id.into(),
        hlc: HlcTimestamp::new(hlc_ms, 0, "dev_a").to_canonical(),
        device_id: "dev_a".into(),
        kind: OpKind::FolderUpsert {
            id: id.into(),
            parent_id: parent.map(str::to_string),
            name: name.into(),
            path: path.into(),
            sort_order: "V".into(),
            color: None,
            icon: None,
        },
    };

    // 1) 建立 3 级链：f1 -> f2 -> f3
    apply_op(conn, &root_id, &mk_folder("o1", 1000, "f1", None, "A", "/f1/")).unwrap();
    apply_op(conn, &root_id, &mk_folder("o2", 1001, "f2", Some("f1"), "B", "/f1/f2/")).unwrap();
    apply_op(conn, &root_id, &mk_folder("o3", 1002, "f3", Some("f2"), "C", "/f1/f2/f3/")).unwrap();

    // 2) 远端尝试把 f1 挂到其孙节点 f3 下（3 跳环）：必须确定性破环为根且路径保持 /f1/
    let applied = apply_op(conn, &root_id, &mk_folder("o4", 2000, "f1", Some("f3"), "A", "/f1/f2/f3/f1/")).unwrap();
    assert!(applied);
    let (f1_parent, f1_path): (Option<String>, String) = conn
        .query_row("SELECT parent_id, path FROM folders WHERE id = 'f1'", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(f1_parent, None, "多跳环必须确定性降级为根文件夹");
    assert_eq!(f1_path, "/f1/");

    // 3) 远端父文件夹被墓碑删除时，f2 降级为根且 f2 + 后代 f3 的物化路径必须同步重写
    let del_f1 = OpEntry {
        op_id: "o5".into(),
        hlc: HlcTimestamp::new(2500, 0, "dev_b").to_canonical(),
        device_id: "dev_b".into(),
        kind: OpKind::FolderDelete { id: "f_gone".into() },
    };
    apply_op(conn, &root_id, &del_f1).unwrap();
    apply_op(conn, &root_id, &mk_folder("o6", 3000, "f2", Some("f_gone"), "B", "/f_gone/f2/")).unwrap();

    let (f2_parent, f2_path): (Option<String>, String) = conn
        .query_row("SELECT parent_id, path FROM folders WHERE id = 'f2'", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    let f3_path: String = conn
        .query_row("SELECT path FROM folders WHERE id = 'f3'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(f2_parent, None, "远端父文件夹已删时应降级为根");
    assert_eq!(f2_path, "/f2/", "降级为根后不得残留旧嵌套路径");
    assert_eq!(f3_path, "/f2/f3/", "后代文件夹物化路径必须同步重写");

    // 4) dup_by_path 合并旧文件夹 ID 时，子节点 parent_id 与物化 path 同步一致
    apply_op(conn, &root_id, &mk_folder("o7", 3100, "f_zzz", None, "Shared", "/shared/")).unwrap();
    apply_op(conn, &root_id, &mk_folder("o8", 3101, "f_child", Some("f_zzz"), "Sub", "/shared/f_child/")).unwrap();
    // 胜者 f_aaa（id 字典序更小）以同路径 /shared/ 到达
    apply_op(conn, &root_id, &mk_folder("o9", 3200, "f_aaa", None, "Shared", "/shared/")).unwrap();

    let (child_parent, child_path): (Option<String>, String) = conn
        .query_row("SELECT parent_id, path FROM folders WHERE id = 'f_child'", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(child_parent.as_deref(), Some("f_aaa"));
    assert_eq!(child_path, "/shared/f_child/");
    assert_eq!(folders::descendants(conn, "f_aaa").unwrap().len(), 2);
}

#[test]
fn multi_root_sync_preserves_other_root_pending_changes_and_bootstrap_state() {
    let tmp = TempDir::new().unwrap();
    let dir_a = tmp.path().join("root_a");
    let dir_b = tmp.path().join("root_b");
    let sync_dir_a = tmp.path().join("sync_a");
    let cache_dir = tmp.path().join("cache");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();
    fs::create_dir_all(&sync_dir_a).unwrap();
    fs::create_dir_all(&cache_dir).unwrap();

    let db_path = tmp.path().join("multi_root.db");
    let mut db = crate::db::Db::open(&db_path, crate::db::OpenMode::ReadWrite).unwrap();
    crate::db::migrate(db.conn_mut()).unwrap();
    ensure_sync_tables(db.conn_mut()).unwrap();

    let root_a = roots::create(
        db.conn(),
        NewLibraryRoot {
            name: "RootA",
            root_path: &dir_a.to_string_lossy().replace('\\', "/"),
            volume_id: None,
            mode: RootMode::Managed,
        },
    )
    .unwrap();
    let root_b = roots::create(
        db.conn(),
        NewLibraryRoot {
            name: "RootB",
            root_path: &dir_b.to_string_lossy().replace('\\', "/"),
            volume_id: None,
            mode: RootMode::Managed,
        },
    )
    .unwrap();

    db.conn()
        .execute(
            "INSERT INTO assets
               (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                natural_width, natural_height, aspect_ratio, rating, note, source_url,
                is_offline, is_trashed, imported_at, mtime_ms, updated_at)
             VALUES
               ('asset_a', ?1, 'a.png', 'a.png', 'png', 10, 'ha', 10, 10, 1.0, 3, 'noteA', '', 0, 0, 100, 100, 100),
               ('asset_b', ?2, 'b.png', 'b.png', 'png', 10, 'hb', 10, 10, 1.0, 5, 'noteB', '', 0, 0, 100, 100, 100)",
            params![root_a.id, root_b.id],
        )
        .unwrap();
    assert!(!tracker::is_bootstrapped_for_root(db.conn(), &root_a.id).unwrap());
    assert!(!tracker::is_bootstrapped_for_root(db.conn(), &root_b.id).unwrap());
    drop(db);

    let backend_a = FsSyncBackend::new(&sync_dir_a).unwrap();
    run_incremental_sync(
        &db_path,
        &cache_dir,
        &backend_a,
        "dev_multi",
        SyncMode::Managed {
            root_id: root_a.id.clone(),
            root_path: dir_a.to_string_lossy().replace('\\', "/"),
            thin_client: true,
        },
        SyncScanPolicy::WithDiskScan,
    )
    .unwrap();

    let db = crate::db::Db::open(&db_path, crate::db::OpenMode::ReadOnly).unwrap();
    // 1. 仅根 A 应被标记为已引导，根 B 仍为未引导
    assert!(tracker::is_bootstrapped_for_root(db.conn(), &root_a.id).unwrap());
    assert!(!tracker::is_bootstrapped_for_root(db.conn(), &root_b.id).unwrap());
    // 2. 根 B 在 sync_change_log 中的待推记录必须完整保留，不得被根 A 的同步清空
    let remaining_b: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM sync_change_log WHERE entity_type = 'asset' AND entity_id = 'asset_b'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        remaining_b >= 1,
        "同步根 A 时不得删除根 B 的待推变更日志（B#5）"
    );
}

#[test]
fn asset_upsert_existing_id_resolves_path_swap_without_unique_constraint_deadlock() {
    let tmp = TempDir::new().unwrap();
    let (session, root_id) = setup_managed_db(tmp.path(), "PathSwap");
    let conn = session.db().conn();
    ensure_sync_tables(conn).unwrap();

    let now = system_now_ms();
    let make = |id: &str, rel: &str, hash_ch: &str, hlc_ms: u64, seq: u32| OpEntry {
        op_id: format!("op_{id}_{hlc_ms}_{seq}"),
        hlc: HlcTimestamp::new(hlc_ms, seq, "dev_a").to_canonical(),
        device_id: "dev_a".into(),
        kind: OpKind::AssetUpsert {
            id: id.into(),
            rel_path: rel.into(),
            file_name: rel.into(),
            ext: "png".into(),
            file_size: 128,
            file_hash: hash_ch.repeat(64),
            natural_width: 64,
            natural_height: 64,
            aspect_ratio: 1.0,
            color_mode: "RGB".into(),
            bit_depth: 8,
            icc_profile: None,
            phash: None,
            hdr_type: "none".into(),
            imported_at: 100,
            mtime_ms: 100,
        },
    };

    let mut clock = HlcClock::new("dev_local");
    // 初始两张不同图：a1 -> x.png，a2 -> y.png
    apply_remote_batch(
        conn,
        &root_id,
        vec![make("a1", "x.png", "1", now, 1), make("a2", "y.png", "2", now, 2)],
        &mut clock,
        now,
    )
    .unwrap();

    // 远端互换两图文件名：a1 -> y.png，a2 -> x.png（绝不得触发 UNIQUE(root_id, rel_path) 崩溃）
    let applied = apply_remote_batch(
        conn,
        &root_id,
        vec![
            make("a1", "y.png", "1", now + 10, 1),
            make("a2", "x.png", "2", now + 10, 2),
        ],
        &mut clock,
        now + 10,
    )
    .unwrap();
    assert_eq!(applied, 2);

    let r1: String = conn.query_row("SELECT rel_path FROM assets WHERE id = 'a1'", [], |r| r.get(0)).unwrap();
    let r2: String = conn.query_row("SELECT rel_path FROM assets WHERE id = 'a2'", [], |r| r.get(0)).unwrap();
    assert_eq!(r1, "y.png");
    assert_eq!(r2, "x.png");
}

#[test]
fn folder_upsert_concurrent_same_name_siblings_merge_without_duplicates() {
    let make_folder = |id: &str, hlc_ms: u64, dev: &str| OpEntry {
        op_id: format!("op_f_{id}"),
        hlc: HlcTimestamp::new(hlc_ms, 0, dev).to_canonical(),
        device_id: dev.into(),
        kind: OpKind::FolderUpsert {
            id: id.into(),
            parent_id: None,
            name: "角色原画".into(),
            path: format!("/{id}/"),
            sort_order: "V".into(),
            color: None,
            icon: None,
        },
    };

    let now = system_now_ms();
    let op_a = make_folder("f_aaa", now, "dev_a");
    let op_z = make_folder("f_zzz", now, "dev_b");

    // 任意顺序合并后双端都必须只剩 1 个「角色原画」文件夹且统一收敛到 f_aaa
    for ops in [vec![op_a.clone(), op_z.clone()], vec![op_z, op_a]] {
        let tmp = TempDir::new().unwrap();
        let (session, root_id) = setup_managed_db(tmp.path(), "FolderMerge");
        let conn = session.db().conn();
        ensure_sync_tables(conn).unwrap();
        let mut clock = HlcClock::new("dev_local");
        apply_remote_batch(conn, &root_id, ops, &mut clock, now).unwrap();

        let all = folders::list_all(conn).unwrap();
        assert_eq!(all.len(), 1, "同级同名并发目录必须合并，不得出现双份文件夹");
        assert_eq!(all[0].id, "f_aaa");
        let alias: String = conn
            .query_row(
                "SELECT canonical_id FROM sync_id_aliases WHERE entity_type = 'folder' AND loser_id = 'f_zzz'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(alias, "f_aaa");
    }
}
