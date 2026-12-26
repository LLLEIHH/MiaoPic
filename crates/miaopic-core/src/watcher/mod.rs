//! 索引库目录监听（notify + 静默窗口防抖 + 最大刷新上限防饿死 + 停机 join）。

pub mod inbox;
pub mod scan;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use notify::{Event, EventKind, RecursiveMode, Watcher as NotifyWatcher};

use crate::error::{MiaoError, MiaoResult};

pub use scan::{apply_changes, apply_changes_pooled, ApplyOutcome, ChangeKind, FsChange};

const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(500);
const POLL_TICK: Duration = Duration::from_millis(50);
/// 内部文件操作默认回声抑制窗口（覆盖 500ms 防抖与系统异步通知延迟）。
pub const DEFAULT_SUPPRESS_TTL: Duration = Duration::from_millis(2000);

#[derive(Default)]
struct SuppressRegistry {
    exact: HashMap<String, Instant>,
    prefixes: HashMap<String, Instant>,
}

fn suppress_registry() -> &'static Mutex<SuppressRegistry> {
    static REG: OnceLock<Mutex<SuppressRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(SuppressRegistry::default()))
}

fn prune_expired(reg: &mut SuppressRegistry, now: Instant) {
    reg.exact.retain(|_, exp| *exp > now);
    reg.prefixes.retain(|_, exp| *exp > now);
}

/// 登记单路径短时回声抑制，防止 MiaoPic 内部写/改名/删文件触发误报 WatchEvent。
pub fn suppress_path(path: &Path) {
    suppress_path_for(path, DEFAULT_SUPPRESS_TTL);
}

/// 以自定义 TTL 登记单路径回声抑制。
pub fn suppress_path_for(path: &Path, ttl: Duration) {
    let key = crate::db::indexed_fs::normalize_path_key(path);
    if key.is_empty() {
        return;
    }
    let now = Instant::now();
    let deadline = now + ttl;
    let mut reg = suppress_registry().lock().unwrap_or_else(|p| p.into_inner());
    prune_expired(&mut reg, now);
    let entry = reg.exact.entry(key).or_insert(deadline);
    if *entry < deadline {
        *entry = deadline;
    }
}

/// 登记目录树短时回声抑制（匹配目录自身及其所有子孙路径）。
pub fn suppress_tree(dir: &Path) {
    suppress_tree_for(dir, DEFAULT_SUPPRESS_TTL);
}

/// 以自定义 TTL 登记目录树回声抑制。
pub fn suppress_tree_for(dir: &Path, ttl: Duration) {
    let key = crate::db::indexed_fs::normalize_path_key(dir);
    if key.is_empty() {
        return;
    }
    let now = Instant::now();
    let deadline = now + ttl;
    let mut reg = suppress_registry().lock().unwrap_or_else(|p| p.into_inner());
    prune_expired(&mut reg, now);
    let entry = reg.prefixes.entry(key).or_insert(deadline);
    if *entry < deadline {
        *entry = deadline;
    }
}

/// 检查路径当前是否处于内部操作抑制窗内。
pub fn is_path_suppressed(path: &Path) -> bool {
    let key = crate::db::indexed_fs::normalize_path_key(path);
    if key.is_empty() {
        return false;
    }
    let now = Instant::now();
    let mut reg = suppress_registry().lock().unwrap_or_else(|p| p.into_inner());
    prune_expired(&mut reg, now);
    if reg.exact.contains_key(&key) {
        return true;
    }
    reg.prefixes.keys().any(|prefix| {
        key == *prefix
            || (key.len() > prefix.len()
                && key.starts_with(prefix.as_str())
                && key.as_bytes()[prefix.len()] == b'/')
    })
}

/// 监听器配置。
#[derive(Debug, Clone)]
pub struct WatcherConfig {
    pub root_path: PathBuf,
    pub root_id: String,
    pub debounce: Duration,
}

