//! 独立本地推理 Sidecar（`miaopic-ai-worker`）宿主生命周期管理与 JSON-RPC 通信客户端。
//!
//! 特性：
//! - 复用 `miaopic_core::plugin::job_object::ProcessIsolationGuard`（Windows Job Object `KILL_ON_JOB_CLOSE`），
//!   主程序异常退出时 OS 自动清理子进程树，绝不遗留孤儿进程或残留 VRAM；
//! - 后台任务以 `BELOW_NORMAL_PRIORITY_CLASS` 约束优先级，不抢占交互 UI 与设计师前台软件；
//! - 配合子进程内置空闲看门狗（默认 30s 自动退出），下一次请求按需无缝重启；
//! - 支持一键 `stop_now()` 立即终止子进程，100% 归还显存。

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use miaopic_core::error::{MiaoError, MiaoResult};
use miaopic_core::plugin::job_object::{JobLimits, ProcessIsolationGuard};

use crate::config::LocalAiConfig;
use crate::local_models::resolve_models_dir;
use crate::vram_guard::{
    probe_hardware, resolve_effective_backend, resolve_effective_tier, HardwareProfile,
};

const HW_PROBE_CACHE_TTL: Duration = Duration::from_secs(3);
const MAX_WORKER_RPC_LINE_BYTES: usize = 8 * 1024 * 1024;

type HwProbeCacheKey = (u8, bool, String, String, Vec<String>);

struct CachedHwProbe {
    key: HwProbeCacheKey,
    probed_at: Instant,
    profile: HardwareProfile,
}

static HW_PROBE_CACHE: LazyLock<Mutex<Option<CachedHwProbe>>> =
    LazyLock::new(|| Mutex::new(None));

fn hw_probe_cache_key(cfg: &LocalAiConfig) -> HwProbeCacheKey {
    (
        cfg.vram_limit_percent,
        cfg.yield_on_foreground_apps,
        cfg.active_tier.clone(),
        cfg.execution_backend.clone(),
        cfg.yield_process_whitelist.clone(),
    )
}

