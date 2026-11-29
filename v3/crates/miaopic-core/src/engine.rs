//! 引擎健康检查（Step 0.1）。
//!
//! 本模块的唯一职责是证明跨层异步链路真的通了：
//! Rust `#[napi]` async fn -> tokio 后台调度 -> JS `Promise` 兑现。
//! 刻意引入真实等待，使"未阻塞主线程"可被前端观测（而非宣称）。

use std::time::{Duration, Instant};

use crate::error::{MiaoError, MiaoResult};

/// 引擎健康检查结果。
#[derive(Debug, Clone)]
pub struct EnginePingResult {
    pub engine: String,
    pub version: String,
    pub waited_ms: f64,
    pub runtime: String,
    pub pid: i64,
    pub echo: String,
}

/// 允许的最长等待时间。
const MAX_PING_WAIT_MS: u32 = 10_000;

/// 引擎标识。
pub const ENGINE_NAME: &str = "miaopic-core";

/// 异步心跳入口（纯 Rust）。
pub async fn ping_engine(message: String, wait_ms: Option<u32>) -> MiaoResult<EnginePingResult> {
    ping_engine_impl(message, wait_ms).await
}

/// 纯 Rust 实现，便于单元测试绕过 NAPI 边界。
pub async fn ping_engine_impl(message: String, wait_ms: Option<u32>) -> MiaoResult<EnginePingResult> {
    let wait = wait_ms.unwrap_or(0);

    if wait > MAX_PING_WAIT_MS {
        return Err(MiaoError::InvalidArgs(format!(
            "waitMs 最大 {MAX_PING_WAIT_MS}，实际收到 {wait}"
        )));
    }

    let started = Instant::now();
    if wait > 0 {
        tokio::time::sleep(Duration::from_millis(u64::from(wait))).await;
    }
    let waited_ms = started.elapsed().as_secs_f64() * 1000.0;

    Ok(EnginePingResult {
        engine: ENGINE_NAME.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        waited_ms,
        runtime: tokio_runtime_label(),
        pid: std::process::id() as i64,
        echo: message,
    })
}

/// 描述当前执行线程，用于在前端证明代码确实跑在 tokio worker 上。
fn tokio_runtime_label() -> String {
    match tokio::runtime::Handle::try_current() {
        Ok(_) => "tokio".to_string(),
        Err(_) => "sync".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ping_returns_engine_identity_and_echo() {
        let r = ping_engine_impl("hello".to_string(), Some(0))
            .await
            .expect("ping 不应失败");
        assert_eq!(r.engine, ENGINE_NAME);
        assert_eq!(r.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(r.echo, "hello");
        assert!(r.pid > 0);
        assert_eq!(r.runtime, "tokio");
    }

    #[tokio::test]
    async fn ping_actually_awaits_requested_duration() {
        let r = ping_engine_impl("slow".to_string(), Some(60))
            .await
            .expect("ping 不应失败");
        assert!(
            r.waited_ms >= 55.0,
            "实测等待 {}ms，应至少 55ms",
            r.waited_ms
        );
    }

    #[tokio::test]
    async fn ping_rejects_excessive_wait() {
        let err = ping_engine_impl("x".to_string(), Some(MAX_PING_WAIT_MS + 1))
            .await
            .expect_err("超限应报错");
        assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);
    }
}
