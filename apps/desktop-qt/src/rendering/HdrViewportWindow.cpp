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

#include "providers/MediaRegistry.h"
#include "rendering/HdrUniformMath.h"

namespace miaopic {

namespace {

struct QuadVertex {
    float x;
    float y;
    float u;
    float v;
};

QShader loadQsbShader(const QString& resourcePath) {
    QFile f(resourcePath);
    if (!f.open(QIODevice::ReadOnly)) {
        return {};
    }
    return QShader::fromSerialized(f.readAll());
}

float srgbChannelToLinear(float c) {
    const float v = std::clamp(c, 0.0f, 1.0f);
    return (v <= 0.04045f) ? (v / 12.92f) : std::pow((v + 0.055f) / 1.055f, 2.4f);
}

/// 计算未截断的线性清屏浮点值 `float[4]`（scRGB 下亮色主题 0xD8 可超过 1.0，与周围 QML 亮灰 UI 亮度完全一致）。
std::array<float, 4> clearColorLinearForBg(int bgMode, bool scrgbLinear, float sdrScale) {
    float r = 0x12 / 255.0f;
    float g = 0x12 / 255.0f;
    float b = 0x12 / 255.0f;
    if (bgMode == 1) {
        r = g = b = 0x2A / 255.0f;
    } else if (bgMode == 2) {
        r = g = b = 0xD8 / 255.0f;
    }
    if (scrgbLinear) {
        const float scale = std::max(sdrScale, 1.0f);
        return {
            srgbChannelToLinear(r) * scale,
            srgbChannelToLinear(g) * scale,
            srgbChannelToLinear(b) * scale,
            1.0f,
        };
    }
    return {r, g, b, 1.0f};
}

}  // namespace

HdrViewportWindow::HdrViewportWindow(QWindow* parentWindow) : QWindow(parentWindow) {
    setFlags(Qt::FramelessWindowHint);
#ifdef Q_OS_WIN
    setSurfaceType(QSurface::Direct3DSurface);
#else
    setSurfaceType(QSurface::OpenGLSurface);
#endif
}

HdrViewportWindow::~HdrViewportWindow() {
    releaseGpuResources();
}

void HdrViewportWindow::setPixelBuffer(std::shared_ptr<const HdrPixelBuffer> rgba16fBytes,
                                       QSize imageSize, uint64_t generation) {
    m_pixelBytes = std::move(rgba16fBytes);
    m_imageSize = imageSize;
    m_pixelGen = generation;
    if (m_active && isExposed()) {
        requestUpdate();
    }
}

void HdrViewportWindow::clearPixelBuffer() {
    m_pixelBytes.reset();
    m_imageSize = QSize();
    m_pixelGen = 0;
    m_uploadedGen = 0;
    m_uploadedSize = QSize();
    m_texture.reset();
    m_srb.reset();
    m_bgSrb.reset();
    // 保留 m_pipeline 供切图复用（SRB 布局与 RenderPassDesc 不随图片尺寸变化，避免每切一张图重编管线）
}

void HdrViewportWindow::setImageRect(const QRectF& logicalRect, bool mirrorX, bool mirrorY) {
    if (m_imageRect == logicalRect && m_mirrorX == mirrorX && m_mirrorY == mirrorY) {
        return;
    }
    m_imageRect = logicalRect;
    m_mirrorX = mirrorX;
    m_mirrorY = mirrorY;
    m_vbufDirty = true;
    if (m_active && isExposed()) {
        requestUpdate();
    }
}

void HdrViewportWindow::setRenderParams(float exposureEv, float maxNits, float hdrHeadroom,
                                        int toneMapMode, int hdrKind, float sdrScale,
                                        bool hdrOutputMode, int bgMode) {
    m_exposureEv = exposureEv;
    m_maxNits = maxNits;
    m_hdrHeadroom = hdrHeadroom;
    m_toneMapMode = toneMapMode;
    m_hdrKind = hdrKind;
    m_sdrScale = sdrScale;
    m_hdrOutputMode = hdrOutputMode;
    m_bgMode = bgMode;
    if (m_active && isExposed()) {
        requestUpdate();
    }
}

void HdrViewportWindow::setViewportActive(bool active, const QRect& parentRelativeGeometry) {
    const bool wasActive = m_active;
    m_active = active;

    if (!active || parentRelativeGeometry.width() < 16 || parentRelativeGeometry.height() < 16) {
        if (isVisible()) {
            hide();
        }
        if (wasActive || m_rhi || m_swapChain) {
            releaseGpuResources();
        }
        // 销毁底层 Win32 HWND，彻底释放 DWM 缓存的上一帧 DXGI Flip-Model 表面，
        // 杜绝下次打开其他 HDR 图片时闪现上一张旧图。
        if (handle() != nullptr) {
            destroy();
        }
        return;
    }

    if (geometry() != parentRelativeGeometry) {
        setGeometry(parentRelativeGeometry);
    }
    if (!isVisible()) {
        show();
    }
    if (isExposed()) {
        renderFrame();
    }
}

void HdrViewportWindow::hideForSwitch() {
    m_active = false;
    m_dragging = false;
    clearPixelBuffer();
    if (isVisible()) {
        hide();
    }
}

void HdrViewportWindow::exposeEvent(QExposeEvent* event) {
    QWindow::exposeEvent(event);
    if (!isExposed()) {
        m_dragging = false;
        return;
    }
    if (m_active) {
        renderFrame();
    }
}

void HdrViewportWindow::resizeEvent(QResizeEvent* event) {
    QWindow::resizeEvent(event);
    m_vbufDirty = true;
    if (m_active && isExposed()) {
        requestUpdate();
    }
}

bool HdrViewportWindow::event(QEvent* event) {
    if (event->type() == QEvent::UpdateRequest) {
        if (m_active && isExposed()) {
            renderFrame();
        }
        return true;
    }
    if (event->type() == QEvent::FocusOut || event->type() == QEvent::Hide) {
        m_dragging = false;
    }
    if (event->type() == QEvent::PlatformSurface) {
        auto* surfaceEv = static_cast<QPlatformSurfaceEvent*>(event);
        if (surfaceEv->surfaceEventType() == QPlatformSurfaceEvent::SurfaceAboutToBeDestroyed) {
            releaseGpuResources();
        }
    }
    return QWindow::event(event);
}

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
        const QPointF delta = cur - m_lastMousePos;
        m_lastMousePos = cur;
        emit dragPanDelta(delta.x(), delta.y());
    }
    event->accept();
}

