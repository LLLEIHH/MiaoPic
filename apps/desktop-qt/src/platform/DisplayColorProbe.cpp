#include "platform/DisplayColorProbe.h"

#include <algorithm>
#include <vector>

#ifdef Q_OS_WIN
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#endif

namespace miaopic {

DisplayColorProbeResult probeDisplayColorForMonitor(void* nativeMonitorHandle) {
    DisplayColorProbeResult out;
#ifdef Q_OS_WIN
    auto hmon = static_cast<HMONITOR>(nativeMonitorHandle);
    if (hmon == nullptr) {
        const POINT origin{0, 0};
        hmon = MonitorFromPoint(origin, MONITOR_DEFAULTTOPRIMARY);
    }
    if (hmon == nullptr) return out;

    MONITORINFOEXW mi{};
    mi.cbSize = sizeof(mi);
    if (!GetMonitorInfoW(hmon, &mi)) return out;

    // 1. 提取当前屏幕绑定的 ICC/ICM 文件路径（只读本地路径，绝不拷贝）
    if (HDC hdc = CreateDCW(L"DISPLAY", mi.szDevice, nullptr, nullptr); hdc != nullptr) {
        DWORD bufChars = 0;
        GetICMProfileW(hdc, &bufChars, nullptr);
        if (bufChars > 1 && bufChars < 32768) {
            std::vector<wchar_t> pathBuf(bufChars, L'\0');
            if (GetICMProfileW(hdc, &bufChars, pathBuf.data())) {
                out.iccPath = QString::fromWCharArray(pathBuf.data()).trimmed();
            }
        }
        DeleteDC(hdc);
    }

    // 2. 单次 QueryDisplayConfig 同时获取 ACM/HDR 接管态、通道位深与 SDR 白电平（避免重复遍历活动显示路径）
    UINT32 numPaths = 0, numModes = 0;
    if (GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &numPaths, &numModes) == ERROR_SUCCESS &&
        numPaths > 0) {
        std::vector<DISPLAYCONFIG_PATH_INFO> paths(numPaths);
        std::vector<DISPLAYCONFIG_MODE_INFO> modes(numModes);
        if (QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &numPaths, paths.data(), &numModes,
                               modes.data(), nullptr) == ERROR_SUCCESS) {
            for (UINT32 i = 0; i < numPaths; ++i) {
                DISPLAYCONFIG_SOURCE_DEVICE_NAME srcName{};
                srcName.header.type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
                srcName.header.size = sizeof(srcName);
                srcName.header.adapterId = paths[i].sourceInfo.adapterId;
                srcName.header.id = paths[i].sourceInfo.id;
                if (DisplayConfigGetDeviceInfo(&srcName.header) != ERROR_SUCCESS ||
                    wcscmp(srcName.viewGdiDeviceName, mi.szDevice) != 0) {
                    continue;
                }
                DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO adv{};
                adv.header.type = DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO;
                adv.header.size = sizeof(adv);
                adv.header.adapterId = paths[i].targetInfo.adapterId;
                adv.header.id = paths[i].targetInfo.id;
                if (DisplayConfigGetDeviceInfo(&adv.header) == ERROR_SUCCESS) {
                    out.osColorManaged =
                        (adv.advancedColorEnabled != 0) || (adv.wideColorEnforced != 0);
                    if (adv.bitsPerColorChannel > 0) {
                        out.bitsPerChannel = static_cast<int>(adv.bitsPerColorChannel);
                    }
                }
                DISPLAYCONFIG_SDR_WHITE_LEVEL whiteLevel{};
                whiteLevel.header.type = DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL;
                whiteLevel.header.size = sizeof(whiteLevel);
                whiteLevel.header.adapterId = paths[i].targetInfo.adapterId;
                whiteLevel.header.id = paths[i].targetInfo.id;
                if (DisplayConfigGetDeviceInfo(&whiteLevel.header) == ERROR_SUCCESS &&
                    whiteLevel.SDRWhiteLevel > 0) {
                    out.sdrWhiteLevelNits = std::clamp(
                        (static_cast<float>(whiteLevel.SDRWhiteLevel) * 80.0f) / 1000.0f, 80.0f,
                        600.0f);
                    out.hasSdrWhiteLevel = true;
                }
                break;
            }
        }
    }
#else
    Q_UNUSED(nativeMonitorHandle);
#endif
    return out;
}

DisplayColorProbeResult probeDisplayColorForNativeWindow(void* nativeWindowHandle) {
#ifdef Q_OS_WIN
    HWND hwnd = static_cast<HWND>(nativeWindowHandle);
    HMONITOR hmon =
        (hwnd != nullptr && IsWindow(hwnd)) ? MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
                                            : nullptr;
    return probeDisplayColorForMonitor(reinterpret_cast<void*>(hmon));
#else
    Q_UNUSED(nativeWindowHandle);
    return {};
#endif
}

}  // namespace miaopic
