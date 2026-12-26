//! 外部输出目录监听与自动入库流水线（`Watch Inbox`，E4）。
//!
//! 复用 `notify` + 静默防抖 + **300ms 文件体积与 mtime 稳定检测**（防读取 ComfyUI/A1111 半成品 PNG），
//! 兼容托管库（`copy` / `move`）与索引库（`index_in_place` / `copy` / `move`），
//! 入库后自动触发 AI/C2PA 参数解析、默认目录/标签挂载与批次 Stack 收拢。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use notify::{Event, EventKind, RecursiveMode, Watcher as NotifyWatcher};
use parking_lot::Mutex;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

#[cfg(test)]
use crate::db::ai_meta;
use crate::db::asset_detail::{self, AssetMetaPatch};
use crate::db::pool;
use crate::db::roots::{self, NewLibraryRoot, RootMode};
use crate::db::stacks::{self, StackKind};
use crate::db::watch_inboxes::{self, WatchInboxRule};
use crate::error::{MiaoError, MiaoResult};
use crate::import::clipboard::{
    attach_existing_asset_to_folder, commit_prepared_clipboard_asset, precheck_clipboard_target,
    prepare_clipboard_media, write_clipboard_file_to_disk,
};
use crate::import::{
    plan_import, run_import_pooled, DuplicatePolicy, ImportMode, ImportOptions, NoopSink,
};
use crate::ingest_meta;
use crate::media::format::format_from_ext;

/// 文件落盘稳定检测间隔（300ms，避免读取 ComfyUI/A1111 尚未写完的 PNG）。
pub const DEFAULT_STABILITY_DELAY: Duration = Duration::from_millis(300);
const STABILITY_MAX_ATTEMPTS: usize = 6;
const INBOX_DEBOUNCE: Duration = Duration::from_millis(450);
const INBOX_MAX_WAIT: Duration = Duration::from_secs(3);
const INBOX_MAX_FLUSH: usize = 64;
const POLL_TICK: Duration = Duration::from_millis(60);

/// 单次 Watch Inbox 入库事件报告。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxIngestReport {
    pub rule_id: String,
    pub rule_name: String,
    pub scanned_files: usize,
    pub imported_asset_ids: Vec<String>,
    pub skipped_duplicates: usize,
    pub ai_parsed_count: usize,
    pub stack_id: Option<String>,
    pub errors: Vec<String>,
}

/// 监听规则运行态回调。
pub type InboxIngestCallback = Arc<dyn Fn(&InboxIngestReport) + Send + Sync>;

/// 单条活跃监听器的运行状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveInboxStatus {
    pub rule_id: String,
    pub rule_name: String,
    pub watch_path: String,
    pub active: bool,
    pub error: Option<String>,
}

struct RunningRuleWatcher {
    rule_id: String,
    rule_name: String,
    watch_path: String,
    stop_flag: Arc<AtomicBool>,
    inner: Option<notify::RecommendedWatcher>,
    thread: Option<JoinHandle<()>>,
}

