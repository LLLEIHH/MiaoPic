//! GPU / 显存礼仪调度器与硬件自动档位推荐（Windows 原生 DXGI + 前台图形软件白名单检测）。
//!
//! 职责：
//! 1. 通过 `dxgi.dll` 动态探测显卡独立显存、当前显存占用率与预算，及系统内存；
//! 2. 根据硬件规格自动推荐本地视觉模型档位（`Lite`：核显 / ≤6GB 显存 / 纯 CPU；`Pro`：≥8GB 独立显存）；
//! 3. 实时监测前台窗口所属进程，遇到 Photoshop / Blender / AE / Premiere / UE / ComfyUI 等软件
//!    或显存占用超过阈值（默认 75%）时触发让步策略（暂停或降级低优先级 CPU）。

use serde::{Deserialize, Serialize};

use crate::config::LocalAiConfig;

/// 硬件探测与模型档位推荐画像。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HardwareProfile {
    pub gpu_name: String,
    pub is_discrete_gpu: bool,
    pub dedicated_vram_mb: u64,
    pub shared_vram_mb: u64,
    pub vram_budget_mb: u64,
    pub vram_usage_mb: u64,
    pub vram_usage_percent: f32,
    pub system_ram_mb: u64,
    /// `"lite"` | `"pro"`
    pub recommended_tier: String,
    /// `"directml"` | `"cpu"`
    pub recommended_backend: String,
    pub recommendation_reason: String,
    pub foreground_process: String,
    pub foreground_yield_matched: bool,
}

/// 显存礼仪实时调度决策。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardDecision {
    /// `"run_gpu"` | `"run_cpu"` | `"pause"`
    pub action: String,
    /// `"stopped"` | `"running_gpu"` | `"running_cpu"` | `"throttled_pause"` | `"idle_countdown"`
    pub state_label: String,
    pub reason: String,
    pub vram_usage_percent: u8,
    pub foreground_process: String,
}

/// 解析最终生效的模型档位（将 `"auto"` 映射为硬件自动推荐的 `"lite"` 或 `"pro"`，支持 `"custom"`）。
pub fn resolve_effective_tier(cfg: &LocalAiConfig, hw: &HardwareProfile) -> String {
    match cfg.active_tier.trim().to_ascii_lowercase().as_str() {
        "pro" => "pro".to_string(),
        "lite" => "lite".to_string(),
        "custom" => "custom".to_string(),
        _ => hw.recommended_tier.clone(),
    }
}

/// 解析最终生效的推理后端。
pub fn resolve_effective_backend(cfg: &LocalAiConfig, hw: &HardwareProfile) -> String {
    match cfg.execution_backend.trim().to_ascii_lowercase().as_str() {
        "cpu" => "cpu".to_string(),
        "directml" | "gpu" => "directml".to_string(),
        _ => hw.recommended_backend.clone(),
    }
}

