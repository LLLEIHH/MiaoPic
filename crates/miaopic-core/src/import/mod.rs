//! 通用导入模块门面（托管复制 / 索引直引双模式、两阶段并行流水线、进度节流与取消）。

pub(crate) mod bundle;
pub mod clipboard;
pub mod copy;
pub mod plan;
pub mod run;
pub mod types;

pub use clipboard::{import_clipboard_bytes, ClipboardImportOutcome};
pub use copy::{managed_path, sanitize_ext, IMAGES_DIR};
pub use plan::{plan_import, ImportMode, ImportPlan, PlannedFile, MAX_FILES_PER_PLAN};
pub use run::{
    ensure_images_dir, rel_path_of, run_import, run_import_fast, run_import_fast_pooled,
    run_import_pooled, ImportOptions,
};
pub use types::{
    CancelToken, DuplicatePolicy, ImportError, ImportOutcome, ImportProgress, ImportStatus, NoopSink,
    ProgressSink,
};

/// 任务 ID 到取消令牌的会话级注册表。
#[derive(Default)]
pub struct TaskRegistry {
    inner: parking_lot::Mutex<std::collections::HashMap<String, CancelToken>>,
}

impl TaskRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self) -> (String, CancelToken) {
        let task_id = crate::db::ids::new_id();
        let token: CancelToken = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.inner.lock().insert(task_id.clone(), token.clone());
        (task_id, token)
    }

    pub fn cancel(&self, task_id: &str) -> bool {
        if let Some(token) = self.inner.lock().get(task_id) {
            token.store(true, std::sync::atomic::Ordering::Relaxed);
            return true;
        }
        false
    }

    pub fn cancel_all(&self) -> usize {
        let guard = self.inner.lock();
        for token in guard.values() {
            token.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        guard.len()
    }

    pub fn finish(&self, task_id: &str) {
        self.inner.lock().remove(task_id);
    }

    pub fn running_count(&self) -> usize {
        self.inner.lock().len()
    }
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod registry_tests;