impl RunningRuleWatcher {
    fn shutdown(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        self.inner.take();
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for RunningRuleWatcher {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 进程级 Watch Inbox 运行管理器：维护当前打开素材库的所有已启用外部输出目录监听线程。
#[derive(Default)]
pub struct WatchInboxManager {
    inner: Mutex<ManagerState>,
}

#[derive(Default)]
struct ManagerState {
    db_path: Option<PathBuf>,
    read_only: bool,
    watchers: HashMap<String, RunningRuleWatcher>,
    errors: HashMap<String, String>,
}

impl WatchInboxManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// 按当前打开库的 `watch_inboxes` 表热重载全部监听规则（只读库自动停机）。
    pub fn reload(
        &self,
        db_path: Option<&Path>,
        read_only: bool,
        on_ingest: Option<InboxIngestCallback>,
    ) -> MiaoResult<Vec<ActiveInboxStatus>> {
        self.stop_all();
        let Some(dbp) = db_path else {
            return Ok(Vec::new());
        };
        if read_only {
            let mut st = self.inner.lock();
            st.db_path = Some(dbp.to_path_buf());
            st.read_only = true;
            return Ok(Vec::new());
        }

        let rules = pool::with_ro(dbp, |db| watch_inboxes::list_rules(db.conn()))?;
        let mut st = self.inner.lock();
        st.db_path = Some(dbp.to_path_buf());
        st.read_only = false;
        st.errors.clear();

        let mut statuses = Vec::new();
        for rule in rules {
            if !rule.enabled {
                statuses.push(ActiveInboxStatus {
                    rule_id: rule.id,
                    rule_name: rule.name,
                    watch_path: rule.watch_path,
                    active: false,
                    error: None,
                });
                continue;
            }
            match start_rule_watcher(dbp.to_path_buf(), rule.clone(), on_ingest.clone()) {
                Ok(running) => {
                    statuses.push(ActiveInboxStatus {
                        rule_id: rule.id.clone(),
                        rule_name: rule.name.clone(),
                        watch_path: rule.watch_path.clone(),
                        active: true,
                        error: None,
                    });
                    st.watchers.insert(rule.id, running);
                }
                Err(e) => {
                    let msg = e.to_string();
                    st.errors.insert(rule.id.clone(), msg.clone());
                    statuses.push(ActiveInboxStatus {
                        rule_id: rule.id,
                        rule_name: rule.name,
                        watch_path: rule.watch_path,
                        active: false,
                        error: Some(msg),
                    });
                }
            }
        }
        Ok(statuses)
    }

    /// 停止所有监听线程并安全 join（先释放管理器锁再 join，避免关闭期死锁/阻塞）。
    pub fn stop_all(&self) {
        let drained: Vec<RunningRuleWatcher> = {
            let mut st = self.inner.lock();
            st.errors.clear();
            st.watchers.drain().map(|(_, w)| w).collect()
        };
        for mut w in drained {
            w.shutdown();
        }
    }

    /// 返回当前运行中的监听规则状态摘要。
    pub fn active_statuses(&self) -> Vec<ActiveInboxStatus> {
        let st = self.inner.lock();
        let mut out: Vec<ActiveInboxStatus> = st
            .watchers
            .values()
            .map(|w| ActiveInboxStatus {
                rule_id: w.rule_id.clone(),
                rule_name: w.rule_name.clone(),
                watch_path: w.watch_path.clone(),
                active: true,
                error: None,
            })
            .collect();
        for (rid, err) in &st.errors {
            out.push(ActiveInboxStatus {
                rule_id: rid.clone(),
                rule_name: String::new(),
                watch_path: String::new(),
                active: false,
                error: Some(err.clone()),
            });
        }
        out
    }
}

fn sleep_interruptible(delay: Duration, stop: Option<&AtomicBool>) -> bool {
    if delay.is_zero() {
        return !stop.is_some_and(|s| s.load(Ordering::Relaxed));
    }
    let deadline = Instant::now() + delay;
    loop {
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            return false;
        }
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return true;
        }
        thread::sleep(rem.min(POLL_TICK));
    }
}

/// 等待目标文件落盘完成：连续两次采样（间隔 `delay`）体积非 0 且 `(len, mtime)` 完全一致。
pub fn wait_until_file_stable(path: &Path, delay: Duration) -> bool {
    wait_until_file_stable_cancellable(path, delay, None)
}

fn wait_until_file_stable_cancellable(
    path: &Path,
    delay: Duration,
    stop: Option<&AtomicBool>,
) -> bool {
    let mut prev: Option<(u64, Option<SystemTime>)> = None;
    for _ in 0..STABILITY_MAX_ATTEMPTS {
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            return false;
        }
        let Ok(meta) = fs::metadata(path) else {
            return false;
        };
        if !meta.is_file() {
            return false;
        }
        let cur = (meta.len(), meta.modified().ok());
        if let Some(p) = prev {
            if cur.0 > 0 && p == cur {
                return true;
            }
        }
        prev = Some(cur);
        if delay.is_zero() {
            return cur.0 > 0;
        }
        if !sleep_interruptible(delay, stop) {
            return false;
        }
    }
    prev.is_some_and(|(len, _)| len > 0)
}

