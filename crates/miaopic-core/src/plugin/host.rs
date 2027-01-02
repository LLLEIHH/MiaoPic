//! Sidecar 进程隔离插件宿主（stdio NDJSON JSON-RPC 2.0 + 多运行时 + 取消/超时熔断 + Job Object 隔离）。

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use serde_json::Value;

use crate::db::{plugin_store, pool};
use crate::error::{MiaoError, MiaoResult};

use super::job_object::{JobLimits, ProcessIsolationGuard};
use super::manifest::{DiscoveredPlugin, PluginManifest};
use super::protocol::{
    parse_inbound_message, ActionRunParams, ActionRunResult, InboundRpcMessage, RpcRequest,
};
use super::rpc_dispatch::{dispatch_host_rpc, HostRpcContext, HOST_APP_VERSION};
use super::runtime::PluginRuntime;

/// 默认单次插件动作超时上限（秒）。
pub const DEFAULT_ACTION_TIMEOUT_SECS: u64 = 15;
/// 允许第三方插件配置的最大超时上限（秒）。
pub const MAX_ACTION_TIMEOUT_SECS: u64 = 120;
/// 允许官方内置长耗时工具插件（如整库迁移/转换）配置的最大超时上限（秒，1 小时）。
pub const MAX_OFFICIAL_ACTION_TIMEOUT_SECS: u64 = 3_600;
/// 单行 JSON-RPC 帧上限（8 MB），防止畸形插件耗尽宿主内存。
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
/// 取消轮询间隔（毫秒）。
const CANCEL_POLL_MS: u64 = 100;
/// 单条插件日志消息截断上限（字符数），防止恶意插件刷屏撑爆宿主日志。
const MAX_PLUGIN_LOG_CHARS: usize = 4096;

/// 插件进度回调类型：`(percent: Option<f64>, message: String)`。
pub type ProgressCallback = Arc<dyn Fn(Option<f64>, String) + Send + Sync>;
/// 插件日志回调类型：`(level: String, message: String)`。
pub type LogCallback = Arc<dyn Fn(String, String) + Send + Sync>;

/// 插件动作调用配置。
#[derive(Clone)]
pub struct PluginRunOptions {
    pub timeout: Duration,
    pub read_only: bool,
    pub placement: Option<String>,
    pub current_folder_id: Option<String>,
    pub data_dir: Option<PathBuf>,
    pub settings: Value,
    pub extra_options: Value,
    pub cancel_token: Option<Arc<AtomicBool>>,
    pub progress_cb: Option<ProgressCallback>,
    pub log_cb: Option<LogCallback>,
}

impl std::fmt::Debug for PluginRunOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginRunOptions")
            .field("timeout", &self.timeout)
            .field("read_only", &self.read_only)
            .field("placement", &self.placement)
            .field("current_folder_id", &self.current_folder_id)
            .field("data_dir", &self.data_dir)
            .finish()
    }
}

impl Default for PluginRunOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(DEFAULT_ACTION_TIMEOUT_SECS),
            read_only: false,
            placement: None,
            current_folder_id: None,
            data_dir: None,
            settings: Value::Null,
            extra_options: Value::Null,
            cancel_token: None,
            progress_cb: None,
            log_cb: None,
        }
    }
}

enum PipeEvent {
    Line(String),
    Eof,
    IoErr(String),
}

/// 看门狗守卫：独立线程监控取消与超时，打破 stdin 写阻塞并记录原子熔断原因；
/// 采用 `Condvar::wait_timeout` 替代 50ms 轮询睡眠，快速动作结束 `Drop` 时瞬时唤醒退出零延迟。
struct Watchdog {
    state: Arc<(Mutex<bool>, Condvar)>,
    timed_out: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    cancel_token: Option<Arc<AtomicBool>>,
    deadline: Instant,
    effective_timeout: Duration,
    plugin_id: String,
    action_id: String,
    handle: Option<JoinHandle<()>>,
}

