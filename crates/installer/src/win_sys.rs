//! Windows 平台集成：目录选择器、原生 COM 快捷方式、卸载注册表项、降权启动与安全卸载自清理。

use std::ffi::{c_void, OsStr};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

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
    COINIT_APARTMENTTHREADED,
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

use crate::archive::{INSTALL_MANIFEST_NAME, UNINSTALLER_EXE_NAME};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const UNINSTALL_REG_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\MiaoPic";

const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_C000_000000000046);
const IID_ISHELL_LINK_W: GUID = GUID::from_u128(0x000214F9_0000_0000_C000_000000000046);
const IID_IPERSIST_FILE: GUID = GUID::from_u128(0x0000010B_0000_0000_C000_000000000046);

#[repr(C)]
struct IShellLinkWVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    _get_path: *const c_void,
    _get_id_list: *const c_void,
    _set_id_list: *const c_void,
    _get_description: *const c_void,
    set_description: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT,
    _get_working_directory: *const c_void,
    set_working_directory: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT,
    _get_arguments: *const c_void,
    _set_arguments: *const c_void,
    _get_hotkey: *const c_void,
    _set_hotkey: *const c_void,
    _get_show_cmd: *const c_void,
    _set_show_cmd: *const c_void,
    _get_icon_location: *const c_void,
    set_icon_location: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> HRESULT,
    _set_relative_path: *const c_void,
    _resolve: *const c_void,
    set_path: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT,
}

#[repr(C)]
struct IPersistFileVtbl {
    _query_interface: *const c_void,
    _add_ref: *const c_void,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    _get_class_id: *const c_void,
    _is_dirty: *const c_void,
    _load: *const c_void,
    save: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> HRESULT,
    _save_completed: *const c_void,
    _get_cur_file: *const c_void,
}

pub fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// 通过 `SHGetKnownFolderPath` 解析系统真实已知目录（兼容 OneDrive 桌面重定向与任意自定义路径）。
fn known_folder_path(folder_id: &GUID) -> Option<PathBuf> {
    unsafe {
        let mut raw_ptr: *mut u16 = std::ptr::null_mut();
        let hr = SHGetKnownFolderPath(folder_id, 0, std::ptr::null_mut(), &mut raw_ptr);
        if hr < 0 || raw_ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *raw_ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(raw_ptr, len);
        let path = PathBuf::from(String::from_utf16_lossy(slice));
        CoTaskMemFree(raw_ptr as *const c_void);
        Some(path)
    }
}

/// 默认用户级安装目录（无需 UAC 提权）：`%LOCALAPPDATA%\Programs\MiaoPic`。
pub fn default_install_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if !local.trim().is_empty() {
            return PathBuf::from(local).join("Programs").join("MiaoPic");
        }
    }
    PathBuf::from(r"C:\Users\Public\MiaoPic")
}

/// 查询目标路径所在磁盘的可用字节数（若目录尚未创建，自动向上查找已存在祖先目录）。
pub fn free_space_bytes(path: &Path) -> Option<u64> {
    let mut cur = path.to_path_buf();
    while !cur.exists() {
        if !cur.pop() {
            break;
        }
    }
    let query = if cur.as_os_str().is_empty() {
        PathBuf::from(r"C:\")
    } else {
        cur
    };
    let wide = to_wide_null(&query.to_string_lossy());
    let mut avail: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut avail as *mut u64,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok != 0 {
        Some(avail)
    } else {
        None
    }
}

/// 弹出 Windows 原生文件夹选择对话框。
pub fn pick_install_folder(owner_hwnd: isize) -> Option<PathBuf> {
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
        if picked.file_name().and_then(|n| n.to_str()) == Some("MiaoPic") {
            Some(picked)
        } else {
            Some(picked.join("MiaoPic"))
        }
    }
}