/// 批量协同稳定检测：同批所有候选文件共享采样周期（而非串行 N × 300ms 阻塞），且支持 `stop` 标志在 60ms 内中断。
fn wait_until_files_stable_batch(
    paths: Vec<PathBuf>,
    delay: Duration,
    stop: Option<&AtomicBool>,
) -> Vec<PathBuf> {
    if paths.is_empty() {
        return Vec::new();
    }
    if delay.is_zero() {
        return paths
            .into_iter()
            .filter(|p| {
                !stop.is_some_and(|s| s.load(Ordering::Relaxed))
                    && fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0)
            })
            .collect();
    }

    struct Slot {
        path: PathBuf,
        prev: Option<(u64, Option<SystemTime>)>,
        stable: bool,
        dropped: bool,
    }
    let mut slots: Vec<Slot> = paths
        .into_iter()
        .map(|path| Slot { path, prev: None, stable: false, dropped: false })
        .collect();

    for attempt in 0..STABILITY_MAX_ATTEMPTS {
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            return Vec::new();
        }
        let mut remaining = 0usize;
        for slot in &mut slots {
            if slot.stable || slot.dropped {
                continue;
            }
            let Ok(meta) = fs::metadata(&slot.path) else {
                slot.dropped = true;
                continue;
            };
            if !meta.is_file() {
                slot.dropped = true;
                continue;
            }
            let cur = (meta.len(), meta.modified().ok());
            if let Some(p) = slot.prev {
                if cur.0 > 0 && p == cur {
                    slot.stable = true;
                    continue;
                }
            }
            slot.prev = Some(cur);
            remaining += 1;
        }
        if remaining == 0 || attempt + 1 >= STABILITY_MAX_ATTEMPTS {
            break;
        }
        if !sleep_interruptible(delay, stop) {
            return Vec::new();
        }
    }

    if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
        return Vec::new();
    }
    slots
        .into_iter()
        .filter(|s| !s.dropped && (s.stable || s.prev.is_some_and(|(len, _)| len > 0)))
        .map(|s| s.path)
        .collect()
}

/// 判定文件是否为可自动入库的图像/视觉素材（排除临时文件与内部隐藏文件）。
pub fn is_ingestible_image_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let lower_name = name.to_ascii_lowercase();
    if lower_name.starts_with('.')
        || lower_name.starts_with("~$")
        || lower_name.ends_with(".tmp")
        || lower_name.ends_with(".part")
        || lower_name.ends_with(".crdownload")
    {
        return false;
    }
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return false;
    };
    format_from_ext(ext).is_some()
}

/// 立即扫描指定监听规则目录中的所有候选图像并执行自动入库（支持 UI 手动「立即扫描」与单元测试）。
pub fn scan_rule_now(
    db_path: &Path,
    read_only: bool,
    rule_id: &str,
    stability_delay: Duration,
) -> MiaoResult<InboxIngestReport> {
    if read_only {
        return Err(MiaoError::InvalidArgs("只读素材库禁止执行 Watch Inbox 自动入库".into()));
    }
    let rule = pool::with_ro(db_path, |db| watch_inboxes::get_rule(db.conn(), rule_id))?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("监听规则 {rule_id} 不存在")))?;

    let dir = PathBuf::from(&rule.watch_path);
    if !dir.is_dir() {
        return Err(MiaoError::VolumeOffline(format!(
            "监听目录不可访问: {}",
            dir.display()
        )));
    }

    let mut files = Vec::new();
    collect_candidate_files(&dir, &mut files, 500);
    ingest_candidate_files(db_path, read_only, &rule, &files, stability_delay)
}

/// 将一批候选路径按 `WatchInboxRule` 规则安全入库、解析 AI 元数据、打标并按需批次成叠。
pub fn ingest_candidate_files(
    db_path: &Path,
    read_only: bool,
    rule: &WatchInboxRule,
    candidates: &[PathBuf],
    stability_delay: Duration,
) -> MiaoResult<InboxIngestReport> {
    ingest_candidate_files_inner(db_path, read_only, rule, candidates, stability_delay, None)
}

fn ingest_candidate_files_inner(
    db_path: &Path,
    read_only: bool,
    rule: &WatchInboxRule,
    candidates: &[PathBuf],
    stability_delay: Duration,
    stop: Option<&Arc<AtomicBool>>,
) -> MiaoResult<InboxIngestReport> {
    if read_only {
        return Err(MiaoError::InvalidArgs("只读素材库禁止写入".into()));
    }

    let mut unique_paths = Vec::new();
    let mut seen = HashSet::new();
    for p in candidates {
        if is_ingestible_image_file(p) && p.is_file() {
            let key = crate::db::indexed_fs::normalize_path_key(p);
            if seen.insert(key) {
                unique_paths.push(p.clone());
            }
        }
    }

    let mut report = InboxIngestReport {
        rule_id: rule.id.clone(),
        rule_name: rule.name.clone(),
        scanned_files: unique_paths.len(),
        ..Default::default()
    };
    if unique_paths.is_empty() {
        return Ok(report);
    }

    // 300ms 批量协同体积/mtime 稳定检测：过滤掉尚未写完的半成品文件，支持停机信号即时中断
    let stop_ref = stop.map(Arc::as_ref);
    let stable_files = wait_until_files_stable_batch(unique_paths, stability_delay, stop_ref);
    if stable_files.is_empty() || stop_ref.is_some_and(|s| s.load(Ordering::Relaxed)) {
        return Ok(report);
    }

    if rule.import_mode == "index_in_place" {
        ingest_indexed_in_place(db_path, rule, &stable_files, &mut report, stop)?;
    } else {
        ingest_copy_or_move(db_path, rule, &stable_files, &mut report, stop_ref)?;
    }

    // 后处理：默认标签 + AI/C2PA 元数据解析 + 批次成叠
    if !report.imported_asset_ids.is_empty() {
        post_process_ingested_assets(db_path, rule, &mut report)?;
    }

    Ok(report)
}

