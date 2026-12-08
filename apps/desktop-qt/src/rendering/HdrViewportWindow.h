#pragma once

#include <QByteArray>
#include <QPointF>
#include <QPointer>
#include <QRectF>
#include <QSize>
#include <QWindow>

#include <cstdint>
#include <memory>

class QRhi;
class QRhiBuffer;
class QRhiGraphicsPipeline;
class QRhiRenderPassDescriptor;
class QRhiSampler;
class QRhiShaderResourceBindings;
class QRhiSwapChain;
class QRhiTexture;

namespace miaopic {

struct HdrPixelBuffer;

/// 独立无边框线性 scRGB (`QRhiSwapChain::HDRExtendedSrgbLinear`) 子视口窗口。
///
/// 设计要点（彻底规避 QML 全窗切 HDR 导致中性灰 UI 发灰的架构问题）：
/// - 主画廊 `QQuickWindow` 永远运行在标准 `SDR` 交换链，保持 0 饱和度中性灰与自研字体 100% 锐利；
/// - 仅在 HDR 显示器打开 HDR 图像预览时显示本原生子 `QWindow`，使用 `QRhiSwapChain::HDRExtendedSrgbLinear`
///   （16-bit 浮点 scRGB）直接将 `RGBA16F` 高光与广色域像素送交 Windows DWM 合成器；
/// - 与 `HdrImageItem` 零拷贝共享已解码的 `std::shared_ptr<const HdrPixelBuffer>` 缓冲，
///   `Win + Alt + B` 开关 HDR 或跨屏拖动时 0ms 无缝切换、不重复解码；
/// - 离开 Lightbox 或隐藏时立即释放 `QRhiTexture::RGBA16F` 与交换链显存。
class HdrViewportWindow final : public QWindow {
    Q_OBJECT

public:
    explicit HdrViewportWindow(QWindow* parentWindow = nullptr);
    ~HdrViewportWindow() override;

    /// 零拷贝绑定当前已解码的线性 `RGBA16F` 像素缓冲。
    void setPixelBuffer(std::shared_ptr<const HdrPixelBuffer> rgba16fBytes, QSize imageSize,
                        uint64_t generation);
    void clearPixelBuffer();

    /// 更新图像在本窗口内的绘制矩形（逻辑像素坐标，含缩放/平移/水平与垂直镜像）。
    void setImageRect(const QRectF& logicalRect, bool mirrorX, bool mirrorY);

    /// 更新 GPU 实时渲染参数（无需重解图片）。
    void setRenderParams(float exposureEv, float maxNits, float hdrHeadroom, int toneMapMode,
                         int hdrKind, float sdrScale, bool hdrOutputMode, int bgMode);

    /// 激活/停用并立即同步显存生命周期。
    void setViewportActive(bool active, const QRect& parentRelativeGeometry);

    /// HDR 连翻切图时仅清空像素与隐藏窗口、保留 D3D11/交换链实例避免反复重建开销。
    void hideForSwitch();

    [[nodiscard]] bool isScrgbSwapChainActive() const noexcept { return m_scrgbActive; }

signals:
    void wheelZoomRequested(double localX, double localY, double angleDeltaY);
    void dragPanDelta(double dx, double dy);
    void doubleClicked();
    void pointerActivity();
    void rhiHdrInfoDetected(bool scrgbSupported, float maxNits, float sdrWhiteNits);

protected:
    void exposeEvent(QExposeEvent* event) override;
    void resizeEvent(QResizeEvent* event) override;
    bool event(QEvent* event) override;
    void mousePressEvent(QMouseEvent* event) override;
    void mouseMoveEvent(QMouseEvent* event) override;
    void mouseReleaseEvent(QMouseEvent* event) override;
    void mouseDoubleClickEvent(QMouseEvent* event) override;
    void wheelEvent(QWheelEvent* event) override;

private:
    bool ensureRhiInitialized();
    bool ensureSwapChainValid();
    void releaseGpuResources();
    void renderFrame();

    std::unique_ptr<QRhi> m_rhi;
    std::unique_ptr<QRhiSwapChain> m_swapChain;
    std::unique_ptr<QRhiRenderPassDescriptor> m_renderPassDesc;
    std::unique_ptr<QRhiBuffer> m_vbuf;
    std::unique_ptr<QRhiBuffer> m_ubuf;
    std::unique_ptr<QRhiBuffer> m_bgUbuf;
    std::unique_ptr<QRhiSampler> m_sampler;
    std::unique_ptr<QRhiTexture> m_texture;
    std::unique_ptr<QRhiShaderResourceBindings> m_srb;
    std::unique_ptr<QRhiShaderResourceBindings> m_bgSrb;
    std::unique_ptr<QRhiGraphicsPipeline> m_pipeline;

    bool m_rhiFailed = false;
    bool m_scrgbActive = false;
    bool m_active = false;
    bool m_hasSwapChain = false;

    std::shared_ptr<const HdrPixelBuffer> m_pixelBytes;
    QSize m_imageSize;
    uint64_t m_pixelGen = 0;
    uint64_t m_uploadedGen = 0;
    QSize m_uploadedSize;

    QRectF m_imageRect;
    bool m_mirrorX = false;
    bool m_mirrorY = false;
    bool m_vbufDirty = true;

    float m_exposureEv = 0.0f;
    float m_maxNits = 1000.0f;
    float m_hdrHeadroom = 1.0f;
    int m_toneMapMode = 0;
    int m_hdrKind = 0;
    float m_sdrScale = 2.5375f;
    bool m_hdrOutputMode = true;
    int m_bgMode = 0;

    bool m_dragging = false;
    QPointF m_lastMousePos;
};

}  // namespace miaopic