/// 使用原生 COM `IShellLinkW` + `IPersistFile` 直接写入 `.lnk` 文件（零 PowerShell 子进程开销）。
fn create_lnk_com(
    lnk_path: &Path,
    target_exe: &Path,
    working_dir: &Path,
    description: &str,
) -> Result<(), String> {
    unsafe {
        let hr_init = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let need_uninit = hr_init >= 0; // S_OK or S_FALSE

        let res = (|| -> Result<(), String> {
            let mut shell_link: *mut c_void = std::ptr::null_mut();
            let hr = CoCreateInstance(
                &CLSID_SHELL_LINK,
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_ISHELL_LINK_W,
                &mut shell_link,
            );
            if hr < 0 || shell_link.is_null() {
                return Err(format!("CoCreateInstance(IShellLinkW) 失败 (0x{:08X})", hr as u32));
            }

            let vtbl = &*(*(shell_link as *const *const IShellLinkWVtbl));
            let target_w = to_wide_null(&target_exe.to_string_lossy());
            let dir_w = to_wide_null(&working_dir.to_string_lossy());
            let desc_w = to_wide_null(description);
            let lnk_w = to_wide_null(&lnk_path.to_string_lossy());

            let step = (|| -> Result<(), String> {
                let hr1 = (vtbl.set_path)(shell_link, target_w.as_ptr());
                if hr1 < 0 {
                    return Err(format!("IShellLinkW::SetPath 失败 (0x{:08X})", hr1 as u32));
                }
                let hr2 = (vtbl.set_working_directory)(shell_link, dir_w.as_ptr());
                if hr2 < 0 {
                    return Err(format!(
                        "IShellLinkW::SetWorkingDirectory 失败 (0x{:08X})",
                        hr2 as u32
                    ));
                }
                let hr3 = (vtbl.set_icon_location)(shell_link, target_w.as_ptr(), 0);
                if hr3 < 0 {
                    return Err(format!(
                        "IShellLinkW::SetIconLocation 失败 (0x{:08X})",
                        hr3 as u32
                    ));
                }
                let hr4 = (vtbl.set_description)(shell_link, desc_w.as_ptr());
                if hr4 < 0 {
                    return Err(format!(
                        "IShellLinkW::SetDescription 失败 (0x{:08X})",
                        hr4 as u32
                    ));
                }

                let mut persist_file: *mut c_void = std::ptr::null_mut();
                let hr_qi =
                    (vtbl.query_interface)(shell_link, &IID_IPERSIST_FILE, &mut persist_file);
                if hr_qi < 0 || persist_file.is_null() {
                    return Err(format!("QueryInterface(IPersistFile) 失败 (0x{:08X})", hr_qi as u32));
                }
                let pf_vtbl = &*(*(persist_file as *const *const IPersistFileVtbl));
                let hr_save = (pf_vtbl.save)(persist_file, lnk_w.as_ptr(), 1);
                (pf_vtbl.release)(persist_file);
                if hr_save < 0 {
                    return Err(format!("IPersistFile::Save 失败 (0x{:08X})", hr_save as u32));
                }
                Ok(())
            })();

            (vtbl.release)(shell_link);
            step
        })();

        if need_uninit {
            CoUninitialize();
        }
        res
    }
}

/// 创建桌面与开始菜单快捷方式（原生 COM `IShellLinkW` + `SHGetKnownFolderPath`，免 PowerShell 进程）。
pub fn create_shortcuts(
    install_dir: &Path,
    desktop: bool,
    start_menu: bool,
) -> Result<(), String> {
    if !desktop && !start_menu {
        return Ok(());
    }
    let exe = install_dir.join("MiaoPic.exe");
    let desc = "MiaoPic 桌面素材与白板管理工具";

    if desktop {
        let desktop_dir = known_folder_path(&FOLDERID_Desktop)
            .or_else(|| std::env::var("USERPROFILE").ok().map(|p| PathBuf::from(p).join("Desktop")))
            .ok_or_else(|| "无法定位系统桌面目录".to_string())?;
        create_lnk_com(&desktop_dir.join("MiaoPic.lnk"), &exe, install_dir, desc)?;
    }

    if start_menu {
        let programs_dir = known_folder_path(&FOLDERID_Programs)
            .or_else(|| {
                std::env::var("APPDATA").ok().map(|p| {
                    PathBuf::from(p)
                        .join("Microsoft")
                        .join("Windows")
                        .join("Start Menu")
                        .join("Programs")
                })
            })
            .ok_or_else(|| "无法定位开始菜单程序目录".to_string())?;
        let menu_dir = programs_dir.join("MiaoPic");
        fs::create_dir_all(&menu_dir).map_err(|e| format!("创建开始菜单目录失败: {e}"))?;
        create_lnk_com(&menu_dir.join("MiaoPic.lnk"), &exe, install_dir, desc)?;
    }
    Ok(())
}