/// 评估当前时刻的显存礼仪调度策略。
///
/// - `is_interactive` = true（用户主动发起的以文搜图/框选局部搜图）：优先保障响应速度，仅在显存 > 90% 时切 CPU；
/// - `is_interactive` = false（后台批量视觉建索引/OCR）：严格遵守 VRAM 上限阈值与前台图形软件白名单让步规则。
pub fn evaluate_guard_policy(
    cfg: &LocalAiConfig,
    hw: &HardwareProfile,
    is_interactive: bool,
) -> GuardDecision {
    let usage_pct = hw.vram_usage_percent.round().clamp(0.0, 100.0) as u8;
    let preferred_backend = resolve_effective_backend(cfg, hw);
    let fg = hw.foreground_process.clone();

    if preferred_backend == "cpu" {
        return GuardDecision {
            action: "run_cpu".into(),
            state_label: "running_cpu".into(),
            reason: "当前使用 CPU 运行，不占显存".into(),
            vram_usage_percent: usage_pct,
            foreground_process: fg,
        };
    }

    if is_interactive {
        if usage_pct >= 90 {
            return GuardDecision {
                action: "run_cpu".into(),
                state_label: "running_cpu".into(),
                reason: format!("显存已占用 {usage_pct}%，搜图已自动改用 CPU"),
                vram_usage_percent: usage_pct,
                foreground_process: fg,
            };
        }
        return GuardDecision {
            action: "run_gpu".into(),
            state_label: "running_gpu".into(),
            reason: "显卡可用，正在加速搜图".into(),
            vram_usage_percent: usage_pct,
            foreground_process: fg,
        };
    }

    let limit = cfg.vram_limit_percent.clamp(30, 95);
    let vram_exceeded = hw.dedicated_vram_mb > 0 && usage_pct >= limit;
    let fg_matched = cfg.yield_on_foreground_apps
        && is_process_in_whitelist(&hw.foreground_process, &cfg.yield_process_whitelist);

    if vram_exceeded || fg_matched {
        let trigger = if fg_matched {
            format!("正在使用 {}", hw.foreground_process)
        } else {
            format!("显存占用已达 {usage_pct}%（上限 {limit}%）")
        };
        if cfg.fallback_to_cpu_on_yield {
            return GuardDecision {
                action: "run_cpu".into(),
                state_label: "running_cpu".into(),
                reason: format!("{trigger}，后台处理已改用 CPU 继续"),
                vram_usage_percent: usage_pct,
                foreground_process: fg,
            };
        }
        return GuardDecision {
            action: "pause".into(),
            state_label: "throttled_pause".into(),
            reason: format!("{trigger}，后台处理已自动暂停让出显卡"),
            vram_usage_percent: usage_pct,
            foreground_process: fg,
        };
    }

    GuardDecision {
        action: "run_gpu".into(),
        state_label: "running_gpu".into(),
        reason: format!("显卡空闲（显存占用 {usage_pct}%），可正常加速"),
        vram_usage_percent: usage_pct,
        foreground_process: fg,
    }
}

pub fn is_process_in_whitelist(process_name: &str, whitelist: &[String]) -> bool {
    let p = process_name.trim().to_ascii_lowercase();
    if p.is_empty() {
        return false;
    }
    whitelist.iter().any(|w| {
        let wl = w.trim().to_ascii_lowercase();
        !wl.is_empty() && (p == wl || p.contains(&wl))
    })
}

/// 根据显存与内存规格计算自动推荐档位与中文理由。
pub fn recommend_tier_from_specs(
    _gpu_name: &str,
    dedicated_vram_mb: u64,
    system_ram_mb: u64,
    is_discrete: bool,
) -> (String, String, String) {
    if is_discrete && dedicated_vram_mb >= 7_600 {
        let gb = (dedicated_vram_mb as f64) / 1024.0;
        (
            "pro".into(),
            "directml".into(),
            format!("推荐「高精度版」：当前显卡有 {gb:.1} GB 显存，搜图更准确"),
        )
    } else if dedicated_vram_mb >= 2_000 {
        let gb = (dedicated_vram_mb as f64) / 1024.0;
        (
            "lite".into(),
            "directml".into(),
            format!("推荐「轻量版」：当前显存 {gb:.1} GB，省资源且不卡设计软件"),
        )
    } else {
        let ram_gb = (system_ram_mb as f64) / 1024.0;
        (
            "lite".into(),
            "cpu".into(),
            format!("推荐「轻量版」：使用 CPU 离线运行（内存 {ram_gb:.0} GB），流畅不占显存"),
        )
    }
}

