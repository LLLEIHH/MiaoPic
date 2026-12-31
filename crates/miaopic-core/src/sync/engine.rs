//! 统一托管库与 NAS 共享索引库的增量同步引擎：
//! 1. 短 RW 锁采集 `seq <= captured_seq` 本机待推增量并预写水位；
//! 2. 无锁 Pull 远端 OpLog 分片；
//! 3. 短 RW 锁吸收并发 UI 编辑 + `with_sync_suppressed` 合并远端 OpLog；
//! 4. NAS 模式无锁两阶段增量扫盘 + 短 RW 锁吸收新增增量；
//! 5. 无锁 Push + 短 RW 锁仅清理 `seq <= captured_seq`；
//! 6. 无锁 CAS 缩略图/原图同步（遵守 `thin_client` 与 `sync_pushed_*` 缓存）。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::db::pool;
use crate::error::{MiaoError, MiaoResult};
use crate::media::{thumb_db, CacheStore};
use crate::sync::backend::SyncBackend;
use crate::sync::cas;
use crate::sync::disk_scan::{self, DiskScanOptions};
use crate::sync::hlc::{system_now_ms, HlcClock, HlcTimestamp};
use crate::sync::merge;
use crate::sync::oplog::{decode_jsonl, encode_jsonl, oplog_segment_key, OpEntry, OpKind};
use crate::sync::tracker;
use crate::sync::{SyncRunReport, SyncScanPolicy};

const MAX_SYNC_THUMB_PROBES: u32 = 64;
const MAX_SYNC_THUMB_UPLOADS_PER_CYCLE: usize = 256;
pub(crate) const CHECKPOINT_KEY: &str = "snapshots/checkpoint.json";
const CHECKPOINT_VERSION: u32 = 2;
const SNAPSHOT_COMPACT_MIN_SEGS: usize = 32;
const SNAPSHOT_COMPACT_DELTA_SEGS: usize = 16;
/// 连续使用 `dir_mtime_cache` 快路径的最大扫盘次数；达到后强制执行一次全量文件 `stat`，
/// 防止 NTFS/SMB 原地改写文件（不更新父目录 `mtime`）被永久漏检。
const NAS_FAST_SCANS_BEFORE_FULL_STAT: u32 = 8;
/// 托管库空闲同步跳过全库 CAS 文件 `stat` 的最大连续轮数，之后自动复查外部文件完整性。
const MANAGED_CAS_IDLE_SKIPS_BEFORE_RECHECK: u32 = 8;

static SYNC_IN_FLIGHT: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

#[derive(Default)]
struct NasDirMtimeState {
    mtimes: HashMap<String, i64>,
    fast_scans_since_full: u32,
}

#[derive(Default)]
struct ManagedCasVerifiedState {
    assets_fingerprint: (i64, i64),
    all_blobs_synced: bool,
    all_thumbs_synced: bool,
    idle_skips_since_full: u32,
}

/// NAS 共享目录级 `mtime` 快速跳过缓存（键为 `(normalized_db_path, root_id|normalized_root_path)`，随 `pool::evict` 自动清理）。
static NAS_DIR_MTIME_CACHE: LazyLock<Mutex<HashMap<(String, String), NasDirMtimeState>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 托管库 CAS 校验态缓存（键为 `(normalized_db_path, root_id|normalized_dir|thin_client)`，随 `pool::evict` 自动清理）。
static MANAGED_CAS_CACHE: LazyLock<Mutex<HashMap<(String, String), ManagedCasVerifiedState>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 驱逐指定素材库关联的同步运行时内存缓存（由 `db::pool::with_exclusive_maintenance` / `evict` 调用）。
pub(crate) fn evict_runtime_caches_for_db(db_path: &Path) {
    let db_key = crate::db::indexed_fs::normalize_path_key(db_path);
    NAS_DIR_MTIME_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|k, _| k.0 != db_key);
    MANAGED_CAS_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|k, _| k.0 != db_key);
}

