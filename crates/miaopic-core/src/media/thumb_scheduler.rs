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

const MAX_HIGH_QUEUE: usize = 512;
const MAX_MEDIUM_QUEUE: usize = 512;
const MAX_LOW_QUEUE: usize = 1024;

type JobFn = Box<dyn FnOnce(u64, &AtomicBool) + Send + 'static>;

struct QueuedJob {
    id: u64,
    cancel: Arc<AtomicBool>,
    priority: ThumbPriority,
    run: JobFn,
}

struct TokenEntry {
    cancel: Arc<AtomicBool>,
    priority: ThumbPriority,
    queued: bool,
    /// 该任务是否仍计入 `live_high`/`live_medium`/`live_low`；与外部 `cancel` 原子解耦，杜绝漏减或重复减。
    live_counted: bool,
}

struct QueueInner {
    high: Vec<QueuedJob>,
    medium: VecDeque<QueuedJob>,
    low: VecDeque<QueuedJob>,
    /// 超限淘汰或已取消待派发给工作线程执行回调的任务队列（绝不在提交线程或持锁状态下同步回调，杜绝重入死锁）。
    cancelled_drain: VecDeque<QueuedJob>,
    tokens: HashMap<u64, TokenEntry>,
    live_high: usize,
    live_medium: usize,
    live_low: usize,
    active_low: usize,
    max_low_concurrency: usize,
    pause_low: bool,
    shutdown: bool,
}

impl QueueInner {
    fn dec_live(&mut self, priority: ThumbPriority) {
        match priority {
            ThumbPriority::High => self.live_high = self.live_high.saturating_sub(1),
            ThumbPriority::Medium => self.live_medium = self.live_medium.saturating_sub(1),
            ThumbPriority::Low => self.live_low = self.live_low.saturating_sub(1),
        }
    }

    fn inc_live(&mut self, priority: ThumbPriority) {
        match priority {
            ThumbPriority::High => self.live_high += 1,
            ThumbPriority::Medium => self.live_medium += 1,
            ThumbPriority::Low => self.live_low += 1,
        }
    }

    fn uncount_live(&mut self, task_id: u64) {
        let Some(entry) = self.tokens.get_mut(&task_id) else {
            return;
        };
        if entry.live_counted {
            entry.live_counted = false;
            let prio = entry.priority;
            self.dec_live(prio);
        }
    }

    fn remove_token(&mut self, task_id: u64) {
        let Some(entry) = self.tokens.remove(&task_id) else {
            return;
        };
        if entry.live_counted {
            self.dec_live(entry.priority);
        }
    }

    /// 回收队列中已取消或超限淘汰的任务，转入 `cancelled_drain` 由工作线程在锁外异步通知取消回调（杜绝提交线程重入死锁）。
    fn prune_queue_for(&mut self, priority: ThumbPriority) -> bool {
        let take_cancelled = |j: &QueuedJob| j.cancel.load(Ordering::Relaxed);
        let before = self.cancelled_drain.len();
        match priority {
            ThumbPriority::High => {
                if self.high.len() >= MAX_HIGH_QUEUE {
                    let old_high = std::mem::take(&mut self.high);
                    let mut kept = Vec::with_capacity(old_high.len());
                    for j in old_high {
                        if take_cancelled(&j) {
                            self.remove_token(j.id);
                            self.cancelled_drain.push_back(j);
                        } else {
                            kept.push(j);
                        }
                    }
                    // 若清理取消项后仍超限，淘汰栈底最老任务（LIFO 优先保留最新可见卡片）
                    if kept.len() >= MAX_HIGH_QUEUE {
                        let excess = kept.len() - MAX_HIGH_QUEUE + 1;
                        for evicted in kept.drain(..excess) {
                            evicted.cancel.store(true, Ordering::Release);
                            self.remove_token(evicted.id);
                            self.cancelled_drain.push_back(evicted);
                        }
                    }
                    self.high = kept;
                }
            }
            ThumbPriority::Medium => {
                if self.medium.len() >= MAX_MEDIUM_QUEUE {
                    let mut kept = VecDeque::with_capacity(self.medium.len());
                    while let Some(j) = self.medium.pop_front() {
                        if take_cancelled(&j) {
                            self.remove_token(j.id);
                            self.cancelled_drain.push_back(j);
                        } else {
                            kept.push_back(j);
                        }
                    }
                    while kept.len() >= MAX_MEDIUM_QUEUE {
                        if let Some(evicted) = kept.pop_front() {
                            evicted.cancel.store(true, Ordering::Release);
                            self.remove_token(evicted.id);
                            self.cancelled_drain.push_back(evicted);
                        }
                    }
                    self.medium = kept;
                }
            }
            ThumbPriority::Low => {
                if self.low.len() >= MAX_LOW_QUEUE {
                    let mut kept = VecDeque::with_capacity(self.low.len());
                    while let Some(j) = self.low.pop_front() {
                        if take_cancelled(&j) {
                            self.remove_token(j.id);
                            self.cancelled_drain.push_back(j);
                        } else {
                            kept.push_back(j);
                        }
                    }
                    while kept.len() >= MAX_LOW_QUEUE {
                        if let Some(evicted) = kept.pop_front() {
                            evicted.cancel.store(true, Ordering::Release);
                            self.remove_token(evicted.id);
                            self.cancelled_drain.push_back(evicted);
                        }
                    }
                    self.low = kept;
                }
            }
        }
        self.cancelled_drain.len() > before
    }
}

