#pragma once

#include <QString>

namespace miaopic {

/// 当前窗口所在显示器的操作系统色彩管理与 ICC 探测结果。
struct DisplayColorProbeResult {
    /// 系统关联的显示器 `.icc` / `.icm` 绝对路径（未配置时为空）。
    QString iccPath;
    /// Windows 11 自动色彩管理 (ACM) 或 HDR 是否已由 DWM 接管（为 `true` 时软件 3D LUT 自动旁路防二次衰减）。
    bool osColorManaged = false;
    /// 显示管线每通道位深（如 8 / 10）。
    int bitsPerChannel = 8;
    /// Windows HDR 下的用户“SDR 内容亮度”白电平（nits，单次 QueryDisplayConfig 一并采集）。
    float sdrWhiteLevelNits = 203.0f;
    bool hasSdrWhiteLevel = false;
};

/// 根据原生显示器句柄（Windows 为 `HMONITOR`）单次探测 ICC 路径、ACM/HDR 托管态与 SDR 白电平。
[[nodiscard]] DisplayColorProbeResult probeDisplayColorForMonitor(void* nativeMonitorHandle);

/// 根据原生窗口句柄（Windows 为 `HWND`）探测所在显示器的 ICC 路径与 ACM/HDR 托管状态。
[[nodiscard]] DisplayColorProbeResult probeDisplayColorForNativeWindow(void* nativeWindowHandle);

}  // namespace miaopic
