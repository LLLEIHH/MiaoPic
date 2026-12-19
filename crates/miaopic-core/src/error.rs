//! 统一错误类型与 NAPI 错误映射。
//!
//! 契约要求：任何 Rust 导出函数都不得把原生 panic / 堆栈抛给渲染进程，
//! 必须映射为带 `code` 前缀的 `napi::Error`，由主进程转换成 `IpcResult`。

use thiserror::Error;

/// MiaoPic 统一错误码 —— 与 `@miaopic/shared-types` 的 `MiaoErrorCode` 逐一对应。
pub const ERR_UNKNOWN: &str = "ERR_UNKNOWN";
pub const ERR_INVALID_ARGS: &str = "ERR_INVALID_ARGS";
pub const ERR_DB_LOCKED: &str = "ERR_DB_LOCKED";
pub const ERR_DB_MIGRATION: &str = "ERR_DB_MIGRATION";
pub const ERR_VOLUME_OFFLINE: &str = "ERR_VOLUME_OFFLINE";
pub const ERR_ASSET_NOT_FOUND: &str = "ERR_ASSET_NOT_FOUND";
pub const ERR_UNSUPPORTED_FORMAT: &str = "ERR_UNSUPPORTED_FORMAT";
pub const ERR_DECODE_FAILED: &str = "ERR_DECODE_FAILED";
pub const ERR_QUERY_SYNTAX: &str = "ERR_QUERY_SYNTAX";
pub const ERR_IO_PERMISSION: &str = "ERR_IO_PERMISSION";
pub const ERR_CANCELLED: &str = "ERR_CANCELLED";
pub const ERR_PLUGIN_TIMEOUT: &str = "ERR_PLUGIN_TIMEOUT";
pub const ERR_PLUGIN_DENIED: &str = "ERR_PLUGIN_DENIED";

/// 引擎内部错误。每个变体都必须能映射到一个稳定的错误码。
#[derive(Debug, Error)]
pub enum MiaoError {
    #[error("参数非法: {0}")]
    InvalidArgs(String),

    #[error("数据库被占用: {0}")]
    DbLocked(String),

    #[error("数据库迁移失败: {0}")]
    DbMigration(String),

    #[error("磁盘卷离线: {0}")]
    VolumeOffline(String),

    #[error("素材不存在: {0}")]
    AssetNotFound(String),

    #[error("不支持的格式: {0}")]
    UnsupportedFormat(String),

    #[error("解码失败: {0}")]
    DecodeFailed(String),

    #[error("查询语法错误: {0}")]
    QuerySyntax(String),

    #[error("IO 权限不足: {0}")]
    IoPermission(String),

    #[error("任务已取消: {0}")]
    Cancelled(String),

    #[error("插件调用超时: {0}")]
    PluginTimeout(String),

    #[error("插件缺少权限声明: {0}")]
    PluginDenied(String),

    #[error("未知错误: {0}")]
    Unknown(String),
}

impl MiaoError {
    /// 稳定的错误码字符串，前端据此做分支处理。
    pub fn code(&self) -> &'static str {
        match self {
            MiaoError::InvalidArgs(_) => ERR_INVALID_ARGS,
            MiaoError::DbLocked(_) => ERR_DB_LOCKED,
            MiaoError::DbMigration(_) => ERR_DB_MIGRATION,
            MiaoError::VolumeOffline(_) => ERR_VOLUME_OFFLINE,
            MiaoError::AssetNotFound(_) => ERR_ASSET_NOT_FOUND,
            MiaoError::UnsupportedFormat(_) => ERR_UNSUPPORTED_FORMAT,
            MiaoError::DecodeFailed(_) => ERR_DECODE_FAILED,
            MiaoError::QuerySyntax(_) => ERR_QUERY_SYNTAX,
            MiaoError::IoPermission(_) => ERR_IO_PERMISSION,
            MiaoError::Cancelled(_) => ERR_CANCELLED,
            MiaoError::PluginTimeout(_) => ERR_PLUGIN_TIMEOUT,
            MiaoError::PluginDenied(_) => ERR_PLUGIN_DENIED,
            MiaoError::Unknown(_) => ERR_UNKNOWN,
        }
    }
}

impl From<std::io::Error> for MiaoError {
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind;
        match e.kind() {
            ErrorKind::PermissionDenied => MiaoError::IoPermission(e.to_string()),
            ErrorKind::NotFound => MiaoError::AssetNotFound(e.to_string()),
            _ => MiaoError::Unknown(e.to_string()),
        }
    }
}

impl From<rusqlite::Error> for MiaoError {
    fn from(e: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode as SqlCode;
        match &e {
            rusqlite::Error::QueryReturnedNoRows => MiaoError::AssetNotFound(e.to_string()),
            rusqlite::Error::SqliteFailure(f, _) => match f.code {
                SqlCode::DatabaseBusy | SqlCode::DatabaseLocked => MiaoError::DbLocked(e.to_string()),
                SqlCode::CannotOpen | SqlCode::PermissionDenied | SqlCode::ReadOnly => {
                    MiaoError::IoPermission(e.to_string())
                }
                _ => MiaoError::Unknown(e.to_string()),
            },
            _ => MiaoError::Unknown(e.to_string()),
        }
    }
}

pub type MiaoResult<T> = Result<T, MiaoError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_are_stable_and_distinct() {
        let cases: Vec<(MiaoError, &str)> = vec![
            (MiaoError::InvalidArgs("x".into()), ERR_INVALID_ARGS),
            (MiaoError::DbLocked("x".into()), ERR_DB_LOCKED),
            (MiaoError::DbMigration("x".into()), ERR_DB_MIGRATION),
            (MiaoError::VolumeOffline("x".into()), ERR_VOLUME_OFFLINE),
            (MiaoError::AssetNotFound("x".into()), ERR_ASSET_NOT_FOUND),
            (MiaoError::UnsupportedFormat("x".into()), ERR_UNSUPPORTED_FORMAT),
            (MiaoError::DecodeFailed("x".into()), ERR_DECODE_FAILED),
            (MiaoError::QuerySyntax("x".into()), ERR_QUERY_SYNTAX),
            (MiaoError::IoPermission("x".into()), ERR_IO_PERMISSION),
            (MiaoError::Cancelled("x".into()), ERR_CANCELLED),
            (MiaoError::PluginTimeout("x".into()), ERR_PLUGIN_TIMEOUT),
            (MiaoError::PluginDenied("x".into()), ERR_PLUGIN_DENIED),
            (MiaoError::Unknown("x".into()), ERR_UNKNOWN),
        ];
        for (err, expected) in cases {
            assert_eq!(err.code(), expected, "错误码映射不一致: {err:?}");
            assert!(expected.starts_with("ERR_"), "错误码必须以 ERR_ 开头: {expected}");
        }
    }

    #[test]
    fn io_errors_map_to_permission_and_not_found() {
        let perm = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "no");
        assert_eq!(MiaoError::from(perm).code(), ERR_IO_PERMISSION);

        let nf = std::io::Error::new(std::io::ErrorKind::NotFound, "missing");
        assert_eq!(MiaoError::from(nf).code(), ERR_ASSET_NOT_FOUND);

        let other = std::io::Error::other("boom");
        assert_eq!(MiaoError::from(other).code(), ERR_UNKNOWN);
    }
}