/// 删除桌面与开始菜单快捷方式（通过 `SHGetKnownFolderPath` 兼容 OneDrive 桌面重定向）。
pub fn remove_shortcuts() {
    if let Some(desktop_dir) = known_folder_path(&FOLDERID_Desktop) {
        let _ = fs::remove_file(desktop_dir.join("MiaoPic.lnk"));
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let _ = fs::remove_file(PathBuf::from(&profile).join("Desktop").join("MiaoPic.lnk"));
    }
    if let Some(programs_dir) = known_folder_path(&FOLDERID_Programs) {
        let menu_dir = programs_dir.join("MiaoPic");
        let _ = fs::remove_file(menu_dir.join("MiaoPic.lnk"));
        let _ = fs::remove_dir(&menu_dir);
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        let start_dir = PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("MiaoPic");
        let _ = fs::remove_file(start_dir.join("MiaoPic.lnk"));
        let _ = fs::remove_dir(&start_dir);
    }
}

unsafe fn set_reg_sz(hkey: HKEY, name: &str, val: &str) {
    let wname = to_wide_null(name);
    let wval = to_wide_null(val);
    RegSetValueExW(
        hkey,
        wname.as_ptr(),
        0,
        REG_SZ,
        wval.as_ptr() as *const u8,
        (wval.len() * 2) as u32,
    );
}

unsafe fn set_reg_dword(hkey: HKEY, name: &str, val: u32) {
    let wname = to_wide_null(name);
    RegSetValueExW(
        hkey,
        wname.as_ptr(),
        0,
        REG_DWORD,
        (&val as *const u32) as *const u8,
        4,
    );
}

/// 注册 Windows「应用和功能」卸载信息（HKCU，免管理员权限）。
pub fn write_uninstall_registry(
    install_dir: &Path,
    version: &str,
    estimated_size_kb: u32,
) -> Result<(), String> {
    let subkey = to_wide_null(UNINSTALL_REG_SUBKEY);
    let mut hkey: HKEY = std::ptr::null_mut();
    let rc = unsafe { RegCreateKeyW(HKEY_CURRENT_USER, subkey.as_ptr(), &mut hkey) };
    if rc != 0 {
        return Err(format!("写入卸载注册表失败 (code {rc})"));
    }

    let exe = install_dir.join("MiaoPic.exe");
    let uninst = install_dir.join(UNINSTALLER_EXE_NAME);
    let uninst_cmd = format!("\"{}\" --uninstall", uninst.to_string_lossy());
    unsafe {
        set_reg_sz(hkey, "DisplayName", "MiaoPic");
        set_reg_sz(hkey, "DisplayVersion", version);
        set_reg_sz(hkey, "Publisher", "MiaoPic Contributors");
        set_reg_sz(hkey, "DisplayIcon", &format!("{},0", exe.to_string_lossy()));
        set_reg_sz(hkey, "InstallLocation", &install_dir.to_string_lossy());
        set_reg_sz(hkey, "UninstallString", &uninst_cmd);
        set_reg_dword(hkey, "NoModify", 1);
        set_reg_dword(hkey, "NoRepair", 1);
        set_reg_dword(hkey, "EstimatedSize", estimated_size_kb);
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
        let mut elev = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut ret_len: u32 = 0;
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
    let mut existing = dest.to_path_buf();
    while !existing.exists() {
        if !existing.pop() {
            break;
        }
    }
    let probe = existing.join(format!(".miaopic-write-probe-{}.tmp", std::process::id()));
    let f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)?;
    drop(f);
    let _ = fs::remove_file(&probe);
    Ok(())
}

