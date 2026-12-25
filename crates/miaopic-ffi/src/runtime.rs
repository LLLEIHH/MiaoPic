//! 引擎生命周期句柄、Tokio 多线程运行时、导入取消注册表与多槽目录监听注册表。

use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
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

/// 全局引擎句柄注册表：用单调递增的非空对齐令牌替换裸指针 `Box::from_raw`，
/// 彻底根除并发调用 UAF、野指针解引用与重复 `miaopic_engine_destroy` Double-Free。
static ENGINE_TABLE: LazyLock<RwLock<HashMap<usize, Arc<MiaoEngineHandle>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
static NEXT_ENGINE_TOKEN: AtomicUsize = AtomicUsize::new(0x1000);

/// 供 C++ 持有的不透明引擎句柄，内部管理 Tokio 运行时、取消令牌与多槽监听器。
pub struct MiaoEngineHandle {
    runtime: Mutex<Option<Runtime>>,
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
            .worker_threads(2)
            .max_blocking_threads(32)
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
            runtime: Mutex::new(Some(runtime)),
            shutting_down: Arc::new(AtomicBool::new(false)),
            shutdown_notify: Arc::new(Notify::new()),
            import_tasks: Arc::new(TaskRegistry::new()),
            watchers: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// 注册句柄到进程级代际句柄表并返回不透明 C 指针令牌（零 C ABI 破坏）。
    pub fn register(self) -> *mut MiaoEngineHandle {
        let token = NEXT_ENGINE_TOKEN.fetch_add(8, Ordering::Relaxed);
        let arc = Arc::new(self);
        let mut table = ENGINE_TABLE.write().unwrap_or_else(|p| p.into_inner());
        table.insert(token, arc);
        token as *mut MiaoEngineHandle
    }

    /// 线程安全查找并克隆 `Arc<MiaoEngineHandle>`；空指针、已销毁或伪造句柄均返回结构化错误而非 UAF。
    pub fn lookup(raw: *const MiaoEngineHandle) -> Result<Arc<MiaoEngineHandle>, MiaoFfiResult> {
        if raw.is_null() {
            return Err(MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                "engine handle 不能为空",
            ));
        }
        let token = raw as usize;
        let table = ENGINE_TABLE.read().unwrap_or_else(|p| p.into_inner());
        table.get(&token).cloned().ok_or_else(|| {
            MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                "engine handle 无效或已销毁",
            )
        })
    }

    /// 从句柄表原子移除并关闭引擎（幂等：重复销毁安全空操作，杜绝 Double-Free）。
    pub fn destroy_raw(raw: *mut MiaoEngineHandle) {
        if raw.is_null() {
            return;
        }
        let token = raw as usize;
        let removed = {
            let mut table = ENGINE_TABLE.write().unwrap_or_else(|p| p.into_inner());
            table.remove(&token)
        };
        if let Some(arc) = removed {
            arc.shutdown();
        }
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

        let guard = self.runtime.lock().unwrap_or_else(|p| p.into_inner());
        let Some(rt) = guard.as_ref() else {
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

        let guard = self.runtime.lock().unwrap_or_else(|p| p.into_inner());
        let Some(rt) = guard.as_ref() else {
            return Err(MiaoFfiResult::err(
                MiaoFfiErrorCode::Cancelled,
                "引擎运行时已销毁",
            ));
        };

        rt.spawn_blocking(task);
        Ok(())
    }

    /// 优雅关闭运行时（幂等）：先取消全部导入与插件任务、停止监听器、广播取消通知，再在超时内等待工作线程退出。
    pub fn shutdown(&self) {
        if self.shutting_down.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = self.import_tasks.cancel_all();
        crate::plugin_ops::cancel_all_plugin_actions();
        let _ = crate::ai_m2_ops::cancel_bg_task();
        let _ = miaopic_ai::stop_local_worker_now();
        crate::ai_mcp_ops::shutdown_mcp_server();
        self.shutdown_notify.notify_waiters();
        self.stop_all_watchers();
        let rt = self.runtime.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(rt) = rt {
            rt.shutdown_timeout(Duration::from_secs(3));
        }
        miaopic_core::media::gs_pipe::shutdown_gs_pool();
    }
}

impl Drop for MiaoEngineHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}
