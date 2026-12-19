//! 独立本地推理 Sidecar（`miaopic-ai-worker`）宿主生命周期管理与 JSON-RPC 通信客户端。
//!
//! 特性：
//! - 复用 `miaopic_core::plugin::job_object::ProcessIsolationGuard`（Windows Job Object `KILL_ON_JOB_CLOSE`），
//!   主程序异常退出时 OS 自动清理子进程树，绝不遗留孤儿进程或残留 VRAM；
//! - 后台任务以 `BELOW_NORMAL_PRIORITY_CLASS` 约束优先级，不抢占交互 UI 与设计师前台软件；
//! - 配合子进程内置空闲看门狗（默认 30s 自动退出），下一次请求按需无缝重启；
//! - 支持一键 `stop_now()` 立即终止子进程，100% 归还显存。

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use miaopic_core::error::{MiaoError, MiaoResult};
use miaopic_core::plugin::job_object::{JobLimits, ProcessIsolationGuard};

use crate::config::LocalAiConfig;
use crate::local_models::resolve_models_dir;
use crate::vram_guard::{probe_hardware, resolve_effective_backend, resolve_effective_tier};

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

struct RunningWorker {
    _guard: ProcessIsolationGuard,
    pid: u32,
    tier: String,
    backend: String,
    idle_secs: u64,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    last_used: Instant,
    last_engine: String,
    last_model_key: String,
}

static WORKER_SINGLETON: LazyLock<Mutex<Option<RunningWorker>>> =
    LazyLock::new(|| Mutex::new(None));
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