fn ingest_copy_or_move(
    db_path: &Path,
    rule: &WatchInboxRule,
    files: &[PathBuf],
    report: &mut InboxIngestReport,
    stop: Option<&AtomicBool>,
) -> MiaoResult<()> {
    let primary_root = pool::with_ro(db_path, |db| {
        if let Some((nas_root, _)) = crate::db::indexed_fs::nas_shared_root(db.conn())? {
            if !nas_root.is_offline {
                return Ok(nas_root);
            }
            return Err(MiaoError::VolumeOffline("NAS 共享根目录当前离线".into()));
        }
        if let Some(idx_root) = crate::db::indexed_fs::primary_indexed_root(db.conn(), db_path)? {
            if !idx_root.is_offline {
                return Ok(idx_root);
            }
            return Err(MiaoError::VolumeOffline("主索引根目录当前离线".into()));
        }
        let all = roots::list(db.conn())?;
        all.iter()
            .find(|r| r.mode == RootMode::Managed && !r.is_offline)
            .cloned()
            .or_else(|| all.into_iter().find(|r| !r.is_offline))
            .ok_or_else(|| MiaoError::VolumeOffline("素材库没有可用的在线根目录".into()))
    })?;
    let root_path = PathBuf::from(&primary_root.root_path);
    let is_indexed = primary_root.mode == RootMode::Indexed;
    let is_move = rule.import_mode == "move";

    const MAX_INBOX_FILE_BYTES: u64 = 512 * 1024 * 1024;
    for path in files {
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            break;
        }
        match fs::metadata(path) {
            Ok(md) if md.len() > MAX_INBOX_FILE_BYTES => {
                report.errors.push(format!("{}: 文件大小超过 512 MiB 上限", path.display()));
                continue;
            }
            Ok(md) if md.len() == 0 => continue,
            Ok(_) => {}
            Err(e) => {
                report.errors.push(format!("{}: 读取元数据失败 ({e})", path.display()));
                continue;
            }
        }
        let bytes = match fs::read(path) {
            Ok(b) if !b.is_empty() => b,
            Ok(_) => continue,
            Err(e) => {
                report.errors.push(format!("{}: 读取失败 ({e})", path.display()));
                continue;
            }
        };
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("inbox_image.png");

        // 1) 锁外解码/哈希/取色/dHash（绝不在 SQLite RW 锁内做图像解码）
        let prep = match prepare_clipboard_media(&bytes, Some(fname)) {
            Ok(p) => p,
            Err(e) => {
                report.errors.push(format!("{fname}: {e}"));
                continue;
            }
        };

        // 2) 短 RO 预检去重与目标路径
        let precheck = match pool::with_ro(db_path, |db| {
            precheck_clipboard_target(
                db.conn(),
                &primary_root.id,
                &root_path,
                is_indexed,
                rule.target_folder_id.as_deref(),
                &prep,
            )
        }) {
            Ok(p) => p,
            Err(e) => {
                report.errors.push(format!("{fname}: {e}"));
                continue;
            }
        };

        if let Some((existing_id, _, _)) = precheck.existing_dup {
            if let Some(fid) = rule.target_folder_id.as_deref().filter(|s| !s.is_empty()) {
                let _ = pool::with_rw(db_path, |db| {
                    attach_existing_asset_to_folder(db.conn(), &existing_id, fid, prep.now_ms)
                });
            }
            report.skipped_duplicates += 1;
            continue;
        }

        // 3) 锁外原子写盘 + EXIF/AI 预解析 + FTS 预分词
        let asset_id = crate::db::ids::new_id();
        if let Some(dir) = precheck.indexed_target_dir.as_deref() {
            crate::watcher::suppress_path(dir);
        }
        let written = match write_clipboard_file_to_disk(
            &root_path,
            precheck.indexed_target_dir.as_deref(),
            precheck.managed_rel_occupied,
            &asset_id,
            &prep,
            &bytes,
        ) {
            Ok(w) => w,
            Err(e) => {
                report.errors.push(format!("{fname}: {e}"));
                continue;
            }
        };
        if is_indexed {
            crate::watcher::suppress_path(Path::new(&written.abs_path));
        }

        // 4) 短 RW 事务提交落库（重复或失败自动清理新写文件）
        let outcome = pool::with_rw(db_path, |db| {
            commit_prepared_clipboard_asset(
                db.conn(),
                &primary_root.id,
                &asset_id,
                rule.target_folder_id.as_deref(),
                &prep,
                &written,
                bytes.len(),
            )
        });
        match outcome {
            Ok(out) => {
                if out.duplicate {
                    if let Some(p) = written.cleanup_path {
                        crate::watcher::suppress_path(&p);
                        let _ = fs::remove_file(p);
                    }
                    report.skipped_duplicates += 1;
                } else {
                    report.imported_asset_ids.push(out.asset_id);
                    if is_move {
                        // 仅在落盘和 DB 提交均成功且源路径不在库内时移除源文件（Windows 大小写/斜杠规范化比对）
                        let same_tree = is_same_or_under_dir(path, &root_path);
                        if !same_tree {
                            let _ = fs::remove_file(path);
                        }
                    }
                }
            }
            Err(e) => {
                if let Some(p) = written.cleanup_path {
                    crate::watcher::suppress_path(&p);
                    let _ = fs::remove_file(p);
                }
                report.errors.push(format!("{fname}: {e}"));
            }
        }
    }
    Ok(())
}

