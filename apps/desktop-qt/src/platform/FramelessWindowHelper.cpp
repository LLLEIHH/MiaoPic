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
    m_window.clear();
}

void FramelessWindowHelper::setDarkMode(bool dark) {
    m_darkMode = dark;
#ifdef Q_OS_WIN
    if (m_attached && m_hwnd != nullptr) applyDwmDarkMode(reinterpret_cast<HWND>(m_hwnd), m_darkMode);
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

    const MARGINS margins{0, 0, 1, 0};
    DwmExtendFrameIntoClientArea(hwnd, &margins);
    applyDwmDarkMode(hwnd, m_darkMode);

    const DWORD cornerPref = 2;  // DWMWCP_ROUND
    constexpr DWORD kDwmWindowCornerPreference = 33;
    DwmSetWindowAttribute(hwnd, kDwmWindowCornerPreference, &cornerPref, sizeof(cornerPref));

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
        case WM_NCCALCSIZE:
            if (wParam == TRUE) syncQtCustomMargins();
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
            }
            return false;

        case WM_DPICHANGED:
            // WM_DPICHANGED 到达瞬间 GetDpiForWindow 可能仍返回旧 DPI，优先使用 HIWORD(wParam) 新 DPI
            syncQtCustomMargins(HIWORD(wParam));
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