fn finish_cancelled_jobs(jobs: Vec<QueuedJob>) {
    for job in jobs {
        job.cancel.store(true, Ordering::Relaxed);
        let (id, cancel, run) = (job.id, job.cancel, job.run);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(id, &cancel)));
    }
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
                cancelled_drain: VecDeque::new(),
                tokens: HashMap::with_capacity(128),
                live_high: 0,
                live_medium: 0,
                live_low: 0,
                active_low: 0,
                max_low_concurrency: (count / 3).max(1),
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
            match thread::Builder::new()
                .name(format!("miaopic-thumb-{idx}"))
                .spawn(move || worker_loop(s))
            {
                Ok(h) => workers.push(h),
                Err(_) if !workers.is_empty() => break,
                Err(e) => panic!("无法创建缩略图工作线程: {e}"),
            }
        }
        Self { shared, workers: Mutex::new(workers) }
    }

    pub fn submit<F>(&self, priority: ThumbPriority, f: F) -> u64
    where
        F: FnOnce(u64, &AtomicBool) + Send + 'static,
    {
        self.submit_with_cancel(priority, Arc::new(AtomicBool::new(false)), f)
    }

    pub fn submit_with_cancel<F>(
        &self,
        priority: ThumbPriority,
        cancel: Arc<AtomicBool>,
        f: F,
    ) -> u64
    where
        F: FnOnce(u64, &AtomicBool) + Send + 'static,
    {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let job = QueuedJob {
            id,
            cancel: Arc::clone(&cancel),
            priority,
            run: Box::new(f),
        };
        {
            let mut inner = self.shared.inner.lock();
            if inner.shutdown {
                cancel.store(true, Ordering::Relaxed);
                drop(inner);
                finish_cancelled_jobs(vec![job]);
                return id;
            }
            let pruned = inner.prune_queue_for(priority);
            inner.tokens.insert(
                id,
                TokenEntry { cancel, priority, queued: true, live_counted: true },
            );
            inner.inc_live(priority);
            match priority {
                ThumbPriority::High => inner.high.push(job),
                ThumbPriority::Medium => inner.medium.push_back(job),
                ThumbPriority::Low => inner.low.push_back(job),
            }
            if pruned {
                self.shared.cv.notify_all();
            } else {
                self.shared.cv.notify_one();
            }
        }
        id
    }

    pub fn cancel(&self, task_id: u64) -> bool {
        if task_id == 0 {
            return false;
        }
        let mut inner = self.shared.inner.lock();
        let Some(entry) = inner.tokens.get_mut(&task_id) else {
            return false;
        };
        entry.cancel.store(true, Ordering::Release);
        let prio = entry.priority;
        let should_dec = entry.queued && entry.live_counted;
        if should_dec {
            entry.live_counted = false;
            inner.dec_live(prio);
            // 若前景队列已清空且后台 Low 队列正在等待，唤醒工作线程继续推进 Low 队列
            if inner.live_high == 0 && inner.live_medium == 0 && !inner.low.is_empty() {
                self.shared.cv.notify_one();
            }
        }
        true
    }

    pub fn stats(&self) -> SchedulerStats {
        let inner = self.shared.inner.lock();
        SchedulerStats {
            worker_count: self.shared.worker_count,
            pending_high: inner.live_high,
            pending_medium: inner.live_medium,
            pending_low: inner.live_low,
            active_low: inner.active_low,
        }
    }

    pub fn has_foreground_work(&self) -> bool {
        let inner = self.shared.inner.lock();
        inner.live_high > 0 || inner.live_medium > 0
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
            for entry in inner.tokens.values_mut() {
                entry.cancel.store(true, Ordering::Relaxed);
                entry.live_counted = false;
            }
            inner.live_high = 0;
            inner.live_medium = 0;
            inner.live_low = 0;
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
        let mut cancelled_batch = Vec::new();
        let job = {
            let mut inner = shared.inner.lock();
            loop {
                while let Some(c) = inner.cancelled_drain.pop_front() {
                    cancelled_batch.push(c);
                }
                if let Some(j) = pop_next_job(&mut inner, &mut cancelled_batch) {
                    break Some(j);
                }
                if !cancelled_batch.is_empty() {
                    break None;
                }
                if inner.shutdown {
                    break None;
                }
                shared.cv.wait(&mut inner);
            }
        };
        if !cancelled_batch.is_empty() {
            finish_cancelled_jobs(cancelled_batch);
            if job.is_none() {
                let is_done = {
                    let inner = shared.inner.lock();
                    inner.shutdown
                        && inner.cancelled_drain.is_empty()
                        && inner.high.is_empty()
                        && inner.medium.is_empty()
                        && inner.low.is_empty()
                };
                if is_done {
                    break;
                }
                continue;
            }
        }
        let Some(job) = job else { break };

        let (id, is_low, cancel, run) =
            (job.id, matches!(job.priority, ThumbPriority::Low), job.cancel, job.run);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(id, &cancel)));

        let mut inner = shared.inner.lock();
        inner.remove_token(id);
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
        if inner.cancelled_drain.is_empty() && inner.cancelled_drain.capacity() > 512 {
            inner.cancelled_drain.shrink_to(64);
        }
    }
}

