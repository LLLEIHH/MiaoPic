//! L4 跨进程 Ghostscript (`gs`) 常驻 CLI 批处理管道（严格遵循 GPL-3.0 / AGPL-3.0 进程隔离边界）。
//!
//! - **不打包任何 Ghostscript 二进制，不链接 `libgs`**；仅在检测到用户本机已安装 `gs` / `gswin64c.exe` 时按需拉起；
//! - 最多维护 2 个常驻交互子进程，通过 `stdin`/`stdout` 逐任务投递 EPS 渲染并输出 PNG，
//!   将批量导入单张冷启动开销从 ~200 ms 降至 `< 15 ms`；
//! - 空闲超过 `10s` 自动退出释放内存，超时（`15s`）或异常立即强杀并清理临时文件。

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use crate::error::{MiaoError, MiaoResult};

const MAX_GS_WORKERS: usize = 2;
const IDLE_TTL: Duration = Duration::from_secs(10);
const JOB_TIMEOUT: Duration = Duration::from_secs(15);

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static JOB_SEQ: AtomicU64 = AtomicU64::new(1);

#[cfg(windows)]
struct GsJobGuard(windows_sys::Win32::Foundation::HANDLE);

// SAFETY: Windows Job Object 内核句柄可跨线程安全持有并在 Drop 时单线程 CloseHandle 关闭。
#[cfg(windows)]
unsafe impl Send for GsJobGuard {}

#[cfg(windows)]
impl GsJobGuard {
    fn attach(child: &Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok_set = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok_set == 0 || AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) == 0 {
                CloseHandle(job);
                return None;
            }
            Some(Self(job))
        }
    }
}

#[cfg(windows)]
impl Drop for GsJobGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

struct GsWorker {
    child: Child,
    #[cfg(windows)]
    _job: Option<GsJobGuard>,
    stdin: ChildStdin,
    stdout_rx: Receiver<String>,
    work_dir: PathBuf,
    last_used: Instant,
}

impl GsWorker {
    fn spawn(gs_bin: &Path) -> MiaoResult<Self> {
        let work_dir = std::env::temp_dir().join(format!(
            "miaopic-gs-{}-{}",
            std::process::id(),
            JOB_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&work_dir)?;
        let dir_str = normalize_ps_dir(&work_dir);

        let mut cmd = Command::new(gs_bin);
        cmd.args([
            "-q",
            "-dSAFER",
            &format!("--permit-file-read={dir_str}/"),
            &format!("--permit-file-write={dir_str}/"),
            "-sDEVICE=pngalpha",
            "-dTextAlphaBits=4",
            "-dGraphicsAlphaBits=4",
            "-dEPSCrop",
            "-dNOPAUSE",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| MiaoError::DecodeFailed(format!("启动 Ghostscript CLI 失败: {e}")))?;
        #[cfg(windows)]
        let job = GsJobGuard::attach(&child);
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| MiaoError::DecodeFailed("无法接管 Ghostscript stdin 管道".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| MiaoError::DecodeFailed("无法接管 Ghostscript stdout 管道".into()))?;

        let (tx, rx) = mpsc::channel::<String>();
        let _ = std::thread::Builder::new()
            .name("miaopic-gs-stdout".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    if tx.send(std::mem::take(&mut line)).is_err() {
                        break;
                    }
                }
            });

        Ok(Self {
            child,
            #[cfg(windows)]
            _job: job,
            stdin,
            stdout_rx: rx,
            work_dir,
            last_used: Instant::now(),
        })
    }

