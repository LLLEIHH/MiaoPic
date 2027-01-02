#pragma once

#include <QPointF>
#include <QRectF>
#include <QSize>
#include <QTimer>
#include <QWindow>

#include <cstdint>
#include <memory>

#include "rendering/HdrUniformMath.h"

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
struct Lut3DBuffer;
struct Rgba8Buffer;
struct VideoFrameBuffer;

/// 独立无边框线性 scRGB (`QRhiSwapChain::HDRExtendedSrgbLinear`) 子视口窗口（跨 Win D3D11 / macOS Metal / Linux Vulkan）。
class HdrViewportWindow final : public QWindow {
    Q_OBJECT

public:
    explicit HdrViewportWindow(QWindow* parentWindow = nullptr);
    ~HdrViewportWindow() override;

    void setPixelBuffer(std::shared_ptr<const HdrPixelBuffer> rgba16fBytes, QSize imageSize,
                        uint64_t generation);
    void setGainMapBuffers(std::shared_ptr<const Rgba8Buffer> baseRgba8, QSize baseSize,
                           std::shared_ptr<const Rgba8Buffer> gainMapRgba8, QSize gainMapSize,
                           const GainMapShaderParams& params, uint64_t generation);
    void setVideoFrame(std::shared_ptr<const VideoFrameBuffer> frame, uint64_t generation);
    void setLutBuffer(std::shared_ptr<const Lut3DBuffer> lut, uint64_t generation, bool enabled);
    void clearCpuPixelBuffers();
    void clearPixelBuffer();
    void setImageRect(const QRectF& logicalRect, bool mirrorX, bool mirrorY, int rotationDeg = 0);
    void setRenderParams(float exposureEv, float maxNits, float hdrHeadroom, int toneMapMode,
                         int hdrKind, float sdrScale, bool hdrOutputMode, int bgMode,
                         int inputColorSpace = 0, bool grayscale = false);
    void setViewportActive(bool active, const QRect& parentRelativeGeometry);
    void hideForSwitch();

    [[nodiscard]] bool isRhiFailed() const noexcept { return m_rhiFailed; }
    [[nodiscard]] bool hasExposedFrameForCurrent() const noexcept {
        return !m_rhiFailed && m_pixelGen != 0 && m_exposedPresentedGen == m_pixelGen;
    }
    [[nodiscard]] bool hasAnyExposedFrame() const noexcept {
        return !m_rhiFailed && m_exposedPresentedGen != 0;
    }

signals:
    void wheelZoomRequested(double localX, double localY, double angleDeltaY);
    void dragPanDelta(double dx, double dy);
    void doubleClicked();
    void pointerActivity();
    void rhiHdrInfoDetected(bool scrgbSupported, float maxNits, float sdrWhiteNits);
    void viewportFallbackRequired();
    void exposedFramePresented();

protected:
    void exposeEvent(QExposeEvent* event) override;
    void resizeEvent(QResizeEvent* event) override;
    bool event(QEvent* event) override;
#ifdef Q_OS_WIN
    bool nativeEvent(const QByteArray& eventType, void* message, qintptr* result) override;
#endif
    void mousePressEvent(QMouseEvent* event) override;
    void mouseMoveEvent(QMouseEvent* event) override;
    void mouseReleaseEvent(QMouseEvent* event) override;
    void mouseDoubleClickEvent(QMouseEvent* event) override;
    void wheelEvent(QWheelEvent* event) override;

private:
    void requestUpdateIfActive();
    void refreshSwapChainHdrInfo();
    bool ensureRhiInitialized();
    bool ensureSwapChainValid();
    std::unique_ptr<QRhiShaderResourceBindings> createSrb(QRhiBuffer* ubuf);
    bool ensurePipeline();
    void releaseGpuResources();
    void latchPermanentFailure();
    void handleDeviceLost();
    void attemptDeviceLostRecovery();
    bool renderFrame(bool allowUnexposed = false);

    static constexpr int kMaxDeviceLostRetries = 1;
    static constexpr int kHealthyFramesToResetRecovery = 30;

    std::unique_ptr<QRhi> m_rhi;
    std::unique_ptr<QRhiSwapChain> m_swapChain;
    std::unique_ptr<QRhiRenderPassDescriptor> m_renderPassDesc;
    std::unique_ptr<QRhiBuffer> m_vbuf;
    std::unique_ptr<QRhiBuffer> m_ubuf;
    std::unique_ptr<QRhiBuffer> m_bgUbuf;
    std::unique_ptr<QRhiSampler> m_sampler;
    std::unique_ptr<QRhiSampler> m_lutSampler;
    std::unique_ptr<QRhiTexture> m_texture;
    std::unique_ptr<QRhiTexture> m_lutTexture;
    std::unique_ptr<QRhiTexture> m_gainMapTexture;
    std::unique_ptr<QRhiShaderResourceBindings> m_srb;
    std::unique_ptr<QRhiShaderResourceBindings> m_bgSrb;
    std::unique_ptr<QRhiGraphicsPipeline> m_pipeline;

    bool m_rhiFailed = false;
    bool m_scrgbActive = false;
    bool m_scrgbProbeDirty = true;
    bool m_active = false;
    bool m_hasSwapChain = false;
    int m_deviceLostRetries = 0;
    int m_healthyFramesSinceRecovery = 0;
    QTimer m_recoveryTimer;

    enum class InputSource : uint8_t { Rgba16f = 0, GainMapDual = 1, VideoYuvDual = 2 };

    std::shared_ptr<const HdrPixelBuffer> m_pixelBytes;
    std::shared_ptr<const Rgba8Buffer> m_baseRgba8;
    std::shared_ptr<const Rgba8Buffer> m_gainMapRgba8;
    std::shared_ptr<const VideoFrameBuffer> m_videoFrame;
    QSize m_imageSize;
    QSize m_gainMapSize;
    InputSource m_inputSource = InputSource::Rgba16f;
    int m_uploadedTexFmt = 0;
    int m_uploadedAuxFmt = 0;
    GainMapShaderParams m_gainMapParams;
    uint64_t m_pixelGen = 0;
    uint64_t m_uploadedGen = 0;
    uint64_t m_exposedPresentedGen = 0;
    QSize m_uploadedSize;
    QSize m_uploadedGainMapSize;

    std::shared_ptr<const Lut3DBuffer> m_lutBuffer;
    uint64_t m_lutGen = 0;
    uint64_t m_uploadedLutGen = 0;
    int m_uploadedLutGrid = 0;
    bool m_lutEnabled = false;

    QRectF m_imageRect;
    bool m_mirrorX = false;
    bool m_mirrorY = false;
    int m_userRotationDeg = 0;
    int m_videoRotationDeg = 0;
    bool m_vbufDirty = true;

    float m_exposureEv = 0.0f;
    float m_maxNits = 1000.0f;
    float m_hdrHeadroom = 1.0f;
    int m_toneMapMode = 0;
    int m_hdrKind = 0;
    float m_sdrScale = 2.5375f;
    bool m_hdrOutputMode = true;
    int m_bgMode = 0;
    int m_inputColorSpace = 0;
    bool m_grayscale = false;

    bool m_dragging = false;
    QPointF m_lastMousePos;
};

}  // namespace miaopic
