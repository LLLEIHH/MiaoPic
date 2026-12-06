#include "platform/HdrDisplayMonitor.h"

#include <QCoreApplication>
#include <QJSEngine>
#include <QScreen>

#include <algorithm>
#include <cmath>
#include <type_traits>
#include <vector>

#ifdef Q_OS_WIN
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <dxgi1_6.h>
#include <windows.h>
#include <wrl/client.h>
#endif

namespace miaopic {

static_assert(!std::is_default_constructible_v<HdrDisplayMonitor>,
              "QML_SINGLETON 必须不可默认构造，确保 Qt 6 调用 create() 工厂方法");

HdrDisplayMonitor* HdrDisplayMonitor::s_instance = nullptr;

namespace {

#ifdef Q_OS_WIN
struct WinDisplayHdrProbe {
    bool hdrActive = false;
    float maxLuminanceNits = 203.0f;
    float sdrWhiteLevelNits = 203.0f;
    bool valid = false;
};

float querySdrWhiteLevelForMonitor(HMONITOR hmon) {
    if (hmon == nullptr) {
        return 203.0f;
    }
    MONITORINFOEXW mi{};
    mi.cbSize = sizeof(mi);
    if (!GetMonitorInfoW(hmon, &mi)) {
        return 203.0f;
    }

    UINT32 numPaths = 0;
    UINT32 numModes = 0;
    if (GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &numPaths, &numModes) != ERROR_SUCCESS ||
        numPaths == 0) {
        return 203.0f;
    }

    std::vector<DISPLAYCONFIG_PATH_INFO> paths(numPaths);
    std::vector<DISPLAYCONFIG_MODE_INFO> modes(numModes);
    if (QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &numPaths, paths.data(), &numModes, modes.data(),
                           nullptr) != ERROR_SUCCESS) {
        return 203.0f;
    }

    for (UINT32 i = 0; i < numPaths; ++i) {
        DISPLAYCONFIG_SOURCE_DEVICE_NAME srcName{};
        srcName.header.type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        srcName.header.size = sizeof(srcName);
        srcName.header.adapterId = paths[i].sourceInfo.adapterId;
        srcName.header.id = paths[i].sourceInfo.id;
        if (DisplayConfigGetDeviceInfo(&srcName.header) != ERROR_SUCCESS) {
            continue;
        }
        if (wcscmp(srcName.viewGdiDeviceName, mi.szDevice) != 0) {
            continue;
        }

        DISPLAYCONFIG_SDR_WHITE_LEVEL whiteLevel{};
        whiteLevel.header.type = DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL;
        whiteLevel.header.size = sizeof(whiteLevel);
        whiteLevel.header.adapterId = paths[i].targetInfo.adapterId;
        whiteLevel.header.id = paths[i].targetInfo.id;
        if (DisplayConfigGetDeviceInfo(&whiteLevel.header) == ERROR_SUCCESS &&
            whiteLevel.SDRWhiteLevel > 0) {
            const float nits = (static_cast<float>(whiteLevel.SDRWhiteLevel) * 80.0f) / 1000.0f;
            return std::clamp(nits, 80.0f, 600.0f);
        }
    }
    return 203.0f;
}