    fn run_job(&mut self, eps_bytes: &[u8], dpi: u32) -> MiaoResult<Vec<u8>> {
        let job_id = JOB_SEQ.fetch_add(1, Ordering::Relaxed);
        let in_path = self.work_dir.join(format!("in_{job_id}.eps"));
        let out_path = self.work_dir.join(format!("out_{job_id}.png"));
        std::fs::write(&in_path, eps_bytes)?;
        let _guard = TempJobCleanup { in_path: in_path.clone(), out_path: out_path.clone() };

        let in_ps = escape_ps_string(&normalize_ps_path(&in_path));
        let out_ps = escape_ps_string(&normalize_ps_path(&out_path));
        let sentinel = format!("MIAOPIC_GS_DONE_{job_id}");

        let script = format!(
            "save\n\
             << /OutputFile ({out_ps}) /HWResolution [{dpi} {dpi}] >> setpagedevice\n\
             {{ ({in_ps}) run showpage }} stopped\n\
             {{ ({sentinel} ERR\\n) print flush }}\n\
             {{ ({sentinel} OK\\n) print flush }}\n\
             ifelse\n\
             restore\n"
        );
        self.stdin
            .write_all(script.as_bytes())
            .and_then(|()| self.stdin.flush())
            .map_err(|e| MiaoError::DecodeFailed(format!("向 Ghostscript 管道写入任务失败: {e}")))?;

        let deadline = Instant::now() + JOB_TIMEOUT;
        loop {
            let remain = deadline.saturating_duration_since(Instant::now());
            if remain.is_zero() {
                return Err(MiaoError::DecodeFailed("Ghostscript 渲染 EPS 超时（15s）".into()));
            }
            match self.stdout_rx.recv_timeout(remain) {
                Ok(line) => {
                    if let Some(rest) = line.trim().strip_prefix(&sentinel) {
                        self.last_used = Instant::now();
                        if rest.trim() == "OK" {
                            let png = std::fs::read(&out_path).map_err(|e| {
                                MiaoError::DecodeFailed(format!("Ghostscript 未产出 PNG 文件: {e}"))
                            })?;
                            if png.is_empty() {
                                return Err(MiaoError::DecodeFailed("Ghostscript 产出的 PNG 为空".into()));
                            }
                            return Ok(png);
                        }
                        return Err(MiaoError::DecodeFailed("Ghostscript 解析该 EPS 脚本报错".into()));
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Err(MiaoError::DecodeFailed("Ghostscript 渲染 EPS 超时（15s）".into()));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(MiaoError::DecodeFailed("Ghostscript 子进程异常退出".into()));
                }
            }
        }
    }
}

impl Drop for GsWorker {
    fn drop(&mut self) {
        let _ = self.stdin.write_all(b"quit\n");
        let _ = self.stdin.flush();
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.work_dir);
    }
}

struct TempJobCleanup {
    in_path: PathBuf,
    out_path: PathBuf,
}

impl Drop for TempJobCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.in_path);
        let _ = std::fs::remove_file(&self.out_path);
    }
}

struct GsPoolState {
    idle: Vec<GsWorker>,
    active: usize,
}

struct GsPool {
    state: Mutex<GsPoolState>,
    cv: Condvar,
}

struct ActiveWorkerSlot;

impl Drop for ActiveWorkerSlot {
    fn drop(&mut self) {
        let mut st = pool().state.lock();
        st.active = st.active.saturating_sub(1);
        pool().cv.notify_one();
    }
}

fn pool() -> &'static GsPool {
    static POOL: OnceLock<GsPool> = OnceLock::new();
    POOL.get_or_init(|| {
        let p = GsPool {
            state: Mutex::new(GsPoolState { idle: Vec::new(), active: 0 }),
            cv: Condvar::new(),
        };
        let _ = std::thread::Builder::new()
            .name("miaopic-gs-reaper".into())
            .spawn(|| loop {
                std::thread::sleep(Duration::from_secs(3));
                reap_idle_workers();
            });
        p
    })
}

/// 清理空闲超过 10 秒的常驻 `gs` 子进程（先移出池并释放互斥锁，再在锁外执行 kill/wait 防止卡死并发线程）。
pub fn reap_idle_workers() {
    let expired: Vec<GsWorker> = {
        let mut st = pool().state.lock();
        let now = Instant::now();
        let mut keep = Vec::with_capacity(st.idle.len());
        let mut to_drop = Vec::new();
        for w in st.idle.drain(..) {
            if now.saturating_duration_since(w.last_used) < IDLE_TTL {
                keep.push(w);
            } else {
                to_drop.push(w);
            }
        }
        st.idle = keep;
        to_drop
    };
    drop(expired);
}