/// 驱逐所有库的同步运行时内存缓存（由 `db::pool::evict_all` 调用）。
pub(crate) fn evict_all_runtime_caches() {
    NAS_DIR_MTIME_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    MANAGED_CAS_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SnapshotCheckpoint {
    version: u32,
    created_at: i64,
    covered_segments: Vec<String>,
    ops: Vec<OpEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    field_hlcs: Vec<merge::CheckpointFieldHlc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tombstones: Vec<merge::CheckpointTombstone>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    id_aliases: Vec<merge::CheckpointIdAlias>,
}

fn oplog_device_from_key(key: &str) -> Option<&str> {
    let rest = key.strip_prefix("oplogs/")?;
    let (dev, file) = rest.split_once('/')?;
    (!dev.is_empty() && file.ends_with(".jsonl")).then_some(dev)
}

struct SyncRunGuard(String);

impl SyncRunGuard {
    fn acquire(db_path: &Path) -> MiaoResult<Self> {
        let key = crate::db::indexed_fs::normalize_path_key(db_path);
        let mut set = SYNC_IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        if !set.insert(key.clone()) {
            return Err(MiaoError::DbLocked("该素材库已有同步任务正在执行，请稍后再试".into()));
        }
        Ok(Self(key))
    }
}

impl Drop for SyncRunGuard {
    fn drop(&mut self) {
        let mut set = SYNC_IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        set.remove(&self.0);
    }
}

pub(crate) enum SyncMode {
    Managed {
        root_id: String,
        root_path: String,
        thin_client: bool,
    },
    NasIndexed {
        root_id: String,
        root_path: String,
        nas_library_id: String,
    },
}

impl SyncMode {
    fn root_id(&self) -> &str {
        match self {
            Self::Managed { root_id, .. } | Self::NasIndexed { root_id, .. } => root_id,
        }
    }

    fn thin_client(&self) -> bool {
        matches!(self, Self::Managed { thin_client: true, .. })
    }
}

fn is_delete_op(kind: &OpKind) -> bool {
    matches!(
        kind,
        OpKind::AssetDelete { .. }
            | OpKind::FolderDelete { .. }
            | OpKind::BoardDelete { .. }
            | OpKind::BoardNodeDelete { .. }
            | OpKind::AnnotationDelete { .. }
            | OpKind::AssetTagSet { present: false, .. }
            | OpKind::AssetFolderSet { present: false, .. }
            | OpKind::PluginMetaSet { present: false, .. }
            | OpKind::AssetExifSet { present: false, .. }
            | OpKind::AssetAiMetaSet { present: false, .. }
            | OpKind::StackDelete { .. }
            | OpKind::StackItemSet { present: false, .. }
            | OpKind::SmartFolderDelete { .. }
            | OpKind::ReferencePackDelete { .. }
            | OpKind::ReferencePackItemSet { present: false, .. }
    )
}

/// 吸收 `(captured_seq, max_seq]` 新增并发变更并提前写入水位，保护其不被更旧远端 OpLog 覆盖，同时精确记录本根目录已消费的日志序号。
fn absorb_dirty_since(
    conn: &mut Connection,
    root_id: &str,
    captured_seq: &mut i64,
    clock: &mut HlcClock,
    dev: &str,
    local_ops: &mut Vec<OpEntry>,
    consumed_seqs: &mut Vec<i64>,
) -> MiaoResult<()> {
    let cur_seq = tracker::max_change_seq(conn)?;
    if cur_seq > *captured_seq {
        let extra =
            tracker::materialize_dirty_ops_scoped(conn, root_id, *captured_seq, cur_seq, clock, dev)?;
        consumed_seqs.extend_from_slice(&extra.consumed_seqs);
        if !extra.ops.is_empty() {
            let tx = conn.transaction()?;
            merge::record_local_op_watermarks(&tx, &extra.ops)?;
            tx.commit()?;
            local_ops.extend(extra.ops);
        }
        *captured_seq = cur_seq;
    }
    Ok(())
}

fn record_pushed_thumbs(tx: &Connection, thumbs: &[(String, u32)]) -> MiaoResult<()> {
    if thumbs.is_empty() {
        return Ok(());
    }
    let mut stmt = tx.prepare_cached(
        "INSERT INTO sync_pushed_thumbs (file_hash, bucket) VALUES (?1, ?2)
         ON CONFLICT(file_hash) DO UPDATE SET bucket = MAX(bucket, excluded.bucket)",
    )?;
    for (h, b) in thumbs {
        let _ = stmt.execute(params![h, i64::from(*b)]);
    }
    Ok(())
}

/// 将当前状态压缩写入远端 `snapshots/checkpoint.json`（v2 携带真实字段 HLC、墓碑与 ID 别名水位），
/// 供新设备冷启加入大库时一次加载且严格保持 CRDT/LWW 收敛语义。
pub fn compact_snapshot_checkpoint(
    db_path: &Path,
    backend: &dyn SyncBackend,
    root_id: &str,
    device_id: &str,
) -> MiaoResult<usize> {
    let checkpoint = pool::with_ro(db_path, |db| {
        let mut clock = HlcClock::new(device_id);
        merge::seed_hlc_clock(db.conn(), &mut clock);
        let watermarks = merge::load_checkpoint_watermarks(db.conn())?;
        let field_hlc_map = watermarks.field_hlc_map();
        let ops = tracker::collect_checkpoint_ops(
            db.conn(),
            root_id,
            &field_hlc_map,
            &mut clock,
            device_id,
        )?;
        let mut stmt = db
            .conn()
            .prepare("SELECT segment_key FROM sync_applied_logs ORDER BY segment_key ASC")?;
        let covered_segments: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<_, _>>()?;
        Ok(SnapshotCheckpoint {
            version: CHECKPOINT_VERSION,
            created_at: system_now_ms() as i64,
            covered_segments,
            ops,
            field_hlcs: watermarks.field_hlcs,
            tombstones: watermarks.tombstones,
            id_aliases: watermarks.id_aliases,
        })
    })?;
    let seg_count = checkpoint.covered_segments.len();
    let bytes = serde_json::to_vec(&checkpoint)
        .map_err(|e| MiaoError::Unknown(format!("序列化检查点快照失败: {e}")))?;
    backend.put_atomic(CHECKPOINT_KEY, &bytes)?;
    let _ = pool::with_rw(db_path, |db| {
        db.conn().execute(
            "INSERT INTO sync_meta (key, value) VALUES ('last_snapshot_seg_count', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![seg_count.to_string()],
        )?;
        Ok(())
    });
    Ok(checkpoint.ops.len())
}

/// 序列化从本地索引库 `library.db` 继承生成的初始 NAS 检查点快照（v2）。
pub(crate) fn encode_seed_checkpoint_bytes(
    ops: Vec<OpEntry>,
    created_at: i64,
) -> MiaoResult<Vec<u8>> {
    let checkpoint = SnapshotCheckpoint {
        version: CHECKPOINT_VERSION,
        created_at: created_at.max(0),
        covered_segments: Vec::new(),
        ops,
        field_hlcs: Vec::new(),
        tombstones: Vec::new(),
        id_aliases: Vec::new(),
    };
    serde_json::to_vec(&checkpoint)
        .map_err(|e| MiaoError::Unknown(format!("序列化初始 NAS 检查点快照失败: {e}")))
}

/// 执行一次完整的统一双向增量同步。
pub(crate) fn run_incremental_sync(
    db_path: &Path,
    cache_root: &Path,
    backend: &dyn SyncBackend,
    device_id: &str,
    mode: SyncMode,
    scan_policy: SyncScanPolicy,
) -> MiaoResult<SyncRunReport> {
    let dev = device_id.trim();
    if dev.is_empty() {
        return Err(MiaoError::InvalidArgs("device_id 不得为空".into()));
    }
    let _sync_guard = SyncRunGuard::acquire(db_path)?;
    let started = Instant::now();
    let mut report = SyncRunReport {
        device_id: dev.to_string(),
        thin_client: mode.thin_client(),
        ..Default::default()
    };
    let mut clock = HlcClock::new(dev);
    let root_id = mode.root_id().to_string();

    // 1. 短 RW 锁：准备同步表、采集 Pull 前本机增量并预写水位
    let (
        mut captured_seq,
        mut local_ops,
        mut consumed_seqs,
        mut applied_keys,
        mut device_cursors,
        was_bootstrapped,
    ) = pool::with_rw(db_path, |db| {
        merge::ensure_sync_tables(db.conn())?;
        merge::seed_hlc_clock(db.conn(), &mut clock);

        let bootstrapped = tracker::is_bootstrapped_for_root(db.conn(), &root_id)?;
        let seq = tracker::max_change_seq(db.conn())?;
        let (ops, seqs) = if !bootstrapped {
            let mut init =
                tracker::collect_bootstrap_ops(db.conn(), &root_id, &mut clock, dev)?;
            let mut c_seqs = Vec::new();
            if seq > 0 {
                let extra = tracker::materialize_dirty_ops_scoped(
                    db.conn(),
                    &root_id,
                    0,
                    seq,
                    &mut clock,
                    dev,
                )?;
                c_seqs = extra.consumed_seqs;
                init.extend(extra.ops.into_iter().filter(|op| is_delete_op(&op.kind)));
            }
            (init, c_seqs)
        } else {
            let mat = tracker::materialize_dirty_ops_scoped(
                db.conn(),
                &root_id,
                0,
                seq,
                &mut clock,
                dev,
            )?;
            (mat.ops, mat.consumed_seqs)
        };

        if !ops.is_empty() {
            let tx = db.conn_mut().transaction()?;
            merge::record_local_op_watermarks(&tx, &ops)?;
            tx.commit()?;
        }

        let mut stmt = db.conn().prepare("SELECT segment_key FROM sync_applied_logs")?;
        let keys: HashSet<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<_, _>>()?;
        let mut cstmt =
            db.conn().prepare("SELECT device_id, last_segment_key FROM sync_device_cursors")?;
        let cursors: HashMap<String, String> = cstmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<Result<_, _>>()?;
        Ok((seq, ops, seqs, keys, cursors, bootstrapped))
    })?;

    // 2a. 无锁 Pull：新设备冷启优先消费 snapshots/checkpoint.json（兼容 v1 / v2），再按设备游标增量拉取未应用 OpLog 分片
    let mut checkpoint_ops: Vec<OpEntry> = Vec::new();
    let mut checkpoint_covered: Vec<String> = Vec::new();
    let mut checkpoint_watermarks: Option<merge::CheckpointWatermarks> = None;
    if !was_bootstrapped && applied_keys.is_empty() {
        if let Ok(Some(raw)) = backend.get(CHECKPOINT_KEY) {
            if let Ok(cp) = serde_json::from_slice::<SnapshotCheckpoint>(&raw) {
                report.pulled_ops += cp.ops.len() as u32;
                for seg in &cp.covered_segments {
                    applied_keys.insert(seg.clone());
                    if let Some(d) = oplog_device_from_key(seg) {
                        let slot = device_cursors.entry(d.to_string()).or_default();
                        if seg.as_str() > slot.as_str() {
                            *slot = seg.clone();
                        }
                    }
                }
                checkpoint_covered = cp.covered_segments;
                checkpoint_ops = cp.ops;
                if cp.version >= 2
                    || !cp.field_hlcs.is_empty()
                    || !cp.tombstones.is_empty()
                    || !cp.id_aliases.is_empty()
                {
                    checkpoint_watermarks = Some(merge::CheckpointWatermarks {
                        field_hlcs: cp.field_hlcs,
                        tombstones: cp.tombstones,
                        id_aliases: cp.id_aliases,
                    });
                }
            }
        }
    }

    let mut pending_segments: Vec<(String, Vec<OpEntry>)> = Vec::new();
    let mut by_device: HashMap<String, Vec<String>> = HashMap::new();
    for key in backend.list_prefix("oplogs")? {
        if let Some(d) = oplog_device_from_key(&key) {
            by_device.entry(d.to_string()).or_default().push(key);
        }
    }
    let mut newly_advanced_cursors: HashMap<String, String> = HashMap::new();
    for (seg_dev, mut keys) in by_device {
        let cursor = device_cursors
            .get(&seg_dev)
            .map(String::as_str)
            .filter(|s| !s.is_empty());
        // 游标命中时直接跳过 <= cursor 的历史分片（免去排序与重检）；游标缺失时安全回退至 applied_keys 全量去重
        keys.retain(|k| cursor.is_none_or(|cur| k.as_str() > cur) && !applied_keys.contains(k));
        if keys.is_empty() {
            continue;
        }
        keys.sort();
        for key in keys {
            if let Some(bytes) = backend.get(&key)? {
                let entries = decode_jsonl(&bytes)?;
                report.pulled_segments += 1;
                report.pulled_ops += entries.len() as u32;
                newly_advanced_cursors.insert(seg_dev.clone(), key.clone());
                pending_segments.push((key, entries));
            }
        }
    }

    // 2b. 短 RW 锁：吸收 Pull 期间并发编辑 → 屏蔽触发器合并检查点 + 远端 OpLog
    pool::with_rw(db_path, |db| {
        absorb_dirty_since(
            db.conn_mut(),
            &root_id,
            &mut captured_seq,
            &mut clock,
            dev,
            &mut local_ops,
            &mut consumed_seqs,
        )?;
        let has_deferred = db
            .conn()
            .query_row("SELECT EXISTS(SELECT 1 FROM sync_deferred_ops)", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0)
            != 0;
        let has_checkpoint = !checkpoint_ops.is_empty()
            || !checkpoint_covered.is_empty()
            || checkpoint_watermarks.is_some();
        if has_checkpoint || !pending_segments.is_empty() || has_deferred {
            let now_ms = system_now_ms();
            let tx = db.conn_mut().transaction()?;
            let mut seg_keys = checkpoint_covered;
            let mut pending_flat = Vec::new();
            for (k, entries) in pending_segments {
                seg_keys.push(k);
                pending_flat.extend(entries);
            }
            report.applied_ops += tracker::with_sync_suppressed(&tx, || -> MiaoResult<u32> {
                let mut applied = 0u32;
                if let Some(ref wm) = checkpoint_watermarks {
                    merge::apply_checkpoint_id_aliases(&tx, &wm.id_aliases)?;
                }
                if !checkpoint_ops.is_empty() {
                    applied += merge::apply_remote_batch(
                        &tx,
                        &root_id,
                        checkpoint_ops,
                        &mut clock,
                        now_ms,
                    )?;
                }
                if let Some(ref wm) = checkpoint_watermarks {
                    merge::apply_checkpoint_watermarks(&tx, wm, &mut clock, now_ms)?;
                }
                if !pending_flat.is_empty() || has_deferred {
                    applied += merge::apply_remote_batch(
                        &tx,
                        &root_id,
                        pending_flat,
                        &mut clock,
                        now_ms,
                    )?;
                }
                Ok(applied)
            })?;
            for k in &seg_keys {
                tx.execute(
                    "INSERT OR IGNORE INTO sync_applied_logs (segment_key, applied_at) VALUES (?1, ?2)",
                    params![k, now_ms as i64],
                )?;
                if let Some(d) = oplog_device_from_key(k) {
                    let cur = newly_advanced_cursors.entry(d.to_string()).or_default();
                    if k.as_str() > cur.as_str() {
                        *cur = k.clone();
                    }
                }
            }
            for (d, last_k) in &newly_advanced_cursors {
                if !last_k.is_empty() {
                    tx.execute(
                        "INSERT INTO sync_device_cursors (device_id, last_segment_key) VALUES (?1, ?2)
                         ON CONFLICT(device_id) DO UPDATE SET
                           last_segment_key = CASE WHEN excluded.last_segment_key > sync_device_cursors.last_segment_key
                                                   THEN excluded.last_segment_key
                                                   ELSE sync_device_cursors.last_segment_key END",
                        params![d, last_k],
                    )?;
                }
            }
            tx.commit()?;
        }
        Ok(())
    })?;

    // 2c. NAS 模式：仅当策略为 `WithDiskScan` 时执行无锁两阶段增量扫盘（复用目录 mtime 缓存，并周期性全量 stat 兜底）
    if matches!(scan_policy, SyncScanPolicy::WithDiskScan) {
        if let SyncMode::NasIndexed { ref root_path, ref nas_library_id, .. } = mode {
            let db_key = crate::db::indexed_fs::normalize_path_key(db_path);
            let cache_key = (
                db_key,
                format!(
                    "{root_id}|{}",
                    crate::db::indexed_fs::normalize_path_key(Path::new(root_path))
                ),
            );
            let mut mtime_state = NAS_DIR_MTIME_CACHE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&cache_key)
                .unwrap_or_default();
            let was_empty = mtime_state.mtimes.is_empty();
            let force_full_stat = !was_empty
                && mtime_state.fast_scans_since_full >= NAS_FAST_SCANS_BEFORE_FULL_STAT;
            let mut scan_opts = DiskScanOptions::nas_shared(nas_library_id.clone());
            scan_opts.ingest_mode = disk_scan::DiskScanIngestMode::FastSkeletonOnly;
            scan_opts.dir_mtime_cache = Some(&mut mtime_state.mtimes);
            scan_opts.force_full_stat = force_full_stat;
            let scan_res =
                disk_scan::scan_disk_pooled(db_path, &root_id, Path::new(root_path), &mut scan_opts);
            if scan_res.as_ref().is_ok_and(|s| !s.cancelled) {
                if was_empty || force_full_stat {
                    mtime_state.fast_scans_since_full = 0;
                } else {
                    mtime_state.fast_scans_since_full =
                        mtime_state.fast_scans_since_full.saturating_add(1);
                }
            }
            NAS_DIR_MTIME_CACHE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(cache_key, mtime_state);
            let s = scan_res?;
            report.disk_scanned = true;
            report.disk_folders_added = s.folders_added;
            report.disk_folders_removed = s.folders_removed;
            report.disk_added = s.assets_added;
            report.disk_updated = s.assets_updated;
            report.disk_restored = s.assets_restored;
            report.disk_relocated = s.assets_relocated;
            report.disk_offline = s.assets_marked_offline;
            report.updated_asset_ids = s.updated_asset_ids;
        }
    }

    // 2d. 短 RW 锁：吸收扫盘/并发编辑新增增量并准备 Push 载荷（保证单调分片时间戳不落后于本设备游标）
    let push_payload = pool::with_rw(db_path, |db| {
        absorb_dirty_since(
            db.conn_mut(),
            &root_id,
            &mut captured_seq,
            &mut clock,
            dev,
            &mut local_ops,
            &mut consumed_seqs,
        )?;
        local_ops.sort_by(|a, b| HlcTimestamp::compare_canonical(&a.hlc, &b.hlc));
        if local_ops.is_empty() {
            return Ok(None);
        }
        let now_ms = merge::monotonic_segment_ts_ms(db.conn(), dev, system_now_ms());
        let seq = merge::next_segment_seq(db.conn(), dev, now_ms);
        let seg_key = oplog_segment_key(dev, now_ms, seq);
        Ok(Some((seg_key, now_ms, encode_jsonl(&local_ops)?, local_ops.len() as u32)))
    })?;

    // 3. 无锁 Push + 短 RW 锁提交游标（仅精确删除本根目录已消费的 seq，保留其他根目录未推编辑）
    let pushed_meta = if let Some((seg_key, now_ms, bytes, count)) = push_payload {
        backend.put_atomic(&seg_key, &bytes)?;
        report.pushed_ops = count;
        Some((seg_key, now_ms))
    } else {
        None
    };
    let state_now = pushed_meta.as_ref().map_or_else(system_now_ms, |(_, t)| *t) as i64;
    pool::with_rw(db_path, |db| {
        let tx = db.conn_mut().transaction()?;
        tracker::clear_change_log_seqs(&tx, &consumed_seqs)?;
        tracker::mark_bootstrapped_for_root(&tx, &root_id)?;
        if let Some((ref seg_key, _)) = pushed_meta {
            tx.execute(
                "INSERT OR IGNORE INTO sync_applied_logs (segment_key, applied_at) VALUES (?1, ?2)",
                params![seg_key, state_now],
            )?;
            tx.execute(
                "INSERT INTO sync_device_cursors (device_id, last_segment_key) VALUES (?1, ?2)
                 ON CONFLICT(device_id) DO UPDATE SET
                   last_segment_key = CASE WHEN excluded.last_segment_key > sync_device_cursors.last_segment_key
                                           THEN excluded.last_segment_key
                                           ELSE sync_device_cursors.last_segment_key END",
                params![dev, seg_key],
            )?;
            tx.execute(
                "INSERT INTO sync_state (device_id, last_oplog_key, last_synced_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(device_id) DO UPDATE SET last_oplog_key = excluded.last_oplog_key, last_synced_at = excluded.last_synced_at",
                params![dev, seg_key, state_now],
            )?;
        } else {
            tx.execute(
                "INSERT INTO sync_state (device_id, last_oplog_key, last_synced_at)
                 VALUES (?1, COALESCE((SELECT last_oplog_key FROM sync_state WHERE device_id = ?1), ''), ?2)
                 ON CONFLICT(device_id) DO UPDATE SET last_synced_at = excluded.last_synced_at",
                params![dev, state_now],
            )?;
        }
        tx.commit()?;
        Ok(())
    })?;

    // 4. 定期压缩检查点快照（加速新成员冷启加入大库）
    let should_compact = pool::with_ro(db_path, |db| {
        let total_segs: i64 = db
            .conn()
            .query_row("SELECT COUNT(*) FROM sync_applied_logs", [], |r| r.get(0))
            .unwrap_or(0);
        let last_compacted: usize = db
            .conn()
            .query_row(
                "SELECT value FROM sync_meta WHERE key = 'last_snapshot_seg_count'",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let total = total_segs.max(0) as usize;
        Ok(total >= SNAPSHOT_COMPACT_MIN_SEGS
            && total.saturating_sub(last_compacted) >= SNAPSHOT_COMPACT_DELTA_SEGS)
    })
    .unwrap_or(false);
    if should_compact {
        let _ = compact_snapshot_checkpoint(db_path, backend, &root_id, dev);
    }

    // 5. 无锁 CAS 传输
    match mode {
        SyncMode::Managed { root_id, root_path, thin_client } => {
            sync_managed_cas(db_path, cache_root, backend, &root_id, Path::new(&root_path), thin_client, &mut report)?;
        }
        SyncMode::NasIndexed { root_id, .. } => {
            sync_nas_thumbs(db_path, cache_root, backend, &root_id, &mut report)?;
        }
    }

    report.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(report)
}

/// 托管库模式：流式同步缩略图与原图（遵守 `thin_client` 边界、空闲同步快路径与已推送缓存）。
fn sync_managed_cas(
    db_path: &Path,
    cache_root: &Path,
    backend: &dyn SyncBackend,
    managed_root_id: &str,
    managed_dir: &Path,
    thin_client: bool,
    report: &mut SyncRunReport,
) -> MiaoResult<()> {
    let db_key = crate::db::indexed_fs::normalize_path_key(db_path);
    let cas_key = (
        db_key,
        format!(
            "{managed_root_id}|{}|{thin_client}",
            crate::db::indexed_fs::normalize_path_key(managed_dir)
        ),
    );
    let cur_fingerprint: (i64, i64) = pool::with_ro(db_path, |db| {
        Ok(db.conn().prepare_cached(
            "SELECT COUNT(*), COALESCE(MAX(updated_at), 0)
             FROM assets WHERE root_id = ?1 AND is_trashed = 0 AND file_hash != ''",
        )?.query_row(params![managed_root_id], |r| Ok((r.get(0)?, r.get(1)?)))?)
    })?;

    // 空闲同步快路径：无本轮上下行元数据变更、资产指纹未变、全库已校验对齐且未达定期复查周期时，跳过全库文件 stat
    if report.pushed_ops == 0 && report.applied_ops == 0 {
        let mut guard = MANAGED_CAS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(st) = guard.get_mut(&cas_key) {
            if st.assets_fingerprint == cur_fingerprint
                && st.all_blobs_synced
                && st.all_thumbs_synced
                && st.idle_skips_since_full < MANAGED_CAS_IDLE_SKIPS_BEFORE_RECHECK
            {
                st.idle_skips_since_full = st.idle_skips_since_full.saturating_add(1);
                return Ok(());
            }
        }
    }

    let cache = CacheStore::new(cache_root);
    let local_thumb_hashes: HashSet<String> = thumb_db::list_cached_hash_buckets(cache_root)
        .into_iter()
        .map(|(h, _)| h)
        .collect();
    let (assets, known_pushed_blobs, known_pushed_thumbs) = pool::with_ro(db_path, |db| {
        let mut stmt = db.conn().prepare_cached(
            "SELECT file_hash, ext, rel_path, file_size FROM assets WHERE root_id = ?1 AND is_trashed = 0 AND file_hash != ''",
        )?;
        let rows: Vec<(String, String, String, i64)> = stmt
            .query_map(params![managed_root_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<_, _>>()?;
        let pushed_blobs: HashSet<String> = db
            .conn()
            .prepare_cached("SELECT blob_key FROM sync_pushed_blobs")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let pushed_thumbs: HashSet<String> = db
            .conn()
            .prepare_cached("SELECT file_hash FROM sync_pushed_thumbs")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        Ok((rows, pushed_blobs, pushed_thumbs))
    })?;

    let mut newly_blobs = Vec::new();
    let mut newly_thumbs = Vec::new();
    let mut all_thumbs_synced = true;
    let mut all_blobs_synced = true;
    for (hash, ext, rel_path, expected_size) in assets {
        // 已推送且在本地 thumb_cache.db 命中时零 syscall 跳过；否则仅 stat 探测本地缩略图或拉取
        let thumb_synced = if known_pushed_thumbs.contains(&hash) && local_thumb_hashes.contains(&hash) {
            true
        } else if let Some((local_bucket, local_thumb)) = cache.find_any_thumb_path(&hash) {
            if !known_pushed_thumbs.contains(&hash) {
                if cas::upload_thumb_if_missing(backend, &hash, &local_thumb)? {
                    report.thumbs_uploaded += 1;
                }
                newly_thumbs.push((hash.clone(), local_bucket));
            }
            true
        } else if let Ok(target_thumb) = cache.path_for(crate::media::CacheKind::Thumb, &hash) {
            if cas::download_thumb_if_missing(backend, &hash, &target_thumb)? {
                report.thumbs_downloaded += 1;
                if !known_pushed_thumbs.contains(&hash) {
                    newly_thumbs.push((hash.clone(), 384));
                }
                true
            } else {
                false
            }
        } else {
            false
        };
        if !thumb_synced {
            all_thumbs_synced = false;
        }

        let (Ok(local_orig), Ok(bkey)) = (super::safe_join_root(managed_dir, &rel_path), cas::blob_key(&hash, &ext)) else {
            all_blobs_synced = false;
            continue;
        };
        let is_known_blob = known_pushed_blobs.contains(&bkey);
        // 瘦客户端对已入 CAS 的对象绝不批量回拉原图，无需对磁盘做无意义的 metadata stat
        if thin_client && is_known_blob {
            continue;
        }
        if let Some(fs_meta) = std::fs::metadata(&local_orig).ok().filter(|m| m.is_file()) {
            if is_known_blob {
                // 已入 CAS 且记录于 sync_pushed_blobs 的不可变对象：仅校验 stat 尺寸，避免每轮同步全库重哈希
                if thin_client
                    || expected_size <= 0
                    || fs_meta.len() == expected_size as u64
                    || cas::file_matches_hash(&local_orig, &hash).unwrap_or(false)
                {
                    continue;
                }
            } else {
                match cas::upload_blob_single_pass(backend, &hash, &ext, &local_orig)? {
                    cas::BlobUploadState::Uploaded => {
                        report.blobs_uploaded += 1;
                        newly_blobs.push(bkey);
                        continue;
                    }
                    cas::BlobUploadState::AlreadyRemote => {
                        newly_blobs.push(bkey);
                        continue;
                    }
                    cas::BlobUploadState::LocalMismatch => {}
                }
            }
        }
        // 本地缺失或陈旧字节：非瘦客户端在远端存在时拉取覆盖
        if !thin_client
            && backend.exists(&bkey)?
            && cas::download_blob_on_demand(backend, &hash, &ext, &local_orig)?
        {
            report.blobs_downloaded += 1;
            if !is_known_blob {
                newly_blobs.push(bkey);
            }
        } else if !thin_client || !is_known_blob {
            all_blobs_synced = false;
        }
    }

    if !newly_blobs.is_empty() || !newly_thumbs.is_empty() {
        pool::with_rw(db_path, |db| {
            let tx = db.conn_mut().transaction()?;
            if !newly_blobs.is_empty() {
                let mut ins = tx.prepare_cached("INSERT OR IGNORE INTO sync_pushed_blobs (blob_key) VALUES (?1)")?;
                for k in &newly_blobs {
                    let _ = ins.execute(params![k]);
                }
            }
            record_pushed_thumbs(&tx, &newly_thumbs)?;
            tx.commit()?;
            Ok(())
        })?;
    }

    MANAGED_CAS_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            cas_key,
            ManagedCasVerifiedState {
                assets_fingerprint: cur_fingerprint,
                all_blobs_synced,
                all_thumbs_synced,
                idle_skips_since_full: 0,
            },
        );
    Ok(())
}

/// NAS 共享索引模式：直接从本机 `thumb_cache.db` 读取已落盘 `(source_hash, bucket)` 与 `sync_pushed_thumbs` 做差集补传，
/// 彻底消除按 `imported_at DESC LIMIT 64` 盲扫未生成缩略图导致的长尾饥饿（绝不复制原图）。
fn sync_nas_thumbs(
    db_path: &Path,
    cache_root: &Path,
    backend: &dyn SyncBackend,
    nas_root_id: &str,
    report: &mut SyncRunReport,
) -> MiaoResult<()> {
    let cache = CacheStore::new(cache_root);
    let local_cached = thumb_db::list_cached_hash_buckets(cache_root);

    let (active_hashes, pushed_map) = pool::with_ro(db_path, |db| {
        let mut astmt = db.conn().prepare(
            "SELECT DISTINCT file_hash FROM assets
             WHERE root_id = ?1 AND is_trashed = 0 AND is_offline = 0 AND file_hash != ''",
        )?;
        let active: HashSet<String> = astmt
            .query_map(params![nas_root_id], |r| r.get::<_, String>(0))?
            .collect::<Result<_, _>>()?;
        let mut pstmt = db.conn().prepare("SELECT file_hash, bucket FROM sync_pushed_thumbs")?;
        let pushed: HashMap<String, u32> = pstmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as u32)))?
            .collect::<Result<_, _>>()?;
        Ok((active, pushed))
    })?;
    if active_hashes.is_empty() {
        return Ok(());
    }

    // 优先使用本机 thumb_cache.db 精确差集；若尚未建立 thumb_cache.db（如纯文件缓存场景）则回退探测未推送项
    let mut upload_candidates: Vec<(String, u32, std::path::PathBuf)> = Vec::new();
    if !local_cached.is_empty() {
        for (hash, bucket) in local_cached {
            if !active_hashes.contains(&hash) {
                continue;
            }
            if pushed_map.get(&hash).copied().unwrap_or(0) >= bucket {
                continue;
            }
            if let Ok(path) = cache.bucket_thumb_path(bucket, &hash) {
                if path.is_file() {
                    upload_candidates.push((hash, bucket, path));
                    if upload_candidates.len() >= MAX_SYNC_THUMB_UPLOADS_PER_CYCLE {
                        break;
                    }
                }
            }
        }
    } else {
        let mut probed = 0u32;
        for hash in &active_hashes {
            if pushed_map.contains_key(hash) {
                continue;
            }
            probed += 1;
            let local_best = crate::media::STANDARD_BUCKETS
                .iter()
                .rev()
                .find_map(|&b| {
                    cache
                        .contains_bucket_thumb(b, hash)
                        .then(|| cache.bucket_thumb_path(b, hash).ok().map(|p| (b, p)))
                        .flatten()
                });
            if let Some((bucket, path)) = local_best {
                upload_candidates.push((hash.clone(), bucket, path));
            }
            if probed >= MAX_SYNC_THUMB_PROBES || upload_candidates.len() >= MAX_SYNC_THUMB_UPLOADS_PER_CYCLE {
                break;
            }
        }
    }

    if upload_candidates.is_empty() {
        return Ok(());
    }

    let mut newly_recorded = Vec::new();
    for (hash, bucket, path) in upload_candidates {
        if let Ok(uploaded) = cas::upload_bucket_thumb_if_missing(backend, bucket, &hash, &path) {
            if uploaded {
                report.thumbs_uploaded += 1;
            }
            newly_recorded.push((hash, bucket));
        }
    }

    if !newly_recorded.is_empty() {
        pool::with_rw(db_path, |db| {
            let tx = db.conn_mut().transaction()?;
            record_pushed_thumbs(&tx, &newly_recorded)?;
            tx.commit()?;
            Ok(())
        })?;
    }
    Ok(())
}
