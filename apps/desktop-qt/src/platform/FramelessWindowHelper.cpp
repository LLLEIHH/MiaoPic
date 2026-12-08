#include "platform/FramelessWindowHelper.h"

#include <QGuiApplication>
#include <QMargins>

#ifdef Q_OS_WIN
#include <QtGui/qpa/qplatformwindow_p.h>
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <windowsx.h>
#include <commctrl.h>
#include <dwmapi.h>
#endif

namespace miaopic {

namespace {
#ifdef Q_OS_WIN
constexpr UINT_PTR kFramelessSubclassId = 0x4D505632;  // "MPV2"
#endif
}  // namespace

FramelessWindowHelper::FramelessWindowHelper(QObject* parent) : QObject(parent) {}

FramelessWindowHelper::~FramelessWindowHelper() {
    detach();
}

void FramelessWindowHelper::attach(QQuickWindow* window) {
    detach();
    if (window == nullptr) {
        return;
    }
    m_window = window;

#ifdef Q_OS_WIN
    // 仅在真实 Windows 平台插件下启用 Win32 无边框，offscreen 无头测试自动跳过
    if (QGuiApplication::platformName().compare(QStringLiteral("windows"), Qt::CaseInsensitive) != 0) {
        return;
    }
    const auto hwnd = reinterpret_cast<HWND>(m_window->winId());
    if (hwnd == nullptr) {
        return;
    }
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

void FramelessWindowHelper::setTitleBarHeight(double logicalHeight) {
    m_titleBarHeight = logicalHeight > 0.0 ? logicalHeight : 40.0;
}

void FramelessWindowHelper::setMaximizeButtonRect(const QRectF& logicalRect) {
    m_maximizeBtnRect = logicalRect;
}

void FramelessWindowHelper::setInteractiveRects(const QVector<QRectF>& logicalRects) {
    m_interactiveRects = logicalRects;
}

void FramelessWindowHelper::setDarkMode(bool dark) {
    m_darkMode = dark;
#ifdef Q_OS_WIN
    if (m_attached && m_hwnd != nullptr) {
        const BOOL darkMode = m_darkMode ? TRUE : FALSE;
        constexpr DWORD kDwmUseImmersiveDarkMode = 20;
        DwmSetWindowAttribute(reinterpret_cast<HWND>(m_hwnd), kDwmUseImmersiveDarkMode, &darkMode,
                              sizeof(darkMode));
    }
#endif
}

bool FramelessWindowHelper::isNativeMaximized() const noexcept {
#ifdef Q_OS_WIN
    if (m_attached && m_hwnd != nullptr) {
        return IsZoomed(reinterpret_cast<HWND>(m_hwnd)) != FALSE;
    }
#endif
    return m_nativeMaximized;
}

bool FramelessWindowHelper::toggleMaximizeNative() {
#ifdef Q_OS_WIN
    if (!m_attached || m_hwnd == nullptr) {
        return false;
    }
    const auto hwnd = reinterpret_cast<HWND>(m_hwnd);
    const WPARAM cmd = (IsZoomed(hwnd) != FALSE) ? SC_RESTORE : SC_MAXIMIZE;
    PostMessageW(hwnd, WM_SYSCOMMAND, cmd, 0);
    return true;
#else
    return false;
#endif
}

void FramelessWindowHelper::applyWin32FrameStyles() {
#ifdef Q_OS_WIN
    if (m_hwnd == nullptr) {
        return;
    }
    const auto hwnd = reinterpret_cast<HWND>(m_hwnd);

    // 保留标准可缩放与最大化/最小化样式，确保 DWM 阴影与 Aero Snap 完整生效
    LONG_PTR style = GetWindowLongPtrW(hwnd, GWL_STYLE);
    style |= WS_THICKFRAME | WS_CAPTION | WS_SYSMENU | WS_MAXIMIZEBOX | WS_MINIMIZEBOX;
    SetWindowLongPtrW(hwnd, GWL_STYLE, style);

    // DWM 1px 顶部边框扩展：恢复阴影并保留 Win11 原生圆角
    const MARGINS margins{0, 0, 1, 0};
    DwmExtendFrameIntoClientArea(hwnd, &margins);

    // 启用 Windows 10/11 沉浸式主题同步（浅色/深色）与 Win11 原生圆角
    const BOOL darkMode = m_darkMode ? TRUE : FALSE;
    constexpr DWORD kDwmUseImmersiveDarkMode = 20;
    DwmSetWindowAttribute(hwnd, kDwmUseImmersiveDarkMode, &darkMode, sizeof(darkMode));

    const DWORD cornerPref = 2;  // DWMWCP_ROUND
    constexpr DWORD kDwmWindowCornerPreference = 33;
    DwmSetWindowAttribute(hwnd, kDwmWindowCornerPreference, &cornerPref, sizeof(cornerPref));

    // 通过 Qt 原生 QWindowsWindow::setCustomMargins 让 Qt 自己处理 WM_NCCALCSIZE 并同步 fullFrameMargins，
    // 彻底消除子类吞掉 WM_NCCALCSIZE 导致 Qt 画布比 Win32 客户区小一圈（右侧/底部黑边）的问题。
    syncQtCustomMargins();

    SetWindowPos(hwnd, nullptr, 0, 0, 0, 0,
                 SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
#endif
}

void FramelessWindowHelper::syncQtCustomMargins() {
#ifdef Q_OS_WIN
    if (!m_window || m_hwnd == nullptr || m_updatingMargins) {
        return;
    }
    auto* winIface = m_window->nativeInterface<QNativeInterface::Private::QWindowsWindow>();
    if (winIface == nullptr) {
        return;
    }
    const auto hwnd = reinterpret_cast<HWND>(m_hwnd);
    if (IsIconic(hwnd) != FALSE) {
        return;
    }
    const UINT rawDpi = GetDpiForWindow(hwnd);
    const UINT dpi = rawDpi > 0 ? rawDpi : 96u;
    const DWORD style = static_cast<DWORD>(GetWindowLongPtrW(hwnd, GWL_STYLE));
    const DWORD exStyle = static_cast<DWORD>(GetWindowLongPtrW(hwnd, GWL_EXSTYLE));
    RECT stdFrame{0, 0, 0, 0};
    AdjustWindowRectExForDpi(&stdFrame, style, FALSE, exStyle, dpi);

    // 标准边框为 (-left, -top, right, bottom)；最大化时保留 (frameX, frameY, frameX, frameY) 防止溢出屏幕工作区
    QMargins target(0, 0, 0, 0);
    if (IsZoomed(hwnd) != FALSE) {
        const int frameX = GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) +
                           GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        const int frameY = GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) +
                           GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        target = QMargins(frameX, frameY, frameX, frameY);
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
    if (m_hwnd == nullptr) {
        return;
    }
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
        if (self->handleWin32Message(rawHwnd, msg, wParam, lParam, &result)) {
            return result;
        }
    }
    return DefSubclassProc(hwnd, msg, wParam, lParam);
}

bool FramelessWindowHelper::handleWin32Message(void* rawHwnd, unsigned int msg, quintptr wParam,
                                               qintptr lParam, qintptr* result) {
    const auto targetHwnd = reinterpret_cast<HWND>(rawHwnd);

    switch (msg) {
        case WM_NCCALCSIZE: {
            // 仅在窗口即将切换最大化/还原前同步 customMargins，随后放行给 Qt 原生 QWindowsWindow 处理，
            // 确保 Qt 的 fullFrameMargins 与 Win32 GetClientRect 始终 100% 一致（无黑边）。
            if (wParam == TRUE) {
                syncQtCustomMargins();
            }
            return false;
        }

        case WM_NCHITTEST: {
            RECT winRect{};
            if (!GetWindowRect(targetHwnd, &winRect)) {
                return false;
            }

            const int screenX = GET_X_LPARAM(lParam);
            const int screenY = GET_Y_LPARAM(lParam);
            const bool maximized = IsZoomed(targetHwnd) != FALSE;

            const double dpr = m_window->devicePixelRatio() > 0.0 ? m_window->devicePixelRatio() : 1.0;
            const int borderPx = static_cast<int>(m_resizeBorder * dpr + 0.5);

            // 1) 非最大化状态优先响应 8 向边缘拖拽缩放
            if (!maximized) {
                const bool left = screenX < winRect.left + borderPx;
                const bool right = screenX >= winRect.right - borderPx;
                const bool top = screenY < winRect.top + borderPx;
                const bool bottom = screenY >= winRect.bottom - borderPx;
                const qintptr edgeHit =
                    (top && left) ? HTTOPLEFT :
                    (top && right) ? HTTOPRIGHT :
                    (bottom && left) ? HTBOTTOMLEFT :
                    (bottom && right) ? HTBOTTOMRIGHT :
                    left ? HTLEFT : right ? HTRIGHT : top ? HTTOP : bottom ? HTBOTTOM : 0;
                if (edgeHit != 0) {
                    setMaxHovered(false);
                    *result = edgeHit;
                    return true;
                }
            }

            // 换算为客户区逻辑坐标（多屏异构 DPI 下严格准确）
            POINT clientPt{screenX, screenY};
            ScreenToClient(targetHwnd, &clientPt);
            const QPointF logicalPt(static_cast<double>(clientPt.x) / dpr,
                                    static_cast<double>(clientPt.y) / dpr);

            // 2) 最大化按钮热区上报 HTMAXBUTTON → 原生触发 Windows 11 Snap Layout
            if (m_maximizeBtnRect.isValid() && m_maximizeBtnRect.contains(logicalPt)) {
                setMaxHovered(true);
                *result = HTMAXBUTTON;
                return true;
            }
            setMaxHovered(false);

            // 3) 标题栏非交互空白区域上报 HTCAPTION → 支持原生拖拽、双击最大化与贴靠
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

        case WM_NCLBUTTONDOWN: {
            emit nonClientMousePressed();
            if (wParam == HTMAXBUTTON) {
                m_maxButtonPressed = true;
                *result = 0;
                return true;
            }
            m_maxButtonPressed = false;
            return false;
        }

        case WM_NCLBUTTONUP: {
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
        }

        case WM_LBUTTONUP: {
            if (m_maxButtonPressed) {
                m_maxButtonPressed = false;
                const double dpr = m_window->devicePixelRatio() > 0.0 ? m_window->devicePixelRatio() : 1.0;
                const QPointF logicalPt(static_cast<double>(GET_X_LPARAM(lParam)) / dpr,
                                        static_cast<double>(GET_Y_LPARAM(lParam)) / dpr);
                if (m_maximizeBtnRect.isValid() && m_maximizeBtnRect.contains(logicalPt)) {
                    toggleMaximizeNative();
                    *result = 0;
                    return true;
                }
            }
            return false;
        }

        case WM_NCLBUTTONDBLCLK: {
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
        }

        case WM_SIZE: {
            if (wParam == SIZE_MINIMIZED) {
                return false;
            }
            syncNativeMaximizedState();
            syncQtCustomMargins();
            return false;
        }

        case WM_DPICHANGED: {
            syncQtCustomMargins();
            return false;
        }

        case WM_NCMOUSELEAVE: {
            m_maxButtonPressed = false;
            setMaxHovered(false);
            return false;
        }

        case WM_CAPTURECHANGED: {
            m_maxButtonPressed = false;
            return false;
        }

        case WM_ACTIVATE: {
            if (LOWORD(wParam) == WA_INACTIVE) {
                m_maxButtonPressed = false;
                setMaxHovered(false);
            }
            return false;
        }

        default:
            return false;
    }
}
#endif

}  // namespace miaopic