/// 带 3 秒 TTL 的硬件/DXGI 探针缓存，避免视觉索引与 OCR 批处理中每张图重复触发 `LoadLibraryW(dxgi.dll)` + COM 枚举。
fn probe_hardware_cached(cfg: &LocalAiConfig) -> HardwareProfile {
    let key = hw_probe_cache_key(cfg);
    {
        let guard = HW_PROBE_CACHE.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(cached) = guard
            .as_ref()
            .filter(|c| c.key == key && c.probed_at.elapsed() < HW_PROBE_CACHE_TTL)
        {
            return cached.profile.clone();
        }
    }
    let profile = probe_hardware(cfg);
    let mut guard = HW_PROBE_CACHE.lock().unwrap_or_else(|p| p.into_inner());
    *guard = Some(CachedHwProbe {
        key,
        probed_at: Instant::now(),
        profile: profile.clone(),
    });
    profile
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerRuntimeStatus {
    pub running: bool,
    pub pid: u32,
    pub tier: String,
    pub backend: String,
    pub engine: String,
    pub model_key: String,
    pub idle_limit_secs: u64,
    pub idle_remaining_secs: u64,
    pub binary_found: bool,
    pub binary_path: String,
}

#[derive(Debug, Clone)]
pub struct LocalEmbedOutput {
    pub vector: Vec<f32>,
    pub model_key: String,
    pub engine: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalOcrOutput {
    pub text: String,
    pub engine: String,
    pub ocr_model_ready: bool,
    pub notice: String,
}

struct WorkerMeta {
    last_used: Instant,
    last_engine: String,
    last_model_key: String,
}

struct RunningWorker {
    guard: Mutex<Option<ProcessIsolationGuard>>,
    alive: AtomicBool,
    pid: u32,
    tier: String,
    backend: String,
    idle_secs: u64,
    /// 仅串行化当前子进程通道上的单次 RPC，绝不阻塞全局 `WORKER_SINGLETON`（确保 stop/status 永不死锁）。
    io_lock: Mutex<WorkerIo>,
    meta: Mutex<WorkerMeta>,
}

struct WorkerIo {
    stdin: ChildStdin,
    stdout_rx: mpsc::Receiver<std::io::Result<String>>,
}

impl RunningWorker {
    fn terminate_now(&self) {
        self.alive.store(false, Ordering::Release);
        if let Some(g) = self.guard.lock().unwrap_or_else(|p| p.into_inner()).take() {
            g.terminate_now();
        }
    }
}

enum RpcCallError {
    /// 管道断开、超时或进程失联：需要清理并可透明重建重试一次。
    Transport(MiaoError),
    /// 子进程正常返回业务错误：直接回传给调用方，绝不误杀子进程重载权重。
    Worker(MiaoError),
}

const RPC_HEALTH_TIMEOUT: Duration = Duration::from_secs(5);
const RPC_INFER_TIMEOUT: Duration = Duration::from_secs(180);

static WORKER_SINGLETON: LazyLock<Mutex<Option<Arc<RunningWorker>>>> =
    LazyLock::new(|| Mutex::new(None));
/// 串行化 Worker 创建与跨 backend（如后台 `"cpu"` <-> 前台 `"directml"`）切换，
/// 锁顺序严格固定为：`WORKER_LIFECYCLE_LOCK` -> `RunningWorker::io_lock` -> `WORKER_SINGLETON`（叶锁）。
static WORKER_LIFECYCLE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
static NEXT_RPC_ID: AtomicU64 = AtomicU64::new(1);

/// 查找同目录或构建输出目录中的 `miaopic-ai-worker(.exe)` 二进制路径。
pub fn locate_worker_binary() -> Option<PathBuf> {
    let bin_name = if cfg!(windows) {
        "miaopic-ai-worker.exe"
    } else {
        "miaopic-ai-worker"
    };

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let direct = dir.join(bin_name);
            if direct.is_file() {
                return Some(direct);
            }
            // Cargo 单元测试位于 target/debug/deps/，父目录即为 target/debug/
            if let Some(parent) = dir.parent() {
                let up = parent.join(bin_name);
                if up.is_file() {
                    return Some(up);
                }
            }
            // Qt desktop-qt 构建目录（v3/build/windows-msvc/apps/desktop-qt/）查找同仓 target/
            for ancestor in dir.ancestors().take(6) {
                for rel in ["target/release", "target/debug"] {
                    let cand = ancestor.join(rel).join(bin_name);
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for rel in ["target/release", "target/debug", "v3/target/release", "v3/target/debug"] {
            let cand = cwd.join(rel).join(bin_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

/// 查询当前本地推理 Sidecar 运行状态（不会主动拉起进程，也不会因推理中而阻塞死锁）。
pub fn worker_status(cfg: &LocalAiConfig) -> WorkerRuntimeStatus {
    let bin = locate_worker_binary();
    let binary_found = bin.is_some();
    let binary_path = bin
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    let worker_opt = {
        let slot = WORKER_SINGLETON.lock().unwrap_or_else(|p| p.into_inner());
        slot.as_ref().cloned()
    };

    if let Some(w) = worker_opt {
        if w.alive.load(Ordering::Acquire) {
            // 若当前子进程正在推理（io_lock 已被占用），直接返回运行中缓存态，避免阻塞 UI 轮询
            let probe_res = match w.io_lock.try_lock() {
                Ok(mut io) => Some(send_rpc_locked(&mut io, &w, "health", json!({}), RPC_HEALTH_TIMEOUT)),
                Err(std::sync::TryLockError::WouldBlock) => None,
                Err(std::sync::TryLockError::Poisoned(p)) => {
                    let mut io = p.into_inner();
                    Some(send_rpc_locked(&mut io, &w, "health", json!({}), RPC_HEALTH_TIMEOUT))
                }
            };
            match probe_res {
                None => {
                    let m = w.meta.lock().unwrap_or_else(|p| p.into_inner());
                    return WorkerRuntimeStatus {
                        running: true,
                        pid: w.pid,
                        tier: w.tier.clone(),
                        backend: w.backend.clone(),
                        engine: m.last_engine.clone(),
                        model_key: m.last_model_key.clone(),
                        idle_limit_secs: w.idle_secs,
                        idle_remaining_secs: w.idle_secs,
                        binary_found,
                        binary_path,
                    };
                }
                Some(Ok(res)) => {
                    let mut m = w.meta.lock().unwrap_or_else(|p| p.into_inner());
                    let engine = res
                        .get("engine")
                        .and_then(Value::as_str)
                        .unwrap_or(&m.last_engine)
                        .to_string();
                    let mk = res
                        .get("modelKey")
                        .and_then(Value::as_str)
                        .unwrap_or(&m.last_model_key)
                        .to_string();
                    m.last_engine = engine.clone();
                    m.last_model_key = mk.clone();
                    let fallback_rem = w.idle_secs.saturating_sub(m.last_used.elapsed().as_secs());
                    let idle_remaining_secs = res
                        .get("idleRemainingSecs")
                        .and_then(Value::as_u64)
                        .or_else(|| {
                            res.get("idleSecs")
                                .and_then(Value::as_u64)
                                .map(|e| w.idle_secs.saturating_sub(e))
                        })
                        .unwrap_or(fallback_rem);
                    return WorkerRuntimeStatus {
                        running: true,
                        pid: w.pid,
                        tier: w.tier.clone(),
                        backend: w.backend.clone(),
                        engine,
                        model_key: mk,
                        idle_limit_secs: w.idle_secs,
                        idle_remaining_secs,
                        binary_found,
                        binary_path,
                    };
                }
                Some(Err(_)) => {
                    // 子进程已退出或失联：安全清理并仅当单例仍指向它时摘除
                    w.terminate_now();
                    let mut slot = WORKER_SINGLETON.lock().unwrap_or_else(|p| p.into_inner());
                    if slot.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &w)) {
                        *slot = None;
                    }
                }
            }
        }
    }

    let hw = probe_hardware_cached(cfg);
    let tier = resolve_effective_tier(cfg, &hw);
    let backend = resolve_effective_backend(cfg, &hw);
    WorkerRuntimeStatus {
        running: false,
        pid: 0,
        tier,
        backend,
        engine: "stopped".into(),
        model_key: String::new(),
        idle_limit_secs: u64::from(cfg.idle_unload_secs.clamp(5, 3600)),
        idle_remaining_secs: 0,
        binary_found,
        binary_path,
    }
}

/// 立即优雅关闭并回收本地推理 Sidecar（100% 释放显存与内存，即使正在长推理也能立即中止不死锁）。
pub fn stop_local_worker_now() -> bool {
    let taken = {
        let mut slot = WORKER_SINGLETON.lock().unwrap_or_else(|p| p.into_inner());
        slot.take()
    };
    if let Some(w) = taken {
        if let Ok(mut io) = w.io_lock.try_lock() {
            let _ = send_rpc_locked(&mut io, &w, "shutdown", json!({}), Duration::from_secs(2));
        }
        w.terminate_now();
        true
    } else {
        false
    }
}

/// 对 PNG 字节流执行本地视觉向量化（支持 `backend_override`，如显存礼仪降级 `"cpu"`）。
pub fn embed_image_png_bytes(
    cfg: &LocalAiConfig,
    png_bytes: &[u8],
    file_name: &str,
    backend_override: Option<&str>,
) -> MiaoResult<LocalEmbedOutput> {
    let params = json!({
        "imageBase64": BASE64.encode(png_bytes),
        "fileName": file_name,
    });
    let res = call_worker_rpc(cfg, backend_override, "embed_image", params)?;
    parse_embed_output(&res)
}

/// 对文件路径执行本地视觉向量化。
pub fn embed_image_path(
    cfg: &LocalAiConfig,
    image_path: &Path,
    backend_override: Option<&str>,
) -> MiaoResult<LocalEmbedOutput> {
    let params = json!({
        "imagePath": image_path.to_string_lossy(),
    });
    let res = call_worker_rpc(cfg, backend_override, "embed_image", params)?;
    parse_embed_output(&res)
}

/// 对自然语言文本执行本地跨模态向量化。
pub fn embed_text_local(
    cfg: &LocalAiConfig,
    text: &str,
    backend_override: Option<&str>,
) -> MiaoResult<LocalEmbedOutput> {
    let res = call_worker_rpc(cfg, backend_override, "embed_text", json!({ "text": text }))?;
    parse_embed_output(&res)
}

/// 对图像执行本地 OCR。
pub fn ocr_image_path(
    cfg: &LocalAiConfig,
    image_path: &Path,
    backend_override: Option<&str>,
) -> MiaoResult<LocalOcrOutput> {
    let res = call_worker_rpc(
        cfg,
        backend_override,
        "ocr_image",
        json!({ "imagePath": image_path.to_string_lossy() }),
    )?;
    Ok(LocalOcrOutput {
        text: res.get("text").and_then(Value::as_str).unwrap_or("").to_string(),
        engine: res.get("engine").and_then(Value::as_str).unwrap_or("").to_string(),
        ocr_model_ready: res.get("ocrModelReady").and_then(Value::as_bool).unwrap_or(false),
        notice: res.get("notice").and_then(Value::as_str).unwrap_or("").to_string(),
    })
}

fn parse_embed_output(res: &Value) -> MiaoResult<LocalEmbedOutput> {
    let arr = res
        .get("vector")
        .and_then(Value::as_array)
        .ok_or_else(|| MiaoError::InvalidArgs("本地推理返回缺少 vector 数组".into()))?;
    let mut vec = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(v) = item.as_f64() else {
            return Err(MiaoError::InvalidArgs("本地推理向量含非数值元素".into()));
        };
        vec.push(v as f32);
    }
    if vec.is_empty() {
        return Err(MiaoError::InvalidArgs("本地推理返回空向量".into()));
    }
    Ok(LocalEmbedOutput {
        vector: vec,
        model_key: res
            .get("modelKey")
            .and_then(Value::as_str)
            .unwrap_or("local:builtin-visual-lite")
            .to_string(),
        engine: res
            .get("engine")
            .and_then(Value::as_str)
            .unwrap_or("builtin-visual-fallback")
            .to_string(),
    })
}

/// 获取或优雅切换匹配配置的 Worker，并在释放生命周期锁前锁定其 `io_lock` 执行单次 RPC。
///
/// 当 `WORKER_SINGLETON` 已存在存活 Worker 但 `backend` / `tier` 不同（例如后台显存礼仪 `"cpu"` 与前台搜图 `"directml"` 并发）时：
/// 1. 克隆旧 Worker 的 `Arc` 并在释放 `WORKER_SINGLETON` 叶锁后**等待获取 `old.io_lock`**，确保其在途单次 RPC 完整正常返回；
/// 2. 在持有 `WORKER_LIFECYCLE_LOCK` + `old_io` 的状态下优雅发送 `shutdown` 并回收旧进程；
/// 3. 拉起目标 `backend` 的新 Worker，立即获取 `fresh.io_lock` 后再释放 `WORKER_LIFECYCLE_LOCK` 执行本次 RPC，
///    彻底根除前后台线程 `TerminateJobObject` 乒乓互杀竞态。
#[allow(clippy::too_many_arguments)]
fn acquire_worker_and_send_rpc(
    models_dir: &Path,
    tier: &str,
    backend: &str,
    idle_secs: u64,
    force_respawn_of: Option<&Arc<RunningWorker>>,
    method: &str,
    params: Value,
    timeout: Duration,
) -> MiaoResult<(Arc<RunningWorker>, Result<Value, RpcCallError>)> {
    let matches_desired = |w: &Arc<RunningWorker>| -> bool {
        let stale_ptr = force_respawn_of.is_some_and(|old| Arc::ptr_eq(w, old));
        w.alive.load(Ordering::Acquire)
            && !stale_ptr
            && w.tier == tier
            && w.backend == backend
            && w.idle_secs == idle_secs
    };

    // 快路径：当前单例已匹配目标配置且存活，无需争抢生命周期切换锁
    let fast_reuse = {
        let slot = WORKER_SINGLETON.lock().unwrap_or_else(|p| p.into_inner());
        slot.as_ref().filter(|w| matches_desired(w)).cloned()
    };
    if let Some(w) = fast_reuse {
        let mut io = w.io_lock.lock().unwrap_or_else(|p| p.into_inner());
        if w.alive.load(Ordering::Acquire) {
            let res = send_rpc_locked(&mut io, &w, method, params, timeout);
            return Ok((Arc::clone(&w), res));
        }
    }

    // 慢路径：需要新建或切换 backend/tier，先持生命周期锁串行化过渡
    let lifecycle_guard = WORKER_LIFECYCLE_LOCK
        .lock()
        .unwrap_or_else(|p| p.into_inner());

    // 二次检查：可能前一线程已完成相同配置拉起
    let existing = {
        let slot = WORKER_SINGLETON.lock().unwrap_or_else(|p| p.into_inner());
        slot.as_ref().cloned()
    };

    if let Some(cur) = existing {
        if matches_desired(&cur) {
            let mut io = cur.io_lock.lock().unwrap_or_else(|p| p.into_inner());
            if cur.alive.load(Ordering::Acquire) {
                drop(lifecycle_guard);
                let res = send_rpc_locked(&mut io, &cur, method, params, timeout);
                drop(io);
                return Ok((cur, res));
            }
        }

        let is_stale_failed = force_respawn_of.is_some_and(|old| Arc::ptr_eq(&cur, old));
        if cur.alive.load(Ordering::Acquire) && !is_stale_failed {
            // 存活但配置不匹配（如 cpu <-> directml 切换）：等待其在途单次 RPC 正常走完再优雅停机
            let mut old_io = cur.io_lock.lock().unwrap_or_else(|p| p.into_inner());
            {
                let mut slot = WORKER_SINGLETON.lock().unwrap_or_else(|p| p.into_inner());
                if slot.as_ref().is_some_and(|s| Arc::ptr_eq(s, &cur)) {
                    *slot = None;
                }
            }
            if cur.alive.load(Ordering::Acquire) {
                let _ =
                    send_rpc_locked(&mut old_io, &cur, "shutdown", json!({}), Duration::from_secs(2));
            }
            drop(old_io);
            cur.terminate_now();
        } else {
            {
                let mut slot = WORKER_SINGLETON.lock().unwrap_or_else(|p| p.into_inner());
                if slot.as_ref().is_some_and(|s| Arc::ptr_eq(s, &cur)) {
                    *slot = None;
                }
            }
            if let Ok(mut old_io) = cur.io_lock.try_lock() {
                let _ =
                    send_rpc_locked(&mut old_io, &cur, "shutdown", json!({}), Duration::from_secs(1));
            }
            cur.terminate_now();
        }
    }

    let fresh = Arc::new(spawn_worker(models_dir, tier, backend, idle_secs)?);
    {
        let mut slot = WORKER_SINGLETON.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(prev) = slot.replace(Arc::clone(&fresh)) {
            drop(slot);
            prev.terminate_now();
        }
    }
    // 先锁定新 Worker 的 io_lock 再释放生命周期锁，确保触发本次切换的请求必定先行完成
    let mut fresh_io = fresh.io_lock.lock().unwrap_or_else(|p| p.into_inner());
    drop(lifecycle_guard);
    let res = send_rpc_locked(&mut fresh_io, &fresh, method, params, timeout);
    drop(fresh_io);
    Ok((fresh, res))
}

fn call_worker_rpc(
    cfg: &LocalAiConfig,
    backend_override: Option<&str>,
    method: &str,
    params: Value,
) -> MiaoResult<Value> {
    if !cfg.enabled {
        return Err(MiaoError::InvalidArgs("本地多模态推理已在偏好设置中关闭".into()));
    }
    let hw = probe_hardware_cached(cfg);
    let tier = resolve_effective_tier(cfg, &hw);
    let backend = backend_override
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| resolve_effective_backend(cfg, &hw));
    let idle_secs = u64::from(cfg.idle_unload_secs.clamp(5, 3600));
    let models_dir = resolve_models_dir(cfg);

    let (worker, first) = acquire_worker_and_send_rpc(
        &models_dir,
        &tier,
        &backend,
        idle_secs,
        None,
        method,
        params.clone(),
        RPC_INFER_TIMEOUT,
    )?;
    match first {
        Ok(val) => Ok(val),
        Err(RpcCallError::Worker(err)) => Err(err),
        Err(RpcCallError::Transport(_)) => {
            // 仅当该 Worker 确实发生传输异常且并非已被其他线程优雅退场替换时，透明重建重试一次
            let (fresh, second) = acquire_worker_and_send_rpc(
                &models_dir,
                &tier,
                &backend,
                idle_secs,
                Some(&worker),
                method,
                params,
                RPC_INFER_TIMEOUT,
            )?;
            match second {
                Ok(v) => Ok(v),
                Err(RpcCallError::Worker(e)) => Err(e),
                Err(RpcCallError::Transport(e)) => {
                    fresh.terminate_now();
                    Err(e)
                }
            }
        }
    }
}

fn spawn_worker(
    models_dir: &Path,
    tier: &str,
    backend: &str,
    idle_secs: u64,
) -> MiaoResult<RunningWorker> {
    let bin = locate_worker_binary().ok_or_else(|| {
        MiaoError::IoPermission(
            "未找到本地推理 Sidecar 二进制 miaopic-ai-worker（请先编译或安装完整程序包）".into(),
        )
    })?;

    let mut cmd = Command::new(&bin);
    cmd.arg("--models-dir")
        .arg(models_dir)
        .arg("--tier")
        .arg(tier)
        .arg("--backend")
        .arg(backend)
        .arg("--idle-secs")
        .arg(idle_secs.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    // Job Object 隔离 + 4 GiB 上限（允许 Pro 权重加载）
    let limits = JobLimits {
        active_process_limit: 8,
        job_memory_limit: 4 * 1024 * 1024 * 1024,
    };
    let (guard, child_shared) = ProcessIsolationGuard::spawn_isolated(&mut cmd, limits)
        .map_err(|e| MiaoError::IoPermission(format!("启动本地推理 Sidecar 失败: {e}")))?;

    let (pid, stdin, stdout) = {
        let mut cguard = child_shared.lock();
        let child = cguard
            .as_mut()
            .ok_or_else(|| MiaoError::IoPermission("本地推理子进程启动后意外丢失".into()))?;
        let pid = child.id();
        #[cfg(windows)]
        set_below_normal_priority(pid);
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| MiaoError::IoPermission("无法打开本地推理子进程 stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| MiaoError::IoPermission("无法打开本地推理子进程 stdout".into()))?;
        (pid, stdin, stdout)
    };

    // 独立管道读取线程：使用有界 sync_channel(8) + 8 MiB 单行上限，防止畸形/失控输出造成宿主 OOM 或无限堆积
    let (tx, rx) = mpsc::sync_channel(8);
    let _ = std::thread::Builder::new()
        .name(format!("miaopic-ai-worker-rx-{pid}"))
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader
                    .by_ref()
                    .take((MAX_WORKER_RPC_LINE_BYTES + 1) as u64)
                    .read_line(&mut line)
                {
                    Ok(0) => break,
                    Ok(n) if n > MAX_WORKER_RPC_LINE_BYTES => {
                        let _ = tx.send(Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            format!("本地推理 Worker 单行输出超过 {MAX_WORKER_RPC_LINE_BYTES} 字节安全上限"),
                        )));
                        break;
                    }
                    Ok(_) => {
                        if tx.send(Ok(line)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        break;
                    }
                }
            }
        });

    let w = RunningWorker {
        guard: Mutex::new(Some(guard)),
        alive: AtomicBool::new(true),
        pid,
        tier: tier.to_string(),
        backend: backend.to_string(),
        idle_secs,
        io_lock: Mutex::new(WorkerIo { stdin, stdout_rx: rx }),
        meta: Mutex::new(WorkerMeta {
            last_used: Instant::now(),
            last_engine: String::new(),
            last_model_key: String::new(),
        }),
    };

    // 握手确认健康状态（带超时）；握手失败立即清理子进程并返回错误，避免缓存僵死进程导致双倍失败延迟
    let handshake = {
        let mut io = w.io_lock.lock().unwrap_or_else(|p| p.into_inner());
        send_rpc_locked(&mut io, &w, "health", json!({}), RPC_HEALTH_TIMEOUT)
    };
    match handshake {
        Ok(h) => {
            {
                let mut m = w.meta.lock().unwrap_or_else(|p| p.into_inner());
                m.last_engine = h.get("engine").and_then(Value::as_str).unwrap_or("").to_string();
                m.last_model_key = h.get("modelKey").and_then(Value::as_str).unwrap_or("").to_string();
            }
            Ok(w)
        }
        Err(RpcCallError::Transport(e)) | Err(RpcCallError::Worker(e)) => {
            w.terminate_now();
            Err(e)
        }
    }
}

#[cfg(windows)]
fn set_below_normal_priority(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, SetPriorityClass, BELOW_NORMAL_PRIORITY_CLASS, PROCESS_SET_INFORMATION,
    };
    unsafe {
        let h = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
        if !h.is_null() {
            let _ = SetPriorityClass(h, BELOW_NORMAL_PRIORITY_CLASS);
            CloseHandle(h);
        }
    }
}