/// 立即关闭全部常驻 `gs` 子进程（锁外销毁，退出或测试收尾调用）。
pub fn shutdown_gs_pool() {
    let workers: Vec<GsWorker> = {
        let mut st = pool().state.lock();
        std::mem::take(&mut st.idle)
    };
    drop(workers);
}

/// 进程级缓存的系统 Ghostscript 探测结果（`PATH` 与 `C:\Program Files\gs` 全生命周期仅扫描一次）。
static CACHED_SYSTEM_GS_BIN: OnceLock<Option<PathBuf>> = OnceLock::new();

fn scan_system_gs_executable() -> Option<PathBuf> {
    let candidates: &[&str] = if cfg!(windows) {
        &["gswin64c.exe", "gswin32c.exe", "gs.exe"]
    } else {
        &["gs"]
    };
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for bin in candidates {
                let full = dir.join(bin);
                if full.is_file() {
                    return Some(full);
                }
            }
        }
    }
    #[cfg(windows)]
    {
        for root in [r"C:\Program Files\gs", r"C:\Program Files (x86)\gs"] {
            if let Ok(entries) = std::fs::read_dir(root) {
                let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
                dirs.sort();
                for dir in dirs.into_iter().rev() {
                    for bin in ["gswin64c.exe", "gswin32c.exe"] {
                        let full = dir.join("bin").join(bin);
                        if full.is_file() {
                            return Some(full);
                        }
                    }
                }
            }
        }
    }
    None
}

/// 检测本机是否安装 Ghostscript 可执行文件（优先 `MIAOPIC_GS_BIN`，系统目录探测结果缓存于 `OnceLock`）。
pub fn find_gs_executable() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("MIAOPIC_GS_BIN") {
        let p = PathBuf::from(custom.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    CACHED_SYSTEM_GS_BIN
        .get_or_init(scan_system_gs_executable)
        .clone()
}

pub fn is_gs_available() -> bool {
    find_gs_executable().is_some()
}

/// 经由常驻 L4 Ghostscript CLI 管道渲染纯文本 EPS，返回 PNG 字节流。
pub fn render_eps_via_gs(eps_bytes: &[u8], target_edge_hint: Option<u32>) -> MiaoResult<Vec<u8>> {
    let gs_bin = find_gs_executable().ok_or_else(|| {
        MiaoError::UnsupportedFormat("未检测到本机 Ghostscript (gs) 可执行文件".into())
    })?;
    render_eps_via_gs_bin(&gs_bin, eps_bytes, target_edge_hint)
}

/// 复用已探测的 Ghostscript 路径执行 EPS 渲染（免除调用方重复探测）。
pub fn render_eps_via_gs_bin(
    gs_bin: &Path,
    eps_bytes: &[u8],
    target_edge_hint: Option<u32>,
) -> MiaoResult<Vec<u8>> {
    let dpi: u32 = match target_edge_hint.unwrap_or(1440) {
        0..=512 => 96,
        513..=1200 => 144,
        _ => 200,
    };

    // 全局活跃并发上限：最多同时运行 MAX_GS_WORKERS 个 gs 子进程，防止并发风暴打满内存
    let existing = {
        let mut st = pool().state.lock();
        while st.active >= MAX_GS_WORKERS {
            pool().cv.wait(&mut st);
        }
        st.active += 1;
        st.idle.pop()
    };
    let _slot = ActiveWorkerSlot;

    let mut worker = existing.map(Ok).unwrap_or_else(|| GsWorker::spawn(gs_bin))?;

    match worker.run_job(eps_bytes, dpi) {
        Ok(png) => {
            let overflow_worker = {
                let mut st = pool().state.lock();
                if st.idle.len() < MAX_GS_WORKERS {
                    st.idle.push(worker);
                    None
                } else {
                    Some(worker)
                }
            };
            drop(overflow_worker);
            Ok(png)
        }
        Err(err) => {
            drop(worker);
            Err(err)
        }
    }
}

fn normalize_ps_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn normalize_ps_dir(p: &Path) -> String {
    normalize_ps_path(p).trim_end_matches('/').to_string()
}

fn escape_ps_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '\\' | '(' | ')' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}
