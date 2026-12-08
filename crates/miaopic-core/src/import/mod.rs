//! 通用导入模块的对外门面。
//!
//! ## 与 `eagle/` 的关系
//!
//! | 维度 | `eagle/` | `import/`（本模块） |
//! |---|---|---|
//! | 数据源 | Eagle 的 `.info/metadata.json` | 任意文件系统路径 |
//! | 尺寸来源 | Eagle 已算好的字段 | `Router::probe_metadata` 实读文件 |
//! | 主色调 | 复用 Eagle 的 | 不计算（Step 1.3 之后再补） |
//! | 进度 | 无 | `ThreadsafeFunction` 100ms 节流 |
//! | 取消 | 无 | `HashMap<TaskId, Arc<AtomicBool>>` |
//!
//! 两者共用同一套「批次写入 + 单条失败不中断」的策略，
//! 但**不共享代码** —— Eagle 的 JSON 字段与通用导入的 probe 结果差异太大，
//! 强行抽象只会产出一个到处是 `Option` 的四不像。
//!
//! ## 存储模式
//!
//! - `indexed`：原文件留在原处，`rel_path` 相对 `root_path`。适合「管理已有素材目录」
//! - `managed`：把文件复制进 `<root>/images/<h0:2>/`，`rel_path` 指向副本
//!
//! 两种模式都**不移动**原文件：`managed` 是复制，源目录保持完好。
//! 这样用户把一批图导进库之后，原始下载目录不会被掏空。
//!
//! ## 批次写入
//!
//! 每 200 条提交一次事务（对齐 AGENTS.md 四.2）。WAL 下单事务写入
//! 10 万条也能完成，但会长时间持有写锁，期间任何并发读都会被阻塞。
//! 分批让 UI 查询可以穿插进来。

pub mod clipboard;
pub mod copy;
pub mod plan;
pub mod run;
pub mod types;

pub use clipboard::{import_clipboard_bytes, ClipboardImportOutcome};
pub use copy::{managed_path, sanitize_ext, IMAGES_DIR};
pub use plan::{plan_import, ImportMode, ImportPlan, PlannedFile, MAX_FILES_PER_PLAN};
pub use run::{ensure_images_dir, rel_path_of, run_import, run_import_pooled, ImportOptions};
pub use types::{
    CancelToken, DuplicatePolicy, ImportError, ImportOutcome, ImportProgress, ImportStatus, NoopSink,
    ProgressSink,
};

/// 任务 ID 到取消令牌的注册表。
///
/// 放在这里而不是 `run.rs`，因为它的生命周期跨越「开始任务 → 任务结束」
/// 两个阶段，属于会话级状态而非单次执行。
#[derive(Default)]
pub struct TaskRegistry {
    inner: parking_lot::Mutex<std::collections::HashMap<String, CancelToken>>,
}

impl TaskRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册一个新任务，返回任务 ID 与令牌。
    pub fn register(&self) -> (String, CancelToken) {
        let task_id = crate::db::ids::new_id();
        let token: CancelToken = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.inner
            .lock()
            .insert(task_id.clone(), token.clone());
        (task_id, token)
    }

    /// 请求取消。返回是否找到了该任务（找不到说明已经结束或 ID 打错）。
    pub fn cancel(&self, task_id: &str) -> bool {
        match self.inner.lock().get(task_id) {
            Some(token) => {
                token.store(true, std::sync::atomic::Ordering::Relaxed);
                true
            }
            None => false,
        }
    }

    /// 取消全部运行中的导入任务（切库 / 应用退出收尾用）。
    pub fn cancel_all(&self) -> usize {
        let guard = self.inner.lock();
        for token in guard.values() {
            token.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        guard.len()
    }

    /// 任务结束时移除。必须调用，否则表会随导入次数无界增长。
    pub fn finish(&self, task_id: &str) {
        self.inner.lock().remove(task_id);
    }

    /// 当前运行中的任务数（诊断用）。
    pub fn running_count(&self) -> usize {
        self.inner.lock().len()
    }
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod registry_tests;