/// 查询当前本地推理 Sidecar 运行状态（不会主动拉起进程）。
pub fn worker_status(cfg: &LocalAiConfig) -> WorkerRuntimeStatus {
    let bin = locate_worker_binary();
    let binary_found = bin.is_some();
    let binary_path = bin
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut slot = WORKER_SINGLETON.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(w) = slot.as_mut() {
        // 先探测是否已因空闲超时自动退出
        match send_rpc_on_worker(w, "health", json!({})) {
            Ok(res) => {
                let engine = res
                    .get("engine")
                    .and_then(Value::as_str)
                    .unwrap_or(&w.last_engine)
                    .to_string();
                let mk = res
                    .get("modelKey")
                    .and_then(Value::as_str)
                    .unwrap_or(&w.last_model_key)
                    .to_string();
                w.last_engine = engine.clone();
                w.last_model_key = mk.clone();
                return WorkerRuntimeStatus {
                    running: true,
                    pid: w.pid,
                    tier: w.tier.clone(),
                    backend: w.backend.clone(),
                    engine,
                    model_key: mk,
                    idle_limit_secs: w.idle_secs,
                    idle_remaining_secs: res
                        .get("idleRemainingSecs")
                        .and_then(Value::as_u64)
                        .unwrap_or(w.idle_secs.saturating_sub(w.last_used.elapsed().as_secs())),
                    binary_found,
                    binary_path,
                };
            }
            Err(_) => {
                // 子进程已退出，释放句柄归零状态
                *slot = None;
            }
        }
    }

    let hw = probe_hardware(cfg);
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

/// 立即优雅关闭并回收本地推理 Sidecar（100% 释放显存与内存）。
pub fn stop_local_worker_now() -> bool {
    let mut slot = WORKER_SINGLETON.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(mut w) = slot.take() {
        let _ = send_rpc_on_worker(&mut w, "shutdown", json!({}));
        w._guard.terminate_now();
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

fn call_worker_rpc(
    cfg: &LocalAiConfig,
    backend_override: Option<&str>,
    method: &str,
    params: Value,
) -> MiaoResult<Value> {
    if !cfg.enabled {
        return Err(MiaoError::InvalidArgs("本地多模态推理已在偏好设置中关闭".into()));
    }
    let hw = probe_hardware(cfg);
    let tier = resolve_effective_tier(cfg, &hw);
    let backend = backend_override
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| resolve_effective_backend(cfg, &hw));
    let idle_secs = u64::from(cfg.idle_unload_secs.clamp(5, 3600));
    let models_dir = resolve_models_dir(cfg);

    let mut slot = WORKER_SINGLETON.lock().unwrap_or_else(|p| p.into_inner());
    let need_respawn = match slot.as_ref() {
        None => true,
        Some(w) => w.tier != tier || w.backend != backend || w.idle_secs != idle_secs,
    };
    if need_respawn {
        if let Some(mut old) = slot.take() {
            let _ = send_rpc_on_worker(&mut old, "shutdown", json!({}));
            old._guard.terminate_now();
        }
        *slot = Some(spawn_worker(&models_dir, &tier, &backend, idle_secs)?);
    }

    // 首次发送；若子进程恰逢空闲超时退出导致管道 EOF，自动透明拉起重试一次
    let first = send_rpc_on_worker(slot.as_mut().unwrap(), method, params.clone());
    match first {
        Ok(val) => Ok(val),
        Err(_) => {
            if let Some(old) = slot.take() {
                old._guard.terminate_now();
            }
            let mut fresh = spawn_worker(&models_dir, &tier, &backend, idle_secs)?;
            let retried = send_rpc_on_worker(&mut fresh, method, params)?;
            *slot = Some(fresh);
            Ok(retried)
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

    let mut w = RunningWorker {
        _guard: guard,
        pid,
        tier: tier.to_string(),
        backend: backend.to_string(),
        idle_secs,
        stdin,
        stdout: BufReader::new(stdout),
        last_used: Instant::now(),
        last_engine: String::new(),
        last_model_key: String::new(),
    };

    // 握手确认健康状态
    if let Ok(h) = send_rpc_on_worker(&mut w, "health", json!({})) {
        w.last_engine = h.get("engine").and_then(Value::as_str).unwrap_or("").to_string();
        w.last_model_key = h.get("modelKey").and_then(Value::as_str).unwrap_or("").to_string();
    }
    Ok(w)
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

fn send_rpc_on_worker(
    worker: &mut RunningWorker,
    method: &str,
    params: Value,
) -> MiaoResult<Value> {
    let id = NEXT_RPC_ID.fetch_add(1, Ordering::Relaxed);
    let payload = json!({
        "id": id,
        "method": method,
        "params": params,
    });
    let line = serde_json::to_string(&payload)
        .map_err(|e| MiaoError::InvalidArgs(format!("序列化 RPC 请求失败: {e}")))?;
    writeln!(worker.stdin, "{line}")
        .map_err(|e| MiaoError::IoPermission(format!("写入本地推理管道失败: {e}")))?;
    worker
        .stdin
        .flush()
        .map_err(|e| MiaoError::IoPermission(format!("刷新本地推理管道失败: {e}")))?;

    let mut resp_line = String::new();
    let n = worker
        .stdout
        .read_line(&mut resp_line)
        .map_err(|e| MiaoError::IoPermission(format!("读取本地推理响应失败: {e}")))?;
    if n == 0 {
        return Err(MiaoError::IoPermission("本地推理子进程已退出（管道 EOF）".into()));
    }
    worker.last_used = Instant::now();

    let v: Value = serde_json::from_str(resp_line.trim())
        .map_err(|e| MiaoError::InvalidArgs(format!("解析本地推理 JSON-RPC 响应失败: {e}")))?;
    if v.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(v.get("result").cloned().unwrap_or_else(|| json!({})))
    } else {
        let msg = v
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("本地推理返回未知错误");
        Err(MiaoError::IoPermission(msg.to_string()))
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

    #[test]
    fn worker_end_to_end_crop_search_and_shutdown() {
        // 若尚未构建 worker 二进制则跳过（CI/全量测试会先编译 workspace）
        if locate_worker_binary().is_none() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let red_p = tmp.path().join("warm_red.png");
        let blue_p = tmp.path().join("cool_blue.png");
        write_solid_png(&red_p, 235, 55, 30);
        write_solid_png(&blue_p, 25, 110, 240);

        let mut cfg = LocalAiConfig::default();
        cfg.models_dir = tmp.path().join("models").to_string_lossy().into_owned();
        cfg.idle_unload_secs = 20;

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
}