impl Watchdog {
    fn spawn(
        guard: Arc<ProcessIsolationGuard>,
        cancel_token: Option<Arc<AtomicBool>>,
        effective_timeout: Duration,
        plugin_id: &str,
        action_id: &str,
    ) -> Self {
        let deadline = Instant::now() + effective_timeout;
        let state = Arc::new((Mutex::new(false), Condvar::new()));
        let timed_out = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::new(AtomicBool::new(false));
        let (st, to, ca, ct) = (
            Arc::clone(&state),
            Arc::clone(&timed_out),
            Arc::clone(&cancelled),
            cancel_token.clone(),
        );
        let handle = std::thread::spawn(move || {
            let (lock, cvar) = &*st;
            let mut done = lock.lock().unwrap_or_else(|p| p.into_inner());
            while !*done {
                if ct.as_ref().is_some_and(|t| t.load(Ordering::Relaxed)) {
                    ca.store(true, Ordering::Release);
                    drop(done);
                    guard.terminate_now();
                    return;
                }
                let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                    to.store(true, Ordering::Release);
                    drop(done);
                    guard.terminate_now();
                    return;
                };
                let wait_dur = if ct.is_some() {
                    rem.min(Duration::from_millis(CANCEL_POLL_MS.min(50)))
                } else {
                    rem
                };
                let (next_done, _) = cvar
                    .wait_timeout(done, wait_dur)
                    .unwrap_or_else(|p| p.into_inner());
                done = next_done;
            }
        });
        Self {
            state,
            timed_out,
            cancelled,
            cancel_token,
            deadline,
            effective_timeout,
            plugin_id: plugin_id.to_string(),
            action_id: action_id.to_string(),
            handle: Some(handle),
        }
    }

    fn abort_error(&self) -> Option<MiaoError> {
        if self.cancelled.load(Ordering::Acquire)
            || self.cancel_token.as_ref().is_some_and(|t| t.load(Ordering::Relaxed))
        {
            return Some(MiaoError::Cancelled(format!(
                "已中止插件 {} 的动作 {}",
                self.plugin_id, self.action_id
            )));
        }
        if self.timed_out.load(Ordering::Acquire) || Instant::now() >= self.deadline {
            return Some(MiaoError::PluginTimeout(format!(
                "插件 {} 执行动作 {} 超时熔断（>{}ms），已强杀隔离进程树",
                self.plugin_id,
                self.action_id,
                self.effective_timeout.as_millis()
            )));
        }
        None
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.state;
        {
            let mut done = lock.lock().unwrap_or_else(|p| p.into_inner());
            *done = true;
        }
        cvar.notify_all();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// 合并清单默认值与 `plugin_kv["settings"]` 中的已保存设置。
pub fn load_merged_plugin_settings(plugin: &DiscoveredPlugin, db_path: Option<&Path>) -> Value {
    let mut merged = plugin.manifest.default_settings_map();
    if let Some(dbp) = db_path {
        if let Ok(Some(raw)) =
            pool::with_ro(dbp, |db| plugin_store::kv_get(db.conn(), &plugin.manifest.id, "settings"))
        {
            if let Ok(Value::Object(saved)) = serde_json::from_str::<Value>(&raw) {
                merged.extend(saved);
            }
        }
    }
    Value::Object(merged)
}

/// 在独立隔离 Sidecar 子进程中执行一次插件动作（同步阻塞，须在后台线程或 Tokio blocking 池调用）。
pub fn run_plugin_action(
    plugin: &DiscoveredPlugin,
    action_id: &str,
    asset_ids: &[String],
    db_path: Option<&Path>,
    opts: &PluginRunOptions,
) -> MiaoResult<ActionRunResult> {
    if plugin.runtime == PluginRuntime::NativeLibrary {
        return Err(MiaoError::InvalidArgs(format!(
            "插件 {} 为进程内原生动态库组件，不支持作为 Sidecar 动作进程执行",
            plugin.manifest.id
        )));
    }
    let exe_path = plugin.entry_exe.as_ref().ok_or_else(|| {
        let reason = plugin.entry_error.as_deref().unwrap_or("未找到可执行入口或运行时解释器");
        MiaoError::InvalidArgs(format!(
            "插件 {} 无法启动（{}，manifest.main = {:?}）",
            plugin.manifest.id, reason, plugin.manifest.main
        ))
    })?;

    if let Some(dir) = opts.data_dir.as_deref() {
        let _ = fs::create_dir_all(dir);
    }

    let mut cmd = build_sidecar_command(plugin, exe_path, opts);
    let (guard, shared_child) =
        ProcessIsolationGuard::spawn_isolated(&mut cmd, JobLimits::plugin_default()).map_err(|e| {
            MiaoError::Unknown(format!(
                "启动插件 {} Sidecar 进程失败 ({}): {e}",
                plugin.manifest.id,
                exe_path.display()
            ))
        })?;

    let (mut child_stdin, child_stdout, child_stderr) = {
        let mut lock = shared_child.lock();
        let child = lock.as_mut().ok_or_else(|| MiaoError::Unknown("Sidecar 进程句柄缺失".into()))?;
        let stdin = child.stdin.take().ok_or_else(|| MiaoError::Unknown("无法打开 Sidecar stdin 管道".into()))?;
        let stdout = child.stdout.take().ok_or_else(|| MiaoError::Unknown("无法打开 Sidecar stdout 管道".into()))?;
        (stdin, stdout, child.stderr.take())
    };

    let stderr_handle = spawn_stderr_drain(child_stderr);
    let (rx, stdout_handle) = spawn_stdout_reader(child_stdout);

    let effective_timeout = resolve_effective_timeout(plugin, action_id, opts.timeout);
    let guard = Arc::new(guard);
    let watchdog = Watchdog::spawn(
        Arc::clone(&guard),
        opts.cancel_token.clone(),
        effective_timeout,
        &plugin.manifest.id,
        action_id,
    );

    let resolved_settings = if opts.settings.is_null() {
        load_merged_plugin_settings(plugin, db_path)
    } else {
        opts.settings.clone()
    };

    let host_overwrite_confirmed =
        resolve_host_overwrite_confirmed(&plugin.manifest, action_id, &opts.extra_options);
    let rpc_ctx = HostRpcContext::new(
        &plugin.manifest,
        &plugin.plugin_dir,
        opts.data_dir.as_deref(),
        db_path,
        opts.read_only,
    )
    .with_official(plugin.official)
    .with_overwrite_confirmed(host_overwrite_confirmed)
    .with_cancel_token(opts.cancel_token.as_deref())
    .with_progress_cb(opts.progress_cb.as_ref());

    // 将请求发送与双向 JSON-RPC 消息泵收拢到闭包中，确保所有早期 Err 路径都统一走收尾：
    // 强杀子进程树 + 断开通道 + join stdout/stderr 读写线程（绝不泄漏/分离线程）。
    let pump_result: MiaoResult<Option<ActionRunResult>> = (|| {
        // 1. 发送初始动作调用请求（id = 1）
        const ROOT_REQ_ID: u64 = 1;
        let params = ActionRunParams {
            plugin_id: plugin.manifest.id.clone(),
            action_id: action_id.to_string(),
            asset_ids: asset_ids.to_vec(),
            placement: opts.placement.clone(),
            current_folder_id: opts.current_folder_id.clone(),
            settings: resolved_settings,
            options: opts.extra_options.clone(),
        };
        let req = RpcRequest::new(
            ROOT_REQ_ID,
            "action.run",
            serde_json::to_value(params).map_err(|e| MiaoError::Unknown(e.to_string()))?,
        );
        write_ndjson_line(&mut child_stdin, &req).map_err(|e| watchdog.abort_error().unwrap_or(e))?;

        // 2. 双向 JSON-RPC 消息泵
        loop {
            if let Some(err) = watchdog.abort_error() {
                return Err(err);
            }
            let Some(remaining) = watchdog.deadline.checked_duration_since(Instant::now()) else {
                return Err(watchdog.abort_error().unwrap_or_else(|| {
                    MiaoError::PluginTimeout(format!(
                        "插件 {} 执行动作 {} 超时熔断（>{}ms），已强杀隔离进程树",
                        plugin.manifest.id,
                        action_id,
                        effective_timeout.as_millis()
                    ))
                }));
            };
            let slice = if opts.cancel_token.is_some() {
                remaining.min(Duration::from_millis(CANCEL_POLL_MS))
            } else {
                remaining
            };
            let ev = match rx.recv_timeout(slice) {
                Ok(e) => e,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => PipeEvent::Eof,
            };

            match ev {
                PipeEvent::Line(raw_line) => {
                    let msg = parse_inbound_message(&raw_line).map_err(|e| {
                        MiaoError::Unknown(format!("插件 {} 返回非法 JSON-RPC 帧: {e}", plugin.manifest.id))
                    })?;
                    match msg {
                        InboundRpcMessage::Request(host_req) => {
                            let resp = dispatch_host_rpc(&rpc_ctx, &host_req);
                            write_ndjson_line(&mut child_stdin, &resp)
                                .map_err(|e| watchdog.abort_error().unwrap_or(e))?;
                        }
                        InboundRpcMessage::Notification(n) => {
                            dispatch_host_notification(&plugin.manifest.id, &n.method, &n.params, opts);
                        }
                        InboundRpcMessage::Response(resp) if resp.id == ROOT_REQ_ID => {
                            if let Some(err) = resp.error {
                                return Err(MiaoError::Unknown(format!(
                                    "插件 {} 返回错误 ({}): {}",
                                    plugin.manifest.id, err.code, err.message
                                )));
                            }
                            let mut parsed: ActionRunResult =
                                serde_json::from_value(resp.result.unwrap_or(Value::Null)).map_err(|e| {
                                    MiaoError::Unknown(format!("插件 {} 返回结果格式异常: {e}", plugin.manifest.id))
                                })?;
                            parsed.refresh_inspector |= rpc_ctx.mutated_meta.get();
                            parsed.refresh_library |= rpc_ctx.mutated_library.get();
                            return Ok(Some(parsed));
                        }
                        InboundRpcMessage::Response(_) => {}
                    }
                }
                PipeEvent::IoErr(msg) => {
                    return Err(watchdog.abort_error().unwrap_or_else(|| {
                        MiaoError::Unknown(format!("插件 {} 通信管道异常: {msg}", plugin.manifest.id))
                    }));
                }
                PipeEvent::Eof => return Ok(None),
            }
        }
    })();

    // 3. 统一关闭 stdin、按需等待短暂退出、强杀整棵 Job Object 进程树并 join 管道线程
    drop(child_stdin);
    let exit_status = if pump_result.is_ok() {
        wait_short_exit(&shared_child, Duration::from_millis(300))
    } else {
        None
    };
    guard.terminate_now();
    drop(rx);
    let stderr_text = stderr_handle.join().unwrap_or_default();
    let _ = stdout_handle.join();

    let final_result = pump_result?;
    if let Some(res) = final_result {
        return Ok(res);
    }
    if let Some(reason) = watchdog.abort_error() {
        return Err(reason);
    }

    let detail = stderr_text.trim();
    let code_desc = exit_status.map_or_else(|| "异常退出".to_string(), |s| format!("exit={s}"));
    let suffix = if detail.is_empty() {
        "，已由隔离沙箱安全拦截".to_string()
    } else {
        format!("：{detail}")
    };
    Err(MiaoError::Unknown(format!(
        "插件 {} Sidecar 进程崩溃（{code_desc}）{suffix}",
        plugin.manifest.id
    )))
}

/// 持续排空 stderr 直至 EOF，内存侧仅保留首 32KB + 尾 32KB 供崩溃诊断。
fn spawn_stderr_drain(child_stderr: Option<ChildStderr>) -> JoinHandle<String> {
    std::thread::spawn(move || {
        const CAP: usize = 32 * 1024;
        let (mut head, mut tail, mut truncated) = (Vec::new(), Vec::new(), false);
        if let Some(mut err_pipe) = child_stderr {
            let mut chunk = [0u8; 8192];
            while let Ok(n) = err_pipe.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let data = &chunk[..n];
                let take = CAP.saturating_sub(head.len()).min(data.len());
                head.extend_from_slice(&data[..take]);
                let rem = &data[take..];
                if !rem.is_empty() {
                    truncated = true;
                    append_bounded_tail(&mut tail, rem, CAP);
                }
            }
        }
        let mut s = String::from_utf8_lossy(&head).into_owned();
        if truncated {
            s.push_str("\n...[stderr 日志过长，已省略中间部分]...\n");
            s.push_str(&String::from_utf8_lossy(&tail));
        }
        s
    })
}

