//! 跨平台 Sidecar 子进程隔离守卫：`KillOnDrop` + Windows Job Object 崩溃/超时进程树强杀。

use std::process::Child;
use std::sync::Arc;

use parking_lot::Mutex;

#[cfg(windows)]
mod win_job {
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    /// Windows Job Object RAII 句柄：关闭句柄时由内核级联终止整个子进程树，杜绝僵尸与孤儿进程。
    pub struct JobGuard {
        handle: HANDLE,
    }

    // SAFETY: Windows 内核 Job 句柄可安全跨线程传递并在销毁时由单线程 CloseHandle 关闭。
    unsafe impl Send for JobGuard {}
    unsafe impl Sync for JobGuard {}

    impl JobGuard {
        pub fn attach(child: &Child) -> Option<Self> {
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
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
        let job = win_job::JobGuard::attach(&child);

        let shared = Arc::new(Mutex::new(Some(child)));
        let guard = Self {
            child: Arc::clone(&shared),
            #[cfg(windows)]
            _job: job,
        };
        (guard, shared)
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
