#include "platform/FramelessWindowHelper.h"

#include <QGuiApplication>
#include <QMargins>
#include <QQuickItem>

#ifdef Q_OS_WIN
#include <QtGui/qpa/qplatformwindow_p.h>
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <windowsx.h>
#include <commctrl.h>
#include <dwmapi.h>
#include <shellapi.h>
#endif

namespace miaopic {

namespace {
#ifdef Q_OS_WIN
constexpr UINT_PTR kFramelessSubclassId = 0x4D505632;  // "MPV2"

void applyDwmDarkMode(HWND hwnd, bool dark) {
    const BOOL darkMode = dark ? TRUE : FALSE;
    constexpr DWORD kDwmUseImmersiveDarkMode = 20;
    DwmSetWindowAttribute(hwnd, kDwmUseImmersiveDarkMode, &darkMode, sizeof(darkMode));
}

enum AccentState : DWORD {
    kAccentDisabled = 0,
    kAccentEnableAcrylicBlurBehind = 4,
};

struct AccentPolicy {
    AccentState accentState;
    DWORD accentFlags;
    DWORD gradientColor;  // 0xAABBGGRR
    DWORD animationId;
};

struct WindowCompositionAttribData {
    DWORD attrib;
    PVOID pvData;
    SIZE_T cbData;
};

using SetWindowCompositionAttributeFn = BOOL(WINAPI*)(HWND, WindowCompositionAttribData*);

SetWindowCompositionAttributeFn resolveSetWindowCompositionAttribute() {
    static const auto fn = []() -> SetWindowCompositionAttributeFn {
        if (HMODULE user32 = GetModuleHandleW(L"user32.dll")) {
            return reinterpret_cast<SetWindowCompositionAttributeFn>(
                GetProcAddress(user32, "SetWindowCompositionAttribute"));
        }
        return nullptr;
    }();
    return fn;
}

void clearGdiClientSurface(HWND hwnd) {
    if (hwnd == nullptr) return;
    if (HDC hdc = GetDC(hwnd)) {
        RECT rc{};
        if (GetClientRect(hwnd, &rc) && rc.right > rc.left && rc.bottom > rc.top) {
            PatBlt(hdc, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, BLACKNESS);
        }
        ReleaseDC(hwnd, hdc);
    }
}

// 启用/关闭整窗实时玻璃模糊背景：
// - 全客户区扩展 DWM 玻璃（MARGINS{-1,-1,-1,-1}）并清零 GDI 重定向表面（0x00000000），
//   彻底避免 Qt DirectComposition 半透明交换链下方残留不透明白色 GDI 位图或在缩放时出现白灰撕裂块；
// - 优先使用 Win32 Acrylic BlurBehind（0x01 极微透明基底，完全由 QML 层精确控制明暗着色与透明度，
//   且窗口失焦/后台停靠时依然保持真实磨砂模糊，不会退化为纯色块）；
// - 不再在 WM_ENTERSIZEMOVE 期间降级为 Windows 11 已废弃且易花屏的 kAccentEnableBlurBehind；
// - 若系统不支持 WCA，则安全回退 Win11 DWMWA_SYSTEMBACKDROP_TYPE (Acrylic)。
bool applyWinBackdropBlur(HWND hwnd, bool enable, bool dark) {
    constexpr DWORD kWcaAccentPolicy = 19;
    constexpr DWORD kDwmSystemBackdropType = 38;
    constexpr DWORD kDwmsbtNone = 1;
    constexpr DWORD kDwmsbtTransientWindow = 3;

    const auto setWca = resolveSetWindowCompositionAttribute();
    if (!enable) {
        if (setWca != nullptr) {
            AccentPolicy policy{kAccentDisabled, 0, 0, 0};
            WindowCompositionAttribData data{kWcaAccentPolicy, &policy, sizeof(policy)};
            setWca(hwnd, &data);
        }
        const DWORD none = kDwmsbtNone;
        DwmSetWindowAttribute(hwnd, kDwmSystemBackdropType, &none, sizeof(none));
        const MARGINS standardMargins{0, 0, 1, 0};
        DwmExtendFrameIntoClientArea(hwnd, &standardMargins);
        return false;
    }

    const MARGINS standardMargins{0, 0, 1, 0};
    if (setWca != nullptr) {
        // 确保系统 DWM Backdrop 处于关闭态，避免与 WCA Acrylic 叠加冲突；
        // WCA 路径保持 {0, 0, 1, 0} 边距以保留 Win11 原生圆角/投影且不触发 DWM 绘制原生 _ □ × 残影，
        // 配合 clearGdiClientSurface / PatBlt(BLACKNESS) + WVR_REDRAW 彻底清零 GDI 重定向表面。
        const DWORD none = kDwmsbtNone;
        DwmSetWindowAttribute(hwnd, kDwmSystemBackdropType, &none, sizeof(none));
        DwmExtendFrameIntoClientArea(hwnd, &standardMargins);

        // GradientColor 为 0xAABBGGRR；Alpha=0x01 触发纯净无偏色系统亚克力高斯模糊（~30px σ / ~60px 核）
        const DWORD baseColor = dark ? 0x01131111u : 0x01F7F5F5u;
        AccentPolicy policy{
            kAccentEnableAcrylicBlurBehind,
            2u,
            baseColor,
            0u,
        };
        WindowCompositionAttribData data{kWcaAccentPolicy, &policy, sizeof(policy)};
        if (setWca(hwnd, &data) != FALSE) {
            clearGdiClientSurface(hwnd);
            return true;
        }
    }

    // 回退路径：Win11 原生 DWMWA_SYSTEMBACKDROP_TYPE (DWMSBT_TRANSIENTWINDOW)
    const MARGINS fullGlass{-1, -1, -1, -1};
    if (SUCCEEDED(DwmExtendFrameIntoClientArea(hwnd, &fullGlass))) {
        const DWORD backdrop = kDwmsbtTransientWindow;
        if (SUCCEEDED(DwmSetWindowAttribute(hwnd, kDwmSystemBackdropType, &backdrop,
                                            sizeof(backdrop)))) {
            clearGdiClientSurface(hwnd);
            return true;
        }
    }
    DwmExtendFrameIntoClientArea(hwnd, &standardMargins);
    return false;
}
#endif
}  // namespace

FramelessWindowHelper::FramelessWindowHelper(QObject* parent) : QObject(parent) {}

FramelessWindowHelper::~FramelessWindowHelper() { detach(); }

void FramelessWindowHelper::attach(QQuickWindow* window) {
    detach();
    if (window == nullptr) return;
    m_window = window;

#ifdef Q_OS_WIN
    if (QGuiApplication::platformName().compare(QStringLiteral("windows"), Qt::CaseInsensitive) != 0) {
        return;
    }
    const auto hwnd = reinterpret_cast<HWND>(m_window->winId());
    if (hwnd == nullptr) return;
    if (SetWindowSubclass(hwnd, reinterpret_cast<SUBCLASSPROC>(&FramelessWindowHelper::subclassProc),
                          kFramelessSubclassId, reinterpret_cast<DWORD_PTR>(this)) != FALSE) {
        m_hwnd = hwnd;
        m_attached = true;
        applyWin32FrameStyles();
        syncNativeMaximizedState();
    }
#else
    Q_UNUSED(window);
#endif
}

void FramelessWindowHelper::detach() {
#ifdef Q_OS_WIN
    if (m_attached && m_hwnd != nullptr) {
        RemoveWindowSubclass(reinterpret_cast<HWND>(m_hwnd),
                             reinterpret_cast<SUBCLASSPROC>(&FramelessWindowHelper::subclassProc),
                             kFramelessSubclassId);
    }
    m_hwnd = nullptr;
#endif
    m_attached = false;
    m_maxButtonPressed = false;
    m_nativeMaximized = false;
    setMaxHovered(false);
    setBackdropBlurActive(false);
    m_window.clear();
}

void FramelessWindowHelper::setDarkMode(bool dark) {
    m_darkMode = dark;
#ifdef Q_OS_WIN
    if (m_attached && m_hwnd != nullptr) {
        const auto hwnd = reinterpret_cast<HWND>(m_hwnd);
        applyDwmDarkMode(hwnd, m_darkMode);
        if (m_backdropBlurRequested) {
            const bool active = applyWinBackdropBlur(hwnd, true, m_darkMode);
            setBackdropBlurActive(active);
        }
    }
#endif
}

void FramelessWindowHelper::setBackdropBlurEnabled(bool enabled) {
    if (m_backdropBlurRequested == enabled) return;
    m_backdropBlurRequested = enabled;
#ifdef Q_OS_WIN
    if (m_attached && m_hwnd != nullptr) {
        const auto hwnd = reinterpret_cast<HWND>(m_hwnd);
        const bool active = applyWinBackdropBlur(hwnd, m_backdropBlurRequested, m_darkMode);
        setBackdropBlurActive(active);
        SetWindowPos(hwnd, nullptr, 0, 0, 0, 0,
                     SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
#endif
}

bool FramelessWindowHelper::isNativeMaximized() const noexcept {
#ifdef Q_OS_WIN
    if (m_attached && m_hwnd != nullptr) return IsZoomed(reinterpret_cast<HWND>(m_hwnd)) != FALSE;
#endif
    return m_nativeMaximized;
}

bool FramelessWindowHelper::toggleMaximizeNative() {
#ifdef Q_OS_WIN
    if (!m_attached || m_hwnd == nullptr) return false;
    const auto hwnd = reinterpret_cast<HWND>(m_hwnd);
    PostMessageW(hwnd, WM_SYSCOMMAND, (IsZoomed(hwnd) != FALSE) ? SC_RESTORE : SC_MAXIMIZE, 0);
    return true;
#else
    return false;
#endif
}

bool FramelessWindowHelper::startSystemMove() {
#ifdef Q_OS_WIN
    if (m_attached && m_hwnd != nullptr && m_window) {
        const auto hwnd = reinterpret_cast<HWND>(m_hwnd);
        if (IsZoomed(hwnd) != FALSE) {
            if (auto* grabber = m_window->mouseGrabberItem()) grabber->ungrabMouse();
            ReleaseCapture();
            POINT pt{};
            GetCursorPos(&pt);
            PostMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION, MAKELPARAM(pt.x, pt.y));
            return true;
        }
        return m_window->startSystemMove();
    }
#endif
    return m_window ? m_window->startSystemMove() : false;
}

void FramelessWindowHelper::applyWin32FrameStyles() {
#ifdef Q_OS_WIN
    if (m_hwnd == nullptr) return;
    const auto hwnd = reinterpret_cast<HWND>(m_hwnd);

    LONG_PTR style = GetWindowLongPtrW(hwnd, GWL_STYLE);
    style |= WS_THICKFRAME | WS_CAPTION | WS_SYSMENU | WS_MAXIMIZEBOX | WS_MINIMIZEBOX;
    SetWindowLongPtrW(hwnd, GWL_STYLE, style);

    applyDwmDarkMode(hwnd, m_darkMode);

    const DWORD cornerPref = 2;  // DWMWCP_ROUND
    constexpr DWORD kDwmWindowCornerPreference = 33;
    DwmSetWindowAttribute(hwnd, kDwmWindowCornerPreference, &cornerPref, sizeof(cornerPref));

    const bool backdropActive =
        applyWinBackdropBlur(hwnd, m_backdropBlurRequested, m_darkMode);
    setBackdropBlurActive(backdropActive);

    syncQtCustomMargins();
    SetWindowPos(hwnd, nullptr, 0, 0, 0, 0,
                 SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
#endif
}

void FramelessWindowHelper::syncQtCustomMargins(unsigned int overrideDpi) {
#ifdef Q_OS_WIN
    if (!m_window || m_hwnd == nullptr || m_updatingMargins) return;
    auto* winIface = m_window->nativeInterface<QNativeInterface::Private::QWindowsWindow>();
    if (winIface == nullptr) return;
    const auto hwnd = reinterpret_cast<HWND>(m_hwnd);
    if (IsIconic(hwnd) != FALSE) return;

    const UINT rawDpi = overrideDpi > 0 ? overrideDpi : GetDpiForWindow(hwnd);
    const UINT dpi = rawDpi > 0 ? rawDpi : 96u;
    const DWORD style = static_cast<DWORD>(GetWindowLongPtrW(hwnd, GWL_STYLE));
    const DWORD exStyle = static_cast<DWORD>(GetWindowLongPtrW(hwnd, GWL_EXSTYLE));
    RECT stdFrame{0, 0, 0, 0};
    AdjustWindowRectExForDpi(&stdFrame, style, FALSE, exStyle, dpi);

    QMargins target(0, 0, 0, 0);
    if (IsZoomed(hwnd) != FALSE) {
        const int frameX = GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) +
                           GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        const int frameY = GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) +
                           GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        target = QMargins(frameX, frameY, frameX, frameY);

        // 若系统开启了自动隐藏任务栏且当前显示器工作区贴边，为任务栏所在边预留 2px 唤出热区
        APPBARDATA abd{};
        abd.cbSize = sizeof(abd);
        if ((SHAppBarMessage(ABM_GETSTATE, &abd) & ABS_AUTOHIDE) != 0) {
            HMONITOR mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            MONITORINFO mi{};
            mi.cbSize = sizeof(mi);
            if (mon != nullptr && GetMonitorInfoW(mon, &mi) != FALSE &&
                EqualRect(&mi.rcMonitor, &mi.rcWork) != FALSE) {
                if (SHAppBarMessage(ABM_GETTASKBARPOS, &abd) != FALSE) {
                    switch (abd.uEdge) {
                        case ABE_TOP: target.setTop(target.top() + 2); break;
                        case ABE_LEFT: target.setLeft(target.left() + 2); break;
                        case ABE_RIGHT: target.setRight(target.right() + 2); break;
                        case ABE_BOTTOM:
                        default: target.setBottom(target.bottom() + 2); break;
                    }
                } else {
                    target.setBottom(target.bottom() + 2);
                }
            }
        }
    }
    const QMargins desired(target.left() + stdFrame.left, target.top() + stdFrame.top,
                           target.right() - stdFrame.right, target.bottom() - stdFrame.bottom);
    if (winIface->customMargins() != desired) {
        m_updatingMargins = true;
        winIface->setCustomMargins(desired);
        m_updatingMargins = false;
    }
#endif
}

void FramelessWindowHelper::setMaxHovered(bool hovered) {
    if (m_maxHovered != hovered) {
        m_maxHovered = hovered;
        emit maximizeHoveredChanged(hovered);
    }
}

void FramelessWindowHelper::setBackdropBlurActive(bool active) {
    if (m_backdropBlurActive != active) {
        m_backdropBlurActive = active;
        emit backdropBlurActiveChanged(active);
    }
}

void FramelessWindowHelper::syncNativeMaximizedState() {
#ifdef Q_OS_WIN
    if (m_hwnd == nullptr) return;
    const bool zoomed = IsZoomed(reinterpret_cast<HWND>(m_hwnd)) != FALSE;
    if (m_nativeMaximized != zoomed) {
        m_nativeMaximized = zoomed;
        emit nativeMaximizedChanged(zoomed);
    }
#endif
}

#ifdef Q_OS_WIN
qintptr __stdcall FramelessWindowHelper::subclassProc(void* rawHwnd, unsigned int msg,
                                                      quintptr wParam, qintptr lParam,
                                                      quintptr uIdSubclass, quintptr dwRefData) {
    const auto hwnd = reinterpret_cast<HWND>(rawHwnd);
    auto* self = reinterpret_cast<FramelessWindowHelper*>(dwRefData);
    if (msg == WM_NCDESTROY) {
        RemoveWindowSubclass(hwnd, reinterpret_cast<SUBCLASSPROC>(&FramelessWindowHelper::subclassProc),
                             uIdSubclass);
        if (self != nullptr) {
            self->m_hwnd = nullptr;
            self->m_attached = false;
        }
        return DefSubclassProc(hwnd, msg, wParam, lParam);
    }
    if (self != nullptr && self->m_attached && self->m_window) {
        qintptr result = 0;
        if (self->handleWin32Message(rawHwnd, msg, wParam, lParam, &result)) return result;
    }
    return DefSubclassProc(hwnd, msg, wParam, lParam);
}

bool FramelessWindowHelper::handleWin32Message(void* rawHwnd, unsigned int msg, quintptr wParam,
                                               qintptr lParam, qintptr* result) {
    const auto targetHwnd = reinterpret_cast<HWND>(rawHwnd);
    const auto windowDpr = [this]() {
        return m_window->devicePixelRatio() > 0.0 ? m_window->devicePixelRatio() : 1.0;
    };

    switch (msg) {
        case WM_ERASEBKGND:
            if (m_backdropBlurActive) {
                if (auto* hdc = reinterpret_cast<HDC>(wParam)) {
                    RECT rc{};
                    if (GetClientRect(targetHwnd, &rc) && rc.right > rc.left && rc.bottom > rc.top) {
                        PatBlt(hdc, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, BLACKNESS);
                    }
                }
                *result = 1;
                return true;
            }
            return false;

        case WM_SHOWWINDOW:
            if (wParam == TRUE) {
                syncQtCustomMargins();
                if (m_backdropBlurActive) {
                    clearGdiClientSurface(targetHwnd);
                }
            }
            return false;

        case WM_NCCALCSIZE:
            if (wParam == TRUE) {
                syncQtCustomMargins();
                const LRESULT defRes = DefSubclassProc(targetHwnd, msg, wParam, lParam);
                // 返回 WVR_REDRAW 禁止 Windows 在缩放/拖动边缘时拷贝旧尺寸的陈旧 GDI 重定向位图，消除白灰断层块
                *result = m_backdropBlurActive ? (defRes | WVR_REDRAW) : defRes;
                return true;
            }
            return false;

        case WM_NCHITTEST: {
            RECT winRect{};
            if (!GetWindowRect(targetHwnd, &winRect)) return false;
            const int screenX = GET_X_LPARAM(lParam);
            const int screenY = GET_Y_LPARAM(lParam);
            const double dpr = windowDpr();

            if (IsZoomed(targetHwnd) == FALSE) {
                const int borderPx = static_cast<int>(m_resizeBorder * dpr + 0.5);
                const bool left = screenX < winRect.left + borderPx;
                const bool right = screenX >= winRect.right - borderPx;
                const bool top = screenY < winRect.top + borderPx;
                const bool bottom = screenY >= winRect.bottom - borderPx;
                const qintptr edgeHit =
                    (top && left) ? HTTOPLEFT : (top && right) ? HTTOPRIGHT :
                    (bottom && left) ? HTBOTTOMLEFT : (bottom && right) ? HTBOTTOMRIGHT :
                    left ? HTLEFT : right ? HTRIGHT : top ? HTTOP : bottom ? HTBOTTOM : 0;
                if (edgeHit != 0) {
                    setMaxHovered(false);
                    *result = edgeHit;
                    return true;
                }
            }

            POINT clientPt{screenX, screenY};
            ScreenToClient(targetHwnd, &clientPt);
            const QPointF logicalPt(static_cast<double>(clientPt.x) / dpr,
                                    static_cast<double>(clientPt.y) / dpr);

            if (m_maximizeBtnRect.isValid() && m_maximizeBtnRect.contains(logicalPt)) {
                if (!m_maxHovered) {
                    TRACKMOUSEEVENT tme{};
                    tme.cbSize = sizeof(tme);
                    tme.dwFlags = TME_NONCLIENT | TME_LEAVE;
                    tme.hwndTrack = targetHwnd;
                    TrackMouseEvent(&tme);
                }
                setMaxHovered(true);
                *result = HTMAXBUTTON;
                return true;
            }
            setMaxHovered(false);

            if (logicalPt.y() >= 0.0 && logicalPt.y() < m_titleBarHeight) {
                for (const QRectF& rect : m_interactiveRects) {
                    if (rect.contains(logicalPt)) {
                        *result = HTCLIENT;
                        return true;
                    }
                }
                *result = HTCAPTION;
                return true;
            }
            return false;
        }

        case WM_NCLBUTTONDOWN:
            emit nonClientMousePressed();
            if (wParam == HTMAXBUTTON) {
                m_maxButtonPressed = true;
                *result = 0;
                return true;
            }
            m_maxButtonPressed = false;
            return false;

        case WM_NCLBUTTONUP:
            if (wParam == HTMAXBUTTON || m_maxButtonPressed) {
                const bool hitMax = (wParam == HTMAXBUTTON);
                m_maxButtonPressed = false;
                if (hitMax) {
                    toggleMaximizeNative();
                    *result = 0;
                    return true;
                }
            }
            return false;

        case WM_LBUTTONUP:
            if (m_maxButtonPressed) {
                m_maxButtonPressed = false;
                const double dpr = windowDpr();
                const QPointF logicalPt(static_cast<double>(GET_X_LPARAM(lParam)) / dpr,
                                        static_cast<double>(GET_Y_LPARAM(lParam)) / dpr);
                if (m_maximizeBtnRect.isValid() && m_maximizeBtnRect.contains(logicalPt)) {
                    toggleMaximizeNative();
                    *result = 0;
                    return true;
                }
            }
            return false;

        case WM_NCLBUTTONDBLCLK:
            if (wParam == HTMAXBUTTON) {
                *result = 0;
                return true;
            }
            if (wParam == HTCAPTION) {
                toggleMaximizeNative();
                *result = 0;
                return true;
            }
            return false;

        case WM_SIZE:
            if (wParam != SIZE_MINIMIZED) {
                syncNativeMaximizedState();
                syncQtCustomMargins();
                if (m_backdropBlurActive) {
                    clearGdiClientSurface(targetHwnd);
                }
            }
            return false;

        case WM_DPICHANGED:
            // WM_DPICHANGED 到达瞬间 GetDpiForWindow 可能仍返回旧 DPI，优先使用 HIWORD(wParam) 新 DPI
            syncQtCustomMargins(HIWORD(wParam));
            return false;

        case WM_NCMOUSEMOVE:
            if (wParam == HTCAPTION || wParam == HTMAXBUTTON) {
                const quint64 nowTick = GetTickCount64();
                if (nowTick - m_lastNcMoveNotifyTick >= 80u) {
                    m_lastNcMoveNotifyTick = nowTick;
                    emit nonClientMouseMoved();
                }
            }
            return false;

        case WM_NCMOUSELEAVE:
            m_maxButtonPressed = false;
            setMaxHovered(false);
            return false;

        case WM_CAPTURECHANGED:
            m_maxButtonPressed = false;
            return false;

        case WM_ACTIVATE:
            if (LOWORD(wParam) == WA_INACTIVE) {
                m_maxButtonPressed = false;
                setMaxHovered(false);
            }
            return false;

        default:
            return false;
    }
}
#endif

}  // namespace miaopic