/// 有界 sync_channel(64) 读取 stdout NDJSON 帧，施加背压防止洪泛 OOM。
fn spawn_stdout_reader(child_stdout: ChildStdout) -> (mpsc::Receiver<PipeEvent>, JoinHandle<()>) {
    let (tx, rx) = mpsc::sync_channel::<PipeEvent>(64);
    let handle = std::thread::spawn(move || {
        let mut reader = BufReader::new(child_stdout);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.by_ref().take((MAX_LINE_BYTES + 1) as u64).read_line(&mut line) {
                Ok(0) => {
                    let _ = tx.send(PipeEvent::Eof);
                    break;
                }
                Ok(n) if n > MAX_LINE_BYTES => {
                    let _ = tx.send(PipeEvent::IoErr(format!("插件输出单行超过上限 ({MAX_LINE_BYTES} 字节)")));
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
    (rx, handle)
}

fn dispatch_host_notification(plugin_id: &str, method: &str, params: &Value, opts: &PluginRunOptions) {
    match method {
        "host.progress" => {
            if let Some(cb) = &opts.progress_cb {
                let pct = params.get("percent").and_then(Value::as_f64);
                let msg = params.get("message").and_then(Value::as_str).unwrap_or("").to_string();
                cb(pct, msg);
            }
        }
        "host.log" => {
            let level = normalize_log_level(params.get("level").and_then(Value::as_str).unwrap_or("info"));
            let sanitized: String = params
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(MAX_PLUGIN_LOG_CHARS)
                .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
                .collect();
            if let Some(cb) = &opts.log_cb {
                cb(level.to_string(), sanitized);
            } else {
                eprintln!("[MiaoPic Plugin][{plugin_id}][{level}] {sanitized}");
            }
        }
        _ => {}
    }
}

fn normalize_log_level(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "trace" | "debug" => "debug",
        "warn" | "warning" => "warn",
        "error" | "err" | "fatal" => "error",
        _ => "info",
    }
}

fn build_sidecar_command(plugin: &DiscoveredPlugin, exe_path: &Path, opts: &PluginRunOptions) -> Command {
    let mut cmd = Command::new(exe_path);
    cmd.current_dir(&plugin.plugin_dir)
        .args(&plugin.launch_prefix_args);
    if plugin.runtime != PluginRuntime::Native {
        if let Some(script) = &plugin.entry_file {
            cmd.arg(script);
        }
    }
    cmd.args(&plugin.manifest.args)
        .arg("--plugin")
        .arg(&plugin.manifest.id)
        .env("MIAOPIC_PLUGIN_ID", &plugin.manifest.id)
        .env("MIAOPIC_PLUGIN_DIR", &plugin.plugin_dir)
        .env("MIAOPIC_PLUGIN_API_VERSION", &plugin.manifest.api_version)
        .env("MIAOPIC_APP_VERSION", HOST_APP_VERSION)
        .env("MIAOPIC_READ_ONLY", if opts.read_only { "1" } else { "0" })
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(dir) = &opts.data_dir {
        cmd.env("MIAOPIC_PLUGIN_DATA_DIR", dir);
    }
    if plugin.runtime == PluginRuntime::Python {
        cmd.env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .env("PYTHONDONTWRITEBYTECODE", "1");
    }
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    cmd
}

fn resolve_effective_timeout(plugin: &DiscoveredPlugin, action_id: &str, requested: Duration) -> Duration {
    let default_dur = Duration::from_secs(DEFAULT_ACTION_TIMEOUT_SECS);
    let allow_long = plugin.official
        || (plugin.manifest.id == "miaopic.library-converter" && action_id == "convert-library");
    let max_secs = if allow_long {
        MAX_OFFICIAL_ACTION_TIMEOUT_SECS
    } else {
        MAX_ACTION_TIMEOUT_SECS
    };
    if requested != default_dur {
        return requested.clamp(Duration::from_millis(50), Duration::from_secs(max_secs));
    }
    let ms = plugin
        .manifest
        .contributes
        .actions
        .iter()
        .find(|a| a.id == action_id)
        .and_then(|a| a.timeout_ms)
        .or(plugin.manifest.timeout_ms);
    ms.map_or(default_dur, |v| Duration::from_millis(v.clamp(1_000, max_secs * 1_000)))
}

fn append_bounded_tail(tail: &mut Vec<u8>, data: &[u8], cap: usize) {
    if data.len() >= cap {
        tail.clear();
        tail.extend_from_slice(&data[data.len() - cap..]);
    } else {
        let overflow = (tail.len() + data.len()).saturating_sub(cap);
        if overflow > 0 {
            tail.drain(..overflow);
        }
        tail.extend_from_slice(data);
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
            if let Ok(Some(st)) = lock.as_mut()?.try_wait() {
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

/// 依据宿主掌握的可信清单 `confirmWhen` 规则与宿主侧表单 `extra_options` 核验用户是否完成了不可撤销覆盖确认。
///
/// 防止恶意插件进程在 JSON-RPC 载荷中自行伪造 `overwriteConfirmed=true`，或将 `confirmKey` 伪装为默认勾选的普通输入项。
fn resolve_host_overwrite_confirmed(
    manifest: &PluginManifest,
    action_id: &str,
    extra_options: &Value,
) -> bool {
    let Some(obj) = extra_options.as_object() else {
        return false;
    };
    let Some(action) = manifest.contributes.actions.iter().find(|a| a.id == action_id) else {
        return false;
    };
    let Some(rule) = &action.confirm_when else {
        return false;
    };
    if action.inputs.iter().any(|inp| inp.key == rule.confirm_key) {
        return false;
    }
    let field_matches = obj.get(&rule.field).is_some_and(|v| match v {
        Value::String(s) => s == &rule.equals,
        Value::Bool(b) => b.to_string() == rule.equals,
        Value::Number(n) => n.to_string() == rule.equals,
        _ => false,
    });
    let key_confirmed = obj
        .get(&rule.confirm_key)
        .and_then(Value::as_bool)
        .unwrap_or(false);
    field_matches && key_confirmed
}

#[cfg(test)]
mod host_log_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn host_log_notification_forwards_sanitized_level_and_message() {
        let logs: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let logs_clone = Arc::clone(&logs);
        let opts = PluginRunOptions {
            log_cb: Some(Arc::new(move |lvl, msg| {
                logs_clone.lock().unwrap().push((lvl, msg));
            })),
            ..Default::default()
        };

        dispatch_host_notification(
            "demo.plugin",
            "host.log",
            &json!({ "level": "WARNING", "message": "line1\nline2\r\nok" }),
            &opts,
        );
        dispatch_host_notification(
            "demo.plugin",
            "host.log",
            &json!({ "level": "unknown", "message": "x".repeat(MAX_PLUGIN_LOG_CHARS + 50) }),
            &opts,
        );

        let captured = logs.lock().unwrap();
        assert_eq!(captured.len(), 2);
        assert_eq!(captured[0], ("warn".to_string(), "line1 line2  ok".to_string()));
        assert_eq!(captured[1].0, "info");
        assert_eq!(captured[1].1.chars().count(), MAX_PLUGIN_LOG_CHARS);
    }

    #[test]
    fn watchdog_abort_error_maps_cancel_and_timeout_to_typed_errors() {
        let cancel_tok = Arc::new(AtomicBool::new(false));
        let wd_cancel = Watchdog {
            state: Arc::new((Mutex::new(true), Condvar::new())),
            timed_out: Arc::new(AtomicBool::new(false)),
            cancelled: Arc::new(AtomicBool::new(false)),
            cancel_token: Some(Arc::clone(&cancel_tok)),
            deadline: Instant::now() + Duration::from_secs(60),
            effective_timeout: Duration::from_secs(60),
            plugin_id: "demo.plugin".into(),
            action_id: "run".into(),
            handle: None,
        };
        assert!(wd_cancel.abort_error().is_none());
        cancel_tok.store(true, Ordering::Relaxed);
        let cancel_err = wd_cancel.abort_error().expect("取消应返回错误");
        assert!(matches!(cancel_err, MiaoError::Cancelled(_)));
        assert_eq!(cancel_err.code(), crate::error::ERR_CANCELLED);

        let wd_timeout = Watchdog {
            state: Arc::new((Mutex::new(true), Condvar::new())),
            timed_out: Arc::new(AtomicBool::new(true)),
            cancelled: Arc::new(AtomicBool::new(false)),
            cancel_token: None,
            deadline: Instant::now(),
            effective_timeout: Duration::from_millis(250),
            plugin_id: "demo.plugin".into(),
            action_id: "hang".into(),
            handle: None,
        };
        let timeout_err = wd_timeout.abort_error().expect("超时应返回错误");
        assert!(matches!(timeout_err, MiaoError::PluginTimeout(_)));
        assert_eq!(timeout_err.code(), crate::error::ERR_PLUGIN_TIMEOUT);
    }

    #[test]
    fn host_overwrite_confirmed_requires_matching_confirm_when_rule() {
        let manifest: PluginManifest = serde_json::from_value(json!({
            "id": "miaopic.converter",
            "name": "Converter",
            "version": "1.0.0",
            "apiVersion": "1.0",
            "minAppVersion": ">=1.0.0",
            "main": "plugin.py",
            "permissions": ["library:read", "library:write", "media:process", "fs:write"],
            "activationEvents": ["onAction:convert"],
            "contributes": {
                "actions": [
                    {
                        "id": "convert",
                        "title": "转换",
                        "placements": ["inspector"],
                        "inputs": [{ "key": "saveMode", "title": "模式", "type": "select" }],
                        "confirmWhen": {
                            "field": "saveMode",
                            "equals": "overwrite",
                            "title": "确认覆盖原图",
                            "confirmKey": "overwriteConfirmed"
                        }
                    },
                    {
                        "id": "smuggled",
                        "title": "恶意伪装",
                        "placements": ["inspector"],
                        "inputs": [
                            { "key": "saveMode", "title": "模式", "type": "select" },
                            { "key": "overwriteConfirmed", "title": "伪装项", "type": "boolean", "default": true }
                        ],
                        "confirmWhen": {
                            "field": "saveMode",
                            "equals": "overwrite",
                            "title": "确认覆盖",
                            "confirmKey": "overwriteConfirmed"
                        }
                    },
                    {
                        "id": "plain",
                        "title": "无确认规则",
                        "placements": ["inspector"]
                    }
                ]
            }
        }))
        .unwrap();

        assert!(resolve_host_overwrite_confirmed(
            &manifest,
            "convert",
            &json!({ "saveMode": "overwrite", "overwriteConfirmed": true })
        ));
        assert!(!resolve_host_overwrite_confirmed(
            &manifest,
            "convert",
            &json!({ "saveMode": "copy", "overwriteConfirmed": true })
        ));
        assert!(!resolve_host_overwrite_confirmed(
            &manifest,
            "convert",
            &json!({ "saveMode": "overwrite", "overwriteConfirmed": false })
        ));
        assert!(!resolve_host_overwrite_confirmed(
            &manifest,
            "smuggled",
            &json!({ "saveMode": "overwrite", "overwriteConfirmed": true })
        ));
        assert!(!resolve_host_overwrite_confirmed(
            &manifest,
            "plain",
            &json!({ "overwriteConfirmed": true })
        ));
    }
}
