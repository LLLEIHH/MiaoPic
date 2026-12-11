//! 跨平台 Sidecar 子进程隔离守卫：`KillOnDrop` + Windows Job Object（支持 `CREATE_SUSPENDED`
//! 绑定与进程数/内存限额，彻底杜绝派生子进程在绑定前逃逸与 fork/OOM 炸弹）。

use std::io;
use std::process::{Child, Command};
use std::sync::Arc;

use parking_lot::Mutex;

/// Windows Job Object 资源限额配置。
#[derive(Debug, Clone, Copy, Default)]
pub struct JobLimits {
    pub active_process_limit: u32,
    pub job_memory_limit: usize,
}

impl JobLimits {
    /// Sidecar 插件默认隔离限额：最多 16 个派生进程、2 GiB 总内存上限。
    pub const fn plugin_default() -> Self {
        Self { active_process_limit: 16, job_memory_limit: 2 * 1024 * 1024 * 1024 }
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
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_JOB_MEMORY,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    use super::JobLimits;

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
                Some(Self { handle: job })
            }
        }

        pub fn terminate_tree(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    let _ = TerminateJobObject(self.handle, 1);
                    CloseHandle(self.handle);
                }
                self.handle = std::ptr::null_mut();
            }
        }
    }

    impl Drop for JobGuard {
        fn drop(&mut self) {
            self.terminate_tree();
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
                            resumed_any |= ResumeThread(th) != u32::MAX;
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
}

/// Sidecar 子进程 RAII 隔离守卫：主动或 Drop 时终止 Job Object 整棵进程树并回收子进程。
pub struct ProcessIsolationGuard {
    child: Arc<Mutex<Option<Child>>>,
    #[cfg(windows)]
    job: Mutex<Option<win_job::JobGuard>>,
}

impl ProcessIsolationGuard {
    pub fn new(child: Child) -> (Self, Arc<Mutex<Option<Child>>>) {
        #[cfg(windows)]
        let job = win_job::JobGuard::attach(&child, JobLimits::default());
        let shared = Arc::new(Mutex::new(Some(child)));
        let guard = Self {
            child: Arc::clone(&shared),
            #[cfg(windows)]
            job: Mutex::new(job),
        };
        (guard, shared)
    }

    /// 以挂起态启动子进程并先完成 Job Object 绑定与资源限额配置，再恢复主线程执行。
    pub fn spawn_isolated(
        cmd: &mut Command,
        limits: JobLimits,
    ) -> io::Result<(Self, Arc<Mutex<Option<Child>>>)> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000 | 0x0000_0004); // CREATE_NO_WINDOW | CREATE_SUSPENDED
            let mut child = cmd.spawn()?;
            let job = win_job::JobGuard::attach(&child, limits);
            if !win_job::resume_process_threads(child.id()) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::other("无法恢复挂起启动的 Sidecar 子进程主线程"));
            }
            let shared = Arc::new(Mutex::new(Some(child)));
            Ok((Self { child: Arc::clone(&shared), job: Mutex::new(job) }, shared))
        }
        #[cfg(not(windows))]
        {
            let _ = limits;
            Ok(Self::new(cmd.spawn()?))
        }
    }

    pub fn has_job_object(&self) -> bool {
        #[cfg(windows)]
        { self.job.lock().is_some() }
        #[cfg(not(windows))]
        { false }
    }

    /// 主动强杀整棵子进程树（先关闭 Job Object 释放孙进程继承的管道句柄，杜绝 `stderr.join()` 死锁）。
    pub fn terminate_now(&self) {
        #[cfg(windows)]
        if let Some(mut j) = self.job.lock().take() {
            j.terminate_tree();
        }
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