impl WatcherConfig {
    pub fn new(root_id: impl Into<String>, root_path: impl Into<PathBuf>) -> Self {
        Self {
            root_path: root_path.into(),
            root_id: root_id.into(),
            debounce: DEFAULT_DEBOUNCE,
        }
    }

    /// 实际监听目录：Eagle 布局监听 `<root>/images`，通用索引库监听 `<root>`。
    pub fn watch_dir(&self) -> PathBuf {
        if self.is_eagle_layout() {
            self.root_path.join(crate::import::IMAGES_DIR)
        } else {
            self.root_path.clone()
        }
    }

    /// 是否为 Eagle `.info` 扁平目录布局（须同时存在 `<root>/images` 目录与 `<root>/metadata.json` 文件）。
    pub fn is_eagle_layout(&self) -> bool {
        is_eagle_root(&self.root_path)
    }
}

/// 判定根目录是否为 Eagle `.library` 布局（与 `eagle::parse_scan::validate_library_dir` 一致）。
pub(crate) fn is_eagle_root(root_path: &Path) -> bool {
    root_path.join(crate::import::IMAGES_DIR).is_dir() && root_path.join("metadata.json").is_file()
}

/// 一次合批后的变更事件（对齐前端 `WatchChangeEvent`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchEvent {
    pub root_id: String,
    pub changes: Vec<FsChange>,
    pub added: usize,
    pub removed: usize,
    pub applied: bool,
    pub sample: Vec<String>,
}

/// 变更回调（在聚合线程中调用）。
pub type ChangeCallback = Arc<dyn Fn(&WatchEvent) + Send + Sync>;

/// 运行中的监听器句柄（Drop/stop 时按序停机：置位 → 断开 watcher → join 聚合线程）。
pub struct Watcher {
    stop_flag: Arc<AtomicBool>,
    poller: Option<JoinHandle<()>>,
    watch_dir: PathBuf,
    root_id: String,
    inner: Option<notify::RecommendedWatcher>,
}

impl std::fmt::Debug for Watcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watcher")
            .field("root_id", &self.root_id)
            .field("watch_dir", &self.watch_dir)
            .field("stopped", &self.stop_flag.load(Ordering::Relaxed))
            .field("thread_running", &self.poller.is_some())
            .finish()
    }
}

impl Watcher {
    /// 启动监听。
    pub fn start(config: WatcherConfig, on_change: ChangeCallback) -> MiaoResult<Self> {
        if !config.root_path.is_dir() {
            return Err(MiaoError::VolumeOffline(format!(
                "监听目标不可达: {}",
                config.root_path.display()
            )));
        }
        let watch_dir = config.watch_dir();
        if !watch_dir.is_dir() {
            return Err(MiaoError::AssetNotFound(format!(
                "监听目录不存在: {}",
                watch_dir.display()
            )));
        }

        let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
        let mut inner = notify::recommended_watcher(move |res| {
            let _ = tx.send(res);
        })
        .map_err(|e| MiaoError::Unknown(format!("创建文件监听器失败: {e}")))?;

        let mode = if config.is_eagle_layout() {
            RecursiveMode::NonRecursive
        } else {
            RecursiveMode::Recursive
        };
        inner
            .watch(&watch_dir, mode)
            .map_err(|e| MiaoError::IoPermission(format!("监听 {} 失败: {e}", watch_dir.display())))?;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let poller = spawn_aggregator(
            rx,
            stop_flag.clone(),
            config.debounce,
            config.root_id.clone(),
            config.root_path.clone(),
            on_change,
        )?;

        Ok(Self {
            stop_flag,
            poller: Some(poller),
            watch_dir,
            root_id: config.root_id,
            inner: Some(inner),
        })
    }

    pub fn watch_dir(&self) -> &Path {
        &self.watch_dir
    }

    pub fn root_id(&self) -> &str {
        &self.root_id
    }

