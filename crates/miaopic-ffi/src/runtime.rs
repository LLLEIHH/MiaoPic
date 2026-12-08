//! 引擎生命周期句柄、Tokio 多线程运行时、导入取消注册表与多槽目录监听注册表。

use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use miaopic_core::import::TaskRegistry;
use miaopic_core::watcher::Watcher;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::Notify;

use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};

/// 后台异步事件推送回调（导入 100ms 节流进度、目录监听变更推送等）。
///
/// 回调在工作线程触发，Rust 在回调返回前保有 `event_type` 与 `payload_json` 内存，
/// C++ 侧必须当场拷贝字符串再通过 `Qt::QueuedConnection` 投递到 GUI 线程。
pub type MiaoFfiEventCallback = Option<
    extern "C" fn(event_type: *const c_char, payload_json: *const c_char, user_data: *mut c_void),
>;

/// 供 C++ 持有的不透明引擎句柄，内部管理 Tokio 运行时、取消令牌与多槽监听器。
pub struct MiaoEngineHandle {
    runtime: Option<Runtime>,
    shutting_down: Arc<AtomicBool>,
    shutdown_notify: Arc<Notify>,
    import_tasks: Arc<TaskRegistry>,
    watchers: Arc<Mutex<HashMap<String, Watcher>>>,
}

impl MiaoEngineHandle {
    /// 创建新的多线程 Tokio 引擎运行时。
    pub fn new() -> Result<Self, MiaoFfiResult> {
        let _ = miaopic_core::media::init_global_rayon_pool();
        let runtime = Builder::new_multi_thread()
            .worker_threads(4)
            .thread_name("miaopic-tokio")
            .enable_all()
            .build()
            .map_err(|e| {
                MiaoFfiResult::err(
                    MiaoFfiErrorCode::Unknown,
                    format!("初始化 Tokio 运行时失败: {e}"),
                )
            })?;

        Ok(Self {
            runtime: Some(runtime),
            shutting_down: Arc::new(AtomicBool::new(false)),
            shutdown_notify: Arc::new(Notify::new()),
            import_tasks: Arc::new(TaskRegistry::new()),
            watchers: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }

    pub fn shutting_down_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.shutting_down)
    }

    pub fn import_tasks(&self) -> Arc<TaskRegistry> {
        Arc::clone(&self.import_tasks)
    }

    pub fn watchers(&self) -> Arc<Mutex<HashMap<String, Watcher>>> {
        Arc::clone(&self.watchers)
    }

    /// 停止并 join 全部活跃目录监听器（切库与退出前必调）。
    pub fn stop_all_watchers(&self) -> usize {
        let drained: Vec<Watcher> = match self.watchers.lock() {
            Ok(mut map) => map.drain().map(|(_, w)| w).collect(),
            Err(poisoned) => poisoned.into_inner().drain().map(|(_, w)| w).collect(),
        };
        let count = drained.len();
        for w in drained {
            w.stop();
        }
        count
    }

    /// 向后台线程池派发可随引擎销毁立即取消的异步任务。
    pub fn spawn_cancellable<F, Fut>(&self, make_task: F) -> Result<(), MiaoFfiResult>
    where
        F: FnOnce(Arc<AtomicBool>, Arc<Notify>) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        if self.is_shutting_down() {
            return Err(MiaoFfiResult::err(
                MiaoFfiErrorCode::Cancelled,
                "引擎正在关闭，拒绝新异步任务",
            ));
        }

        let Some(rt) = self.runtime.as_ref() else {
            return Err(MiaoFfiResult::err(
                MiaoFfiErrorCode::Cancelled,
                "引擎运行时已销毁",
            ));
        };

        let shutting_down = Arc::clone(&self.shutting_down);
        let notify = Arc::clone(&self.shutdown_notify);
        rt.spawn(make_task(shutting_down, notify));
        Ok(())
    }

    /// 向 Tokio 阻塞池派发同步 IO / SQLite 任务（绝不阻塞 Qt GUI 主线程）。
    pub fn spawn_blocking_task<F>(&self, task: F) -> Result<(), MiaoFfiResult>
    where
        F: FnOnce() + Send + 'static,
    {
        if self.is_shutting_down() {
            return Err(MiaoFfiResult::err(
                MiaoFfiErrorCode::Cancelled,
                "引擎正在关闭，拒绝新后台任务",
            ));
        }

        let Some(rt) = self.runtime.as_ref() else {
            return Err(MiaoFfiResult::err(
                MiaoFfiErrorCode::Cancelled,
                "引擎运行时已销毁",
            ));
        };

        rt.spawn_blocking(task);
        Ok(())
    }

    /// 优雅关闭运行时：先取消全部导入任务、停止监听器、广播取消通知，再在超时内等待工作线程退出。
    pub fn shutdown(&mut self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        let _ = self.import_tasks.cancel_all();
        self.shutdown_notify.notify_waiters();
        self.stop_all_watchers();
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_timeout(Duration::from_secs(3));
        }
    }
}

impl Drop for MiaoEngineHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}
