#pragma once

#include <QAbstractNativeEventFilter>
#include <QObject>
#include <QPointer>
#include <QQmlEngine>
#include <QQuickWindow>
#include <QString>
#include <QTimer>

#include "controllers/ControllerCommon.h"

namespace miaopic {

/// Windows 动态 HDR 显示器状态监听器（QML 单例）。
///
/// 实时检测当前窗口所在屏幕的：
/// - Windows HDR 开关状态（`IDXGIOutput6::GetDesc1().ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020`）
/// - 显示器峰值亮度（`MaxLuminance` nits）
/// - 用户在系统设置中拉动的“SDR 内容亮度”白电平（`DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL`）
///
/// 自动监听 `WM_DISPLAYCHANGE`、`WM_SETTINGCHANGE`（如 `Win + Alt + B` 切换 HDR）以及
/// `QWindow::screenChanged`（窗口跨 HDR/SDR 多屏拖动），0ms 触发着色器与 HDR 视口无缝切换。
class HdrDisplayMonitor : public QObject, public QAbstractNativeEventFilter {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(bool hdrDisplayActive READ hdrDisplayActive NOTIFY displayStateChanged)
    Q_PROPERTY(float sdrWhiteLevelNits READ sdrWhiteLevelNits NOTIFY displayStateChanged)
    Q_PROPERTY(float maxLuminanceNits READ maxLuminanceNits NOTIFY displayStateChanged)
    Q_PROPERTY(float sdrScale READ sdrScale NOTIFY displayStateChanged)
    Q_PROPERTY(float hdrHeadroom READ hdrHeadroom NOTIFY displayStateChanged)
    Q_PROPERTY(QString displayStatusLabel READ displayStatusLabel NOTIFY displayStateChanged)
    Q_PROPERTY(bool simulateSdr READ simulateSdr WRITE setSimulateSdr NOTIFY displayStateChanged)
    Q_PROPERTY(bool effectiveHdrOutput READ effectiveHdrOutput NOTIFY displayStateChanged)
    Q_PROPERTY(QString displayIccPath READ displayIccPath NOTIFY displayStateChanged)
    Q_PROPERTY(bool osColorManaged READ osColorManaged NOTIFY displayStateChanged)
    Q_PROPERTY(int bitsPerChannel READ bitsPerChannel NOTIFY displayStateChanged)

public:
    explicit HdrDisplayMonitor(QObject* parent);
    ~HdrDisplayMonitor() override;

    MIAOPIC_QML_SINGLETON(HdrDisplayMonitor);
    static HdrDisplayMonitor* instance() noexcept { return singletonSlot(); }

    /// 绑定主窗口（用于追踪当前所在屏幕与跨屏切换；传 `nullptr` 解除绑定）。
    void attachWindow(QQuickWindow* window);

    Q_INVOKABLE void refresh();
    Q_INVOKABLE void toggleSimulateSdr();

    [[nodiscard]] bool hdrDisplayActive() const noexcept { return m_hdrDisplayActive; }
    [[nodiscard]] float sdrWhiteLevelNits() const noexcept { return m_sdrWhiteLevelNits; }
    [[nodiscard]] float maxLuminanceNits() const noexcept { return m_maxLuminanceNits; }
    /// Windows scRGB 中 `1.0 = 80 nits`，将归一化 `1.0` (SDR 白) 映射到用户 SDR 白电平的系数。
    [[nodiscard]] float sdrScale() const noexcept { return m_sdrWhiteLevelNits / 80.0f; }
    [[nodiscard]] float hdrHeadroom() const noexcept;
    [[nodiscard]] QString displayStatusLabel() const;
    [[nodiscard]] bool simulateSdr() const noexcept { return m_simulateSdr; }
    void setSimulateSdr(bool simulate);
    [[nodiscard]] bool effectiveHdrOutput() const noexcept {
        return m_hdrDisplayActive && !m_simulateSdr;
    }
    [[nodiscard]] QString displayIccPath() const { return m_displayIccPath; }
    [[nodiscard]] bool osColorManaged() const noexcept { return m_osColorManaged; }
    [[nodiscard]] int bitsPerChannel() const noexcept { return m_bitsPerChannel; }

    /// 供 `HdrViewportWindow` 在创建 `QRhiSwapChain` 后同步回填 `QRhiSwapChain::hdrInfo()` 探测值。
    void applyRhiSwapChainHint(bool scrgbSupported, float maxNits, float sdrWhiteNits);

    bool nativeEventFilter(const QByteArray& eventType, void* message, qintptr* result) override;

signals:
    void displayStateChanged();

private:
    void scheduleRefresh(int delayMs, bool forceFullProbe = true);
    void queryCurrentDisplay(bool forceFullProbe = true);

    QPointer<QQuickWindow> m_window;
    QTimer m_debounceTimer;
    bool m_nativeFilterInstalled = false;
    bool m_pendingForceProbe = true;
    void* m_lastMonitor = nullptr;

    bool m_hdrDisplayActive = false;
    float m_sdrWhiteLevelNits = 203.0f;
    float m_maxLuminanceNits = 203.0f;
    bool m_simulateSdr = false;
    QString m_displayIccPath;
    bool m_osColorManaged = false;
    int m_bitsPerChannel = 8;
};

}  // namespace miaopic