/// 执行本机实时硬件、DXGI 显存水位与前台进程探测。
pub fn probe_hardware(cfg: &LocalAiConfig) -> HardwareProfile {
    let system_ram_mb = probe_system_ram_mb();
    let foreground_process = probe_foreground_process_name();
    let fg_matched = is_process_in_whitelist(&foreground_process, &cfg.yield_process_whitelist);

    let gpu = probe_dxgi_primary_adapter();
    let is_discrete = gpu.dedicated_vram_mb >= 1_536 && !gpu.is_software;
    let (recommended_tier, recommended_backend, recommendation_reason) =
        recommend_tier_from_specs(&gpu.name, gpu.dedicated_vram_mb, system_ram_mb, is_discrete);

    // DXGI QueryVideoMemoryInfo 的 current_usage 仅反映当前进程（MiaoPic.exe）自身占用，
    // 而 budget 会随系统内其他进程（含 miaopic-ai-worker.exe、Photoshop、Blender 等）显存压力动态收缩；
    // 因此用 dedicated_vram_mb - available_mb 估算整卡真实显存水位，杜绝只测主进程漏判显存紧张。
    let (effective_usage_mb, denom) = if gpu.dedicated_vram_mb > 0 && gpu.budget_mb > 0 {
        let available_mb = gpu.budget_mb.saturating_sub(gpu.current_usage_mb);
        let system_used_mb = gpu
            .dedicated_vram_mb
            .saturating_sub(available_mb)
            .max(gpu.current_usage_mb);
        (system_used_mb, gpu.dedicated_vram_mb)
    } else {
        let d = if gpu.budget_mb > 0 { gpu.budget_mb } else { gpu.dedicated_vram_mb };
        (gpu.current_usage_mb, d)
    };
    let vram_usage_percent = if denom > 0 {
        ((effective_usage_mb as f64 / denom as f64) * 100.0).clamp(0.0, 100.0) as f32
    } else {
        0.0
    };

    HardwareProfile {
        gpu_name: gpu.name,
        is_discrete_gpu: is_discrete,
        dedicated_vram_mb: gpu.dedicated_vram_mb,
        shared_vram_mb: gpu.shared_vram_mb,
        vram_budget_mb: gpu.budget_mb,
        vram_usage_mb: effective_usage_mb,
        vram_usage_percent,
        system_ram_mb,
        recommended_tier,
        recommended_backend,
        recommendation_reason,
        foreground_process,
        foreground_yield_matched: fg_matched,
    }
}

struct GpuAdapterSample {
    name: String,
    dedicated_vram_mb: u64,
    shared_vram_mb: u64,
    budget_mb: u64,
    current_usage_mb: u64,
    is_software: bool,
}

impl Default for GpuAdapterSample {
    fn default() -> Self {
        Self {
            name: "未检测到独立显卡（使用 CPU）".into(),
            dedicated_vram_mb: 0,
            shared_vram_mb: 0,
            budget_mb: 0,
            current_usage_mb: 0,
            is_software: true,
        }
    }
}

#[cfg(windows)]
fn probe_system_ram_mb() -> u64 {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    unsafe {
        let mut st: MEMORYSTATUSEX = std::mem::zeroed();
        st.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut st) != 0 {
            st.ullTotalPhys / (1024 * 1024)
        } else {
            0
        }
    }
}

#[cfg(not(windows))]
fn probe_system_ram_mb() -> u64 {
    0
}

#[cfg(windows)]
fn probe_foreground_process_name() -> String {
    use std::path::Path;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return String::new();
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return String::new();
        }
        let proc_h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if proc_h.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(proc_h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(proc_h);
        if ok == 0 || len == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string()
    }
}

#[cfg(not(windows))]
fn probe_foreground_process_name() -> String {
    String::new()
}

