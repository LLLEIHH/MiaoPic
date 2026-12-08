//! 多级 LIFO 优先级调度器与原子取消令牌池（对齐方案 §5.1）。
//!
//! 队列语义：
//! - **High（LIFO 栈）**：当前视口缩略图与 LOD 解码，保证用户最后停驻的画面最先出图；
//! - **Medium（FIFO 队列）**：视口上下 1~2 屏 overscan 预加载；
//! - **Low（限速后台 FIFO）**：批量入库生成与质量档懒升级，并发上限受控且严格让位于 High / Medium；
//! - 线程池留白：`N_workers = max(2, N_CPU - 2)`，至少为 Qt 主事件循环与 RHI 渲染线程预留 2 个逻辑核。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use parking_lot::{Condvar, Mutex};

/// 任务调度优先级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum ThumbPriority {
    /// 当前视口内可见卡片（LIFO 后进先出）
    #[default]
    High = 0,
    /// 视口外 overscan 缓冲预加载（FIFO 先进先出）
    Medium = 1,
    /// 后台懒升级、配额清理与入库预热（限速 FIFO）
    Low = 2,
}

impl ThumbPriority {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::High,
            1 => Self::Medium,
            _ => Self::Low,
        }
    }
}

/// 队列状态快照（用于诊断与单元测试）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SchedulerStats {
    pub worker_count: usize,
    pub pending_high: usize,
    pub pending_medium: usize,
    pub pending_low: usize,
    pub active_low: usize,
}

type JobFn = Box<dyn FnOnce(u64, &AtomicBool) + Send + 'static>;

struct QueuedJob {
    id: u64,
    cancel: Arc<AtomicBool>,
    is_low: bool,
    run: JobFn,
}

struct QueueInner {
    high: Vec<QueuedJob>,
    medium: VecDeque<QueuedJob>,
    low: VecDeque<QueuedJob>,
    tokens: HashMap<u64, Arc<AtomicBool>>,
    active_low: usize,
    max_low_concurrency: usize,
    pause_low: bool,
    shutdown: bool,
}

struct SharedScheduler {
    inner: Mutex<QueueInner>,
    cv: Condvar,
    next_id: AtomicU64,
    worker_count: usize,
}

/// 隔离的多级 LIFO 工作线程池。
pub struct ThumbScheduler {
    shared: Arc<SharedScheduler>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl std::fmt::Debug for ThumbScheduler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThumbScheduler")
            .field("stats", &self.stats())
            .finish()
    }
}

impl ThumbScheduler {
    /// 启动指定数量的工作线程（至少 2 线程；后台低优并发严格限制在 1~2 核避免抢占滚动主线程）。
    pub fn new(worker_count: usize) -> Self {
        let count = worker_count.max(2);
        let max_low = (count / 3).max(1);
        let shared = Arc::new(SharedScheduler {
            inner: Mutex::new(QueueInner {
                high: Vec::with_capacity(64),
                medium: VecDeque::with_capacity(64),
                low: VecDeque::with_capacity(64),
                tokens: HashMap::with_capacity(128),
                active_low: 0,
                max_low_concurrency: max_low,
                pause_low: false,
                shutdown: false,
            }),
            cv: Condvar::new(),
            next_id: AtomicU64::new(1),
            worker_count: count,
        });

        let mut workers = Vec::with_capacity(count);
        for idx in 0..count {
            let s = Arc::clone(&shared);
            let handle = thread::Builder::new()
                .name(format!("miaopic-thumb-{idx}"))
                .spawn(move || worker_loop(s))
                .expect("无法创建缩略图工作线程");
            workers.push(handle);
        }

        Self {
            shared,
            workers: Mutex::new(workers),
        }
    }

    /// 投递可取消任务，返回唯一任务 ID（可传给 [`Self::cancel`] 立即中止）。
    ///
    /// 任务闭包直接接收 `(task_id, &cancel)`，彻底消除外部回填 `task_id` 的竞态。
    pub fn submit<F>(&self, priority: ThumbPriority, f: F) -> u64
    where
        F: FnOnce(u64, &AtomicBool) + Send + 'static,
    {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        let job = QueuedJob {
            id,
            cancel: Arc::clone(&cancel),
            is_low: matches!(priority, ThumbPriority::Low),
            run: Box::new(f),
        };

        let mut inner = self.shared.inner.lock();
        if inner.shutdown {
            cancel.store(true, Ordering::Relaxed);
            drop(inner);
            (job.run)(id, &cancel);
            return id;
        }
        inner.tokens.insert(id, cancel);
        match priority {
            ThumbPriority::High => inner.high.push(job),
            ThumbPriority::Medium => inner.medium.push_back(job),
            ThumbPriority::Low => inner.low.push_back(job),
        }
        self.shared.cv.notify_one();
        id
    }