fn ingest_indexed_in_place(
    db_path: &Path,
    rule: &WatchInboxRule,
    files: &[PathBuf],
    report: &mut InboxIngestReport,
    stop: Option<&Arc<AtomicBool>>,
) -> MiaoResult<()> {
    let kind = pool::with_ro(db_path, |db| crate::db::indexed_fs::detect_library_kind(db.conn()))?;
    if kind != crate::db::indexed_fs::LibraryKind::LocalIndexed {
        return Err(MiaoError::InvalidArgs(
            "仅本地索引库支持 Watch Inbox 就地索引；托管库与 NAS 共享库请改为「拷贝入库」或「移动入库」"
                .into(),
        ));
    }
    let watch_root = PathBuf::from(&rule.watch_path);
    let norm_watch = normalize_slash(&watch_root);

    // 复用已覆盖该目录的在线根目录，否则为该外部目录登记一个索引根（不拷贝原文件）
    let (root_id, root_path) = pool::with_rw(db_path, |db| {
        let all = roots::list(db.conn())?;
        if let Some(found) = all.iter().find(|r| {
            !r.is_offline && {
                let rp = normalize_slash(Path::new(&r.root_path));
                norm_watch.eq_ignore_ascii_case(&rp)
                    || norm_watch.to_ascii_lowercase().starts_with(&format!("{}/", rp.to_ascii_lowercase()))
            }
        }) {
            return Ok((found.id.clone(), PathBuf::from(&found.root_path)));
        }
        let created = roots::create(
            db.conn(),
            NewLibraryRoot {
                name: &format!("Inbox · {}", rule.name),
                root_path: &norm_watch,
                volume_id: None,
                mode: RootMode::Indexed,
            },
        )?;
        Ok((created.id, PathBuf::from(created.root_path)))
    })?;

    let str_paths: Vec<String> = files
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let plan = plan_import(&str_paths)?;
    let mut opts = ImportOptions::new(&root_id, &root_path);
    opts.mode = ImportMode::Indexed;
    opts.duplicate_policy = DuplicatePolicy::Skip;
    opts.target_folder_id = rule.target_folder_id.clone();

    let cancel = stop.cloned().unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
    let sink = NoopSink;
    let outcome = run_import_pooled(db_path, &plan, &opts, Some(cancel), &sink, "watch-inbox")?;
    report.imported_asset_ids.extend(outcome.asset_ids);
    report.skipped_duplicates += outcome.duplicates;
    for err in outcome.errors {
        report.errors.push(format!("{}: {}", err.file_name, err.reason));
    }
    Ok(())
}

