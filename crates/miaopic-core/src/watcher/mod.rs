//! 索引库目录监听。
//!
//! ## 为什么索引模式必须监听
//!
//! `mode = 'indexed'` 的库不复制原文件，素材的真实状态由外部目录决定。
//! 在 Eagle 里新增一张图、删掉一张图，MiaoPic 不会自动知道 ——
//! 用户看到的是「新图查不到」与「点开旧图 404」。
//!
//! ## 只监听一层，不递归
//!
//! Eagle 的素材是 `<root>/images/<eagleId>.info/` 这样的目录结构，
//! 3700 个素材 = 3700 个目录。全部递归监听会占用大量句柄
//! （Windows 上每个目录句柄都有可观的内核开销），而收益为零 ——
//! 素材内部文件的变化不影响元数据。
//!
//! 因此只监听 `<root>/images/` 这一层的**增删改名**（`NonRecursive`），
//! 已足够覆盖全部真实场景。
//!
//! ## 防抖合批
//!
//! Eagle 一次批量操作（比如导入 500 张图）会瞬间产生数千个 raw event。
//! 逐条处理会导致：
//! - 数千次 SQLite 事务，每次都阻塞 UI 查询
//! - 数千次前端事件推送，渲染进程被淹没
//!
//! 因此事件先进入 channel，由一个**聚合线程**按时间窗口（默认 500ms）
//! 合批，只在静默之后才做一次增量扫描。
//!
//! ## 与 AGENTS.md 四.1 的对齐
//!
//! 关闭库时必须「向正在运行的监听器发送信号并等待安全收尾」。
//! 这里用 `Arc<AtomicBool>` 停机标志 + `JoinHandle::join()`，
//! 保证 `stop()` 返回后不会再有任何线程访问数据库。

pub mod scan;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use notify::{Event, EventKind, RecursiveMode, Watcher as NotifyWatcher};

use crate::error::{MiaoError, MiaoResult};

pub use scan::{apply_changes, ChangeKind, FsChange};

/// 默认静默窗口：事件停止这么久之后才处理。
const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(500);

/// 聚合线程的轮询粒度。太大响应迟缓，太小空转浪费 CPU。
const POLL_TICK: Duration = Duration::from_millis(50);

/// 监听器配置。
#[derive(Debug, Clone)]
pub struct WatcherConfig {
    /// 库根目录（`library_roots.root_path`）
    pub root_path: PathBuf,
    /// 根目录 ID
    pub root_id: String,
    /// 静默窗口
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

    /// 实际监听的目录。
    ///
    /// 索引库监听 `<root>/images`（Eagle 结构）；若不存在则退回 `<root>` 本身，
    /// 让通用索引库（用户直接把素材放库根或子目录）也能被感知。
    pub fn watch_dir(&self) -> PathBuf {
        let images = self.root_path.join(crate::import::IMAGES_DIR);
        if images.is_dir() {
            images
        } else {
            self.root_path.clone()
        }
    }

    /// 是否为 Eagle `.info` 扁平目录布局（存在 `<root>/images` 目录）。
    pub fn is_eagle_layout(&self) -> bool {
        self.root_path.join(crate::import::IMAGES_DIR).is_dir()
    }
}

/// 一次合批后的变更事件（对齐前端 `WatchChangeEvent`）。
///
/// `changes` 携带**完整路径**，供落库使用；`sample` 只是为了给 UI 看的
/// 截断摘要（不能用来反推路径 —— 截断后信息已丢失）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchEvent {
    pub root_id: String,
    /// 新增（含改名后的新名）的路径
    pub changes: Vec<FsChange>,
    /// 新增条目数
    pub added: usize,
    /// 删除条目数
    pub removed: usize,
    /// 本轮是否真的改动了数据库（由调用方在 apply 之后回填）
    pub applied: bool,
    /// 变更摘要（最多 10 条），格式 `+name` / `-name`
    pub sample: Vec<String>,
}

