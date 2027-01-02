#include "rendering/HdrViewportWindow.h"

#include <QColor>
#include <QExposeEvent>
#include <QFile>
#include <QGuiApplication>
#include <QMatrix4x4>
#include <QMouseEvent>
#include <QPlatformSurfaceEvent>
#include <QResizeEvent>
#include <QWheelEvent>
#include <rhi/qrhi.h>
#include <rhi/qshader.h>

#include <algorithm>
#include <array>
#include <cmath>
#include <cstring>
#include <vector>

#if defined(Q_OS_WIN)
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#elif defined(Q_OS_LINUX) && QT_CONFIG(vulkan)
#include <QVulkanInstance>
#endif

#include "providers/MediaRegistry.h"
#include "rendering/HdrRhiHelpers.h"
#include "rendering/HdrUniformMath.h"
#include "video/VideoRuntimeLoader.h"

namespace miaopic {

namespace {

struct QuadVertex {
    float x, y, u, v;
};

void uploadTexture2DStrided(QRhiResourceUpdateBatch* updates, QRhiTexture* tex,
                            const uint8_t* ptr, size_t byteLen, QSize size, uint32_t stride) {
    if (updates == nullptr || tex == nullptr || ptr == nullptr || size.isEmpty() || stride == 0) {
        return;
    }
    const size_t minBytes = static_cast<size_t>(stride) * static_cast<size_t>(size.height());
    if (byteLen < minBytes) return;
    QRhiTextureSubresourceUploadDescription desc(ptr, static_cast<int>(minBytes));
    desc.setSourceSize(size);
    desc.setDestinationTopLeft(QPoint(0, 0));
    desc.setDataStride(stride);
    updates->uploadTexture(tex, QRhiTextureUploadEntry(0, 0, desc));
}

QShader loadQsbShader(const QString& resourcePath) {
    QFile f(resourcePath);
    return f.open(QIODevice::ReadOnly) ? QShader::fromSerialized(f.readAll()) : QShader{};
}

float srgbByteToClearChannel(int byteVal, bool scrgbLinear, float sdrScale) {
    const float v = std::clamp(byteVal / 255.0f, 0.0f, 1.0f);
    if (!scrgbLinear) return v;
    const float lin = (v <= 0.04045f) ? (v / 12.92f) : std::pow((v + 0.055f) / 1.055f, 2.4f);
    return lin * std::max(sdrScale, 1.0f);
}

std::array<float, 4> clearColorLinearForBg(int bgMode, bool scrgbLinear, float sdrScale) {
    // 严格对齐 Theme.qml 的 lightboxBgDark (#0E0E11) / lightboxBgMid (#808080) / lightboxBgLight (#F5F5F7)
    int r = 0x0E;
    int g = 0x0E;
    int b = 0x11;
    if (bgMode == 1) {
        r = g = b = 0x80;
    } else if (bgMode == 2) {
        r = 0xF5;
        g = 0xF5;
        b = 0xF7;
    }
    return {srgbByteToClearChannel(r, scrgbLinear, sdrScale),
            srgbByteToClearChannel(g, scrgbLinear, sdrScale),
            srgbByteToClearChannel(b, scrgbLinear, sdrScale), 1.0f};
}

}  // namespace

HdrViewportWindow::HdrViewportWindow(QWindow* parentWindow) : QWindow(parentWindow) {
    setFlags(Qt::FramelessWindowHint | Qt::WindowDoesNotAcceptFocus);
#if defined(Q_OS_WIN)
    setSurfaceType(QSurface::Direct3DSurface);
#elif defined(Q_OS_MACOS)
    setSurfaceType(QSurface::MetalSurface);
#elif defined(Q_OS_LINUX) && QT_CONFIG(vulkan)
    setSurfaceType(QSurface::VulkanSurface);
#else
    setSurfaceType(QSurface::OpenGLSurface);
#endif
    // 事件驱动 Headroom 刷新：仅在跨屏移动时查询一次 swapChain->hdrInfo()，绝不逐帧轮询
    connect(this, &QWindow::screenChanged, this, [this](QScreen*) { refreshSwapChainHdrInfo(); });
    m_recoveryTimer.setSingleShot(true);
    m_recoveryTimer.setInterval(150);
    connect(&m_recoveryTimer, &QTimer::timeout, this,
            &HdrViewportWindow::attemptDeviceLostRecovery);
}

void HdrViewportWindow::refreshSwapChainHdrInfo() {
    if (!m_swapChain || !m_hasSwapChain) return;
    const QRhiSwapChainHdrInfo info = m_swapChain->hdrInfo();
    const float rhiMaxNits = (info.limitsType == QRhiSwapChainHdrInfo::LuminanceInNits)
                                 ? info.limits.luminanceInNits.maxLuminance
                                 : 0.0f;
    emit rhiHdrInfoDetected(m_scrgbActive, rhiMaxNits, info.sdrWhiteLevel);
}

HdrViewportWindow::~HdrViewportWindow() {
    m_recoveryTimer.stop();
    releaseGpuResources();
}

void HdrViewportWindow::requestUpdateIfActive() {
    if (m_active && isExposed()) requestUpdate();
}

void HdrViewportWindow::setPixelBuffer(std::shared_ptr<const HdrPixelBuffer> rgba16fBytes,
                                       QSize imageSize, uint64_t generation) {
    if (!rgba16fBytes || !hasValidTexture2DBytes(rgba16fBytes->byteLength(), imageSize, 8u)) {
        clearCpuPixelBuffers();
        requestUpdateIfActive();
        return;
    }
    m_inputSource = InputSource::Rgba16f;
    m_videoFrame.reset();
    if (m_videoRotationDeg != 0) {
        m_videoRotationDeg = 0;
        m_vbufDirty = true;
    }
    m_baseRgba8.reset();
    m_gainMapRgba8.reset();
    m_gainMapSize = {};
    m_pixelBytes = std::move(rgba16fBytes);
    m_imageSize = imageSize;
    m_pixelGen = generation;
    requestUpdateIfActive();
}

void HdrViewportWindow::setGainMapBuffers(std::shared_ptr<const Rgba8Buffer> baseRgba8,
                                          QSize baseSize,
                                          std::shared_ptr<const Rgba8Buffer> gainMapRgba8,
                                          QSize gainMapSize, const GainMapShaderParams& params,
                                          uint64_t generation) {
    if (!baseRgba8 || !gainMapRgba8 ||
        !hasValidTexture2DBytes(baseRgba8->byteLength(), baseSize, 4u) ||
        !hasValidTexture2DBytes(gainMapRgba8->byteLength(), gainMapSize, 4u)) {
        clearCpuPixelBuffers();
        requestUpdateIfActive();
        return;
    }
    m_inputSource = InputSource::GainMapDual;
    m_videoFrame.reset();
    if (m_videoRotationDeg != 0) {
        m_videoRotationDeg = 0;
        m_vbufDirty = true;
    }
    m_pixelBytes.reset();
    m_baseRgba8 = std::move(baseRgba8);
    m_gainMapRgba8 = std::move(gainMapRgba8);
    m_imageSize = baseSize;
    m_gainMapSize = gainMapSize;
    m_gainMapParams = params;
    m_pixelGen = generation;
    requestUpdateIfActive();
}

void HdrViewportWindow::setVideoFrame(std::shared_ptr<const VideoFrameBuffer> frame,
                                      uint64_t generation) {
    if (!frame ||
        (frame->format != MIAOPIC_VIDEO_FMT_P010 && frame->format != MIAOPIC_VIDEO_FMT_NV12) ||
        frame->width < 2 || frame->height < 2 || frame->plane0.empty() || frame->plane1.empty() ||
        frame->stride0 == 0 || frame->stride1 == 0) {
        clearCpuPixelBuffers();
        requestUpdateIfActive();
        return;
    }
    const size_t minY = static_cast<size_t>(frame->stride0) * static_cast<size_t>(frame->height);
    const size_t minUv =
        static_cast<size_t>(frame->stride1) * static_cast<size_t>(frame->height / 2u);
    if (frame->plane0.size() < minY || frame->plane1.size() < minUv) {
        clearCpuPixelBuffers();
        requestUpdateIfActive();
        return;
    }
    m_inputSource = InputSource::VideoYuvDual;
    m_pixelBytes.reset();
    m_baseRgba8.reset();
    m_gainMapRgba8.reset();
    const int rot = ((frame->displayRotationDeg % 360) + 360) % 360;
    if (m_videoRotationDeg != rot) {
        m_videoRotationDeg = rot;
        m_vbufDirty = true;
    }
    m_imageSize = QSize(static_cast<int>(frame->width), static_cast<int>(frame->height));
    m_gainMapSize =
        QSize(static_cast<int>(frame->width / 2u), static_cast<int>(frame->height / 2u));
    m_videoFrame = std::move(frame);
    m_pixelGen = generation;
    requestUpdateIfActive();
}

void HdrViewportWindow::setLutBuffer(std::shared_ptr<const Lut3DBuffer> lut, uint64_t generation,
                                     bool enabled) {
    if (lut && (!lut->data || lut->gridSize < 2 ||
                !hasValidLut3DRgba16fBytes(lut->byteLength(), lut->gridSize))) {
        lut.reset();
    }
    m_lutBuffer = std::move(lut);
    m_lutGen = generation;
    m_lutEnabled = enabled && static_cast<bool>(m_lutBuffer);
    requestUpdateIfActive();
}

void HdrViewportWindow::clearCpuPixelBuffers() {
    m_pixelBytes.reset();
    m_baseRgba8.reset();
    m_gainMapRgba8.reset();
    m_videoFrame.reset();
    m_inputSource = InputSource::Rgba16f;
    m_imageSize = {};
    m_gainMapSize = {};
    m_pixelGen = 0;
    m_uploadedGen = 0;
    m_exposedPresentedGen = 0;
}

void HdrViewportWindow::clearPixelBuffer() {
    clearCpuPixelBuffers();
    m_uploadedTexFmt = 0;
    m_uploadedAuxFmt = 0;
    m_uploadedSize = {};
    m_uploadedGainMapSize = {};
    m_texture.reset();
    m_gainMapTexture.reset();
    m_srb.reset();
    m_bgSrb.reset();
}

void HdrViewportWindow::setImageRect(const QRectF& logicalRect, bool mirrorX, bool mirrorY,
                                     int rotationDeg) {
    const int rot = ((rotationDeg % 360) + 360) % 360;
    if (m_imageRect == logicalRect && m_mirrorX == mirrorX && m_mirrorY == mirrorY &&
        m_userRotationDeg == rot) {
        return;
    }
    m_imageRect = logicalRect;
    m_mirrorX = mirrorX;
    m_mirrorY = mirrorY;
    m_userRotationDeg = rot;
    m_vbufDirty = true;
    requestUpdateIfActive();
}

void HdrViewportWindow::setRenderParams(float exposureEv, float maxNits, float hdrHeadroom,
                                        int toneMapMode, int hdrKind, float sdrScale,
                                        bool hdrOutputMode, int bgMode, int inputColorSpace,
                                        bool grayscale) {
    m_exposureEv = exposureEv;
    m_maxNits = maxNits;
    m_hdrHeadroom = hdrHeadroom;
    m_toneMapMode = toneMapMode;
    m_hdrKind = hdrKind;
    m_sdrScale = sdrScale;
    m_hdrOutputMode = hdrOutputMode;
    m_bgMode = bgMode;
    m_inputColorSpace = inputColorSpace;
    m_grayscale = grayscale;
    requestUpdateIfActive();
}

void HdrViewportWindow::setViewportActive(bool active, const QRect& parentRelativeGeometry) {
    const bool wasActive = m_active;
    m_active = active;
    if (!active || parentRelativeGeometry.width() < 16 || parentRelativeGeometry.height() < 16) {
        m_recoveryTimer.stop();
        m_dragging = false;
        if (isVisible()) hide();
        clearPixelBuffer();
        if (wasActive || m_rhi || m_swapChain) releaseGpuResources();
        if (handle() != nullptr) destroy();
        return;
    }
    if (m_rhiFailed) {
        if (isVisible()) hide();
        m_active = false;
        return;
    }
    if (geometry() != parentRelativeGeometry) setGeometry(parentRelativeGeometry);
    if (!isVisible()) {
        // 先在隐藏状态下创建原生窗口句柄、初始化 scRGB SwapChain、上传纹理并完成首帧 Present，
        // 避免 Win32 ShowWindow 先弹出空白子窗口再异步等待 exposeEvent 导致的数帧空白闪烁。
        if (handle() == nullptr) create();
        const bool preRendered = renderFrame(/*allowUnexposed=*/true);
        if (m_rhiFailed) {
            m_active = false;
            return;
        }
        if (preRendered) {
            m_recoveryTimer.stop();
        } else if (m_recoveryTimer.isActive()) {
            // 瞬态 DeviceLost 已安排有界恢复：保持子窗口隐藏，由底层 SDR 图层兜底直到恢复成功
            return;
        }
#ifdef Q_OS_WIN
        // 使用 SW_SHOWNOACTIVATE 显示子视口，避免抢占父窗口（LightboxOverlay 快捷键）键盘焦点
        if (auto hwnd = reinterpret_cast<HWND>(winId()); hwnd != nullptr) {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
#endif
        show();
        if (isExposed() && !hasExposedFrameForCurrent()) {
            requestUpdate();
        }
        return;
    }
    if (isExposed()) requestUpdate();
}

void HdrViewportWindow::hideForSwitch() {
    m_active = false;
    m_recoveryTimer.stop();
    m_dragging = false;
    m_vbufDirty = true;
    // 瞬态隐藏（如切图/Toast/悬浮条覆盖）保留 GPU 纹理，避免反复销毁重建 30-50MB RGBA16F 显存；
    // 真正切图时由 setPixelBuffer 覆盖，关闭灯箱时由 setViewportActive(false) 释放
    m_exposedPresentedGen = 0;
    if (isVisible()) hide();
}

void HdrViewportWindow::exposeEvent(QExposeEvent* event) {
    QWindow::exposeEvent(event);
    if (!isExposed()) {
        m_dragging = false;
    } else if (m_active) {
        renderFrame();
    }
}

void HdrViewportWindow::resizeEvent(QResizeEvent* event) {
    QWindow::resizeEvent(event);
    m_vbufDirty = true;
    m_scrgbProbeDirty = true;
    requestUpdateIfActive();
}

bool HdrViewportWindow::event(QEvent* event) {
    if (event->type() == QEvent::UpdateRequest) {
        if (m_active && isExposed()) renderFrame();
        return true;
    }
    if (event->type() == QEvent::FocusOut || event->type() == QEvent::Hide) {
        m_dragging = false;
    } else if (event->type() == QEvent::PlatformSurface &&
               static_cast<QPlatformSurfaceEvent*>(event)->surfaceEventType() ==
                   QPlatformSurfaceEvent::SurfaceAboutToBeDestroyed) {
        releaseGpuResources();
    }
    return QWindow::event(event);
}

#ifdef Q_OS_WIN
bool HdrViewportWindow::nativeEvent(const QByteArray& eventType, void* message, qintptr* result) {
    if (eventType == QByteArrayLiteral("windows_generic_MSG") && message != nullptr) {
        const auto* msg = static_cast<const MSG*>(message);
        if (msg->message == WM_ERASEBKGND) {
            // 禁止 Win32 GDI 在 ShowWindow / Resize 时擦除背景，避免与 DXGI scRGB 帧切换冲突产生空白闪帧
            if (result) *result = 1;
            return true;
        }
        if (msg->message == WM_MOUSEACTIVATE) {
            // 禁止点击子 HDR 视口时激活抢焦，保持 LightboxOverlay 键盘快捷键始终可用
            if (result) *result = MA_NOACTIVATE;
            return true;
        }
    }
    return QWindow::nativeEvent(eventType, message, result);
}
#endif

void HdrViewportWindow::mousePressEvent(QMouseEvent* event) {
    if (event->button() == Qt::LeftButton) {
        m_dragging = true;
        m_lastMousePos = event->position();
        emit pointerActivity();
    }
    event->accept();
}

void HdrViewportWindow::mouseMoveEvent(QMouseEvent* event) {
    emit pointerActivity();
    if (m_dragging) {
        const QPointF cur = event->position();
        const QPointF d = cur - m_lastMousePos;
        m_lastMousePos = cur;
        emit dragPanDelta(d.x(), d.y());
    }
    event->accept();
}

void HdrViewportWindow::mouseReleaseEvent(QMouseEvent* event) {
    if (event->button() == Qt::LeftButton) m_dragging = false;
    event->accept();
}

void HdrViewportWindow::mouseDoubleClickEvent(QMouseEvent* event) {
    if (event->button() == Qt::LeftButton) emit doubleClicked();
    event->accept();
}

void HdrViewportWindow::wheelEvent(QWheelEvent* event) {
    emit pointerActivity();
    const QPointF p = event->position();
    emit wheelZoomRequested(p.x(), p.y(), static_cast<double>(event->angleDelta().y()));
    event->accept();
}

bool HdrViewportWindow::ensureRhiInitialized() {
    if (m_rhi) return true;
    if (m_rhiFailed) return false;
    auto failRhi = [this]() {
        releaseGpuResources();
        m_rhiFailed = true;
        return false;
    };
    const QString platform = QGuiApplication::platformName().toLower();
    if (platform == QStringLiteral("offscreen") || platform == QStringLiteral("minimal")) {
        return failRhi();
    }
#if defined(Q_OS_WIN)
    if (platform == QStringLiteral("windows")) {
        QRhiD3D11InitParams params;
        m_rhi.reset(QRhi::create(QRhi::D3D11, &params));
    }
#elif defined(Q_OS_MACOS)
    if (platform == QStringLiteral("cocoa")) {
        QRhiMetalInitParams params;
        m_rhi.reset(QRhi::create(QRhi::Metal, &params));
    }
#elif defined(Q_OS_LINUX)
#if QT_CONFIG(vulkan)
    if (surfaceType() == QSurface::VulkanSurface) {
        static QVulkanInstance s_vkInst;
        static const bool s_vkOk = s_vkInst.create();
        if (s_vkOk) {
            setVulkanInstance(&s_vkInst);
            QRhiVulkanInitParams params;
            params.inst = &s_vkInst;
            params.window = this;
            m_rhi.reset(QRhi::create(QRhi::Vulkan, &params));
        }
    }
#endif
    if (!m_rhi) {
        QRhiGles2InitParams params;
        params.window = this;
        m_rhi.reset(QRhi::create(QRhi::OpenGLES2, &params));
    }
#endif
    if (!m_rhi) return failRhi();
    if (!m_rhi->isFeatureSupported(QRhi::ThreeDimensionalTextures)) {
        return failRhi();
    }
    m_vbuf.reset(m_rhi->newBuffer(QRhiBuffer::Dynamic, QRhiBuffer::VertexBuffer, sizeof(QuadVertex) * 8));
    m_ubuf.reset(m_rhi->newBuffer(QRhiBuffer::Dynamic, QRhiBuffer::UniformBuffer, sizeof(HdrUniformBlock)));
    m_bgUbuf.reset(m_rhi->newBuffer(QRhiBuffer::Dynamic, QRhiBuffer::UniformBuffer, sizeof(HdrUniformBlock)));
    m_sampler.reset(m_rhi->newSampler(QRhiSampler::Linear, QRhiSampler::Linear, QRhiSampler::None,
                                      QRhiSampler::ClampToEdge, QRhiSampler::ClampToEdge));
    m_lutSampler.reset(m_rhi->newSampler(QRhiSampler::Linear, QRhiSampler::Linear, QRhiSampler::None,
                                         QRhiSampler::ClampToEdge, QRhiSampler::ClampToEdge,
                                         QRhiSampler::ClampToEdge));
    if (!m_vbuf->create() || !m_ubuf->create() || !m_bgUbuf->create() || !m_sampler->create() ||
        !m_lutSampler->create()) {
        return failRhi();
    }
    return true;
}

bool HdrViewportWindow::ensureSwapChainValid() {
    if (!ensureRhiInitialized()) return false;
    if (!m_swapChain) {
        m_swapChain.reset(m_rhi->newSwapChain());
        m_swapChain->setWindow(this);
        const QSize surfPx = m_swapChain->surfacePixelSize();
        if (surfPx.isEmpty()) {
            m_swapChain.reset();
            return false;
        }
        const bool scrgbOk = m_swapChain->isFormatSupported(QRhiSwapChain::HDRExtendedSrgbLinear);
        m_scrgbActive = scrgbOk;
        m_swapChain->setFormat(scrgbOk ? QRhiSwapChain::HDRExtendedSrgbLinear : QRhiSwapChain::SDR);
        m_renderPassDesc.reset(m_swapChain->newCompatibleRenderPassDescriptor());
        m_swapChain->setRenderPassDescriptor(m_renderPassDesc.get());
        if (!m_swapChain->createOrResize()) {
            releaseGpuResources();
            return false;
        }
        m_hasSwapChain = true;
        m_scrgbProbeDirty = false;
        refreshSwapChainHdrInfo();
        return true;
    }
    const QSize surfPx = m_swapChain->surfacePixelSize();
    if (surfPx.isEmpty()) return false;
    const bool sizeChanged = (m_swapChain->currentPixelSize() != surfPx);
    bool formatChanged = false;
    if (m_scrgbProbeDirty || sizeChanged) {
        const bool scrgbOk = m_swapChain->isFormatSupported(QRhiSwapChain::HDRExtendedSrgbLinear);
        formatChanged = (m_scrgbActive != scrgbOk);
        m_scrgbProbeDirty = false;
        if (formatChanged) {
            m_scrgbActive = scrgbOk;
            m_swapChain->setFormat(scrgbOk ? QRhiSwapChain::HDRExtendedSrgbLinear
                                           : QRhiSwapChain::SDR);
            m_pipeline.reset();
            m_renderPassDesc.reset(m_swapChain->newCompatibleRenderPassDescriptor());
            m_swapChain->setRenderPassDescriptor(m_renderPassDesc.get());
        }
    }
    if (formatChanged || sizeChanged) {
        if (!m_swapChain->createOrResize()) {
            return false;
        }
        refreshSwapChainHdrInfo();
    }
    return m_hasSwapChain;
}

std::unique_ptr<QRhiShaderResourceBindings> HdrViewportWindow::createSrb(QRhiBuffer* ubuf) {
    std::unique_ptr<QRhiShaderResourceBindings> srb(m_rhi->newShaderResourceBindings());
    srb->setBindings({
        QRhiShaderResourceBinding::uniformBuffer(
            0, QRhiShaderResourceBinding::VertexStage | QRhiShaderResourceBinding::FragmentStage, ubuf),
        QRhiShaderResourceBinding::sampledTexture(1, QRhiShaderResourceBinding::FragmentStage,
                                                  m_texture.get(), m_sampler.get()),
        QRhiShaderResourceBinding::sampledTexture(2, QRhiShaderResourceBinding::FragmentStage,
                                                  m_lutTexture.get(), m_lutSampler.get()),
        QRhiShaderResourceBinding::sampledTexture(3, QRhiShaderResourceBinding::FragmentStage,
                                                  m_gainMapTexture.get(), m_sampler.get()),
    });
    if (!srb->create()) srb.reset();
    return srb;
}

bool HdrViewportWindow::ensurePipeline() {
    if (m_pipeline) return true;
    const QShader vs = loadQsbShader(QStringLiteral(":/qt/qml/MiaoPic/shaders/hdr_image.vert.qsb"));
    const QShader fs = loadQsbShader(QStringLiteral(":/qt/qml/MiaoPic/shaders/hdr_image.frag.qsb"));
    if (!vs.isValid() || !fs.isValid()) return false;

    m_pipeline.reset(m_rhi->newGraphicsPipeline());
    m_pipeline->setTopology(QRhiGraphicsPipeline::TriangleStrip);
    m_pipeline->setShaderStages({{QRhiShaderStage::Vertex, vs}, {QRhiShaderStage::Fragment, fs}});
    QRhiVertexInputLayout layout;
    layout.setBindings({{sizeof(QuadVertex)}});
    layout.setAttributes({{0, 0, QRhiVertexInputAttribute::Float2, 0},
                          {0, 1, QRhiVertexInputAttribute::Float2, sizeof(float) * 2}});
    m_pipeline->setVertexInputLayout(layout);
    m_pipeline->setShaderResourceBindings(m_srb.get());
    m_pipeline->setRenderPassDescriptor(m_renderPassDesc.get());

    QRhiGraphicsPipeline::TargetBlend blend;
    blend.enable = true;
    blend.srcColor = blend.srcAlpha = QRhiGraphicsPipeline::One;
    blend.dstColor = blend.dstAlpha = QRhiGraphicsPipeline::OneMinusSrcAlpha;
    m_pipeline->setTargetBlends({blend});
    if (!m_pipeline->create()) {
        m_pipeline.reset();
        return false;
    }
    return true;
}

void HdrViewportWindow::releaseGpuResources() {
    m_pipeline.reset();
    m_bgSrb.reset();
    m_srb.reset();
    m_gainMapTexture.reset();
    m_lutTexture.reset();
    m_texture.reset();
    m_lutSampler.reset();
    m_sampler.reset();
    m_bgUbuf.reset();
    m_ubuf.reset();
    m_vbuf.reset();
    m_renderPassDesc.reset();
    m_swapChain.reset();
    m_rhi.reset();
    m_hasSwapChain = m_scrgbActive = false;
    m_uploadedGen = 0;
    m_exposedPresentedGen = 0;
    m_uploadedTexFmt = 0;
    m_uploadedAuxFmt = 0;
    m_uploadedSize = {};
    m_uploadedGainMapSize = {};
    m_uploadedLutGen = 0;
    m_uploadedLutGrid = 0;
    m_vbufDirty = true;
}

void HdrViewportWindow::latchPermanentFailure() {
    m_recoveryTimer.stop();
    releaseGpuResources();
    m_rhiFailed = true;
    m_active = false;
    m_dragging = false;
    if (isVisible()) hide();
    emit viewportFallbackRequired();
}

void HdrViewportWindow::handleDeviceLost() {
    releaseGpuResources();
    m_dragging = false;
    if (m_deviceLostRetries >= kMaxDeviceLostRetries) {
        latchPermanentFailure();
        return;
    }
    // 针对 GPU 驱动 TDR 瞬态重置允许 1 次有界自动恢复：先隐藏并回退底层 SDR 图层，
    // 延迟重建 QRhi / SwapChain；若恢复后持续健康渲染再重置重试计数，否则永久回退。
    ++m_deviceLostRetries;
    m_healthyFramesSinceRecovery = 0;
    if (isVisible()) hide();
    emit viewportFallbackRequired();
    if (m_active && !m_recoveryTimer.isActive()) {
        m_recoveryTimer.start();
    }
}

void HdrViewportWindow::attemptDeviceLostRecovery() {
    if (!m_active || m_rhiFailed || m_rhi) return;
    if (width() < 16 || height() < 16 || m_imageSize.isEmpty()) return;
    if (handle() == nullptr) create();
    if (!renderFrame(/*allowUnexposed=*/true)) {
        // 最小化导致 0×0 表面尺寸时保留未失败状态；其余创建/渲染失败均永久回退 SDR
        if (!m_rhiFailed && (!m_rhi || m_hasSwapChain)) {
            latchPermanentFailure();
        }
        return;
    }
    if (!isVisible()) {
#ifdef Q_OS_WIN
        if (auto hwnd = reinterpret_cast<HWND>(winId()); hwnd != nullptr) {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
#endif
        show();
    }
    if (isExposed() && !hasExposedFrameForCurrent()) {
        requestUpdate();
    }
}

bool HdrViewportWindow::renderFrame(bool allowUnexposed) {
    if (!m_active) return false;
    if (!allowUnexposed && !isExposed()) return false;
    if (allowUnexposed && (handle() == nullptr || width() < 16 || height() < 16)) return false;
    if (!ensureSwapChainValid()) {
        // 最小化或过渡期出现 0×0 表面尺寸时仅暂缓本帧，绝不误判为硬件故障永久关闭 HDR 视口
        if (m_rhiFailed) {
            m_active = false;
            if (isVisible()) hide();
            emit viewportFallbackRequired();
        }
        return false;
    }
    if (m_imageSize.isEmpty()) return false;
    const bool isVideoYuv = (m_inputSource == InputSource::VideoYuvDual);
    const bool isGainMapDual = (m_inputSource == InputSource::GainMapDual);
    bool videoIsP010 = false;
    if (isVideoYuv) {
        if (!m_videoFrame || m_gainMapSize.isEmpty() || m_videoFrame->plane0.empty() ||
            m_videoFrame->plane1.empty()) {
            return false;
        }
        videoIsP010 = (m_videoFrame->format == MIAOPIC_VIDEO_FMT_P010);
    } else if (isGainMapDual) {
        if (!m_baseRgba8 || !m_gainMapRgba8 || m_gainMapSize.isEmpty() ||
            !hasValidTexture2DBytes(m_baseRgba8->byteLength(), m_imageSize, 4u) ||
            !hasValidTexture2DBytes(m_gainMapRgba8->byteLength(), m_gainMapSize, 4u)) {
            return false;
        }
    } else {
        if (!m_pixelBytes ||
            !hasValidTexture2DBytes(m_pixelBytes->byteLength(), m_imageSize, 8u)) {
            return false;
        }
    }

    if (!m_rhi->isFeatureSupported(QRhi::ThreeDimensionalTextures)) {
        latchPermanentFailure();
        return false;
    }

    const QRhiTexture::Format desiredTexFmt =
        isVideoYuv ? (videoIsP010 ? QRhiTexture::R16 : QRhiTexture::R8)
                   : (isGainMapDual ? QRhiTexture::RGBA8 : QRhiTexture::RGBA16F);
    const QRhiTexture::Format desiredGmFmt =
        isVideoYuv ? (videoIsP010 ? QRhiTexture::RG16 : QRhiTexture::RG8) : QRhiTexture::RGBA8;

    if (isVideoYuv && (!m_rhi->isTextureFormatSupported(desiredTexFmt) ||
                       !m_rhi->isTextureFormatSupported(desiredGmFmt))) {
        latchPermanentFailure();
        return false;
    }

    const bool allocTex =
        !m_texture || m_texture->pixelSize() != m_imageSize || m_texture->format() != desiredTexFmt;
    if (allocTex) {
        m_bgSrb.reset();
        m_srb.reset();
        m_uploadedGen = 0;
        m_uploadedSize = {};
        m_texture.reset(m_rhi->newTexture(desiredTexFmt, m_imageSize, 1, QRhiTexture::Flags{}));
        if (!m_texture || !m_texture->create()) {
            m_texture.reset();
            return false;
        }
    }
    const bool needTexUpload = allocTex || m_uploadedGen != m_pixelGen ||
                               m_uploadedSize != m_imageSize ||
                               m_uploadedTexFmt != static_cast<int>(desiredTexFmt);

    const QSize desiredGmSize = (isGainMapDual || isVideoYuv) ? m_gainMapSize : QSize(1, 1);
    const bool allocGm = !m_gainMapTexture || m_gainMapTexture->pixelSize() != desiredGmSize ||
                         m_gainMapTexture->format() != desiredGmFmt;
    if (allocGm) {
        m_bgSrb.reset();
        m_srb.reset();
        m_uploadedGainMapSize = {};
        m_gainMapTexture.reset(
            m_rhi->newTexture(desiredGmFmt, desiredGmSize, 1, QRhiTexture::Flags{}));
        if (!m_gainMapTexture || !m_gainMapTexture->create()) {
            m_gainMapTexture.reset();
            return false;
        }
    }
    const bool needGmUpload = allocGm || m_uploadedGainMapSize != desiredGmSize ||
                              m_uploadedAuxFmt != static_cast<int>(desiredGmFmt) ||
                              ((isGainMapDual || isVideoYuv) && needTexUpload);

    const bool wantLut3D =
        m_lutEnabled && m_lutBuffer && m_lutBuffer->data && m_lutBuffer->gridSize >= 2 &&
        hasValidLut3DRgba16fBytes(m_lutBuffer->byteLength(), m_lutBuffer->gridSize);
    const int desiredLutGrid = wantLut3D ? m_lutBuffer->gridSize : 1;
    const bool allocLut = !m_lutTexture || m_lutTexture->depth() != desiredLutGrid ||
                          m_lutTexture->pixelSize() != QSize(desiredLutGrid, desiredLutGrid);
    if (allocLut) {
        m_bgSrb.reset();
        m_srb.reset();
        m_uploadedLutGrid = 0;
        m_uploadedLutGen = 0;
        m_lutTexture.reset(m_rhi->newTexture(QRhiTexture::RGBA16F, desiredLutGrid, desiredLutGrid,
                                             desiredLutGrid, 1, QRhiTexture::ThreeDimensional));
        if (!m_lutTexture || !m_lutTexture->create()) {
            m_lutTexture.reset();
            return false;
        }
    }
    const bool needLutUpload =
        allocLut || m_uploadedLutGrid != desiredLutGrid || (wantLut3D && m_uploadedLutGen != m_lutGen);

    if (!m_srb) m_srb = createSrb(m_ubuf.get());
    if (!m_bgSrb) m_bgSrb = createSrb(m_bgUbuf.get());
    if (!m_srb || !m_bgSrb || !ensurePipeline()) return false;

    QRhi::FrameOpResult frameRes = m_rhi->beginFrame(m_swapChain.get());
    if (frameRes == QRhi::FrameOpSwapChainOutOfDate) {
        const QSize surfPx = m_swapChain->surfacePixelSize();
        if (!surfPx.isEmpty()) {
            const bool scrgbOk =
                m_swapChain->isFormatSupported(QRhiSwapChain::HDRExtendedSrgbLinear);
            if (m_scrgbActive != scrgbOk) {
                m_scrgbActive = scrgbOk;
                m_swapChain->setFormat(scrgbOk ? QRhiSwapChain::HDRExtendedSrgbLinear
                                               : QRhiSwapChain::SDR);
                m_pipeline.reset();
                m_renderPassDesc.reset(m_swapChain->newCompatibleRenderPassDescriptor());
                m_swapChain->setRenderPassDescriptor(m_renderPassDesc.get());
            }
            if (m_swapChain->createOrResize()) {
                refreshSwapChainHdrInfo();
                if (!ensurePipeline()) return false;
                frameRes = m_rhi->beginFrame(m_swapChain.get());
            }
        }
        if (frameRes == QRhi::FrameOpSwapChainOutOfDate) {
            requestUpdateIfActive();
            return false;
        }
    }
    if (frameRes == QRhi::FrameOpDeviceLost || m_rhi->isDeviceLost()) {
        handleDeviceLost();
        return false;
    }
    if (frameRes != QRhi::FrameOpSuccess) return false;

    QRhiCommandBuffer* cb = m_swapChain->currentFrameCommandBuffer();
    QRhiResourceUpdateBatch* u = m_rhi->nextResourceUpdateBatch();

    if (needTexUpload) {
        if (isVideoYuv) {
            uploadTexture2DStrided(u, m_texture.get(), m_videoFrame->plane0.data(),
                                   m_videoFrame->plane0.size(), m_imageSize, m_videoFrame->stride0);
        } else {
            const QByteArray raw =
                isGainMapDual ? m_baseRgba8->rawView() : m_pixelBytes->rawView();
            const quint32 bpp = isGainMapDual ? 4u : 8u;
            uploadTexture2D(u, m_texture.get(), raw, m_imageSize, bpp);
        }
        m_uploadedGen = m_pixelGen;
        m_uploadedSize = m_imageSize;
        m_uploadedTexFmt = static_cast<int>(desiredTexFmt);
    }
    if (needGmUpload) {
        if (isVideoYuv) {
            uploadTexture2DStrided(u, m_gainMapTexture.get(), m_videoFrame->plane1.data(),
                                   m_videoFrame->plane1.size(), desiredGmSize,
                                   m_videoFrame->stride1);
        } else {
            static const QByteArray kDummyGm(4, '\0');
            const QByteArray gmRaw = isGainMapDual ? m_gainMapRgba8->rawView() : kDummyGm;
            uploadTexture2D(u, m_gainMapTexture.get(), gmRaw, desiredGmSize, 4u);
        }
        m_uploadedGainMapSize = desiredGmSize;
        m_uploadedAuxFmt = static_cast<int>(desiredGmFmt);
    }
    if (needLutUpload) {
        if (wantLut3D) {
            uploadLut3DRgba16f(u, m_lutTexture.get(), m_lutBuffer->rawBytes(),
                               m_lutBuffer->byteLength(), desiredLutGrid);
            m_uploadedLutGen = m_lutGen;
        } else {
            static constexpr uint16_t kWhiteF16[4] = {0x3C00, 0x3C00, 0x3C00, 0x3C00};
            uploadLut3DRgba16f(u, m_lutTexture.get(), reinterpret_cast<const char*>(kWhiteF16),
                               static_cast<qsizetype>(sizeof(kWhiteF16)), 1);
            m_uploadedLutGen = 0;
        }
        m_uploadedLutGrid = desiredLutGrid;
    }

    const float w = static_cast<float>(std::max(1, width()));
    const float h = static_cast<float>(std::max(1, height()));
    if (m_vbufDirty) {
        const QRectF r = m_imageRect.isEmpty() ? QRectF(0.0, 0.0, w, h) : m_imageRect;
        const int totalRot = (((m_videoRotationDeg + m_userRotationDeg) % 360) + 360) % 360;
        // 顶点顺序：TL, BL, TR, BR（TriangleStrip）
        std::array<float, 2> uvTL = {0.0f, 0.0f};
        std::array<float, 2> uvBL = {0.0f, 1.0f};
        std::array<float, 2> uvTR = {1.0f, 0.0f};
        std::array<float, 2> uvBR = {1.0f, 1.0f};
        if (totalRot == 90) {
            uvTL = {0.0f, 1.0f};
            uvBL = {1.0f, 1.0f};
            uvTR = {0.0f, 0.0f};
            uvBR = {1.0f, 0.0f};
        } else if (totalRot == 180) {
            uvTL = {1.0f, 1.0f};
            uvBL = {1.0f, 0.0f};
            uvTR = {0.0f, 1.0f};
            uvBR = {0.0f, 0.0f};
        } else if (totalRot == 270) {
            uvTL = {1.0f, 0.0f};
            uvBL = {0.0f, 0.0f};
            uvTR = {1.0f, 1.0f};
            uvBR = {0.0f, 1.0f};
        }
        if (m_mirrorX) {
            std::swap(uvTL, uvTR);
            std::swap(uvBL, uvBR);
        }
        if (m_mirrorY) {
            std::swap(uvTL, uvBL);
            std::swap(uvTR, uvBR);
        }
        const QuadVertex verts[8] = {
            {0.0f, 0.0f, 0.0f, 0.0f},
            {0.0f, h, 0.0f, 1.0f},
            {w, 0.0f, 1.0f, 0.0f},
            {w, h, 1.0f, 1.0f},
            {static_cast<float>(r.left()), static_cast<float>(r.top()), uvTL[0], uvTL[1]},
            {static_cast<float>(r.left()), static_cast<float>(r.bottom()), uvBL[0], uvBL[1]},
            {static_cast<float>(r.right()), static_cast<float>(r.top()), uvTR[0], uvTR[1]},
            {static_cast<float>(r.right()), static_cast<float>(r.bottom()), uvBR[0], uvBR[1]},
        };
        u->updateDynamicBuffer(m_vbuf.get(), 0, sizeof(verts), verts);
        m_vbufDirty = false;
    }

    QMatrix4x4 proj = m_rhi->clipSpaceCorrMatrix();
    proj.ortho(0.0f, w, h, 0.0f, -1.0f, 1.0f);

    HdrUniformBlock ubo{};
    std::memcpy(ubo.matrix, proj.constData(), sizeof(ubo.matrix));
    ubo.opacity = 1.0f;
    ubo.exposureEv = m_exposureEv;
    ubo.maxNits = m_maxNits;
    ubo.hdrHeadroom = m_hdrHeadroom;
    ubo.toneMapMode = m_toneMapMode;
    ubo.hdrKind = m_hdrKind;
    ubo.sdrScale = m_sdrScale;
    ubo.hdrOutputMode = (m_scrgbActive && m_hdrOutputMode) ? 1 : 0;
    ubo.inputColorSpace = m_inputColorSpace;
    ubo.lutEnabled = wantLut3D ? 1 : 0;
    if (isVideoYuv) {
        VideoYuvShaderParams vp{};
        vp.colorMatrix = m_videoFrame->colorMatrix;
        vp.fullRange = m_videoFrame->colorFullRange;
        vp.isP010 = videoIsP010;
        vp.hdrTransfer = m_videoFrame->hdrTransfer;
        vp.colorPrimaries = m_videoFrame->colorPrimaries;
        fillVideoYuvUniforms(ubo, vp);
    } else {
        fillGainMapUniforms(ubo, isGainMapDual, m_gainMapParams);
    }
    setHdrGrayscaleUniform(ubo, m_grayscale ? 1.0f : 0.0f);
    fillBt2390Uniforms(ubo);
    u->updateDynamicBuffer(m_ubuf.get(), 0, sizeof(ubo), &ubo);

    const std::array<float, 4> clearLin = clearColorLinearForBg(m_bgMode, m_scrgbActive, m_sdrScale);
    const bool needUnclampedClear =
        m_scrgbActive && std::max({clearLin[0], clearLin[1], clearLin[2]}) > 1.0f;
    QColor passClearColor;
    if (needUnclampedClear) {
        HdrUniformBlock bgUbo{};
        std::memcpy(bgUbo.matrix, proj.constData(), sizeof(bgUbo.matrix));
        bgUbo.opacity = 1.0f;
        bgUbo.hdrOutputMode = 2;
        std::memcpy(bgUbo.solidColor, clearLin.data(), sizeof(bgUbo.solidColor));
        u->updateDynamicBuffer(m_bgUbuf.get(), 0, sizeof(bgUbo), &bgUbo);
        passClearColor = QColor(0, 0, 0, 255);
    } else {
        passClearColor = QColor::fromRgbF(std::clamp(clearLin[0], 0.0f, 1.0f),
                                          std::clamp(clearLin[1], 0.0f, 1.0f),
                                          std::clamp(clearLin[2], 0.0f, 1.0f), clearLin[3]);
    }

    const QSize outPx = m_swapChain->currentPixelSize();
    cb->beginPass(m_swapChain->currentFrameRenderTarget(), passClearColor, {1.0f, 0}, u);
    cb->setGraphicsPipeline(m_pipeline.get());
    cb->setViewport(QRhiViewport(0.0f, 0.0f, static_cast<float>(outPx.width()),
                                 static_cast<float>(outPx.height())));
    const QRhiCommandBuffer::VertexInput vbind(m_vbuf.get(), 0);
    cb->setVertexInput(0, 1, &vbind);
    if (needUnclampedClear) {
        cb->setShaderResources(m_bgSrb.get());
        cb->draw(4, 1, 0);
    }
    cb->setShaderResources(m_srb.get());
    cb->draw(4, 1, 4);
    cb->endPass();
    const QRhi::FrameOpResult endRes = m_rhi->endFrame(m_swapChain.get());
    if (endRes == QRhi::FrameOpDeviceLost || m_rhi->isDeviceLost()) {
        handleDeviceLost();
        return false;
    }
    if (endRes == QRhi::FrameOpSwapChainOutOfDate) {
        requestUpdateIfActive();
        return false;
    }
    if (endRes != QRhi::FrameOpSuccess) return false;
    if (!isVisible()) {
        // 首帧隐藏预渲染：等待 GPU 将纹理上传与 Present 提交给 DXGI，再显示子窗口
        m_rhi->finish();
    }
    if (isVisible() && isExposed()) {
        if (m_deviceLostRetries > 0) {
            ++m_healthyFramesSinceRecovery;
            if (m_healthyFramesSinceRecovery >= kHealthyFramesToResetRecovery) {
                m_deviceLostRetries = 0;
                m_healthyFramesSinceRecovery = 0;
            }
        }
        const bool newlyExposed = (m_exposedPresentedGen != m_pixelGen);
        m_exposedPresentedGen = m_pixelGen;
        if (newlyExposed) emit exposedFramePresented();
    }
    return true;
}

}  // namespace miaopic