void HdrViewportWindow::mouseReleaseEvent(QMouseEvent* event) {
    if (event->button() == Qt::LeftButton) {
        m_dragging = false;
    }
    event->accept();
}

void HdrViewportWindow::mouseDoubleClickEvent(QMouseEvent* event) {
    if (event->button() == Qt::LeftButton) {
        emit doubleClicked();
    }
    event->accept();
}

void HdrViewportWindow::wheelEvent(QWheelEvent* event) {
    emit pointerActivity();
    const QPointF pos = event->position();
    emit wheelZoomRequested(pos.x(), pos.y(), static_cast<double>(event->angleDelta().y()));
    event->accept();
}

bool HdrViewportWindow::ensureRhiInitialized() {
    if (m_rhi) {
        return true;
    }
    if (m_rhiFailed) {
        return false;
    }
    // 非真实 Windows 桌面平台（如 CI 的 offscreen）安全跳过原生 D3D 交换链创建
    if (QGuiApplication::platformName().compare(QStringLiteral("windows"), Qt::CaseInsensitive) !=
        0) {
        m_rhiFailed = true;
        return false;
    }

#ifdef Q_OS_WIN
    QRhiD3D11InitParams params;
    m_rhi.reset(QRhi::create(QRhi::D3D11, &params));
#endif
    if (!m_rhi) {
        m_rhiFailed = true;
        return false;
    }

    // 前 4 个顶点：全视口背景清屏 quad；后 4 个顶点：图像区域 quad
    m_vbuf.reset(m_rhi->newBuffer(QRhiBuffer::Dynamic, QRhiBuffer::VertexBuffer,
                                  sizeof(QuadVertex) * 8));
    m_ubuf.reset(m_rhi->newBuffer(QRhiBuffer::Dynamic, QRhiBuffer::UniformBuffer,
                                  sizeof(HdrUniformBlock)));
    m_bgUbuf.reset(m_rhi->newBuffer(QRhiBuffer::Dynamic, QRhiBuffer::UniformBuffer,
                                    sizeof(HdrUniformBlock)));
    m_sampler.reset(m_rhi->newSampler(QRhiSampler::Linear, QRhiSampler::Linear, QRhiSampler::None,
                                      QRhiSampler::ClampToEdge, QRhiSampler::ClampToEdge));
    if (!m_vbuf->create() || !m_ubuf->create() || !m_bgUbuf->create() || !m_sampler->create()) {
        releaseGpuResources();
        m_rhiFailed = true;
        return false;
    }
    return true;
}