    /// 原子取消指定任务（若仍在队列中，出队检查点会立即快速丢弃并触发取消回调；若执行中则于下一检查点中止）。
    pub fn cancel(&self, task_id: u64) -> bool {
        if task_id == 0 {
            return false;
        }
        let inner = self.shared.inner.lock();
        if let Some(tok) = inner.tokens.get(&task_id) {
            tok.store(true, Ordering::Relaxed);
            return true;
        }
        false
    }

    pub fn stats(&self) -> SchedulerStats {
        let inner = self.shared.inner.lock();
        SchedulerStats {
            worker_count: self.shared.worker_count,
            pending_high: inner.high.len(),
            pending_medium: inner.medium.len(),
            pending_low: inner.low.len(),
            active_low: inner.active_low,
        }
    }

    /// 检查当前是否存在高/中优先级前景视口解码任务（供后台预生成主动让行）。
    pub fn has_foreground_work(&self) -> bool {
        let inner = self.shared.inner.lock();
        !inner.high.is_empty() || !inner.medium.is_empty()
    }

    /// 高速滚动期间暂停/恢复低优先级后台任务派发（如懒升级、配额淘汰），防止后台解码抢占前景线程与 `DecodeGate`。
    pub fn set_low_paused(&self, paused: bool) {
        let mut inner = self.shared.inner.lock();
        if inner.pause_low == paused {
            return;
        }
        inner.pause_low = paused;
        if !paused && !inner.low.is_empty() {
            self.shared.cv.notify_all();
        }
    }

    /// 优雅停止所有工作线程。
    pub fn shutdown(&self) {
        {
            let mut inner = self.shared.inner.lock();
            if inner.shutdown {
                return;
            }
            inner.shutdown = true;
            for tok in inner.tokens.values() {
                tok.store(true, Ordering::Relaxed);
            }
            self.shared.cv.notify_all();
        }
        let handles: Vec<JoinHandle<()>> = {
            let mut w = self.workers.lock();
            std::mem::take(&mut *w)
        };
        for h in handles {
            let _ = h.join();
        }
    }
}

impl Drop for ThumbScheduler {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker_loop(shared: Arc<SharedScheduler>) {
    loop {
        let job = {
            let mut inner = shared.inner.lock();
            loop {
                if let Some(j) = pop_next_job(&mut inner) {
                    break Some(j);
                }
                if inner.shutdown {
                    break None;
                }
                shared.cv.wait(&mut inner);
            }
        };

        let Some(job) = job else {
            break;
        };

        let is_low = job.is_low;
        let id = job.id;
        let cancel = job.cancel;
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            (job.run)(id, &cancel);
        }));

        let mut inner = shared.inner.lock();
        inner.tokens.remove(&id);
        if is_low {
            inner.active_low = inner.active_low.saturating_sub(1);
            // 释放低优先级槽位后唤醒一个等待线程以消化后续低优任务
            if !inner.low.is_empty() {
                shared.cv.notify_one();
            }
        }
        // 队列空载时收缩长期高峰扩容后的哈希表与队列容量，避免无谓常驻堆内存
        if inner.tokens.is_empty() && inner.tokens.capacity() > 1024 {
            inner.tokens.shrink_to(128);
        }
        if inner.high.is_empty() && inner.high.capacity() > 512 {
            inner.high.shrink_to(64);
        }
        if inner.medium.is_empty() && inner.medium.capacity() > 512 {
            inner.medium.shrink_to(64);
        }
        if inner.low.is_empty() && inner.low.capacity() > 512 {
            inner.low.shrink_to(64);
        }
    }
}

fn pop_next_job(inner: &mut QueueInner) -> Option<QueuedJob> {
    // 1. 高优先级：LIFO 栈（后进先出，保证最新滚入视口的卡片最先解码）
    if let Some(j) = inner.high.pop() {
        return Some(j);
    }
    // 2. 中优先级：FIFO 队列（overscan 预加载）
    if let Some(j) = inner.medium.pop_front() {
        return Some(j);
    }
    // 3. 低优先级：高速滚动期暂停派发，且始终限速 FIFO（绝不抢光工作线程）
    if (!inner.pause_low || inner.shutdown) && inner.active_low < inner.max_low_concurrency {
        if let Some(j) = inner.low.pop_front() {
            inner.active_low += 1;
            return Some(j);
        }
    }
    None
}
