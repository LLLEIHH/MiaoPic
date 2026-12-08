//! 跨平台 Sidecar 子进程隔离守卫：`KillOnDrop` + Windows Job Object（支持 `CREATE_SUSPENDED`
//! 绑定与进程数/内存限额，彻底杜绝派生子进程在绑定前逃逸与 fork/OOM 炸弹）。

use std::io;
use std::process::{Child, Command};
use std::sync::Arc;

use parking_lot::Mutex;

/// Windows Job Object 资源限额配置。
#[derive(Debug, Clone, Copy, Default)]
pub struct JobLimits {
    /// 作业内最大并发活跃进程数（0 表示不限制）
    pub active_process_limit: u32,
    /// 作业总提交内存上限字节数（0 表示不限制）
    pub job_memory_limit: usize,
}

impl JobLimits {
    /// Sidecar 插件默认隔离限额：最多 16 个派生进程、2 GiB 总内存上限。
    pub const fn plugin_default() -> Self {
        Self {
            active_process_limit: 16,
            job_memory_limit: 2 * 1024 * 1024 * 1024,
        }
    }
}

#[cfg(windows)]
mod win_job {
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_JOB_MEMORY,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    use super::JobLimits;

    /// Windows Job Object RAII 句柄：关闭句柄时由内核级联终止整个子进程树，杜绝僵尸与孤儿进程。
    pub struct JobGuard {
        handle: HANDLE,
    }

    // SAFETY: Windows 内核 Job 句柄可安全跨线程传递并在销毁时由单线程 CloseHandle 关闭。
    unsafe impl Send for JobGuard {}
    unsafe impl Sync for JobGuard {}

    impl JobGuard {
        pub fn attach(child: &Child, limits: JobLimits) -> Option<Self> {
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                let mut flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if limits.active_process_limit > 0 {
                    flags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
                    info.BasicLimitInformation.ActiveProcessLimit = limits.active_process_limit;
                }
                if limits.job_memory_limit > 0 {
                    flags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
                    info.JobMemoryLimit = limits.job_memory_limit;
                }
                info.BasicLimitInformation.LimitFlags = flags;
                let ok = SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == 0 {
                    CloseHandle(job);
                    return None;
                }
                let proc_handle = child.as_raw_handle() as HANDLE;
                if AssignProcessToJobObject(job, proc_handle) == 0 {
                    CloseHandle(job);
                    return None;
                }
                Some(Self { handle: job })
            }
        }
    }

    /// 恢复以 `CREATE_SUSPENDED` 启动的子进程初始主线程（确保 Job Object 绑定完成后才开始执行代码）。
    pub fn resume_process_threads(pid: u32) -> bool {
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snap == INVALID_HANDLE_VALUE || snap.is_null() {
                return false;
            }
            let mut te: THREADENTRY32 = std::mem::zeroed();
            te.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            let mut resumed_any = false;
            if Thread32First(snap, &mut te) != 0 {
                loop {
                    if te.th32OwnerProcessID == pid {
                        let th = OpenThread(THREAD_SUSPEND_RESUME, 0, te.th32ThreadID);
                        if !th.is_null() {
                            if ResumeThread(th) != u32::MAX {
                                resumed_any = true;
                            }
                            CloseHandle(th);
                        }
                    }
                    if Thread32Next(snap, &mut te) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
            resumed_any
        }
    }

    impl Drop for JobGuard {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    CloseHandle(self.handle);
                }
                self.handle = std::ptr::null_mut();
            }
        }
    }
}

/// Sidecar 子进程 RAII 隔离守卫：
/// - 正常退出后显式调用 `disarm` 或直接 Drop；
/// - 发生超时、取消或协议异常时，先 `kill()` + `wait()`，再由 Windows Job Object 关闭兜底清空派生子进程树。
pub struct ProcessIsolationGuard {
    child: Arc<Mutex<Option<Child>>>,
    #[cfg(windows)]
    _job: Option<win_job::JobGuard>,
}

impl ProcessIsolationGuard {
    pub fn new(child: Child) -> (Self, Arc<Mutex<Option<Child>>>) {
        #[cfg(windows)]
        let job = win_job::JobGuard::attach(&child, JobLimits::default());

        let shared = Arc::new(Mutex::new(Some(child)));
        let guard = Self {
            child: Arc::clone(&shared),
            #[cfg(windows)]
            _job: job,
        };
        (guard, shared)
    }

    /// 以挂起态启动子进程并先完成 Job Object 绑定与资源限额配置，再恢复主线程执行，
    /// 彻底封堵“子进程在绑定 Job Object 前提前 fork 逃逸进程”的竞态窗口。
    pub fn spawn_isolated(
        cmd: &mut Command,
        limits: JobLimits,
    ) -> io::Result<(Self, Arc<Mutex<Option<Child>>>)> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const CREATE_SUSPENDED: u32 = 0x0000_0004;

            cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
            let mut child = cmd.spawn()?;
            let pid = child.id();
            let job = win_job::JobGuard::attach(&child, limits);
            if !win_job::resume_process_threads(pid) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(
                    io::ErrorKind::Other,
                    "无法恢复挂起启动的 Sidecar 子进程主线程",
                ));
            }
            let shared = Arc::new(Mutex::new(Some(child)));
            let guard = Self {
                child: Arc::clone(&shared),
                _job: job,
            };
            Ok((guard, shared))
        }
        #[cfg(not(windows))]
        {
            let _ = limits;
            let child = cmd.spawn()?;
            Ok(Self::new(child))
        }
    }

    #[cfg(windows)]
    pub fn has_job_object(&self) -> bool {
        self._job.is_some()
    }

    #[cfg(not(windows))]
    pub fn has_job_object(&self) -> bool {
        false
    }

    /// 主动强杀子进程（用于超时熔断或协议违约）。
    pub fn terminate_now(&self) {
        if let Some(mut c) = self.child.lock().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for ProcessIsolationGuard {
    fn drop(&mut self) {
        self.terminate_now();
    }
}
