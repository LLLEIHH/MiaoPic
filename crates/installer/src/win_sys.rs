//! Windows 平台集成：目录选择器、原生 COM 快捷方式、卸载注册表项、降权启动与安全卸载自清理。

use std::ffi::{c_void, OsStr};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, MAX_PATH};
use windows_sys::Win32::Security::{
    DuplicateTokenEx, GetTokenInformation, SecurityImpersonation, TokenElevation, TokenPrimary,
    TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
    TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    REG_DWORD, REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessWithTokenW, GetCurrentProcess, OpenProcess, OpenProcessToken,
    PROCESS_INFORMATION, PROCESS_QUERY_INFORMATION, STARTUPINFOW,
};
use windows_sys::Win32::UI::Shell::{
    BROWSEINFOW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, FOLDERID_Desktop, FOLDERID_Programs,
    SHBrowseForFolderW, SHGetKnownFolderPath, SHGetPathFromIDListW, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetShellWindow, GetWindowThreadProcessId, SW_SHOWNORMAL,
};

use crate::archive::UNINSTALLER_EXE_NAME;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const UNINSTALL_REG_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\MiaoPic";

const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_C000_000000000046);
const IID_ISHELL_LINK_W: GUID = GUID::from_u128(0x000214F9_0000_0000_C000_000000000046);
const IID_IPERSIST_FILE: GUID = GUID::from_u128(0x0000010B_0000_0000_C000_000000000046);

#[repr(C)]
struct IShellLinkWVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    _pad1: [*const c_void; 4],
    set_description: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT,
    _get_working_directory: *const c_void,
    set_working_directory: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT,
    _pad2: [*const c_void; 7],
    set_icon_location: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> HRESULT,
    _pad3: [*const c_void; 2],
    set_path: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT,
}

#[repr(C)]
struct IPersistFileVtbl {
    _pad1: [*const c_void; 2],
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    _pad2: [*const c_void; 3],
    save: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> HRESULT,
    _pad3: [*const c_void; 2],
}

pub fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn existing_ancestor(path: &Path) -> PathBuf {
    let mut cur = path.to_path_buf();
    while !cur.exists() && cur.pop() {}
    cur
}

fn check_hr(hr: HRESULT, label: &str) -> Result<(), String> {
    if hr < 0 {
        Err(format!("{label} 失败 (0x{:08X})", hr as u32))
    } else {
        Ok(())
    }
}

/// 通过 `SHGetKnownFolderPath` 解析系统真实已知目录（兼容 OneDrive 桌面重定向）。
fn known_folder_path(folder_id: &GUID) -> Option<PathBuf> {
    unsafe {
        let mut raw_ptr: *mut u16 = std::ptr::null_mut();
        if SHGetKnownFolderPath(folder_id, 0, std::ptr::null_mut(), &mut raw_ptr) < 0 || raw_ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *raw_ptr.add(len) != 0 {
            len += 1;
        }
        let path = PathBuf::from(String::from_utf16_lossy(std::slice::from_raw_parts(raw_ptr, len)));
        CoTaskMemFree(raw_ptr as *const c_void);
        Some(path)
    }
}

fn start_menu_fallback() -> Option<PathBuf> {
    std::env::var("APPDATA")
        .ok()
        .map(|p| PathBuf::from(p).join(r"Microsoft\Windows\Start Menu\Programs"))
}

