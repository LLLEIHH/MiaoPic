//! Sidecar 进程隔离插件宿主（stdio NDJSON JSON-RPC 2.0 + 超时熔断 + Job Object 崩溃隔离）。

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use serde_json::Value;

use crate::error::{MiaoError, MiaoResult};

use super::job_object::ProcessIsolationGuard;
use super::manifest::DiscoveredPlugin;
use super::protocol::{ActionRunParams, ActionRunResult, InboundRpcMessage, RpcRequest};
use super::rpc_dispatch::{dispatch_host_rpc, HostRpcContext};

/// 默认单次插件动作超时上限（秒）。
pub const DEFAULT_ACTION_TIMEOUT_SECS: u64 = 15;
/// 单行 JSON-RPC 帧上限（8 MB），防止畸形插件耗尽宿主内存。
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

/// 插件动作调用配置。
#[derive(Debug, Clone)]
pub struct PluginRunOptions {
    pub timeout: Duration,
    pub read_only: bool,
    pub extra_options: Value,
}

impl Default for PluginRunOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(DEFAULT_ACTION_TIMEOUT_SECS),
            read_only: false,
            extra_options: Value::Null,
        }
    }
}

enum PipeEvent {
    Line(String),
    Eof,
    IoErr(String),
}

/// 在独立隔离 Sidecar 子进程中执行一次插件动作（同步阻塞，须在后台线程或 Tokio blocking 池调用）。
///
/// 安全防线：
/// 1. 进程创建即挂载 [`ProcessIsolationGuard`]（`KillOnDrop` + Windows Job Object）；
/// 2. Windows 启用 `CREATE_NO_WINDOW` 禁止弹出控制台闪窗；
/// 3. 子进程绝不接收 `db_path`，所有读写必须经宿主权限校验的 JSON-RPC 回调；
/// 4. 全程强制超时熔断，超时立即强杀整个子进程树并回收句柄；
/// 5. 子进程崩溃、返回非法 JSON 或提前关闭管道均安全捕获，绝不影响宿主。
pub fn run_plugin_action(
    plugin: &DiscoveredPlugin,
    action_id: &str,
    asset_ids: &[String],
    db_path: Option<&Path>,
    opts: &PluginRunOptions,
) -> MiaoResult<ActionRunResult> {
    let exe_path = plugin.entry_exe.as_ref().ok_or_else(|| {
        MiaoError::InvalidArgs(format!(
            "插件 {} 未找到可执行 Sidecar 入口（manifest.main = {:?}）",
            plugin.manifest.id, plugin.manifest.main
        ))
    })?;

    let mut cmd = Command::new(exe_path);
    cmd.current_dir(&plugin.plugin_dir)
        .arg("--plugin")
        .arg(&plugin.manifest.id)
        .env("MIAOPIC_PLUGIN_ID", &plugin.manifest.id)
        .env("MIAOPIC_PLUGIN_DIR", &plugin.plugin_dir)
        .env("MIAOPIC_PLUGIN_API_VERSION", &plugin.manifest.api_version)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

    let mut child = cmd.spawn().map_err(|e| {
        MiaoError::Unknown(format!(
            "启动插件 {} Sidecar 进程失败 ({}): {e}",
            plugin.manifest.id,
            exe_path.display()
        ))
    })?;

    let mut child_stdin = child
        .stdin
        .take()
        .ok_or_else(|| MiaoError::Unknown("无法打开 Sidecar stdin 管道".into()))?;
    let child_stdout = child
        .stdout
        .take()
        .ok_or_else(|| MiaoError::Unknown("无法打开 Sidecar stdout 管道".into()))?;
    let child_stderr = child.stderr.take();

    let (guard, shared_child) = ProcessIsolationGuard::new(child);

    // 并发排空 stderr，避免子进程日志写满管道引发死锁
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(mut err_pipe) = child_stderr {
            let mut limited = err_pipe.by_ref().take(64 * 1024);
            let _ = limited.read_to_string(&mut buf);
        }
        buf
    });

    // 独立读取线程逐行投递 stdout，主循环使用 recv_timeout 精准实现超时熔断
    let (tx, rx) = mpsc::channel::<PipeEvent>();
    let _stdout_handle = std::thread::spawn(move || {
        let mut reader = BufReader::new(child_stdout);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => {
                    let _ = tx.send(PipeEvent::Eof);
                    break;
                }
                Ok(n) if n > MAX_LINE_BYTES => {
                    let _ = tx.send(PipeEvent::IoErr(format!(
                        "插件输出单行超过上限 ({MAX_LINE_BYTES} 字节)"
                    )));
                    break;
                }
                Ok(_) => {
                    let trimmed = line.trim().to_string();
                    if !trimmed.is_empty() && tx.send(PipeEvent::Line(trimmed)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.send(PipeEvent::IoErr(e.to_string()));
                    break;
                }
            }
        }
    });

    // 1. 发送初始动作调用请求（id = 1）
    const ROOT_REQ_ID: u64 = 1;
    let params = ActionRunParams {
        plugin_id: plugin.manifest.id.clone(),
        action_id: action_id.to_string(),
        asset_ids: asset_ids.to_vec(),
        options: opts.extra_options.clone(),
    };
    let req = RpcRequest::new(
        ROOT_REQ_ID,
        "action.run",
        serde_json::to_value(params).map_err(|e| MiaoError::Unknown(e.to_string()))?,
    );
    write_ndjson_line(&mut child_stdin, &req)?;

    let rpc_ctx = HostRpcContext {
        manifest: &plugin.manifest,
        plugin_dir: &plugin.plugin_dir,
        db_path,
        read_only: opts.read_only,
    };

    let deadline = Instant::now() + opts.timeout.max(Duration::from_millis(50));
    let mut final_result: Option<ActionRunResult> = None;

    // 2. 双向 JSON-RPC 消息泵：处理插件回调请求，直至收到 id = 1 最终响应或触发超时/异常
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            guard.terminate_now();
            return Err(MiaoError::Unknown(format!(
                "插件 {} 执行动作 {} 超时熔断（>{}ms），已强杀隔离进程树",
                plugin.manifest.id,
                action_id,
                opts.timeout.as_millis()
            )));
        };

        let ev = match rx.recv_timeout(remaining) {
            Ok(e) => e,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                guard.terminate_now();
                return Err(MiaoError::Unknown(format!(
                    "插件 {} 执行动作 {} 超时熔断（>{}ms），已强杀隔离进程树",
                    plugin.manifest.id,
                    action_id,
                    opts.timeout.as_millis()
                )));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => PipeEvent::Eof,
        };

        match ev {
            PipeEvent::Line(raw_line) => {
                let msg: InboundRpcMessage = serde_json::from_str(&raw_line).map_err(|e| {
                    guard.terminate_now();
                    MiaoError::Unknown(format!(
                        "插件 {} 返回非法 JSON-RPC 帧: {e}",
                        plugin.manifest.id
                    ))
                })?;

                match msg {
                    InboundRpcMessage::Request(host_req) => {
                        let resp = dispatch_host_rpc(&rpc_ctx, &host_req);
                        write_ndjson_line(&mut child_stdin, &resp)?;
                    }
                    InboundRpcMessage::Response(resp) if resp.id == ROOT_REQ_ID => {
                        if let Some(err) = resp.error {
                            guard.terminate_now();
                            return Err(MiaoError::Unknown(format!(
                                "插件 {} 返回错误 ({}): {}",
                                plugin.manifest.id, err.code, err.message
                            )));
                        }
                        let val = resp.result.unwrap_or(Value::Null);
                        let parsed: ActionRunResult = serde_json::from_value(val).map_err(|e| {
                            MiaoError::Unknown(format!(
                                "插件 {} 返回结果格式异常: {e}",
                                plugin.manifest.id
                            ))
                        })?;
                        final_result = Some(parsed);
                        break;
                    }
                    InboundRpcMessage::Response(_) => {
                        // 忽略非匹配 id 的冗余响应
                    }
                }
            }
            PipeEvent::IoErr(msg) => {
                guard.terminate_now();
                return Err(MiaoError::Unknown(format!(
                    "插件 {} 通信管道异常: {msg}",
                    plugin.manifest.id
                )));
            }
            PipeEvent::Eof => break,
        }
    }

    // 3. 优雅关闭 stdin，等待短暂退出，超时仍由 ProcessIsolationGuard 强杀兜底
    drop(child_stdin);
    let exit_status = wait_short_exit(&shared_child, Duration::from_millis(300));
    guard.terminate_now();
    let stderr_text = stderr_handle.join().unwrap_or_default();

    if let Some(res) = final_result {
        return Ok(res);
    }

    let detail = stderr_text.trim();
    let code_desc = exit_status
        .map(|s| format!("exit={s}"))
        .unwrap_or_else(|| "异常退出".to_string());
    if detail.is_empty() {
        Err(MiaoError::Unknown(format!(
            "插件 {} Sidecar 进程崩溃（{code_desc}），已由隔离沙箱安全拦截",
            plugin.manifest.id
        )))
    } else {
        Err(MiaoError::Unknown(format!(
            "插件 {} Sidecar 进程崩溃（{code_desc}）：{detail}",
            plugin.manifest.id
        )))
    }
}

fn write_ndjson_line<T: serde::Serialize>(stdin: &mut impl Write, payload: &T) -> MiaoResult<()> {
    let mut line = serde_json::to_string(payload)
        .map_err(|e| MiaoError::Unknown(format!("序列化 JSON-RPC 帧失败: {e}")))?;
    line.push('\n');
    stdin
        .write_all(line.as_bytes())
        .and_then(|_| stdin.flush())
        .map_err(|e| MiaoError::Unknown(format!("写入 Sidecar stdin 失败: {e}")))
}

fn wait_short_exit(
    shared_child: &parking_lot::Mutex<Option<std::process::Child>>,
    budget: Duration,
) -> Option<std::process::ExitStatus> {
    let end = Instant::now() + budget;
    loop {
        {
            let mut lock = shared_child.lock();
            let child = lock.as_mut()?;
            if let Ok(Some(st)) = child.try_wait() {
                let _ = lock.take();
                return Some(st);
            }
        }
        if Instant::now() >= end {
            return None;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}
