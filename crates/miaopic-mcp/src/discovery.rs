//! 桌面端 MCP 运行态发现文件（`mcp-runtime.json`），供 `miaopic-mcp` stdio 桥接器自动探测并代理。

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use miaopic_core::db::util::write_part_atomic;
use miaopic_core::error::{MiaoError, MiaoResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpRuntimeDiscovery {
    pub pid: u32,
    pub endpoint: String,
    pub health_url: String,
    pub token: String,
    pub active_library_path: Option<String>,
    pub started_at: i64,
}

/// 解析默认发现文件路径（支持 `MIAOPIC_MCP_RUNTIME_FILE` 环境变量覆盖以便测试隔离）。
pub fn default_discovery_path() -> PathBuf {
    if let Ok(custom) = std::env::var("MIAOPIC_MCP_RUNTIME_FILE") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        if !local_app.trim().is_empty() {
            return PathBuf::from(local_app).join("MiaoPic").join("mcp-runtime.json");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join(".miaopic").join("mcp-runtime.json");
        }
    }
    std::env::temp_dir().join("miaopic-mcp-runtime.json")
}

pub fn write_discovery(path: &Path, info: &McpRuntimeDiscovery) -> MiaoResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| MiaoError::IoPermission(format!("创建 MCP 发现目录失败: {e}")))?;
    }
    let bytes = serde_json::to_vec_pretty(info)
        .map_err(|e| MiaoError::InvalidArgs(format!("序列化 MCP 发现信息失败: {e}")))?;
    write_part_atomic(path, &bytes)?;
    restrict_file_to_current_user(path);
    Ok(())
}

/// 将发现文件权限收紧为仅当前登录用户可读写（降低本机多用户环境下 Bearer Token 暴露风险）。
#[cfg(windows)]
fn restrict_file_to_current_user(path: &Path) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorDacl, GetTokenInformation, TokenUser, ACL,
        DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return;
        }
        let mut needed: u32 = 0;
        let _ = GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
        if (needed as usize) < std::mem::size_of::<TOKEN_USER>() {
            CloseHandle(token);
            return;
        }
        let word_len = (needed as usize).div_ceil(std::mem::size_of::<u64>());
        let mut buf = vec![0u64; word_len];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        );
        CloseHandle(token);
        if ok == 0 {
            return;
        }
        let user_sid = ptr::read_unaligned(buf.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let mut sid_w_ptr: *mut u16 = ptr::null_mut();
        if ConvertSidToStringSidW(user_sid, &mut sid_w_ptr) == 0 || sid_w_ptr.is_null() {
            return;
        }
        let mut len = 0usize;
        while *sid_w_ptr.add(len) != 0 {
            len += 1;
        }
        let sid_str = String::from_utf16_lossy(std::slice::from_raw_parts(sid_w_ptr, len));
        LocalFree(sid_w_ptr.cast());

        let sddl = format!("D:P(A;;FA;;;{sid_str})");
        let sddl_w: Vec<u16> = OsStr::new(&sddl).encode_wide().chain(Some(0)).collect();
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_w.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            ptr::null_mut(),
        ) == 0
            || sd.is_null()
        {
            return;
        }
        let mut dacl_present: i32 = 0;
        let mut dacl_defaulted: i32 = 0;
        let mut dacl: *mut ACL = ptr::null_mut();
        if GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut dacl, &mut dacl_defaulted) != 0
            && dacl_present != 0
            && !dacl.is_null()
        {
            let mut path_w: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            let _ = SetNamedSecurityInfoW(
                path_w.as_mut_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                dacl,
                ptr::null_mut(),
            );
        }
        LocalFree(sd);
    }
}

#[cfg(not(windows))]
fn restrict_file_to_current_user(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

pub fn read_discovery(path: &Path) -> Option<McpRuntimeDiscovery> {
    let raw = fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

pub fn remove_discovery(path: &Path) {
    let _ = fs::remove_file(path);
}