/// 默认用户级安装目录（无需 UAC 提权）：`%LOCALAPPDATA%\Programs\MiaoPic`。
pub fn default_install_dir() -> PathBuf {
    std::env::var("LOCALAPPDATA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|local| PathBuf::from(local).join("Programs").join("MiaoPic"))
        .unwrap_or_else(|| PathBuf::from(r"C:\Users\Public\MiaoPic"))
}

/// 查询目标路径所在磁盘的可用字节数（若目录尚未创建，自动向上查找已存在祖先目录）。
pub fn free_space_bytes(path: &Path) -> Option<u64> {
    let anc = existing_ancestor(path);
    let query = if anc.as_os_str().is_empty() { PathBuf::from(r"C:\") } else { anc };
    let wide = to_wide_null(&query.to_string_lossy());
    let mut avail: u64 = 0;
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(avail)
}

/// RAII COM STA 守卫：`SHBrowseForFolderW` 与 `IShellLinkW` 均要求当前线程已初始化 STA；
/// 离开作用域时自动配对调用 `CoUninitialize()`（`RPC_E_CHANGED_MODE` 失败时不误释放）。
struct ComStaGuard {
    need_uninit: bool,
}

impl ComStaGuard {
    fn init() -> Self {
        let hr = unsafe {
            CoInitializeEx(
                std::ptr::null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            )
        };
        Self { need_uninit: hr >= 0 }
    }
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.need_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// 弹出 Windows 原生文件夹选择对话框。
pub fn pick_install_folder(owner_hwnd: isize) -> Option<PathBuf> {
    let _com = ComStaGuard::init();
    let title = to_wide_null("选择 MiaoPic 安装目录");
    let mut display = [0u16; MAX_PATH as usize];
    let bi = BROWSEINFOW {
        hwndOwner: owner_hwnd as *mut c_void,
        pidlRoot: std::ptr::null_mut(),
        pszDisplayName: display.as_mut_ptr(),
        lpszTitle: title.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        lpfn: None,
        lParam: 0,
        iImage: 0,
    };
    unsafe {
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return None;
        }
        let mut out = [0u16; MAX_PATH as usize];
        let ok = SHGetPathFromIDListW(pidl, out.as_mut_ptr());
        CoTaskMemFree(pidl as *const c_void);
        if ok == 0 {
            return None;
        }
        let len = out.iter().position(|&c| c == 0).unwrap_or(out.len());
        let picked = PathBuf::from(String::from_utf16_lossy(&out[..len]));
        Some(if picked.file_name().and_then(|n| n.to_str()) == Some("MiaoPic") {
            picked
        } else {
            picked.join("MiaoPic")
        })
    }
}

/// 使用原生 COM `IShellLinkW` + `IPersistFile` 直接写入 `.lnk` 文件（STA 隔离，零 PowerShell 子进程开销）。
fn create_lnk_com(lnk_path: &Path, target_exe: &Path, working_dir: &Path, description: &str) -> Result<(), String> {
    let _com = ComStaGuard::init();
    unsafe {
        let mut shell_link: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(
            &CLSID_SHELL_LINK,
            std::ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ISHELL_LINK_W,
            &mut shell_link,
        );
        check_hr(hr, "CoCreateInstance(IShellLinkW)")?;
        if shell_link.is_null() {
            return Err("CoCreateInstance(IShellLinkW) 返回空指针".into());
        }

        let vtbl = &*(*(shell_link as *const *const IShellLinkWVtbl));
        let (target_w, dir_w, desc_w, lnk_w) = (
            to_wide_null(&target_exe.to_string_lossy()),
            to_wide_null(&working_dir.to_string_lossy()),
            to_wide_null(description),
            to_wide_null(&lnk_path.to_string_lossy()),
        );

        let step = (|| -> Result<(), String> {
            check_hr((vtbl.set_path)(shell_link, target_w.as_ptr()), "IShellLinkW::SetPath")?;
            check_hr((vtbl.set_working_directory)(shell_link, dir_w.as_ptr()), "IShellLinkW::SetWorkingDirectory")?;
            check_hr((vtbl.set_icon_location)(shell_link, target_w.as_ptr(), 0), "IShellLinkW::SetIconLocation")?;
            check_hr((vtbl.set_description)(shell_link, desc_w.as_ptr()), "IShellLinkW::SetDescription")?;

            let mut persist_file: *mut c_void = std::ptr::null_mut();
            check_hr(
                (vtbl.query_interface)(shell_link, &IID_IPERSIST_FILE, &mut persist_file),
                "QueryInterface(IPersistFile)",
            )?;
            if persist_file.is_null() {
                return Err("QueryInterface(IPersistFile) 返回空指针".into());
            }
            let pf_vtbl = &*(*(persist_file as *const *const IPersistFileVtbl));
            let hr_save = (pf_vtbl.save)(persist_file, lnk_w.as_ptr(), 1);
            (pf_vtbl.release)(persist_file);
            check_hr(hr_save, "IPersistFile::Save")
        })();

        (vtbl.release)(shell_link);
        step
    }
}

/// 创建桌面与开始菜单快捷方式（原生 COM `IShellLinkW` + `SHGetKnownFolderPath`）。
pub fn create_shortcuts(install_dir: &Path, desktop: bool, start_menu: bool) -> Result<(), String> {
    if !desktop && !start_menu {
        return Ok(());
    }
    let exe = install_dir.join("MiaoPic.exe");
    let desc = "MiaoPic 桌面素材与白板管理工具";

    if desktop {
        let dir = known_folder_path(&FOLDERID_Desktop)
            .or_else(|| std::env::var("USERPROFILE").ok().map(|p| PathBuf::from(p).join("Desktop")))
            .ok_or_else(|| "无法定位系统桌面目录".to_string())?;
        create_lnk_com(&dir.join("MiaoPic.lnk"), &exe, install_dir, desc)?;
    }
    if start_menu {
        let dir = known_folder_path(&FOLDERID_Programs)
            .or_else(start_menu_fallback)
            .ok_or_else(|| "无法定位开始菜单程序目录".to_string())?
            .join("MiaoPic");
        fs::create_dir_all(&dir).map_err(|e| format!("创建开始菜单目录失败: {e}"))?;
        create_lnk_com(&dir.join("MiaoPic.lnk"), &exe, install_dir, desc)?;
    }
    Ok(())
}

/// 删除桌面与开始菜单快捷方式（通过 `SHGetKnownFolderPath` 兼容 OneDrive 桌面重定向）。
pub fn remove_shortcuts() {
    for dir in [
        known_folder_path(&FOLDERID_Desktop),
        std::env::var("USERPROFILE").ok().map(|p| PathBuf::from(p).join("Desktop")),
    ]
    .into_iter()
    .flatten()
    {
        let _ = fs::remove_file(dir.join("MiaoPic.lnk"));
    }
    for dir in [known_folder_path(&FOLDERID_Programs), start_menu_fallback()]
        .into_iter()
        .flatten()
    {
        let menu = dir.join("MiaoPic");
        let _ = fs::remove_file(menu.join("MiaoPic.lnk"));
        let _ = fs::remove_dir(&menu);
    }
}

unsafe fn set_reg_sz(hkey: HKEY, name: &str, val: &str) {
    let (wn, wv) = (to_wide_null(name), to_wide_null(val));
    RegSetValueExW(hkey, wn.as_ptr(), 0, REG_SZ, wv.as_ptr() as *const u8, (wv.len() * 2) as u32);
}

unsafe fn set_reg_dword(hkey: HKEY, name: &str, val: u32) {
    let wn = to_wide_null(name);
    RegSetValueExW(hkey, wn.as_ptr(), 0, REG_DWORD, (&val as *const u32) as *const u8, 4);
}

/// 注册 Windows「应用和功能」卸载信息（HKCU，免管理员权限）。
pub fn write_uninstall_registry(install_dir: &Path, version: &str, estimated_size_kb: u32) -> Result<(), String> {
    let subkey = to_wide_null(UNINSTALL_REG_SUBKEY);
    let mut hkey: HKEY = std::ptr::null_mut();
    let rc = unsafe { RegCreateKeyW(HKEY_CURRENT_USER, subkey.as_ptr(), &mut hkey) };
    if rc != 0 {
        return Err(format!("写入卸载注册表失败 (code {rc})"));
    }
    let icon = format!("{},0", install_dir.join("MiaoPic.exe").to_string_lossy());
    let dir_s = install_dir.to_string_lossy().into_owned();
    let uninst = format!("\"{}\" --uninstall", install_dir.join(UNINSTALLER_EXE_NAME).to_string_lossy());
    unsafe {
        for (k, v) in [
            ("DisplayName", "MiaoPic"),
            ("DisplayVersion", version),
            ("Publisher", "MiaoPic Contributors"),
            ("DisplayIcon", icon.as_str()),
            ("InstallLocation", dir_s.as_str()),
            ("UninstallString", uninst.as_str()),
        ] {
            set_reg_sz(hkey, k, v);
        }
        for (k, v) in [("NoModify", 1), ("NoRepair", 1), ("EstimatedSize", estimated_size_kb)] {
            set_reg_dword(hkey, k, v);
        }
        RegCloseKey(hkey);
    }
    Ok(())
}

/// 清理 Windows 卸载注册表项。
pub fn delete_uninstall_registry() {
    let subkey = to_wide_null(UNINSTALL_REG_SUBKEY);
    unsafe {
        RegDeleteTreeW(HKEY_CURRENT_USER, subkey.as_ptr());
    }
}

/// 检测当前进程是否已具备管理员（UAC 提权）权限。
pub fn is_process_elevated() -> bool {
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let (mut elev, mut ret_len) = (TOKEN_ELEVATION { TokenIsElevated: 0 }, 0u32);
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elev as *mut _ as *mut _,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        );
        CloseHandle(token);
        ok != 0 && elev.TokenIsElevated != 0
    }
}

/// 探测目标安装目录（或其最近已存在父目录）当前是否可写，用于决定是否按需触发 UAC 提权。
pub fn probe_dir_writable(dest: &Path) -> std::io::Result<()> {
    let probe = existing_ancestor(dest).join(format!(".miaopic-write-probe-{}.tmp", std::process::id()));
    let f = fs::OpenOptions::new().write(true).create_new(true).open(&probe)?;
    drop(f);
    let _ = fs::remove_file(&probe);
    Ok(())
}

/// 通过 Windows UAC（`ShellExecuteW("runas")`）以管理员身份重新启动本安装器并无缝延续当前操作。
pub fn relaunch_elevated(owner_hwnd: isize, exe_path: &Path, args: &str) -> Result<(), String> {
    let (verb, file, params) = (to_wide_null("runas"), to_wide_null(&exe_path.to_string_lossy()), to_wide_null(args));
    let rc = unsafe {
        ShellExecuteW(
            owner_hwnd as *mut c_void,
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        ) as isize
    };
    if rc > 32 {
        Ok(())
    } else {
        Err("已取消管理员授权。如需安装到系统受保护目录请允许 UAC 提权，或点击「返回重试」并更改到其他目录（如 D:\\MiaoPic）。".into())
    }
}

/// 当安装器处于 UAC 提权态时，复制桌面 Explorer 的普通权限令牌启动 `MiaoPic.exe`，保护拖放 UIPI。
fn launch_via_explorer_token(exe: &Path, install_dir: &Path) -> bool {
    unsafe {
        let shell_hwnd = GetShellWindow();
        let mut shell_pid: u32 = 0;
        if shell_hwnd.is_null() {
            return false;
        }
        GetWindowThreadProcessId(shell_hwnd, &mut shell_pid);
        let shell_proc = if shell_pid != 0 { OpenProcess(PROCESS_QUERY_INFORMATION, 0, shell_pid) } else { std::ptr::null_mut() };
        if shell_proc.is_null() {
            return false;
        }
        let mut shell_token: HANDLE = std::ptr::null_mut();
        let ok_tok = OpenProcessToken(shell_proc, TOKEN_DUPLICATE, &mut shell_token);
        CloseHandle(shell_proc);
        if ok_tok == 0 || shell_token.is_null() {
            return false;
        }
        let mut primary_token: HANDLE = std::ptr::null_mut();
        let access = TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_DUPLICATE | TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_SESSIONID;
        let ok_dup = DuplicateTokenEx(shell_token, access, std::ptr::null(), SecurityImpersonation, TokenPrimary, &mut primary_token);
        CloseHandle(shell_token);
        if ok_dup == 0 || primary_token.is_null() {
            return false;
        }

        let (exe_w, dir_w) = (to_wide_null(&exe.to_string_lossy()), to_wide_null(&install_dir.to_string_lossy()));
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let ok_create = CreateProcessWithTokenW(
            primary_token, 0, exe_w.as_ptr(), std::ptr::null_mut(), 0,
            std::ptr::null(), dir_w.as_ptr(), &si, &mut pi,
        );
        CloseHandle(primary_token);
        if ok_create != 0 {
            if !pi.hProcess.is_null() { CloseHandle(pi.hProcess); }
            if !pi.hThread.is_null() { CloseHandle(pi.hThread); }
            true
        } else {
            false
        }
    }
}

/// 安装完成后拉起 MiaoPic 主程序（提权安装时自动降权为普通桌面权限，保护拖放 UIPI）。
pub fn launch_installed_app(install_dir: &Path) -> Result<(), String> {
    let exe = install_dir.join("MiaoPic.exe");
    if is_process_elevated() && launch_via_explorer_token(&exe, install_dir) {
        return Ok(());
    }
    Command::new(&exe)
        .current_dir(install_dir)
        .spawn()
        .map_err(|e| format!("启动 MiaoPic 失败: {e}"))?;
    Ok(())
}

/// 卸载退出后仅延迟清理卸载器自身、`install-manifest.json` 及运行期锁定的同目录 MSVC CRT DLL；
/// 通过环境变量 `MIAOPIC_CLEANUP_DIR` 传入静态脚本（严禁字符串拼接，防 PowerShell 5.1 智能引号注入）。
pub fn schedule_cleanup_dir(install_dir: &Path) {
    const CLEANUP_SCRIPT: &str = "\
$dir = $env:MIAOPIC_CLEANUP_DIR
if ([string]::IsNullOrWhiteSpace($dir)) { exit 0 }
$names = @('Uninstall MiaoPic.exe', 'install-manifest.json', 'vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll', 'msvcp140_1.dll', 'msvcp140_2.dll')
for ($i = 0; $i -lt 24; $i++) {
    $left = 0
    foreach ($n in $names) {
        $f = Join-Path -Path $dir -ChildPath $n
        if (Test-Path -LiteralPath $f) {
            Remove-Item -LiteralPath $f -Force -ErrorAction SilentlyContinue
            if (Test-Path -LiteralPath $f) { $left++ }
        }
    }
    if ($left -eq 0) { break }
    Start-Sleep -Milliseconds 250
}
if (Test-Path -LiteralPath $dir) {
    $rem = @(Get-ChildItem -LiteralPath $dir -Force -ErrorAction SilentlyContinue)
    if ($rem.Count -eq 0) { Remove-Item -LiteralPath $dir -ErrorAction SilentlyContinue }
}";
    // CREATE_NO_WINDOW 已在内核态抑制控制台窗口；避免叠加 `-WindowStyle Hidden`（在受限/非交互会话下会导致 powershell 挂起 30s 并以 -1 退出）
    let _ = Command::new("powershell.exe")
        .current_dir(std::env::temp_dir())
        .env("MIAOPIC_CLEANUP_DIR", install_dir)
        .args(["-NoProfile", "-NonInteractive", "-InputFormat", "None", "-Command", CLEANUP_SCRIPT])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}