/// 通过 Windows UAC（`ShellExecuteW("runas")`）以管理员身份重新启动本安装器并无缝延续当前操作。
pub fn relaunch_elevated(owner_hwnd: isize, exe_path: &Path, args: &str) -> Result<(), String> {
    let verb = to_wide_null("runas");
    let file = to_wide_null(&exe_path.to_string_lossy());
    let params = to_wide_null(args);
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

/// 当安装器处于 UAC 提权态时，复制桌面 Explorer 的普通权限令牌启动 `MiaoPic.exe`，
/// 避免主程序以 High Integrity 运行导致 Windows UIPI 拦截资源管理器拖放导入。
fn launch_via_explorer_token(exe: &Path, install_dir: &Path) -> bool {
    unsafe {
        let shell_hwnd = GetShellWindow();
        if shell_hwnd.is_null() {
            return false;
        }
        let mut shell_pid: u32 = 0;
        GetWindowThreadProcessId(shell_hwnd, &mut shell_pid);
        if shell_pid == 0 {
            return false;
        }
        let shell_proc = OpenProcess(PROCESS_QUERY_INFORMATION, 0, shell_pid);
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
        let desired_access = TOKEN_QUERY
            | TOKEN_ASSIGN_PRIMARY
            | TOKEN_DUPLICATE
            | TOKEN_ADJUST_DEFAULT
            | TOKEN_ADJUST_SESSIONID;
        let ok_dup = DuplicateTokenEx(
            shell_token,
            desired_access,
            std::ptr::null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut primary_token,
        );
        CloseHandle(shell_token);
        if ok_dup == 0 || primary_token.is_null() {
            return false;
        }

        let exe_w = to_wide_null(&exe.to_string_lossy());
        let dir_w = to_wide_null(&install_dir.to_string_lossy());
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let ok_create = CreateProcessWithTokenW(
            primary_token,
            0,
            exe_w.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            dir_w.as_ptr(),
            &si,
            &mut pi,
        );
        CloseHandle(primary_token);
        if ok_create != 0 {
            if !pi.hProcess.is_null() {
                CloseHandle(pi.hProcess);
            }
            if !pi.hThread.is_null() {
                CloseHandle(pi.hThread);
            }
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

fn ps_escape(s: &str) -> String {
    s.replace('\'', "''")
}

/// 卸载退出后仅延迟清理卸载器自身、`install-manifest.json` 以及运行期被卸载器锁定的同目录 MSVC CRT DLL，
/// 并仅当安装目录完全为空时移除空目录。
///
/// 安全红线：严禁对安装目录使用 `Remove-Item -Recurse`，防止误删用户放在同目录内的素材库或个人文件。
pub fn schedule_cleanup_dir(install_dir: &Path) {
    const DEFERRED_FILES: &[&str] = &[
        UNINSTALLER_EXE_NAME,
        INSTALL_MANIFEST_NAME,
        "vcruntime140.dll",
        "vcruntime140_1.dll",
        "msvcp140.dll",
        "msvcp140_1.dll",
        "msvcp140_2.dll",
    ];
    let dir_escaped = ps_escape(&install_dir.to_string_lossy());
    let file_literals = DEFERRED_FILES
        .iter()
        .map(|name| format!("'{}'", ps_escape(&install_dir.join(name).to_string_lossy())))
        .collect::<Vec<_>>()
        .join(", ");
    let script = format!(
        "$targets = @({file_literals})\n\
         for ($i = 0; $i -lt 24; $i++) {{\n\
         $left = 0\n\
         foreach ($f in $targets) {{\n\
         if (Test-Path -LiteralPath $f) {{\n\
         Remove-Item -LiteralPath $f -Force -ErrorAction SilentlyContinue\n\
         if (Test-Path -LiteralPath $f) {{ $left++ }}\n\
         }}\n\
         }}\n\
         if ($left -eq 0) {{ break }}\n\
         Start-Sleep -Milliseconds 250\n\
         }}\n\
         if (Test-Path -LiteralPath '{dir_escaped}') {{\n\
         $rem = @(Get-ChildItem -LiteralPath '{dir_escaped}' -Force -ErrorAction SilentlyContinue)\n\
         if ($rem.Count -eq 0) {{ Remove-Item -LiteralPath '{dir_escaped}' -ErrorAction SilentlyContinue }}\n\
         }}"
    );
    let _ = Command::new("powershell.exe")
        .current_dir(std::env::temp_dir())
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            &script,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}
