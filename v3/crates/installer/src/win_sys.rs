//! Windows 平台集成：目录选择器、快捷方式、卸载注册表项、磁盘空间检测与卸载自清理。

use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, MAX_PATH};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    REG_DWORD, REG_SZ,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::{
    BROWSEINFOW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, SHBrowseForFolderW,
    SHGetPathFromIDListW, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const UNINSTALL_REG_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\MiaoPic";

pub fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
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
        hwndOwner: owner_hwnd as *mut core::ffi::c_void,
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
        CoTaskMemFree(pidl as *const core::ffi::c_void);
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

fn ps_escape(s: &str) -> String {
    s.replace('\'', "''")
}

/// 创建桌面与开始菜单快捷方式（通过隐藏无窗 PowerShell WScript.Shell COM）。
pub fn create_shortcuts(
    install_dir: &Path,
    desktop: bool,
    start_menu: bool,
) -> Result<(), String> {
    if !desktop && !start_menu {
        return Ok(());
    }
    let exe = install_dir.join("MiaoPic.exe");
    let exe_str = ps_escape(&exe.to_string_lossy());
    let dir_str = ps_escape(&install_dir.to_string_lossy());
    let mut script = String::from("$ws = New-Object -ComObject WScript.Shell;\n");

    if desktop {
        script.push_str(&format!(
            "$d = [Environment]::GetFolderPath('Desktop');\n\
             $s = $ws.CreateShortcut((Join-Path $d 'MiaoPic.lnk'));\n\
             $s.TargetPath = '{exe_str}';\n\
             $s.WorkingDirectory = '{dir_str}';\n\
             $s.IconLocation = '{exe_str},0';\n\
             $s.Description = 'MiaoPic 桌面素材与白板管理工具';\n\
             $s.Save();\n"
        ));
    }
    if start_menu {
        script.push_str(&format!(
            "$p = Join-Path ([Environment]::GetFolderPath('Programs')) 'MiaoPic';\n\
             New-Item -ItemType Directory -Force -Path $p | Out-Null;\n\
             $s = $ws.CreateShortcut((Join-Path $p 'MiaoPic.lnk'));\n\
             $s.TargetPath = '{exe_str}';\n\
             $s.WorkingDirectory = '{dir_str}';\n\
             $s.IconLocation = '{exe_str},0';\n\
             $s.Save();\n"
        ));
    }

    let status = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("创建快捷方式失败: {e}"))?;
    if !status.success() {
        return Err("创建快捷方式脚本执行失败".into());
    }
    Ok(())
}

/// 删除桌面与开始菜单快捷方式。
pub fn remove_shortcuts() {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let _ = fs::remove_file(PathBuf::from(&profile).join("Desktop").join("MiaoPic.lnk"));
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        let start_dir = PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("MiaoPic");
        let _ = fs::remove_dir_all(start_dir);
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
    let uninst = install_dir.join("Uninstall MiaoPic.exe");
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
            owner_hwnd as *mut core::ffi::c_void,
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

/// 安装完成后拉起 MiaoPic 主程序。
pub fn launch_installed_app(install_dir: &Path) -> Result<(), String> {
    let exe = install_dir.join("MiaoPic.exe");
    Command::new(&exe)
        .current_dir(install_dir)
        .spawn()
        .map_err(|e| format!("启动 MiaoPic 失败: {e}"))?;
    Ok(())
}

/// 卸载退出后延迟清理卸载器自身与安装目录（不触碰用户素材库；兼容空格/中文路径与离线环境）。
pub fn schedule_cleanup_dir(install_dir: &Path) {
    let dir_escaped = ps_escape(&install_dir.to_string_lossy());
    let script = format!(
        "for ($i = 0; $i -lt 24; $i++) {{\n\
         if (-not (Test-Path -LiteralPath '{dir_escaped}')) {{ break }}\n\
         Remove-Item -LiteralPath '{dir_escaped}' -Recurse -Force -ErrorAction SilentlyContinue\n\
         if (-not (Test-Path -LiteralPath '{dir_escaped}')) {{ break }}\n\
         Start-Sleep -Milliseconds 250\n\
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