bool HdrViewportWindow::ensureSwapChainValid() {
    if (!ensureRhiInitialized()) {
        return false;
    }
    if (!m_swapChain) {
        m_swapChain.reset(m_rhi->newSwapChain());
        m_swapChain->setWindow(this);
        const bool scrgbOk = m_swapChain->isFormatSupported(QRhiSwapChain::HDRExtendedSrgbLinear);
        m_scrgbActive = scrgbOk;
        m_swapChain->setFormat(scrgbOk ? QRhiSwapChain::HDRExtendedSrgbLinear
                                       : QRhiSwapChain::SDR);
        m_renderPassDesc.reset(m_swapChain->newCompatibleRenderPassDescriptor());
        m_swapChain->setRenderPassDescriptor(m_renderPassDesc.get());
        if (!m_swapChain->createOrResize()) {
            releaseGpuResources();
            return false;
        }
        m_hasSwapChain = true;

        // 同步回填 Qt 6 RHI 探测到的显示器 HDR 元数据
        const QRhiSwapChainHdrInfo info = m_swapChain->hdrInfo();
        float rhiMaxNits = 0.0f;
        if (info.limitsType == QRhiSwapChainHdrInfo::LuminanceInNits) {
            rhiMaxNits = info.limits.luminanceInNits.maxLuminance;
        }
        emit rhiHdrInfoDetected(scrgbOk, rhiMaxNits, info.sdrWhiteLevel);
        return true;
    }

    const QSize curPx = m_swapChain->currentPixelSize();
    const QSize surfPx = m_swapChain->surfacePixelSize();
    if (curPx != surfPx && !surfPx.isEmpty()) {
        if (!m_swapChain->createOrResize()) {
            return false;
        }
    }
    return m_hasSwapChain;
}

void HdrViewportWindow::releaseGpuResources() {
    m_pipeline.reset();
    m_bgSrb.reset();
    m_srb.reset();
    m_texture.reset();
    m_sampler.reset();
    m_bgUbuf.reset();
    m_ubuf.reset();
    m_vbuf.reset();
    m_renderPassDesc.reset();
    m_swapChain.reset();
    m_rhi.reset();
    m_hasSwapChain = false;
    m_scrgbActive = false;
    m_uploadedGen = 0;
    m_uploadedSize = QSize();
    m_vbufDirty = true;
}