fn pop_next_job(inner: &mut QueueInner, cancelled_batch: &mut Vec<QueuedJob>) -> Option<QueuedJob> {
    while let Some(j) = inner.high.pop() {
        if j.cancel.load(Ordering::Acquire) {
            inner.remove_token(j.id);
            cancelled_batch.push(j);
            continue;
        }
        if let Some(t) = inner.tokens.get_mut(&j.id) {
            t.queued = false;
        }
        inner.uncount_live(j.id);
        return Some(j);
    }
    while let Some(j) = inner.medium.pop_front() {
        if j.cancel.load(Ordering::Acquire) {
            inner.remove_token(j.id);
            cancelled_batch.push(j);
            continue;
        }
        if let Some(t) = inner.tokens.get_mut(&j.id) {
            t.queued = false;
        }
        inner.uncount_live(j.id);
        return Some(j);
    }
    if (!inner.pause_low || inner.shutdown) && inner.active_low < inner.max_low_concurrency {
        while let Some(j) = inner.low.pop_front() {
            if j.cancel.load(Ordering::Acquire) {
                inner.remove_token(j.id);
                cancelled_batch.push(j);
                continue;
            }
            if let Some(t) = inner.tokens.get_mut(&j.id) {
                t.queued = false;
            }
            inner.uncount_live(j.id);
            inner.active_low += 1;
            return Some(j);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct GateReleaseGuard(Arc<(Mutex<bool>, Condvar)>);
    impl Drop for GateReleaseGuard {
        fn drop(&mut self) {
            let mut open = self.0.0.lock();
            *open = true;
            self.0.1.notify_all();
        }
    }

    fn occupy_workers(sched: &ThumbScheduler, count: usize) -> (Arc<(Mutex<bool>, Condvar)>, GateReleaseGuard) {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let guard = GateReleaseGuard(Arc::clone(&gate));
        let entered = Arc::new(AtomicUsize::new(0));
        for _ in 0..count {
            let g = Arc::clone(&gate);
            let e = Arc::clone(&entered);
            sched.submit(ThumbPriority::High, move |_, _| {
                e.fetch_add(1, Ordering::Release);
                let mut open = g.0.lock();
                while !*open {
                    g.1.wait(&mut open);
                }
            });
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while entered.load(Ordering::Acquire) < count && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(entered.load(Ordering::Acquire), count);
        (gate, guard)
    }

    #[test]
    fn cancelled_high_jobs_clear_foreground_work_and_still_invoke_cancel_callback() {
        let sched = ThumbScheduler::new(2);
        let (gate, _gate_guard) = occupy_workers(&sched, 2);
        let cancelled_hits = Arc::new(AtomicUsize::new(0));

        let mut ids = Vec::new();
        for _ in 0..20 {
            let hits = Arc::clone(&cancelled_hits);
            ids.push(sched.submit(ThumbPriority::High, move |_, cancel| {
                if cancel.load(Ordering::Relaxed) {
                    hits.fetch_add(1, Ordering::SeqCst);
                }
            }));
        }
        assert!(sched.has_foreground_work());
        for id in ids {
            assert!(sched.cancel(id));
        }
        // 全部排队前景任务取消后，has_foreground_work 必须立刻回落为 false（不饿死 Low 队列）
        assert!(!sched.has_foreground_work());

        {
            let mut open = gate.0.lock();
            *open = true;
            gate.1.notify_all();
        }
        sched.shutdown();
        assert_eq!(cancelled_hits.load(Ordering::SeqCst), 20);
    }

    #[test]
    fn external_atomic_cancel_before_scheduler_cancel_or_pop_never_leaks_live_count() {
        let sched = ThumbScheduler::new(2);
        let (gate, _gate_guard) = occupy_workers(&sched, 2);

        // 1) 外部先置位原子后再调用 cancel(id)：live_high 必须立即精确减 1
        let c1 = Arc::new(AtomicBool::new(false));
        let id1 = sched.submit_with_cancel(ThumbPriority::High, Arc::clone(&c1), |_, _| {});
        // 2) 外部先置位原子但不调用 cancel(id)，交由 pop_next_job 回收：出队后 live_high 必须清零
        let c2 = Arc::new(AtomicBool::new(false));
        let _id2 = sched.submit_with_cancel(ThumbPriority::High, Arc::clone(&c2), |_, _| {});

        assert_eq!(sched.stats().pending_high, 2);
        c1.store(true, Ordering::Release);
        assert!(sched.cancel(id1));
        assert_eq!(sched.stats().pending_high, 1, "外部提前置位后 cancel 仍应递减 live_high");
        // 重复 cancel 不得二次递减
        assert!(sched.cancel(id1));
        assert_eq!(sched.stats().pending_high, 1);

        c2.store(true, Ordering::Release);
        {
            let mut open = gate.0.lock();
            *open = true;
            gate.1.notify_all();
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while sched.has_foreground_work() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(sched.stats().pending_high, 0);
        assert!(!sched.has_foreground_work());
        sched.shutdown();
    }

    #[test]
    fn evicted_job_callback_runs_off_submitter_thread_without_reentrant_deadlock() {
        let sched = ThumbScheduler::new(2);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let entered = Arc::new(AtomicUsize::new(0));
        for _ in 0..2 {
            let g = Arc::clone(&gate);
            let e = Arc::clone(&entered);
            sched.submit(ThumbPriority::High, move |_, _| {
                e.fetch_add(1, Ordering::Release);
                let mut open = g.0.lock();
                while !*open {
                    g.1.wait(&mut open);
                }
            });
        }
        let enter_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while entered.load(Ordering::Acquire) < 2 && std::time::Instant::now() < enter_deadline {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(entered.load(Ordering::Acquire), 2);

        // 模拟调用方（如 Qt/ThumbEngine）持有外部互斥锁期间提交超过 MAX_HIGH_QUEUE 的任务；
        // 被淘汰任务的回调同样获取该外部锁，若在提交线程同步触发则会立刻自锁死锁。
        let caller_mu = Arc::new(Mutex::new(()));
        let evicted_hits = Arc::new(AtomicUsize::new(0));
        let normal_hits = Arc::new(AtomicUsize::new(0));
        let submitter_tid = std::thread::current().id();
        let ran_on_submitter = Arc::new(AtomicBool::new(false));
        let total = MAX_HIGH_QUEUE + 8;
        {
            let _caller_guard = caller_mu.lock();
            for _ in 0..total {
                let mu = Arc::clone(&caller_mu);
                let ev = Arc::clone(&evicted_hits);
                let norm = Arc::clone(&normal_hits);
                let on_sub = Arc::clone(&ran_on_submitter);
                sched.submit(ThumbPriority::High, move |_, cancel| {
                    if std::thread::current().id() == submitter_tid {
                        on_sub.store(true, Ordering::SeqCst);
                    }
                    let _g = mu.lock();
                    if cancel.load(Ordering::Relaxed) {
                        ev.fetch_add(1, Ordering::SeqCst);
                    } else {
                        norm.fetch_add(1, Ordering::SeqCst);
                    }
                });
            }
        }
        assert!(
            !ran_on_submitter.load(Ordering::SeqCst),
            "超限淘汰回调绝不得在 submitter 线程上同步重入执行"
        );
        {
            let mut open = gate.0.lock();
            *open = true;
            gate.1.notify_all();
        }
        let done_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while evicted_hits.load(Ordering::SeqCst) + normal_hits.load(Ordering::SeqCst) < total
            && std::time::Instant::now() < done_deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(evicted_hits.load(Ordering::SeqCst), 8);
        assert_eq!(normal_hits.load(Ordering::SeqCst), MAX_HIGH_QUEUE);
        sched.shutdown();
    }
}
