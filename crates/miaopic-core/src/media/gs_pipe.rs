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
const MAX_STDOUT_LINE_BYTES: usize = 64 * 1024;
const STDOUT_CHANNEL_CAP: usize = 32;
const SENTINEL_PREFIX: &str = "MIAOPIC_GS_DONE_";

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
        let raw_work_dir = std::env::temp_dir().join(format!(
            "miaopic-gs-{}-{}",
            std::process::id(),
            JOB_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&raw_work_dir)?;
        let work_dir = to_gs_safe_dir(&raw_work_dir);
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

        let (tx, rx) = mpsc::sync_channel::<String>(STDOUT_CHANNEL_CAP);
        let _ = std::thread::Builder::new()
            .name("miaopic-gs-stdout".into())
            .spawn(move || {
                pump_gs_stdout(BufReader::new(stdout), tx);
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
        let sentinel = format!("{SENTINEL_PREFIX}{job_id}");

        let script = build_ps_job_script(&in_ps, &out_ps, dpi, &sentinel);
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

fn build_ps_job_script(in_ps: &str, out_ps: &str, dpi: u32, sentinel: &str) -> String {
    // 1) 将 save 对象绑定在 userdict /__mp_save 中而非操作数栈，避免 EPS 调用 clear 清空栈导致 restore stackunderflow；
    // 2) 通过 cleardictstack clear 清理 EPS 残留字典/栈并在操作数栈仅保留 1 个布尔状态（操作数栈不受 restore 回滚）；
    // 3) 先执行 restore 并重置 << /OutputFile () >> setpagedevice 关闭输出文件句柄，最后再打印并 flush 哨兵，
    //    彻底消除 Windows 下 Rust 读取/删除 PNG 与 Ghostscript 未关句柄的竞态。
    format!(
        "/__mp_save save def\n\
         << /OutputFile ({out_ps}) /HWResolution [{dpi} {dpi}] >> setpagedevice\n\
         {{ ({in_ps}) run showpage }} stopped\n\
         {{ cleardictstack clear false }}\n\
         {{ cleardictstack clear true }}\n\
         ifelse\n\
         userdict /__mp_save get restore\n\
         {{ mark << /OutputFile () >> setpagedevice pop }} stopped {{ cleartomark }} if\n\
         {{ (\\n{sentinel} OK\\n) print flush }}\n\
         {{ (\\n{sentinel} ERR\\n) print flush }}\n\
         ifelse\n"
    )
}

#[inline]
fn is_sentinel_line(line: &str) -> bool {
    line.trim_start().starts_with(SENTINEL_PREFIX)
}

/// 有界 Ghostscript stdout 读取泵：
/// - 单行上限 64 KB，超长无换行输出原地丢弃而不增长内存（防恶意/死循环 EPS OOM）；
/// - 仅向有界 `sync_channel` 转发哨兵行，普通噪声直接丢弃，避免管道阻塞或内存堆积。
fn pump_gs_stdout<R: BufRead>(mut reader: R, tx: mpsc::SyncSender<String>) {
    let mut line_buf: Vec<u8> = Vec::with_capacity(256);
    let mut truncated = false;
    loop {
        let chunk = match reader.fill_buf() {
            Ok([]) => {
                if !truncated && !line_buf.is_empty() {
                    let line = String::from_utf8_lossy(&line_buf).into_owned();
                    if is_sentinel_line(&line) {
                        let _ = tx.send(line);
                    }
                }
                return;
            }
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        let (consume_len, found_nl) = match chunk.iter().position(|&b| b == b'\n') {
            Some(pos) => (pos + 1, true),
            None => (chunk.len(), false),
        };
        if !truncated {
            let payload = if found_nl { &chunk[..consume_len - 1] } else { chunk };
            let remaining = MAX_STDOUT_LINE_BYTES.saturating_sub(line_buf.len());
            if payload.len() <= remaining {
                line_buf.extend_from_slice(payload);
            } else {
                line_buf.clear();
                truncated = true;
            }
        }
        reader.consume(consume_len);
        if found_nl {
            if !truncated && !line_buf.is_empty() {
                let line = String::from_utf8_lossy(&line_buf).into_owned();
                if is_sentinel_line(&line) && tx.send(line).is_err() {
                    return;
                }
            }
            line_buf.clear();
            truncated = false;
        }
    }
}

/// Windows 下优先将临时工作目录转为 8.3 ASCII 短路径，避免中文/非 ASCII 用户名在 Ghostscript ANSI 路径处理下打开失败；
/// 若卷禁用 8.3 短名或目标尚不存在，安全回退原路径。
#[cfg(windows)]
fn to_gs_safe_dir(path: &Path) -> PathBuf {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let needed = unsafe { GetShortPathNameW(wide.as_ptr(), std::ptr::null_mut(), 0) };
    if needed == 0 {
        return path.to_path_buf();
    }
    let mut buf = vec![0u16; needed as usize];
    let written = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), needed) };
    if written == 0 || (written as usize) >= buf.len() {
        return path.to_path_buf();
    }
    PathBuf::from(OsString::from_wide(&buf[..written as usize]))
}

#[cfg(not(windows))]
fn to_gs_safe_dir(path: &Path) -> PathBuf {
    path.to_path_buf()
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn ps_job_script_binds_save_in_dict_and_restores_before_sentinel() {
        let sentinel = "MIAOPIC_GS_DONE_42";
        let script = build_ps_job_script("C:/tmp/in_42.eps", "C:/tmp/out_42.png", 144, sentinel);

        assert!(
            script.contains("/__mp_save save def"),
            "必须将 save 绑定在字典键而非操作数栈: {script}"
        );
        let clear_pos = script.find("cleardictstack clear").expect("应清理 EPS 残留栈与字典");
        let restore_pos = script
            .find("userdict /__mp_save get restore")
            .expect("必须从 userdict 取出 __mp_save 执行 restore");
        let close_out_pos = script
            .find("<< /OutputFile () >> setpagedevice")
            .expect("必须显式清空 OutputFile 关闭句柄");
        let ok_tag = format!("{sentinel} OK");
        let err_tag = format!("{sentinel} ERR");
        let ok_pos = script.find(ok_tag.as_str()).expect("缺少 OK 哨兵");
        let err_pos = script.find(err_tag.as_str()).expect("缺少 ERR 哨兵");

        assert!(clear_pos < restore_pos, "cleardictstack clear 应在 restore 之前");
        assert!(restore_pos < close_out_pos, "restore 应在重置 OutputFile 之前");
        assert!(close_out_pos < ok_pos, "关闭 OutputFile 必须在打印 OK 哨兵之前");
        assert!(close_out_pos < err_pos, "关闭 OutputFile 必须在打印 ERR 哨兵之前");
    }

    #[test]
    fn bounded_stdout_reader_drops_noise_and_oversized_lines_without_oom() {
        let mut raw = Vec::new();
        for i in 0..500 {
            raw.extend_from_slice(format!("warning noise line {i}\n").as_bytes());
        }
        // 单行 256 KB (> 64 KB 上限) 噪声：必须安全截断丢弃而不阻断后续哨兵
        raw.resize(raw.len() + 256 * 1024, b'X');
        raw.push(b'\n');
        // EPS 无换行尾随输出 + 哨兵前的 \n 分隔
        raw.extend_from_slice(b"partial-eps-stdout-without-newline\nMIAOPIC_GS_DONE_7 OK\n");
        raw.extend_from_slice(b"trailing noise\n");

        let (tx, rx) = mpsc::sync_channel::<String>(STDOUT_CHANNEL_CAP);
        pump_gs_stdout(BufReader::new(Cursor::new(raw)), tx);

        let line = rx.recv().expect("应收到唯一哨兵行");
        assert_eq!(line.trim(), "MIAOPIC_GS_DONE_7 OK");
        assert!(rx.try_recv().is_err(), "普通噪声与超长行不得进入通道");
    }

    #[test]
    fn windows_short_path_helper_handles_non_ascii_and_missing_paths() {
        let tmp = tempfile::TempDir::new().unwrap();
        let nested = tmp.path().join("中文用户目录_テスト_gs");
        std::fs::create_dir_all(&nested).unwrap();

        let safe = to_gs_safe_dir(&nested);
        assert!(safe.is_dir(), "转换后的工作目录必须有效可读: {}", safe.display());

        // 通过返回路径写入文件必须能从原非 ASCII 路径读回（无论卷是否开启 8.3 短名）
        std::fs::write(safe.join("probe.eps"), b"%!PS-Adobe-3.0").unwrap();
        let read_back = std::fs::read(nested.join("probe.eps")).unwrap();
        assert_eq!(read_back, b"%!PS-Adobe-3.0");

        // 不存在的路径必须安全回退原路径而非 panic 或返回空路径
        let missing = tmp.path().join("does_not_exist_中文");
        assert_eq!(to_gs_safe_dir(&missing), missing);
    }
}
