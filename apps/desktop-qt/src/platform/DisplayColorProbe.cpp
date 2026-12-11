#include "platform/DisplayColorProbe.h"

#include <vector>

#ifdef Q_OS_WIN
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#endif

namespace miaopic {

DisplayColorProbeResult probeDisplayColorForNativeWindow(void* nativeWindowHandle) {
    DisplayColorProbeResult out;
#ifdef Q_OS_WIN
    HWND hwnd = static_cast<HWND>(nativeWindowHandle);
    HMONITOR hmon =
        (hwnd != nullptr && IsWindow(hwnd)) ? MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
                                            : nullptr;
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

    // 2. 检测 Windows 11 自动色彩管理 (ACM) / 高级色彩（HDR）接管状态，防与软件 3D LUT 双重校准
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
                break;
            }
        }
    }
#else
    Q_UNUSED(nativeWindowHandle);
#endif
    return out;
}

}  // namespace miaopic
