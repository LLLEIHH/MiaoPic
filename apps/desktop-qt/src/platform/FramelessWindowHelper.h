#pragma once

#include <QObject>
#include <QPointer>
#include <QQuickWindow>
#include <QRectF>
#include <QVector>

namespace miaopic {

/// Windows 原生无边框窗口增强器（Step 1.1）。
///
/// 通过 Win32 `SetWindowSubclass` 直接挂接顶层 HWND 消息链（同时覆盖 `SendMessage` 与 `PostMessage`）：
/// - 保留原生 `WS_THICKFRAME / WS_CAPTION / WS_MAXIMIZEBOX / WS_MINIMIZEBOX`，支持 Aero Snap 与流畅缩放；
/// - 启用 DWM 暗色边框、Win11 原生圆角与 1px 顶部边框扩展投影；
/// - 将最大化按钮热区上报为 `HTMAXBUTTON`，自动激活 Windows 11 原生 Snap Layouts 贴靠菜单；
/// - 通过异步 `WM_SYSCOMMAND`（`SC_MAXIMIZE` / `SC_RESTORE`）确保点击最大化按钮与双击标题栏 100% 可靠生效；
/// - 正确处理多屏异构 DPI 缩放下的逻辑像素 ↔ 物理像素换算。
class FramelessWindowHelper final : public QObject {
    Q_OBJECT

public:
    explicit FramelessWindowHelper(QObject* parent = nullptr);
    ~FramelessWindowHelper() override;

    /// 绑定目标顶层 `QQuickWindow` 并启用 Win32 无边框与 DWM 阴影（非 Windows/offscreen 自动安全跳过）。
    void attach(QQuickWindow* window);
    void detach();

    void setTitleBarHeight(double h) { m_titleBarHeight = h >= 0.0 ? h : 0.0; }
    void setMaximizeButtonRect(const QRectF& r) {
        m_maximizeBtnRect = r;
        if (!m_maximizeBtnRect.isValid()) {
            m_maxButtonPressed = false;
            setMaxHovered(false);
        }
    }
    void setInteractiveRects(const QVector<QRectF>& rects) { m_interactiveRects = rects; }
    void setDarkMode(bool dark);
    void setBackdropBlurEnabled(bool enabled);

    /// 通过原生 Win32 `WM_SYSCOMMAND` 切换最大化 / 还原状态。
    bool toggleMaximizeNative();
    /// 触发系统窗口拖动（最大化态在 Windows 下走原生 `WM_NCLBUTTONDOWN + HTCAPTION` 支持拖离还原）。
    bool startSystemMove();

    [[nodiscard]] bool isAttached() const noexcept { return m_attached; }
    [[nodiscard]] bool isMaximizeHovered() const noexcept { return m_maxHovered; }
    [[nodiscard]] bool isNativeMaximized() const noexcept;
    [[nodiscard]] bool isBackdropBlurActive() const noexcept { return m_backdropBlurActive; }

signals:
    void maximizeHoveredChanged(bool hovered);
    void nativeMaximizedChanged(bool maximized);
    void nonClientMousePressed();
    void nonClientMouseMoved();
    void backdropBlurActiveChanged(bool active);

private:
    void applyWin32FrameStyles();
    void syncQtCustomMargins(unsigned int overrideDpi = 0);
    void setMaxHovered(bool hovered);
    void setBackdropBlurActive(bool active);
    void syncNativeMaximizedState();

#ifdef Q_OS_WIN
    static qintptr __stdcall subclassProc(void* hwnd, unsigned int msg, quintptr wParam,
                                          qintptr lParam, quintptr uIdSubclass,
                                          quintptr dwRefData);
    bool handleWin32Message(void* hwnd, unsigned int msg, quintptr wParam, qintptr lParam,
                            qintptr* result);
    void* m_hwnd = nullptr;
#endif

    QPointer<QQuickWindow> m_window;
    bool m_attached = false;
    bool m_updatingMargins = false;
    bool m_maxHovered = false;
    bool m_maxButtonPressed = false;
    bool m_nativeMaximized = false;
    bool m_darkMode = false;
    bool m_backdropBlurRequested = false;
    bool m_backdropBlurActive = false;
    double m_titleBarHeight = 40.0;
    double m_resizeBorder = 5.0;
    quint64 m_lastNcMoveNotifyTick = 0;
    QRectF m_maximizeBtnRect;
    QVector<QRectF> m_interactiveRects;
};

}  // namespace miaopic