/// 变更回调。由 NAPI 层注入（内部转发到 `ThreadsafeFunction`）。
pub type ChangeCallback = Arc<dyn Fn(&WatchEvent) + Send + Sync>;

/// 运行中的监听器句柄。
pub struct Watcher {
    stop_flag: Arc<AtomicBool>,
    poller: Option<JoinHandle<()>>,
    watch_dir: PathBuf,
    root_id: String,
    /// 内部 watcher 必须在 poller 之前 drop，否则 channel sender 不会断开
    inner: Option<notify::RecommendedWatcher>,
}

/// 手写 `Debug`：`RecommendedWatcher` 与 `JoinHandle` 都不实现它，
/// 但测试里的 `unwrap_err()` 需要 `T: Debug`。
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
    ///
    /// `on_change` 在**聚合线程**里被调用 —— 实现方需自行保证线程安全
    /// （NAPI 的 `ThreadsafeFunction` 满足）。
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
            // 发送失败说明接收端已关闭（停止中），忽略即可
            let _ = tx.send(res);
        })
        .map_err(|e| MiaoError::Unknown(format!("创建文件监听器失败: {e}")))?;

        // Eagle 布局下 images/ 内有数千 .info 目录，仅监听一层避免无谓事件；
        // 普通索引库支持任意层级子目录，必须启用 RecursiveMode::Recursive（Windows ReadDirectoryChangesW 仅占单句柄）。
        let recursive_mode = if config.is_eagle_layout() {
            RecursiveMode::NonRecursive
        } else {
            RecursiveMode::Recursive
        };
        inner
            .watch(&watch_dir, recursive_mode)
            .map_err(|e| MiaoError::IoPermission(format!("监听 {} 失败: {e}", watch_dir.display())))?;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let poller = spawn_aggregator(
            rx,
            stop_flag.clone(),
            config.debounce,
            config.root_id.clone(),
            on_change,
        );

        Ok(Self {
            stop_flag,
            poller: Some(poller),
            watch_dir,
            root_id: config.root_id,
            inner: Some(inner),
        })
    }

    /// 实际监听的目录。
    pub fn watch_dir(&self) -> &Path {
        &self.watch_dir
    }

    pub fn root_id(&self) -> &str {
        &self.root_id
    }

    /// 取走内部 watcher。取走后必须自行 drop，否则 channel 不会断开。
    pub fn take_inner(&mut self) -> Option<notify::RecommendedWatcher> {
        self.inner.take()
    }

    /// 取走聚合线程句柄。取走后 `stop()` / `Drop` 不再 join。
    pub fn take_poller(&mut self) -> Option<JoinHandle<()>> {
        self.poller.take()
    }

    /// 停机标志句柄（供外部在自己的线程里置位）。
    pub fn stop_flag_handle(&self) -> Arc<AtomicBool> {
        self.stop_flag.clone()
    }

    /// 放弃所有权而不执行 join。
    ///
    /// 用于把句柄转交给其它作用域管理（NAPI 层的全局表）。
    /// 调用方**必须**自己完成「drop inner + 置位 + join」三步，
    /// 否则聚合线程会泄漏。
    pub fn disarm(mut self) {
        self.poller.take();
        self.inner.take();
        std::mem::forget(self);
    }

    /// 停止监听并**等待线程退出**。
    ///
    /// 必须 join：AGENTS.md 四.1 要求「停止监听器」在关库流程里完成，
    /// 若只是置位标志而不等线程退出，紧随其后的 `wal_checkpoint` 可能
    /// 与仍在跑的增量扫描撞车。
    ///
    /// 等待上限是 [`POLL_TICK`]（50ms）—— 聚合线程的 `recv_timeout`
    /// 不会阻塞超过这个粒度，因此 `stop()` 的延迟可控。
    pub fn stop(mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        // 先 drop inner：断开 channel，让聚合线程的 recv 立刻返回 Disconnected
        self.inner.take();
        if let Some(h) = self.poller.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        self.inner.take();
        if let Some(h) = self.poller.take() {
            let _ = h.join();
        }
    }
}