void HdrViewportWindow::renderFrame() {
    if (!m_active || !isExposed() || !ensureSwapChainValid()) {
        return;
    }
    if (!m_pixelBytes || m_imageSize.isEmpty()) {
        return;
    }
    const qsizetype expectedBytes =
        static_cast<qsizetype>(m_imageSize.width()) * m_imageSize.height() * 8;
    if (m_pixelBytes->byteLength() < expectedBytes) {
        return;
    }

    const bool needTexUpload =
        (!m_texture || m_uploadedGen != m_pixelGen || m_uploadedSize != m_imageSize);
    if (needTexUpload) {
        if (!m_texture || m_uploadedSize != m_imageSize) {
            // 仅重建纹理与 SRB，复用既有 QRhiGraphicsPipeline（SRB 布局一致，消除切图管线卡顿）
            m_bgSrb.reset();
            m_srb.reset();
            m_texture.reset(
                m_rhi->newTexture(QRhiTexture::RGBA16F, m_imageSize, 1, QRhiTexture::Flags{}));
            if (!m_texture || !m_texture->create()) {
                m_texture.reset();
                return;
            }
            m_uploadedSize = m_imageSize;
        }
    }

    if (!m_srb || !m_bgSrb) {
        m_srb.reset(m_rhi->newShaderResourceBindings());
        m_srb->setBindings({
            QRhiShaderResourceBinding::uniformBuffer(
                0,
                QRhiShaderResourceBinding::VertexStage | QRhiShaderResourceBinding::FragmentStage,
                m_ubuf.get()),
            QRhiShaderResourceBinding::sampledTexture(
                1, QRhiShaderResourceBinding::FragmentStage, m_texture.get(), m_sampler.get()),
        });
        if (!m_srb->create()) {
            m_srb.reset();
            return;
        }

        m_bgSrb.reset(m_rhi->newShaderResourceBindings());
        m_bgSrb->setBindings({
            QRhiShaderResourceBinding::uniformBuffer(
                0,
                QRhiShaderResourceBinding::VertexStage | QRhiShaderResourceBinding::FragmentStage,
                m_bgUbuf.get()),
            QRhiShaderResourceBinding::sampledTexture(
                1, QRhiShaderResourceBinding::FragmentStage, m_texture.get(), m_sampler.get()),
        });
        if (!m_bgSrb->create()) {
            m_bgSrb.reset();
            return;
        }
    }

    if (!m_pipeline) {
        const QShader vs = loadQsbShader(QStringLiteral(":/qt/qml/MiaoPic/shaders/hdr_image.vert.qsb"));
        const QShader fs = loadQsbShader(QStringLiteral(":/qt/qml/MiaoPic/shaders/hdr_image.frag.qsb"));
        if (!vs.isValid() || !fs.isValid()) {
            return;
        }

        m_pipeline.reset(m_rhi->newGraphicsPipeline());
        m_pipeline->setTopology(QRhiGraphicsPipeline::TriangleStrip);
        m_pipeline->setShaderStages({
            {QRhiShaderStage::Vertex, vs},
            {QRhiShaderStage::Fragment, fs},
        });
        QRhiVertexInputLayout inputLayout;
        inputLayout.setBindings({{sizeof(QuadVertex)}});
        inputLayout.setAttributes({
            {0, 0, QRhiVertexInputAttribute::Float2, 0},
            {0, 1, QRhiVertexInputAttribute::Float2, sizeof(float) * 2},
        });
        m_pipeline->setVertexInputLayout(inputLayout);
        m_pipeline->setShaderResourceBindings(m_srb.get());
        m_pipeline->setRenderPassDescriptor(m_renderPassDesc.get());

        QRhiGraphicsPipeline::TargetBlend blend;
        blend.enable = true;
        blend.srcColor = QRhiGraphicsPipeline::One;
        blend.dstColor = QRhiGraphicsPipeline::OneMinusSrcAlpha;
        blend.srcAlpha = QRhiGraphicsPipeline::One;
        blend.dstAlpha = QRhiGraphicsPipeline::OneMinusSrcAlpha;
        m_pipeline->setTargetBlends({blend});

        if (!m_pipeline->create()) {
            m_pipeline.reset();
            return;
        }
    }

    QRhiCommandBuffer* cb = nullptr;
    const QRhi::FrameOpResult frameRes = m_rhi->beginFrame(m_swapChain.get());
    if (frameRes == QRhi::FrameOpSwapChainOutOfDate) {
        m_swapChain->createOrResize();
        requestUpdate();
        return;
    }
    if (frameRes != QRhi::FrameOpSuccess) {
        return;
    }

    cb = m_swapChain->currentFrameCommandBuffer();
    QRhiResourceUpdateBatch* u = m_rhi->nextResourceUpdateBatch();

    if (needTexUpload) {
        QRhiTextureSubresourceUploadDescription desc(m_pixelBytes->rawView());
        desc.setSourceSize(m_imageSize);
        desc.setDestinationTopLeft(QPoint(0, 0));
        desc.setDataStride(static_cast<quint32>(m_imageSize.width()) * 8u);
        u->uploadTexture(m_texture.get(), QRhiTextureUploadEntry(0, 0, desc));
        m_uploadedGen = m_pixelGen;
    }

    const float w = static_cast<float>(std::max(1, width()));
    const float h = static_cast<float>(std::max(1, height()));
    if (m_vbufDirty) {
        const QRectF r = m_imageRect.isEmpty() ? QRectF(0.0, 0.0, w, h) : m_imageRect;
        const float u0 = m_mirrorX ? 1.0f : 0.0f;
        const float u1 = m_mirrorX ? 0.0f : 1.0f;
        const float v0 = m_mirrorY ? 1.0f : 0.0f;
        const float v1 = m_mirrorY ? 0.0f : 1.0f;
        const QuadVertex verts[8] = {
            // 0..3: 全视口背景清屏 quad
            {0.0f, 0.0f, 0.0f, 0.0f},
            {0.0f, h, 0.0f, 1.0f},
            {w, 0.0f, 1.0f, 0.0f},
            {w, h, 1.0f, 1.0f},
            // 4..7: 图像绘制 quad
            {static_cast<float>(r.left()), static_cast<float>(r.top()), u0, v0},
            {static_cast<float>(r.left()), static_cast<float>(r.bottom()), u0, v1},
            {static_cast<float>(r.right()), static_cast<float>(r.top()), u1, v0},
            {static_cast<float>(r.right()), static_cast<float>(r.bottom()), u1, v1},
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
        bgUbo.hdrOutputMode = 2;  // 未截断线性浮点全屏填充模式
        bgUbo.solidColor[0] = clearLin[0];
        bgUbo.solidColor[1] = clearLin[1];
        bgUbo.solidColor[2] = clearLin[2];
        bgUbo.solidColor[3] = clearLin[3];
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

    m_rhi->endFrame(m_swapChain.get());
}

}  // namespace miaopic