WinDisplayHdrProbe probeWindowsMonitorHdr(HWND hwnd) {
    WinDisplayHdrProbe out;
    HMONITOR targetMon = nullptr;
    if (hwnd != nullptr && IsWindow(hwnd)) {
        targetMon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    }
    if (targetMon == nullptr) {
        const POINT origin{0, 0};
        targetMon = MonitorFromPoint(origin, MONITOR_DEFAULTTOPRIMARY);
    }
    if (targetMon == nullptr) {
        return out;
    }

    Microsoft::WRL::ComPtr<IDXGIFactory1> factory;
    if (FAILED(CreateDXGIFactory1(IID_PPV_ARGS(&factory))) || !factory) {
        return out;
    }

    for (UINT a = 0;; ++a) {
        Microsoft::WRL::ComPtr<IDXGIAdapter1> adapter;
        if (factory->EnumAdapters1(a, &adapter) == DXGI_ERROR_NOT_FOUND) {
            break;
        }
        if (!adapter) {
            continue;
        }

        for (UINT o = 0;; ++o) {
            Microsoft::WRL::ComPtr<IDXGIOutput> output;
            if (adapter->EnumOutputs(o, &output) == DXGI_ERROR_NOT_FOUND) {
                break;
            }
            if (!output) {
                continue;
            }
            Microsoft::WRL::ComPtr<IDXGIOutput6> output6;
            if (FAILED(output.As(&output6)) || !output6) {
                continue;
            }
            DXGI_OUTPUT_DESC1 desc1{};
            if (FAILED(output6->GetDesc1(&desc1))) {
                continue;
            }
            if (desc1.Monitor != targetMon) {
                continue;
            }

            out.valid = true;
            out.hdrActive = (desc1.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
            if (out.hdrActive) {
                const float peak = desc1.MaxLuminance > 100.0f ? desc1.MaxLuminance : 1000.0f;
                out.maxLuminanceNits = std::clamp(peak, 250.0f, 10000.0f);
                out.sdrWhiteLevelNits = querySdrWhiteLevelForMonitor(targetMon);
            } else {
                out.maxLuminanceNits = 203.0f;
                out.sdrWhiteLevelNits = 203.0f;
            }
            return out;
        }
    }
    return out;
}
#endif

}  // namespace

HdrDisplayMonitor::HdrDisplayMonitor(QObject* parent) : QObject(parent), m_debounceTimer(this) {
    m_debounceTimer.setSingleShot(true);
    connect(&m_debounceTimer, &QTimer::timeout, this, [this]() {
        const bool force = m_pendingForceProbe;
        m_pendingForceProbe = false;
        queryCurrentDisplay(force);
    });

    if (auto* app = QCoreApplication::instance()) {
        app->installNativeEventFilter(this);
        m_nativeFilterInstalled = true;
    }
    queryCurrentDisplay(true);
}

HdrDisplayMonitor::~HdrDisplayMonitor() {
    if (m_nativeFilterInstalled) {
        if (auto* app = QCoreApplication::instance()) {
            app->removeNativeEventFilter(this);
        }
        m_nativeFilterInstalled = false;
    }
}

void HdrDisplayMonitor::setSingletonInstance(HdrDisplayMonitor* instance) {
    s_instance = instance;
}

HdrDisplayMonitor* HdrDisplayMonitor::create(QQmlEngine* qmlEngine, QJSEngine* jsEngine) {
    Q_UNUSED(qmlEngine);
    Q_UNUSED(jsEngine);
    Q_ASSERT(s_instance != nullptr);
    QJSEngine::setObjectOwnership(s_instance, QJSEngine::CppOwnership);
    return s_instance;
}

void HdrDisplayMonitor::attachWindow(QQuickWindow* window) {
    if (m_window == window) {
        return;
    }
    if (m_window) {
        disconnect(m_window, nullptr, this, nullptr);
    }
    m_window = window;
    if (m_window) {
        connect(m_window, &QWindow::screenChanged, this,
                [this](QScreen*) { scheduleRefresh(80, true); });
        connect(m_window, &QWindow::xChanged, this, [this]() { scheduleRefresh(220, false); });
        connect(m_window, &QWindow::yChanged, this, [this]() { scheduleRefresh(220, false); });
    }
    m_lastMonitor = nullptr;
    queryCurrentDisplay(true);
}

void HdrDisplayMonitor::refresh() {
    m_debounceTimer.stop();
    m_pendingForceProbe = false;
    queryCurrentDisplay(true);
}

void HdrDisplayMonitor::toggleSimulateSdr() {
    setSimulateSdr(!m_simulateSdr);
}

void HdrDisplayMonitor::setSimulateSdr(bool simulate) {
    if (m_simulateSdr == simulate) {
        return;
    }
    m_simulateSdr = simulate;
    emit displayStateChanged();
}

float HdrDisplayMonitor::hdrHeadroom() const noexcept {
    if (!effectiveHdrOutput()) {
        return 1.0f;
    }
    const float denom = std::max(80.0f, m_sdrWhiteLevelNits);
    return std::clamp(m_maxLuminanceNits / denom, 1.0f, 16.0f);
}