/// 聚合线程主体：收事件 → 静默窗口（带最大刷新上限防饿死）→ 合批 → 回调。
fn spawn_aggregator(
    rx: mpsc::Receiver<notify::Result<Event>>,
    stop: Arc<AtomicBool>,
    debounce: Duration,
    root_id: String,
    on_change: ChangeCallback,
) -> JoinHandle<()> {
    // 持续写入流下的最大等待间隔：默认 debounce=500ms 时上限 3s，避免防抖被持续事件无限推迟饿死
    let max_flush_interval = debounce
        .saturating_mul(6)
        .max(Duration::from_millis(500))
        .min(Duration::from_secs(3));

    std::thread::Builder::new()
        .name("miaopic-watcher".into())
        .spawn(move || {
            let mut pending: Vec<Event> = Vec::new();
            let mut first_event_at: Option<Instant> = None;
            let mut last_event_at: Option<Instant> = None;

            let flush_pending = |pending: &mut Vec<Event>,
                                 first_at: &mut Option<Instant>,
                                 last_at: &mut Option<Instant>| {
                if pending.is_empty() {
                    *first_at = None;
                    *last_at = None;
                    return;
                }
                let evs = std::mem::take(pending);
                *first_at = None;
                *last_at = None;
                if let Some(out) = summarize(&evs, &root_id) {
                    on_change(&out);
                }
            };

            loop {
                if stop.load(Ordering::Relaxed) {
                    break;
                }

                // 若静默达标或首事件至今已达最大刷新间隔，立刻刷出
                let should_flush_now = !pending.is_empty()
                    && (last_event_at.is_some_and(|t| t.elapsed() >= debounce)
                        || first_event_at.is_some_and(|t| t.elapsed() >= max_flush_interval));
                if should_flush_now {
                    flush_pending(&mut pending, &mut first_event_at, &mut last_event_at);
                    continue;
                }

                let wait = match (first_event_at, last_event_at) {
                    (Some(first), Some(last)) => {
                        let rem_quiet = debounce.saturating_sub(last.elapsed());
                        let rem_max = max_flush_interval.saturating_sub(first.elapsed());
                        rem_quiet.min(rem_max).min(POLL_TICK)
                    }
                    _ => POLL_TICK,
                };

                match rx.recv_timeout(wait) {
                    Ok(Ok(ev)) => {
                        if is_relevant(&ev) {
                            let now = Instant::now();
                            if first_event_at.is_none() {
                                first_event_at = Some(now);
                            }
                            last_event_at = Some(now);
                            pending.push(ev);
                            // 持续高频事件流可能从不触发 Timeout，此处同样检查最大刷新上限
                            if first_event_at.is_some_and(|t| t.elapsed() >= max_flush_interval) {
                                flush_pending(&mut pending, &mut first_event_at, &mut last_event_at);
                            }
                        }
                    }
                    Ok(Err(_)) => {
                        // 单个底层错误（如路径被外部锁住）：忽略，继续监听
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        let should_flush = !pending.is_empty()
                            && (last_event_at.is_some_and(|t| t.elapsed() >= debounce)
                                || first_event_at.is_some_and(|t| t.elapsed() >= max_flush_interval));
                        if should_flush {
                            flush_pending(&mut pending, &mut first_event_at, &mut last_event_at);
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .expect("创建监听线程失败")
}

/// 过滤 MiaoPic 内部元数据/锁/WAL 路径，防止递归监听自身写库造成事件风暴。
fn is_internal_meta_path(p: &Path) -> bool {
    for comp in p.components() {
        if let std::path::Component::Normal(s) = comp {
            let name = s.to_string_lossy();
            let lower = name.to_ascii_lowercase();
            if lower.starts_with(".miaopic-")
                || lower.ends_with(".db-wal")
                || lower.ends_with(".db-shm")
                || lower.ends_with(".db-journal")
                || lower == "library.db"
            {
                return true;
            }
        }
    }
    false
}

/// 是否是我们关心的事件类型。
///
/// Eagle 的素材是目录（`<id>.info`），因此只用创建/删除/改名就能判断增删。
/// `Access(Close(Write))` 也关心：某些编辑器/同步工具会用「写临时文件再
/// 覆盖」的方式，最终表现为 Close(Write) 而不是 Create。
fn is_relevant(ev: &Event) -> bool {
    let kind_ok = matches!(
        ev.kind,
        EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(notify::event::ModifyKind::Name(_))
    ) || matches!(ev.kind, EventKind::Access(notify::event::AccessKind::Close(_)));
    kind_ok && ev.paths.iter().any(|p| !is_internal_meta_path(p))
}

/// 把一批 raw event 压成计数摘要 + 完整路径列表。
///
/// 同一路径在防抖窗口内若同时产生 Create 与 Remove（如 Photoshop/VSCode 原子保存：
/// 删旧文件 + 临时文件 rename 覆盖），以最终磁盘 `path.exists()` 裁决为单一权威状态，
/// 杜绝原子保存把在线文件误标为离线。
fn summarize(events: &[Event], root_id: &str) -> Option<WatchEvent> {
    use std::collections::HashMap;

    #[derive(Default, Clone, Copy)]
    struct Flags {
        created: bool,
        removed: bool,
    }

    let mut by_path: HashMap<&Path, Flags> = HashMap::new();
    for ev in events {
        for p in &ev.paths {
            if is_internal_meta_path(p) {
                continue;
            }
            let e = by_path.entry(p.as_path()).or_default();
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
                EventKind::Access(notify::event::AccessKind::Close(
                    notify::event::AccessMode::Write | notify::event::AccessMode::Any,
                )) => {
                    if p.exists() {
                        e.created = true;
                    }
                }
                _ => {}
            }
        }
    }

    if by_path.is_empty() {
        return None;
    }

    let mut changes: Vec<FsChange> = Vec::with_capacity(by_path.len());
    let mut sample: Vec<String> = Vec::new();
    let mut added = 0usize;
    let mut removed = 0usize;

    for (p, flags) in &by_path {
        let final_kind = match (flags.created, flags.removed) {
            (true, true) => {
                // 原子保存或同窗口删后重建：以磁盘现态为唯一裁决依据
                if p.exists() {
                    Some(ChangeKind::Added)
                } else {
                    Some(ChangeKind::Removed)
                }
            }
            (true, false) => Some(ChangeKind::Added),
            (false, true) => Some(ChangeKind::Removed),
            (false, false) => None,
        };
        let Some(kind) = final_kind else {
            continue;
        };

        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| p.to_string_lossy().to_string());

        match kind {
            ChangeKind::Added => {
                added += 1;
                changes.push(FsChange {
                    kind: ChangeKind::Added,
                    path: p.to_path_buf(),
                });
                if sample.len() < 10 {
                    sample.push(format!("+{name}"));
                }
            }
            ChangeKind::Removed => {
                removed += 1;
                changes.push(FsChange {
                    kind: ChangeKind::Removed,
                    path: p.to_path_buf(),
                });
                if sample.len() < 10 {
                    sample.push(format!("-{name}"));
                }
            }
        }
    }

    if added == 0 && removed == 0 {
        return None;
    }

    Some(WatchEvent {
        root_id: root_id.to_string(),
        changes,
        added,
        removed,
        // 真正是否写库由调用方在 apply 之后回填；这里先置 true
        applied: true,
        sample,
    })
}

#[cfg(test)]
#[path = "watcher_tests.rs"]
mod tests;
