//! 多级 LIFO 优先级调度器与原子取消令牌池（High LIFO / Medium FIFO / 限速可暂停 Low FIFO）。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use parking_lot::{Condvar, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum ThumbPriority {
    #[default]
    High = 0,
    Medium = 1,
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

pub struct ThumbScheduler {
    shared: Arc<SharedScheduler>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl std::fmt::Debug for ThumbScheduler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThumbScheduler").field("stats", &self.stats()).finish()
    }
}

impl ThumbScheduler {
    pub fn new(worker_count: usize) -> Self {
        let count = worker_count.max(2);
        let shared = Arc::new(SharedScheduler {
            inner: Mutex::new(QueueInner {
                high: Vec::with_capacity(64),
                medium: VecDeque::with_capacity(64),
                low: VecDeque::with_capacity(64),
                tokens: HashMap::with_capacity(128),
                active_low: 0,
                max_low_concurrency: (count / 3).max(1),
                pause_low: false,
                shutdown: false,
            }),
            cv: Condvar::new(),
            next_id: AtomicU64::new(1),
            worker_count: count,
        });

        let workers = (0..count)
            .map(|idx| {
                let s = Arc::clone(&shared);
                thread::Builder::new()
                    .name(format!("miaopic-thumb-{idx}"))
                    .spawn(move || worker_loop(s))
                    .expect("无法创建缩略图工作线程")
            })
            .collect();
        Self { shared, workers: Mutex::new(workers) }
    }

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

    pub fn cancel(&self, task_id: u64) -> bool {
        if task_id == 0 {
            return false;
        }
        self.shared.inner.lock().tokens.get(&task_id).is_some_and(|tok| {
            tok.store(true, Ordering::Relaxed);
            true
        })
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

    pub fn has_foreground_work(&self) -> bool {
        let inner = self.shared.inner.lock();
        !inner.high.is_empty() || !inner.medium.is_empty()
    }

    pub fn set_low_paused(&self, paused: bool) {
        let mut inner = self.shared.inner.lock();
        if inner.pause_low != paused {
            inner.pause_low = paused;
            if !paused && !inner.low.is_empty() {
                self.shared.cv.notify_all();
            }
        }
    }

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
        for h in std::mem::take(&mut *self.workers.lock()) {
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
        let Some(job) = job else { break };

        let (id, is_low, cancel, run) = (job.id, job.is_low, job.cancel, job.run);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(id, &cancel)));

        let mut inner = shared.inner.lock();
        inner.tokens.remove(&id);
        if is_low {
            inner.active_low = inner.active_low.saturating_sub(1);
            if !inner.low.is_empty() {
                shared.cv.notify_one();
            }
        }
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
    if let Some(j) = inner.high.pop() {
        return Some(j);
    }
    if let Some(j) = inner.medium.pop_front() {
        return Some(j);
    }
    if (!inner.pause_low || inner.shutdown) && inner.active_low < inner.max_low_concurrency {
        if let Some(j) = inner.low.pop_front() {
            inner.active_low += 1;
            return Some(j);
        }
    }
    None
}
