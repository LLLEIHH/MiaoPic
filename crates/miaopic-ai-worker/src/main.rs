//! `miaopic-ai-worker` 独立本地推理 Sidecar 可执行文件。
//!
//! Windows 端动态加载同目录下的 `miaopic_ffi.dll` 并调用 `miaopic_ai_worker_run_cli`，
//! 与桌面端共享同一套 `miaopic-core` 编译产物，既保持独立 OS 子进程 / Job Object / 空闲自动退出
//! 100% 释放显存，又避免安装包内重复静态打包 ~17.7 MB 二进制。

#![deny(clippy::all)]

#[cfg(windows)]
fn main() {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;

    type RunFn = unsafe extern "C" fn() -> i32;

    const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryExW(
            lp_lib_file_name: *const u16,
            h_file: *mut c_void,
            dw_flags: u32,
        ) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *const c_void;
    }

    let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .filter(|p| p.is_absolute())
    else {
        eprintln!("miaopic-ai-worker: failed to resolve absolute executable directory");
        std::process::exit(2);
    };

    let dll_path = exe_dir.join("miaopic_ffi.dll");
    let wide: Vec<u16> = dll_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let module = unsafe {
        LoadLibraryExW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    };

    if module.is_null() {
        eprintln!(
            "miaopic-ai-worker: failed to load miaopic_ffi.dll next to {}",
            exe_dir.display()
        );
        std::process::exit(2);
    }

    let sym = unsafe { GetProcAddress(module, c"miaopic_ai_worker_run_cli".as_ptr().cast()) };
    if sym.is_null() {
        eprintln!(
            "miaopic-ai-worker: miaopic_ai_worker_run_cli export not found in miaopic_ffi.dll"
        );
        std::process::exit(3);
    }

    let run: RunFn = unsafe { std::mem::transmute(sym) };
    let code = unsafe { run() };
    std::process::exit(code);
}

#[cfg(not(windows))]
fn main() {
    std::process::exit(miaopic_ai_worker::worker_cli::run_from_env());
}