/// 纯原生动态加载 `dxgi.dll` 调用 `CreateDXGIFactory1` → `IDXGIAdapter1::GetDesc1` + `IDXGIAdapter3::QueryVideoMemoryInfo`。
#[cfg(windows)]
fn probe_dxgi_primary_adapter() -> GpuAdapterSample {
    use std::ffi::c_void;
    use std::ptr;
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct Luid {
        low_part: u32,
        high_part: i32,
    }

    #[repr(C)]
    struct DxgiAdapterDesc1 {
        description: [u16; 128],
        vendor_id: u32,
        device_id: u32,
        sub_sys_id: u32,
        revision: u32,
        dedicated_video_memory: usize,
        dedicated_system_memory: usize,
        shared_system_memory: usize,
        adapter_luid: Luid,
        flags: u32,
    }

    #[repr(C)]
    struct DxgiQueryVideoMemoryInfo {
        budget: u64,
        current_usage: u64,
        available_for_reservation: u64,
        current_reservation: u64,
    }

    // IID_IDXGIFactory1 = {770aae78-f26f-4dba-a829-253c83d1b387}
    const IID_DXGI_FACTORY1: Guid = Guid {
        data1: 0x770a_ae78,
        data2: 0xf26f,
        data3: 0x4dba,
        data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
    };
    // IID_IDXGIAdapter3 = {645967A4-1392-4310-A798-8053CE3E93FD}
    const IID_DXGI_ADAPTER3: Guid = Guid {
        data1: 0x6459_67a4,
        data2: 0x1392,
        data3: 0x4310,
        data4: [0xa7, 0x98, 0x80, 0x53, 0xce, 0x3e, 0x93, 0xfd],
    };
    const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;

    unsafe fn com_release(obj: *mut c_void) {
        if obj.is_null() {
            return;
        }
        let vtbl = *(obj as *const *const *const c_void);
        let release: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vtbl.add(2));
        release(obj);
    }

    unsafe {
        let dll_w: Vec<u16> = "dxgi.dll\0".encode_utf16().collect();
        let hmod = LoadLibraryW(dll_w.as_ptr());
        if hmod.is_null() {
            return GpuAdapterSample::default();
        }
        let proc = GetProcAddress(hmod, c"CreateDXGIFactory1".as_ptr().cast());
        let Some(proc_fn) = proc else {
            FreeLibrary(hmod);
            return GpuAdapterSample::default();
        };
        let create_factory: unsafe extern "system" fn(*const Guid, *mut *mut c_void) -> i32 =
            std::mem::transmute(proc_fn);

        let mut factory: *mut c_void = ptr::null_mut();
        if create_factory(&IID_DXGI_FACTORY1, &mut factory) < 0 || factory.is_null() {
            FreeLibrary(hmod);
            return GpuAdapterSample::default();
        }

        // IDXGIFactory1::EnumAdapters1 在 vtable 索引 12（IUnknown 0..2, IDXGIObject 3..6, IDXGIFactory 7..11, EnumAdapters1 12）
        let f_vtbl = *(factory as *const *const *const c_void);
        let enum_adapters1: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(*f_vtbl.add(12));

        let mut best: Option<GpuAdapterSample> = None;
        for idx in 0..16u32 {
            let mut adapter: *mut c_void = ptr::null_mut();
            if enum_adapters1(factory, idx, &mut adapter) < 0 || adapter.is_null() {
                break;
            }
            // IDXGIAdapter1::GetDesc1 在 vtable 索引 10
            let a_vtbl = *(adapter as *const *const *const c_void);
            let get_desc1: unsafe extern "system" fn(*mut c_void, *mut DxgiAdapterDesc1) -> i32 =
                std::mem::transmute(*a_vtbl.add(10));
            let mut desc: DxgiAdapterDesc1 = std::mem::zeroed();
            if get_desc1(adapter, &mut desc) >= 0 {
                let is_sw = (desc.flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0;
                let nul_pos = desc
                    .description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.description.len());
                let name = String::from_utf16_lossy(&desc.description[..nul_pos])
                    .trim()
                    .to_string();
                let ded_mb = (desc.dedicated_video_memory as u64) / (1024 * 1024);
                let shared_mb = (desc.shared_system_memory as u64) / (1024 * 1024);

                let mut budget_mb = ded_mb;
                let mut usage_mb = 0u64;

                // QueryInterface -> IDXGIAdapter3::QueryVideoMemoryInfo（vtable 索引 14）
                let qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32 =
                    std::mem::transmute(*a_vtbl.add(0));
                let mut adapter3: *mut c_void = ptr::null_mut();
                if qi(adapter, &IID_DXGI_ADAPTER3, &mut adapter3) >= 0 && !adapter3.is_null() {
                    let a3_vtbl = *(adapter3 as *const *const *const c_void);
                    let query_vram: unsafe extern "system" fn(
                        *mut c_void,
                        u32,
                        u32,
                        *mut DxgiQueryVideoMemoryInfo,
                    ) -> i32 = std::mem::transmute(*a3_vtbl.add(14));
                    let mut vinfo: DxgiQueryVideoMemoryInfo = std::mem::zeroed();
                    // DXGI_MEMORY_SEGMENT_GROUP_LOCAL = 0
                    if query_vram(adapter3, 0, 0, &mut vinfo) >= 0 {
                        budget_mb = vinfo.budget / (1024 * 1024);
                        usage_mb = vinfo.current_usage / (1024 * 1024);
                    }
                    com_release(adapter3);
                }

                let cand = GpuAdapterSample {
                    name,
                    dedicated_vram_mb: ded_mb,
                    shared_vram_mb: shared_mb,
                    budget_mb,
                    current_usage_mb: usage_mb,
                    is_software: is_sw,
                };
                let replace = match &best {
                    None => true,
                    Some(prev) => {
                        (prev.is_software && !cand.is_software)
                            || (prev.is_software == cand.is_software
                                && cand.dedicated_vram_mb > prev.dedicated_vram_mb)
                    }
                };
                if replace {
                    best = Some(cand);
                }
            }
            com_release(adapter);
        }

        com_release(factory);
        FreeLibrary(hmod);
        best.unwrap_or_default()
    }
}

