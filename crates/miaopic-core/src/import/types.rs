//! 导入模块的类型定义与进度通道契约。
//!
//! 从 `run.rs` 拆出（红线 8：单文件 ≤ 400 行）。
//!
//! 这些类型是**跨层契约**（Rust → NAPI → 主进程 → Vue）：
//! - [`ImportMode`] / [`DuplicatePolicy`] 是用户可选的策略
//! - [`ImportStatus`] 的字符串值与前端 `ImportStatus` 联合类型逐字一致
//! - [`ImportProgress`] 的字段名与前端 `ImportProgress` 一一对应
//!
//! 放在独立文件里，是因为它们是「被多处引用且不应随意改动」的东西，
//! 混在实现文件里容易被顺手改掉。

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::error::{MiaoError, MiaoResult};

/// 存储模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    /// 托管库：文件被复制进库目录
    Managed,
    /// 本地索引：只登记原路径，不移动也不复制文件
    Indexed,
}

impl ImportMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ImportMode::Managed => "managed",
            ImportMode::Indexed => "indexed",
        }
    }

    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s {
            "managed" => Ok(ImportMode::Managed),
            "indexed" => Ok(ImportMode::Indexed),
            other => Err(MiaoError::InvalidArgs(format!(
                "未知导入模式 {other:?}，只允许 managed / indexed"
            ))),
        }
    }
}

/// 重复内容的处理策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplicatePolicy {
    /// 库里已有同样哈希的素材 → 跳过
    Skip,
    /// 库里有也照常写入（同一张图可以再挂到别的文件夹）
    Keep,
}

impl DuplicatePolicy {
    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s {
            "skip" => Ok(DuplicatePolicy::Skip),
            "keep" => Ok(DuplicatePolicy::Keep),
            other => Err(MiaoError::InvalidArgs(format!(
                "未知去重策略 {other:?}，只允许 skip / keep"
            ))),
        }
    }
}

/// 任务状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportStatus {
    Running,
    Completed,
    Cancelled,
    Failed,
}

impl ImportStatus {
    /// 与前端 `ImportStatus` 联合类型逐字一致（不能改成 camelCase）。
    pub fn as_str(self) -> &'static str {
        match self {
            ImportStatus::Running => "running",
            ImportStatus::Completed => "completed",
            ImportStatus::Cancelled => "cancelled",
            ImportStatus::Failed => "failed",
        }
    }
}

/// 导入进度快照（对齐前端 `ImportProgress`）。
#[derive(Debug, Clone, PartialEq)]
pub struct ImportProgress {
    pub task_id: String,
    pub total: usize,
    pub done: usize,
    pub failed: usize,
    pub duplicates: usize,
    pub current_file: String,
    pub status: ImportStatus,
    pub errors: Vec<String>,
}

/// 进度接收器。
///
/// 用 trait 而不是直接依赖 `ThreadsafeFunction`，让本模块可以在
/// 纯 Rust 单测里被验证（TSFN 需要活的 V8 环境）。
pub trait ProgressSink: Send + Sync {
    fn emit(&self, progress: &ImportProgress);
}

/// 什么都不做的接收器（单测与「静默导入」用）。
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

/// 导入任务的取消令牌。
///
/// 与任务表的语义：`start_import` 时插入，任务结束（含取消）时移除。
/// 用 `Arc<AtomicBool>` 而非 `Arc<Mutex<bool>>` —— 检查点每文件一次，
/// 原子读比取锁便宜一个数量级。
pub type CancelToken = Arc<AtomicBool>;

/// 导入结果汇总。
#[derive(Debug, Clone, PartialEq)]
pub struct ImportOutcome {
    /// 计划里的文件总数
    pub total: usize,
    /// 成功写入的素材数
    pub created: usize,
    /// 失败数
    pub failed: usize,
    /// 因重复而跳过的数量
    pub duplicates: usize,
    /// 是否被取消（未跑完）
    pub cancelled: bool,
    /// 耗时（毫秒）
    pub elapsed_ms: u128,
    /// 新写入的素材 ID（最多前 200 条）
    pub asset_ids: Vec<String>,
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
            errors: Vec::new(),
        }
    }

    /// 已处理条数（成功 + 失败 + 跳过重复）。
    pub fn done(&self) -> usize {
        self.created + self.failed + self.duplicates
    }

    /// 任务结束时的状态。
    pub fn status(&self) -> ImportStatus {
        if self.cancelled {
            ImportStatus::Cancelled
        } else if self.done() >= self.total {
            ImportStatus::Completed
        } else {
            // 没取消也没跑完 —— 只可能是外部错误提前退出，按失败算
            ImportStatus::Failed
        }
    }
}