QString HdrDisplayMonitor::displayStatusLabel() const {
    if (!m_hdrDisplayActive) {
        return QStringLiteral("SDR 显示器");
    }
    if (m_simulateSdr) {
        return QStringLiteral("模拟 SDR 预览 · %1 nits 屏")
            .arg(static_cast<int>(std::lround(m_maxLuminanceNits)));
    }
    return QStringLiteral("HDR 真彩 · %1 nits")
        .arg(static_cast<int>(std::lround(m_maxLuminanceNits)));
}

void HdrDisplayMonitor::applyRhiSwapChainHint(bool scrgbSupported, float maxNits,
                                              float sdrWhiteNits) {
    bool changed = false;
    if (!scrgbSupported && m_hdrDisplayActive) {
        m_hdrDisplayActive = false;
        changed = true;
    }
    if (scrgbSupported && maxNits > 210.0f && std::abs(m_maxLuminanceNits - maxNits) > 5.0f) {
        m_maxLuminanceNits = std::clamp(maxNits, 250.0f, 10000.0f);
        changed = true;
    }
    if (scrgbSupported && sdrWhiteNits >= 80.0f && sdrWhiteNits <= 600.0f &&
        std::abs(m_sdrWhiteLevelNits - sdrWhiteNits) > 2.0f) {
        m_sdrWhiteLevelNits = sdrWhiteNits;
        changed = true;
    }
    if (changed) {
        emit displayStateChanged();
    }
}

bool HdrDisplayMonitor::nativeEventFilter(const QByteArray& eventType, void* message,
                                          qintptr* result) {
    Q_UNUSED(result);
#ifdef Q_OS_WIN
    if (eventType == QByteArrayLiteral("windows_generic_MSG") && message != nullptr) {
        const auto* msg = static_cast<const MSG*>(message);
        // Win + Alt + B 切换系统 HDR、修改显示器配置或拖动“SDR 内容亮度”滑块
        if (msg->message == WM_DISPLAYCHANGE || msg->message == WM_SETTINGCHANGE) {
            scheduleRefresh(150);
        }
    }
#else
    Q_UNUSED(eventType);
    Q_UNUSED(message);
#endif
    return false;
}

void HdrDisplayMonitor::scheduleRefresh(int delayMs, bool forceFullProbe) {
    if (forceFullProbe) {
        m_pendingForceProbe = true;
    }
    m_debounceTimer.start(delayMs);
}

void HdrDisplayMonitor::queryCurrentDisplay(bool forceFullProbe) {
    bool nextActive = false;
    float nextMaxNits = 203.0f;
    float nextSdrWhite = 203.0f;

#ifdef Q_OS_WIN
    HWND hwnd = nullptr;
    if (m_window && m_window->handle() != nullptr) {
        hwnd = reinterpret_cast<HWND>(m_window->winId());
    }
    HMONITOR curMon = nullptr;
    if (hwnd != nullptr && IsWindow(hwnd)) {
        curMon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    }
    if (curMon == nullptr) {
        const POINT origin{0, 0};
        curMon = MonitorFromPoint(origin, MONITOR_DEFAULTTOPRIMARY);
    }
    // 窗口在同一显示器内拖拽平移时跳过昂贵的 DXGI + QueryDisplayConfig 全量枚举
    if (!forceFullProbe && curMon != nullptr &&
        reinterpret_cast<void*>(curMon) == m_lastMonitor) {
        return;
    }
    m_lastMonitor = reinterpret_cast<void*>(curMon);
    const WinDisplayHdrProbe probe = probeWindowsMonitorHdr(hwnd);
    if (probe.valid) {
        nextActive = probe.hdrActive;
        nextMaxNits = probe.maxLuminanceNits;
        nextSdrWhite = probe.sdrWhiteLevelNits;
    }
#else
    Q_UNUSED(forceFullProbe);
#endif

    const bool changed = (m_hdrDisplayActive != nextActive) ||
                         (std::abs(m_maxLuminanceNits - nextMaxNits) > 1.0f) ||
                         (std::abs(m_sdrWhiteLevelNits - nextSdrWhite) > 1.0f);
    m_hdrDisplayActive = nextActive;
    m_maxLuminanceNits = nextMaxNits;
    m_sdrWhiteLevelNits = nextSdrWhite;
    if (changed) {
        emit displayStateChanged();
    }
}

}  // namespace miaopic