fn post_process_ingested_assets(
    db_path: &Path,
    rule: &WatchInboxRule,
    report: &mut InboxIngestReport,
) -> MiaoResult<()> {
    let ids = report.imported_asset_ids.clone();

    // 1. 仅对入库阶段尚未落盘 asset_ai_metadata 的素材补做解析（避免 N+1 asset_detail 与二次磁盘读取）
    let mut parsed_metas = Vec::new();
    let mut already_parsed_ok = 0usize;
    if rule.auto_parse_ai && !ids.is_empty() {
        let missing = pool::with_ro(db_path, |db| {
            let mut stmt = db.conn().prepare_cached(
                "SELECT a.id, r.root_path, a.rel_path, a.ext, a.file_hash,
                        m.asset_id IS NOT NULL,
                        COALESCE(
                            m.generator != '' OR m.positive_prompt != '' OR m.negative_prompt != ''
                            OR m.base_model != '' OR m.scheduler != '' OR m.vae != ''
                            OR m.extra_params_json != '' OR (m.loras_json != '' AND m.loras_json != '[]')
                            OR m.raw_workflow_json != '' OR m.c2pa_json != '' OR m.ocr_text != ''
                            OR (m.provenance_type != '' AND m.provenance_type != 'unknown'),
                            0
                        )
                 FROM assets a
                 JOIN library_roots r ON r.id = a.root_id
                 LEFT JOIN asset_ai_metadata m ON m.asset_id = a.id
                 WHERE a.id = ?1",
            )?;
            let mut todo: Vec<(String, String, String, String)> = Vec::new();
            for id in &ids {
                if let Some((aid, rp, rel, ext, hash, has_row, meaningful)) = stmt
                    .query_row([id], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, bool>(5)?,
                            r.get::<_, i64>(6)? != 0,
                        ))
                    })
                    .optional()?
                {
                    if has_row {
                        if meaningful {
                            already_parsed_ok += 1;
                        }
                    } else {
                        todo.push((aid, crate::db::util::join_root_rel(&rp, &rel), ext, hash));
                    }
                }
            }
            Ok(todo)
        })?;
        for (id, abs_path, ext, hash) in missing {
            if let Some(pm) = ingest_meta::inspect_file_metadata(&id, Path::new(&abs_path), &ext, &hash) {
                parsed_metas.push(pm);
            }
        }
    }

    // 2. 单次短 RW 事务：写入默认标签、内置 EXIF/AI 元数据、以及（若 >= 2 张且开启）批次 Stack
    let (ai_cnt, stack_id) = pool::with_rw(db_path, |db| {
        if !rule.auto_tags.is_empty() {
            let patch = AssetMetaPatch {
                add_tags: rule.auto_tags.clone(),
                ..Default::default()
            };
            let _ = asset_detail::update_meta(db.conn_mut(), &ids, &patch);
        }

        let mut parsed_ok = already_parsed_ok;
        for pm in &parsed_metas {
            if ingest_meta::persist_parsed_metadata(db.conn(), pm, true).is_ok()
                && pm.ai.has_meaningful_data()
            {
                parsed_ok += 1;
            }
        }

        let mut created_stack = None;
        if rule.auto_stack_batch && ids.len() >= 2 {
            let title = format!("{} 批次", rule.name);
            if let Ok(info) = stacks::create_stack(db.conn(), StackKind::Batch, &title, &ids, None) {
                created_stack = Some(info.id);
            }
        }
        Ok((parsed_ok, created_stack))
    })?;

    report.ai_parsed_count = ai_cnt;
    report.stack_id = stack_id;
    Ok(())
}