    /// 停止监听并等待聚合线程安全退出。
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        // 先 drop inner 断开 channel，使聚合线程立刻感知 Disconnected
        self.inner.take();
        if let Some(h) = self.poller.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 聚合线程：静默防抖 + 最大刷新上限（防持续高频写入饿死）。
fn spawn_aggregator(
    rx: mpsc::Receiver<notify::Result<Event>>,
    stop: Arc<AtomicBool>,
    debounce: Duration,
    root_id: String,
    root_path: PathBuf,
    on_change: ChangeCallback,
) -> MiaoResult<JoinHandle<()>> {
    let max_flush = debounce
        .saturating_mul(6)
        .max(Duration::from_millis(500))
        .min(Duration::from_secs(3));

    std::thread::Builder::new()
        .name("miaopic-watcher".into())
        .spawn(move || {
            let mut pending: Vec<Event> = Vec::new();
            let mut first_at: Option<Instant> = None;
            let mut last_at: Option<Instant> = None;

            let ready_to_flush = |pending: &[Event], first: Option<Instant>, last: Option<Instant>| {
                !pending.is_empty()
                    && (last.is_some_and(|t| t.elapsed() >= debounce)
                        || first.is_some_and(|t| t.elapsed() >= max_flush))
            };
            let flush = |pending: &mut Vec<Event>,
                         first: &mut Option<Instant>,
                         last: &mut Option<Instant>| {
                let evs = std::mem::take(pending);
                *first = None;
                *last = None;
                if let Some(out) = summarize_under(&evs, &root_id, Some(&root_path)) {
                    on_change(&out);
                }
            };

            while !stop.load(Ordering::Relaxed) {
                if ready_to_flush(&pending, first_at, last_at) {
                    flush(&mut pending, &mut first_at, &mut last_at);
                    continue;
                }
                let wait = match (first_at, last_at) {
                    (Some(f), Some(l)) => debounce
                        .saturating_sub(l.elapsed())
                        .min(max_flush.saturating_sub(f.elapsed()))
                        .min(POLL_TICK),
                    _ => POLL_TICK,
                };
                match rx.recv_timeout(wait) {
                    Ok(Ok(ev)) if is_relevant_under(&ev, Some(&root_path)) => {
                        let now = Instant::now();
                        first_at.get_or_insert(now);
                        last_at = Some(now);
                        pending.push(ev);
                        if first_at.is_some_and(|t| t.elapsed() >= max_flush) {
                            flush(&mut pending, &mut first_at, &mut last_at);
                        }
                    }
                    Ok(_) => {}
                    Err(RecvTimeoutError::Timeout) if ready_to_flush(&pending, first_at, last_at) => {
                        flush(&mut pending, &mut first_at, &mut last_at);
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .map_err(|e| MiaoError::Unknown(format!("创建监听线程失败: {e}")))
}

fn is_meta_segment(seg: &str, check_leading_dot: bool) -> bool {
    let lower = seg.to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if check_leading_dot && lower.starts_with('.') {
        return true;
    }
    lower.starts_with(".miaopic-")
        || lower.starts_with("~$")
        || lower.ends_with(".db-wal")
        || lower.ends_with(".db-shm")
        || lower.ends_with(".db-journal")
        || lower.ends_with(".part")
        || lower.ends_with(".tmp")
        || matches!(
            lower.as_str(),
            "library.db"
                | "miaopic.db"
                | "thumbs.db"
                | "desktop.ini"
                | "$recycle.bin"
                | "system volume information"
                | "__macosx"
                | "@eadir"
                | "#recycle"
                | ".ds_store"
                | ".git"
                | ".svn"
                | ".hg"
        )
}

/// 过滤 MiaoPic 内部元数据/锁/WAL/系统隐藏目录，防止递归监听自身写库或垃圾目录造成事件风暴。
#[cfg(test)]
fn is_internal_meta_path(p: &Path) -> bool {
    is_internal_meta_path_under(p, None)
}

fn is_internal_meta_path_under(p: &Path, root_path: Option<&Path>) -> bool {
    if let Some(root) = root_path {
        let rel = crate::db::indexed_fs::rel_path_from_root(root, p);
        if rel != p.to_string_lossy().replace('\\', "/") {
            return rel.split('/').any(|seg| is_meta_segment(seg, true));
        }
    }
    p.components().any(|comp| {
        if let std::path::Component::Normal(s) = comp {
            is_meta_segment(&s.to_string_lossy(), false)
        } else {
            false
        }
    })
}

#[cfg(test)]
fn is_relevant(ev: &Event) -> bool {
    is_relevant_under(ev, None)
}

fn is_relevant_under(ev: &Event, root_path: Option<&Path>) -> bool {
    let kind_ok = matches!(
        ev.kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(
                notify::event::ModifyKind::Name(_)
                    | notify::event::ModifyKind::Data(_)
                    | notify::event::ModifyKind::Any
            )
            | EventKind::Access(notify::event::AccessKind::Close(_))
    );
    kind_ok
        && ev
            .paths
            .iter()
            .any(|p| !is_internal_meta_path_under(p, root_path) && !is_path_suppressed(p))
}

/// 合并防抖窗口内事件；同路径同时 Create + Remove（原子保存）以磁盘 `exists()` 裁决。
#[cfg(test)]
fn summarize(events: &[Event], root_id: &str) -> Option<WatchEvent> {
    summarize_under(events, root_id, None)
}

fn summarize_under(events: &[Event], root_id: &str, root_path: Option<&Path>) -> Option<WatchEvent> {
    #[derive(Default, Clone, Copy)]
    struct Flags {
        created: bool,
        modified: bool,
        removed: bool,
    }

    let mut by_path: HashMap<String, (&Path, Flags)> = HashMap::new();
    for ev in events {
        for p in &ev.paths {
            if is_internal_meta_path_under(p, root_path) || is_path_suppressed(p) {
                continue;
            }
            let key = crate::db::indexed_fs::normalize_path_key(p);
            let (_, e) = by_path
                .entry(key)
                .or_insert_with(|| (p.as_path(), Flags::default()));
            match ev.kind {
                EventKind::Create(_) => e.created = true,
                EventKind::Remove(_) => e.removed = true,
                EventKind::Modify(notify::event::ModifyKind::Name(_)) => {
                    if p.exists() {
                        e.created = true;
                    } else {
                        e.removed = true;
                    }
                }
                EventKind::Modify(
                    notify::event::ModifyKind::Data(_) | notify::event::ModifyKind::Any,
                ) if p.exists() => e.modified = true,
                EventKind::Access(notify::event::AccessKind::Close(
                    notify::event::AccessMode::Write | notify::event::AccessMode::Any,
                )) if p.exists() => e.modified = true,
                _ => {}
            }
        }
    }

    let mut changes = Vec::with_capacity(by_path.len());
    let mut sample = Vec::new();
    let (mut added, mut removed) = (0usize, 0usize);

    for (p, flags) in by_path.values() {
        let kind = match (flags.created, flags.modified, flags.removed) {
            (_, _, true) if !p.exists() => ChangeKind::Removed,
            (true, _, _) => ChangeKind::Added,
            (false, true, _) => ChangeKind::Modified,
            (false, false, true) if p.exists() => ChangeKind::Modified,
            (false, false, true) => ChangeKind::Removed,
            (false, false, false) => continue,
        };
        let prefix = match kind {
            ChangeKind::Added => {
                added += 1;
                '+'
            }
            ChangeKind::Modified => {
                added += 1;
                '~'
            }
            ChangeKind::Removed => {
                removed += 1;
                '-'
            }
        };
        changes.push(FsChange { kind, path: p.to_path_buf() });
        if sample.len() < 10 {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| p.to_string_lossy().to_string());
            sample.push(format!("{prefix}{name}"));
        }
    }

    (added > 0 || removed > 0).then(|| WatchEvent {
        root_id: root_id.to_string(),
        changes,
        added,
        removed,
        applied: true,
        sample,
    })
}

#[cfg(test)]
#[path = "watcher_tests.rs"]
mod tests;