#[cfg(not(windows))]
fn probe_dxgi_primary_adapter() -> GpuAdapterSample {
    GpuAdapterSample::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_recommendation_selects_pro_for_8gb_discrete_and_lite_otherwise() {
        let (t1, b1, _) = recommend_tier_from_specs("NVIDIA RTX 4070", 12_288, 32_768, true);
        assert_eq!(t1, "pro");
        assert_eq!(b1, "directml");

        let (t2, b2, _) = recommend_tier_from_specs("NVIDIA RTX 3050 Laptop", 4_096, 16_384, true);
        assert_eq!(t2, "lite");
        assert_eq!(b2, "directml");

        let (t3, b3, _) = recommend_tier_from_specs("Intel UHD Graphics", 512, 16_384, false);
        assert_eq!(t3, "lite");
        assert_eq!(b3, "cpu");
    }

    #[test]
    fn vram_guard_yields_when_photoshop_foreground_or_vram_high() {
        let mut cfg = LocalAiConfig {
            fallback_to_cpu_on_yield: false,
            ..LocalAiConfig::default()
        };
        let hw = HardwareProfile {
            gpu_name: "RTX 4080".into(),
            is_discrete_gpu: true,
            dedicated_vram_mb: 16_384,
            shared_vram_mb: 16_384,
            vram_budget_mb: 15_000,
            vram_usage_mb: 4_000,
            vram_usage_percent: 26.0,
            system_ram_mb: 32_768,
            recommended_tier: "pro".into(),
            recommended_backend: "directml".into(),
            recommendation_reason: String::new(),
            foreground_process: "Photoshop.exe".into(),
            foreground_yield_matched: true,
        };

        // 后台任务遇到 Photoshop 前台运行必须让步暂停
        let bg = evaluate_guard_policy(&cfg, &hw, false);
        assert_eq!(bg.action, "pause");
        assert_eq!(bg.state_label, "throttled_pause");

        // 开启 CPU 降级后改为 CPU 续跑
        cfg.fallback_to_cpu_on_yield = true;
        let bg_cpu = evaluate_guard_policy(&cfg, &hw, false);
        assert_eq!(bg_cpu.action, "run_cpu");

        // 主动交互查询不受后台白名单阻塞
        let fg_query = evaluate_guard_policy(&cfg, &hw, true);
        assert_eq!(fg_query.action, "run_gpu");
    }
}