fn send_rpc_locked(
    io: &mut WorkerIo,
    worker: &RunningWorker,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, RpcCallError> {
    if !worker.alive.load(Ordering::Acquire) {
        return Err(RpcCallError::Transport(MiaoError::Cancelled(
            "本地推理子进程已被手动停止".into(),
        )));
    }
    let id = NEXT_RPC_ID.fetch_add(1, Ordering::Relaxed);
    let payload = json!({
        "id": id,
        "method": method,
        "params": params,
    });
    let line = serde_json::to_string(&payload)
        .map_err(|e| RpcCallError::Worker(MiaoError::InvalidArgs(format!("序列化 RPC 请求失败: {e}"))))?;
    writeln!(io.stdin, "{line}")
        .map_err(|e| RpcCallError::Transport(MiaoError::IoPermission(format!("写入本地推理管道失败: {e}"))))?;
    io.stdin
        .flush()
        .map_err(|e| RpcCallError::Transport(MiaoError::IoPermission(format!("刷新本地推理管道失败: {e}"))))?;

    let deadline = Instant::now() + timeout;
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err(RpcCallError::Transport(MiaoError::IoPermission(format!(
                "本地推理 RPC `{method}` 等待超时（{}s），已中止并回收子进程",
                timeout.as_secs()
            ))));
        }
        let step = rem.min(Duration::from_millis(250));
        let resp_line = match io.stdout_rx.recv_timeout(step) {
            Ok(Ok(l)) => l,
            Ok(Err(e)) => {
                return Err(RpcCallError::Transport(MiaoError::IoPermission(format!(
                    "读取本地推理响应失败: {e}"
                ))));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if !worker.alive.load(Ordering::Acquire) {
                    return Err(RpcCallError::Transport(MiaoError::Cancelled(
                        "本地推理任务已取消".into(),
                    )));
                }
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(RpcCallError::Transport(MiaoError::IoPermission(
                    "本地推理子进程已退出（管道 EOF）".into(),
                )));
            }
        };

        let v: Value = serde_json::from_str(resp_line.trim()).map_err(|e| {
            RpcCallError::Transport(MiaoError::InvalidArgs(format!(
                "解析本地推理 JSON-RPC 响应失败: {e}"
            )))
        })?;
        // 严格核对 RPC 关联 ID，跳过迟到的旧帧防止串包
        if let Some(resp_id) = v.get("id").and_then(Value::as_u64) {
            if resp_id != 0 && resp_id != id {
                continue;
            }
        }
        if !method.eq_ignore_ascii_case("health") {
            worker.meta.lock().unwrap_or_else(|p| p.into_inner()).last_used = Instant::now();
        }
        if v.get("ok").and_then(Value::as_bool) == Some(true) {
            return Ok(v.get("result").cloned().unwrap_or_else(|| json!({})));
        }
        let msg = v
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("本地推理返回未知错误");
        return Err(RpcCallError::Worker(MiaoError::IoPermission(msg.to_string())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miaopic_core::db::embeddings::{self, EmbeddingQuant, EmbeddingTrack};
    use miaopic_core::db::{migrate, Db, OpenMode};
    use miaopic_core::media::{render_file_region_png, NormalizedCropRect};
    use rusqlite::params;
    use tempfile::TempDir;

    fn write_solid_png(path: &Path, r: u8, g: u8, b: u8) {
        let mut rgba = Vec::with_capacity(64 * 64 * 4);
        for _ in 0..(64 * 64) {
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
        let file = std::fs::File::create(path).unwrap();
        let mut enc = png::Encoder::new(file, 64, 64);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&rgba).unwrap();
    }

    static TEST_WORKER_SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn worker_end_to_end_crop_search_and_shutdown() {
        let _serial = TEST_WORKER_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        // 若尚未构建 worker 二进制则跳过（CI/全量测试会先编译 workspace）
        if locate_worker_binary().is_none() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let red_p = tmp.path().join("warm_red.png");
        let blue_p = tmp.path().join("cool_blue.png");
        write_solid_png(&red_p, 235, 55, 30);
        write_solid_png(&blue_p, 25, 110, 240);

        let cfg = LocalAiConfig {
            models_dir: tmp.path().join("models").to_string_lossy().into_owned(),
            idle_unload_secs: 20,
            ..LocalAiConfig::default()
        };

        let emb_red = embed_image_path(&cfg, &red_p, Some("cpu")).unwrap();
        let emb_blue = embed_image_path(&cfg, &blue_p, Some("cpu")).unwrap();
        assert_eq!(emb_red.vector.len(), 256);

        let mut db = Db::open(tmp.path().join("e2.db"), OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        db.conn()
            .execute(
                "INSERT INTO library_roots (id, name, root_path, mode, is_offline, created_at, updated_at)
                 VALUES ('r1', '主库', ?1, 'managed', 0, 1, 1)",
                [tmp.path().to_string_lossy().as_ref()],
            )
            .unwrap();
        for (id, fname) in [("a_red", "warm_red.png"), ("a_blue", "cool_blue.png")] {
            db.conn()
                .execute(
                    "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                                         natural_width, natural_height, aspect_ratio, rating, note,
                                         source_url, is_offline, is_trashed, mtime_ms, imported_at, updated_at)
                     VALUES (?1, 'r1', ?2, ?2, 'png', 100, ?1, 64, 64, 1.0, 0, '', '', 0, 0, 1, 1, 1)",
                    params![id, fname],
                )
                .unwrap();
        }

        embeddings::upsert_embedding_track(
            db.conn(),
            "a_red",
            EmbeddingTrack::Visual,
            &emb_red.model_key,
            "a_red",
            &emb_red.vector,
            EmbeddingQuant::F16,
        )
        .unwrap();
        embeddings::upsert_embedding_track(
            db.conn(),
            "a_blue",
            EmbeddingTrack::Visual,
            &emb_blue.model_key,
            "a_blue",
            &emb_blue.vector,
            EmbeddingQuant::F16,
        )
        .unwrap();

        // 局部裁剪红图中心 50% 区域并搜图，应精准命中 a_red
        let (crop_png, _, _) = render_file_region_png(
            &red_p,
            Some(NormalizedCropRect { x: 0.25, y: 0.25, w: 0.5, h: 0.5 }),
            256,
        )
        .unwrap();
        let crop_emb = embed_image_png_bytes(&cfg, &crop_png, "crop.png", Some("cpu")).unwrap();
        let hits = embeddings::search_knn_cosine_track(
            db.conn(),
            EmbeddingTrack::Visual,
            &crop_emb.vector,
            Some(&crop_emb.model_key),
            None,
            None,
            2,
        )
        .unwrap();
        assert_eq!(hits[0].asset_id, "a_red");
        assert!(hits[0].score > hits[1].score);

        // 文本跨模态查询「冷蓝」应优先命中 a_blue
        let txt_emb = embed_text_local(&cfg, "冷色调 蓝色 科技", Some("cpu")).unwrap();
        let thits = embeddings::search_knn_cosine_track(
            db.conn(),
            EmbeddingTrack::Visual,
            &txt_emb.vector,
            Some(&txt_emb.model_key),
            None,
            None,
            2,
        )
        .unwrap();
        assert_eq!(thits[0].asset_id, "a_blue");

        // 主动关闭释放显存后，状态必须归零
        assert!(worker_status(&cfg).running);
        assert!(stop_local_worker_now());
        assert!(!worker_status(&cfg).running);
    }

    #[test]
    fn concurrent_cpu_and_directml_backend_switches_do_not_kill_inflight_rpcs() {
        let _serial = TEST_WORKER_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        if locate_worker_binary().is_none() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let cfg = Arc::new(LocalAiConfig {
            models_dir: tmp.path().join("models").to_string_lossy().into_owned(),
            idle_unload_secs: 20,
            ..LocalAiConfig::default()
        });

        let cfg_cpu = Arc::clone(&cfg);
        let t_cpu = std::thread::spawn(move || {
            for i in 0..4 {
                let out =
                    embed_text_local(&cfg_cpu, &format!("后台显存礼仪测试 {i}"), Some("cpu"))
                        .expect("background cpu RPC must not be assassinated");
                assert_eq!(out.vector.len(), 256);
            }
        });

        let cfg_gpu = Arc::clone(&cfg);
        let t_gpu = std::thread::spawn(move || {
            for i in 0..4 {
                let out =
                    embed_text_local(&cfg_gpu, &format!("前台交互搜图测试 {i}"), Some("directml"))
                        .expect("interactive directml RPC must not be assassinated");
                assert_eq!(out.vector.len(), 256);
            }
        });

        t_cpu.join().unwrap();
        t_gpu.join().unwrap();
        let _ = stop_local_worker_now();
    }
}
