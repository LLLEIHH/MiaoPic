//! 导入模块跨层契约类型（模式 / 去重策略 / 进度快照 / 取消令牌）。

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::error::{MiaoError, MiaoResult};

/// 存储模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    Managed,
    Indexed,
}

impl ImportMode {
    pub fn as_str(self) -> &'static str {
        match self { Self::Managed => "managed", Self::Indexed => "indexed" }
    }

    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s {
            "managed" => Ok(Self::Managed),
            "indexed" => Ok(Self::Indexed),
            other => Err(MiaoError::InvalidArgs(format!("未知导入模式 {other:?}，只允许 managed / indexed"))),
        }
    }
}

/// 重复内容的处理策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplicatePolicy {
    Skip,
    Keep,
}

impl DuplicatePolicy {
    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s {
            "skip" => Ok(Self::Skip),
            "keep" => Ok(Self::Keep),
            other => Err(MiaoError::InvalidArgs(format!("未知去重策略 {other:?}，只允许 skip / keep"))),
        }
    }
}

/// 任务状态（字符串值与前端 `ImportStatus` 逐字一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportStatus {
    Running,
    Completed,
    Cancelled,
    Failed,
}

impl ImportStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }
}

/// 导入进度快照（对齐前端 `ImportProgress`）。
#[derive(Debug, Clone, PartialEq)]
pub struct ImportProgress {
    pub task_id: String,
    pub total: usize,
    pub done: usize,
    pub created: usize,
    pub failed: usize,
    pub duplicates: usize,
    pub folders_ready: bool,
    pub current_file: String,
    pub status: ImportStatus,
    pub errors: Vec<String>,
}

/// 进度接收器。
pub trait ProgressSink: Send + Sync {
    fn emit(&self, progress: &ImportProgress);
}

/// 空接收器（单测与静默导入用）。
pub struct NoopSink;

impl ProgressSink for NoopSink {
    fn emit(&self, _progress: &ImportProgress) {}
}

/// 单条失败原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportError {
    pub file_name: String,
    pub reason: String,
}

/// 导入任务的取消令牌（无锁原子读）。
pub type CancelToken = Arc<AtomicBool>;

/// 导入结果汇总。
#[derive(Debug, Clone, PartialEq)]
pub struct ImportOutcome {
    pub total: usize,
    pub created: usize,
    pub failed: usize,
    pub duplicates: usize,
    pub cancelled: bool,
    pub elapsed_ms: u128,
    pub asset_ids: Vec<String>,
    pub resolved_asset_ids: Vec<String>,
    pub errors: Vec<ImportError>,
}

impl ImportOutcome {
    pub(crate) fn empty(total: usize) -> Self {
        Self {
            total,
            created: 0,
            failed: 0,
            duplicates: 0,
            cancelled: false,
            elapsed_ms: 0,
            asset_ids: Vec::new(),
            resolved_asset_ids: Vec::new(),
            errors: Vec::new(),
        }
    }

    pub fn done(&self) -> usize {
        self.created + self.failed + self.duplicates
    }

    pub fn status(&self) -> ImportStatus {
        if self.cancelled {
            ImportStatus::Cancelled
        } else if self.done() >= self.total {
            ImportStatus::Completed
        } else {
            ImportStatus::Failed
        }
    }
}
