//! `miaopic-mcp` 独立 stdio 桥接可执行文件。
//!
//! Windows 端动态加载同目录下的 `miaopic_ffi.dll` 并调用 `miaopic_mcp_run_stdio_cli`，
//! 与桌面端共享同一套 `miaopic-core` / `miaopic-ai` / `miaopic-mcp` 编译产物，
//! 既完整支持“桌面在线 HTTP 透明代理 + 离线 headless SQLite WAL 回退”，又避免安装包内重复打包 ~25 MB 二进制。

#[cfg(windows)]
fn main() {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;

    type RunFn = unsafe extern "C" fn() -> i32;

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *const c_void;
    }

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));

    let candidates = [
        exe_dir.join("miaopic_ffi.dll"),
        PathBuf::from("miaopic_ffi.dll"),
    ];

    let mut module: *mut c_void = std::ptr::null_mut();
    for path in &candidates {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let h = unsafe { LoadLibraryW(wide.as_ptr()) };
        if !h.is_null() {
            module = h;
            break;
        }
    }

    if module.is_null() {
        eprintln!(
            "miaopic-mcp: failed to load miaopic_ffi.dll next to {}",
            exe_dir.display()
        );
        std::process::exit(2);
    }

    let sym = unsafe { GetProcAddress(module, c"miaopic_mcp_run_stdio_cli".as_ptr().cast()) };
    if sym.is_null() {
        eprintln!("miaopic-mcp: miaopic_mcp_run_stdio_cli export not found in miaopic_ffi.dll");
        std::process::exit(3);
    }

    let run: RunFn = unsafe { std::mem::transmute(sym) };
    let code = unsafe { run() };
    std::process::exit(code);
}

#[cfg(not(windows))]
fn main() {
    std::process::exit(miaopic_mcp::stdio_cli::run_from_env());
}