fn start_rule_watcher(
    db_path: PathBuf,
    rule: WatchInboxRule,
    on_ingest: Option<InboxIngestCallback>,
) -> MiaoResult<RunningRuleWatcher> {
    let watch_dir = PathBuf::from(&rule.watch_path);
    if !watch_dir.is_dir() {
        return Err(MiaoError::VolumeOffline(format!(
            "监听目录不存在或不可访问: {}",
            watch_dir.display()
        )));
    }

    let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
    let mut inner = notify::recommended_watcher(move |res| {
        let _ = tx.send(res);
    })
    .map_err(|e| MiaoError::Unknown(format!("创建 Watch Inbox 监听器失败: {e}")))?;

    inner
        .watch(&watch_dir, RecursiveMode::Recursive)
        .map_err(|e| MiaoError::IoPermission(format!("监听 {} 失败: {e}", watch_dir.display())))?;

    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop_flag);
    let rule_bg = rule.clone();

    let handle = thread::Builder::new()
        .name(format!("miaopic-inbox-{}", &rule.id[..rule.id.len().min(8)]))
        .spawn(move || {
            let mut pending: Vec<PathBuf> = Vec::new();
            let mut pending_keys: HashSet<String> = HashSet::new();
            let mut first_ev: Option<Instant> = None;
            let mut last_ev: Option<Instant> = None;

            let ready_to_flush = |pending: &[PathBuf], first: Option<Instant>, last: Option<Instant>| {
                !pending.is_empty()
                    && (pending.len() >= INBOX_MAX_FLUSH
                        || last.is_some_and(|t| t.elapsed() >= INBOX_DEBOUNCE)
                        || first.is_some_and(|t| t.elapsed() >= INBOX_MAX_WAIT))
            };

            while !stop_bg.load(Ordering::Relaxed) {
                if ready_to_flush(&pending, first_ev, last_ev) {
                    let take_n = pending.len().min(INBOX_MAX_FLUSH);
                    let batch: Vec<PathBuf> = pending.drain(..take_n).collect();
                    for p in &batch {
                        pending_keys.remove(&crate::db::indexed_fs::normalize_path_key(p));
                    }
                    if pending.is_empty() {
                        first_ev = None;
                        last_ev = None;
                    } else {
                        first_ev = Some(Instant::now());
                    }
                    if let Ok(rep) = ingest_candidate_files_inner(
                        &db_path,
                        false,
                        &rule_bg,
                        &batch,
                        DEFAULT_STABILITY_DELAY,
                        Some(&stop_bg),
                    ) {
                        if !rep.imported_asset_ids.is_empty() {
                            if let Some(cb) = &on_ingest {
                                cb(&rep);
                            }
                        }
                    }
                    continue;
                }

                match rx.recv_timeout(POLL_TICK) {
                    Ok(Ok(ev)) => {
                        if matches!(
                            ev.kind,
                            EventKind::Create(_) | EventKind::Modify(_) | EventKind::Any
                        ) {
                            let mut pushed = false;
                            for p in ev.paths {
                                if is_ingestible_image_file(&p) {
                                    let key = crate::db::indexed_fs::normalize_path_key(&p);
                                    if pending_keys.insert(key) {
                                        pending.push(p);
                                    }
                                    pushed = true;
                                }
                            }
                            if pushed {
                                let now = Instant::now();
                                first_ev.get_or_insert(now);
                                last_ev = Some(now);
                            }
                        }
                    }
                    Ok(Err(_)) => {}
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .map_err(|e| MiaoError::Unknown(format!("启动 Watch Inbox 线程失败: {e}")))?;

    Ok(RunningRuleWatcher {
        rule_id: rule.id,
        rule_name: rule.name,
        watch_path: rule.watch_path,
        stop_flag,
        inner: Some(inner),
        thread: Some(handle),
    })
}

fn collect_candidate_files(dir: &Path, out: &mut Vec<PathBuf>, max_files: usize) {
    collect_candidate_files_depth(dir, out, max_files, 0);
}

fn collect_candidate_files_depth(dir: &Path, out: &mut Vec<PathBuf>, max_files: usize, depth: usize) {
    const MAX_SCAN_DEPTH: usize = 32;
    if out.len() >= max_files || depth > MAX_SCAN_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= max_files {
            break;
        }
        // 跳过符号链接与目录联接点，防止循环链接栈溢出
        if entry.file_type().map(|ft| ft.is_symlink()).unwrap_or(false) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if !name.starts_with('.') {
                collect_candidate_files_depth(&path, out, max_files, depth + 1);
            }
        } else if is_ingestible_image_file(&path) {
            out.push(path);
        }
    }
}

fn is_same_or_under_dir(path: &Path, root: &Path) -> bool {
    let norm_p = crate::db::indexed_fs::normalize_path_key(path);
    let norm_r = crate::db::indexed_fs::normalize_path_key(root);
    let norm_p = norm_p.trim_end_matches('/');
    let norm_r = norm_r.trim_end_matches('/');
    if norm_r.is_empty() {
        return false;
    }
    norm_p == norm_r
        || (norm_p.starts_with(norm_r) && norm_p.as_bytes().get(norm_r.len()) == Some(&b'/'))
}

fn normalize_slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::watch_inboxes::WatchInboxUpsert;
    use crate::db::{migrate, Db, OpenMode};
    use tempfile::TempDir;

    fn png_with_a1111_params(prompt: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, 8, 8);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let text = format!(
            "{prompt}\nNegative prompt: blurry\nSteps: 28, Sampler: DPM++ 2M, CFG scale: 7, Seed: 424242, Model: flux_dev_fp8"
        );
        enc.add_text_chunk("parameters".into(), text).unwrap();
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&vec![120u8; 8 * 8 * 4]).unwrap();
        drop(w);
        out
    }

    #[test]
    fn watch_inbox_scan_ingests_parses_ai_tags_and_stacks_batch() {
        let tmp = TempDir::new().unwrap();
        let lib_dir = tmp.path().join("lib");
        let inbox_dir = tmp.path().join("comfy_out");
        fs::create_dir_all(&lib_dir).unwrap();
        fs::create_dir_all(&inbox_dir).unwrap();

        let db_path = lib_dir.join("miaopic.db");
        let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        roots::create(
            db.conn(),
            NewLibraryRoot {
                name: "托管库",
                root_path: &lib_dir.to_string_lossy().replace('\\', "/"),
                volume_id: None,
                mode: RootMode::Managed,
            },
        )
        .unwrap();

        let rule = watch_inboxes::create_rule(
            db.conn(),
            &WatchInboxUpsert {
                name: "ComfyUI 输出".into(),
                watch_path: inbox_dir.to_string_lossy().into_owned(),
                import_mode: "copy".into(),
                target_folder_id: None,
                auto_tags: vec!["ComfyUI".into(), "自动入库".into()],
                auto_parse_ai: true,
                auto_stack_batch: true,
                enabled: true,
            },
        )
        .unwrap();
        drop(db);

        // 写入两张不同内容的 AI 生成图（带 A1111 parameters tEXt chunk）
        let mut img1 = png_with_a1111_params("cyberpunk cat, neon city");
        let img2 = png_with_a1111_params("cyberpunk dog, neon alley");
        // 避免像素+头哈希相同（prompt 不同已保证不同哈希）
        fs::write(inbox_dir.join("out_01.png"), &img1).unwrap();
        fs::write(inbox_dir.join("out_02.png"), &img2).unwrap();
        // 写入临时文件应被自动忽略
        fs::write(inbox_dir.join("writing.png.tmp"), &img1).unwrap();
        img1.clear();

        let rep = scan_rule_now(&db_path, false, &rule.id, Duration::from_millis(10)).unwrap();
        assert_eq!(rep.scanned_files, 2);
        assert_eq!(rep.imported_asset_ids.len(), 2);
        assert_eq!(rep.ai_parsed_count, 2);
        assert!(rep.stack_id.is_some());

        // 校验标签和 AI 元数据已自动落库
        let db = Db::open(&db_path, OpenMode::ReadOnly).unwrap();
        let meta = ai_meta::get_ai_metadata(db.conn(), &rep.imported_asset_ids[0])
            .unwrap()
            .expect("应已自动解析 AI 元数据");
        assert_eq!(meta.base_model, "flux_dev_fp8");
        assert_eq!(meta.seed, "424242");
        let detail = asset_detail::asset_detail(db.conn(), &rep.imported_asset_ids[0])
            .unwrap()
            .unwrap();
        assert!(detail.tags.iter().any(|t| t.name == "ComfyUI"));
        assert!(detail.tags.iter().any(|t| t.name == "自动入库"));
    }

    #[test]
    fn wait_until_files_stable_batch_aborts_promptly_on_stop_signal() {
        let tmp = TempDir::new().unwrap();
        let f1 = tmp.path().join("a.png");
        let f2 = tmp.path().join("b.png");
        fs::write(&f1, b"hello").unwrap();
        fs::write(&f2, b"world").unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let stop_trigger = Arc::clone(&stop);
        let t = thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            stop_trigger.store(true, Ordering::Relaxed);
        });

        let started = Instant::now();
        let stable = wait_until_files_stable_batch(
            vec![f1, f2],
            Duration::from_secs(5),
            Some(stop.as_ref()),
        );
        t.join().unwrap();

        assert!(stable.is_empty(), "收到停机信号应立即中止稳定等待");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "停机中断应在百毫秒级返回，实测 {:?}",
            started.elapsed()
        );
    }
}
