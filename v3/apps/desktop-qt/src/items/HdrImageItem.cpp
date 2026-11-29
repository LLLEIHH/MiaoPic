#include "items/HdrImageItem.h"

#include <QMetaObject>
#include <QPointer>
#include <QQuickWindow>
#include <QRunnable>
#include <QSGGeometry>
#include <QSGGeometryNode>
#include <QThreadPool>

#include <algorithm>
#include <cmath>
#include <cstring>

#include "miaopic_ffi.h"
#include "platform/HdrDisplayMonitor.h"
#include "providers/MediaRegistry.h"
#include "rendering/HdrViewportWindow.h"
#include "rendering/SGHdrImageMaterial.h"

namespace miaopic {

namespace {

class HdrImageNode final : public QSGGeometryNode {
public:
    HdrImageNode()
        : m_geometry(QSGGeometry::defaultAttributes_TexturedPoint2D(), 4),
          m_texture(std::make_unique<HdrRhiTexture>()) {
        m_geometry.setDrawingMode(QSGGeometry::DrawTriangleStrip);
        setGeometry(&m_geometry);
        m_material.setTexture(m_texture.get());
        setMaterial(&m_material);
    }

    ~HdrImageNode() override {
        if (m_texture) {
            m_texture->releaseRhiResources();
        }
    }

    HdrRhiTexture* texture() { return m_texture.get(); }
    SGHdrImageMaterial* hdrMaterial() { return &m_material; }

    void updateQuad(const QRectF& rect) {
        auto* v = m_geometry.vertexDataAsTexturedPoint2D();
        const float x0 = static_cast<float>(rect.left());
        const float y0 = static_cast<float>(rect.top());
        const float x1 = static_cast<float>(rect.right());
        const float y1 = static_cast<float>(rect.bottom());
        v[0].set(x0, y0, 0.0f, 0.0f);
        v[1].set(x0, y1, 0.0f, 1.0f);
        v[2].set(x1, y0, 1.0f, 0.0f);
        v[3].set(x1, y1, 1.0f, 1.0f);
        markDirty(QSGNode::DirtyGeometry);
    }

private:
    QSGGeometry m_geometry;
    std::unique_ptr<HdrRhiTexture> m_texture;
    SGHdrImageMaterial m_material;
};

struct HdrDecodePayload {
    bool ok = false;
    QSize size;
    QString hdrKind;
    QString profileLabel;
    float maxNits = 1000.0f;
    int bitDepth = 8;
    bool isHdr = false;
    QString errorMessage;
    std::shared_ptr<const QByteArray> rgba16fBytes;
};

class HdrDecodeTask final : public QRunnable {
public:
    HdrDecodeTask(QPointer<HdrImageItem> target, uint64_t seq, QString path, uint32_t maxEdge,
                  bool rawLinear, std::function<void(uint64_t, HdrDecodePayload)> callback)
        : m_target(std::move(target)),
          m_seq(seq),
          m_path(std::move(path)),
          m_maxEdge(maxEdge),
          m_rawLinear(rawLinear),
          m_callback(std::move(callback)) {
        setAutoDelete(true);
    }

    void run() override {
        HdrDecodePayload out;
        const QByteArray pathUtf8 = m_path.toUtf8();
        MiaoFfiHdrImageResult res =
            miaopic_media_resolve_hdr_preview(pathUtf8.constData(), m_maxEdge, m_rawLinear);

        if (res.status.code == MiaoFfiErrorCode_Ok && res.rgba16f_ptr != nullptr && res.width > 0 &&
            res.height > 0 && res.rgba16f_len > 0) {
            out.ok = true;
            out.size = QSize(static_cast<int>(res.width), static_cast<int>(res.height));
            out.hdrKind = res.hdr_kind != nullptr ? QString::fromUtf8(res.hdr_kind)
                                                  : QStringLiteral("none");
            out.profileLabel = res.profile_label != nullptr
                                   ? QString::fromUtf8(res.profile_label)
                                   : QString();
            out.maxNits = res.max_nits;
            out.bitDepth = static_cast<int>(res.bit_depth);
            out.isHdr = res.is_hdr;

            const qsizetype byteLen = static_cast<qsizetype>(res.rgba16f_len * sizeof(uint16_t));
            auto buf = std::make_shared<QByteArray>(byteLen, Qt::Uninitialized);
            std::memcpy(buf->data(), res.rgba16f_ptr, static_cast<size_t>(byteLen));
            out.rgba16fBytes = std::move(buf);
        } else {
            out.ok = false;
            out.errorMessage = res.status.message != nullptr
                                   ? QString::fromUtf8(res.status.message)
                                   : QStringLiteral("HDR 解码失败");
        }
        miaopic_ffi_hdr_image_result_free(res);

        if (!m_target) {
            return;
        }
        QPointer<HdrImageItem> tgt = m_target;
        const uint64_t seq = m_seq;
        auto cb = std::move(m_callback);
        QMetaObject::invokeMethod(
            tgt,
            [tgt, seq, payload = std::move(out), cb = std::move(cb)]() mutable {
                if (tgt) {
                    cb(seq, std::move(payload));
                }
            },
            Qt::QueuedConnection);
    }

private:
    QPointer<HdrImageItem> m_target;
    uint64_t m_seq = 0;
    QString m_path;
    uint32_t m_maxEdge = 2560;
    bool m_rawLinear = false;
    std::function<void(uint64_t, HdrDecodePayload)> m_callback;
};

}  // namespace

HdrImageItem::HdrImageItem(QQuickItem* parent) : QQuickItem(parent) {
    setFlag(ItemHasContents, true);
}

HdrImageItem::~HdrImageItem() {
    destroyNativeViewport();
    clearBuffers();
}

void HdrImageItem::setSourcePath(const QString& path) {
    if (m_sourcePath == path) {
        return;
    }
    m_sourcePath = path;
    emit sourceChanged();
    scheduleDecode();
}

void HdrImageItem::setActive(bool active) {
    if (m_active == active) {
        return;
    }
    m_active = active;
    emit activeChanged();
    if (!m_active) {
        ++m_requestSeq;
        destroyNativeViewport();
        clearBuffers();
        m_status = QStringLiteral("idle");
        emit loadStateChanged();
        update();
    } else {
        scheduleDecode();
    }
}

void HdrImageItem::prepareForSwitch() {
    ++m_requestSeq;
    destroyNativeViewport();
    clearBuffers();
    if (m_status != QStringLiteral("idle")) {
        m_status = QStringLiteral("idle");
        m_errorMessage.clear();
        emit loadStateChanged();
    }
    update();
}

void HdrImageItem::setMaxEdge(int maxEdge) {
    const int clamped = std::clamp(maxEdge, 256, 8192);
    if (m_maxEdge == clamped) {
        return;
    }
    m_maxEdge = clamped;
    emit sourceChanged();
    if (m_active) {
        scheduleDecode();
    }
}

void HdrImageItem::setExposureEv(float ev) {
    const float clamped = std::clamp(ev, -4.0f, 4.0f);
    if (std::abs(m_exposureEv - clamped) < 1e-4f) {
        return;
    }
    m_exposureEv = clamped;
    emit renderParamsChanged();
    syncNativeHdrViewport();
    update();
}

void HdrImageItem::setToneMapMode(int mode) {
    const int clamped = std::clamp(mode, 0, 4);
    if (m_toneMapMode == clamped) {
        return;
    }
    m_toneMapMode = clamped;
    emit renderParamsChanged();
    syncNativeHdrViewport();
    update();
}

void HdrImageItem::setHdrHeadroom(float headroom) {
    const float clamped = std::clamp(headroom, 1.0f, 16.0f);
    if (std::abs(m_hdrHeadroom - clamped) < 1e-4f) {
        return;
    }
    m_hdrHeadroom = clamped;
    emit renderParamsChanged();
    syncNativeHdrViewport();
    update();
}

void HdrImageItem::setSdrScale(float scale) {
    const float clamped = std::clamp(scale, 1.0f, 8.0f);
    if (std::abs(m_sdrScale - clamped) < 1e-4f) {
        return;
    }
    m_sdrScale = clamped;
    emit renderParamsChanged();
    syncNativeHdrViewport();
    update();
}

void HdrImageItem::setRawLinearDevelop(bool linear) {
    if (m_rawLinearDevelop == linear) {
        return;
    }
    m_rawLinearDevelop = linear;
    emit sourceChanged();
    if (m_active) {
        scheduleDecode();
    }
}

void HdrImageItem::setNativeHdrEnabled(bool enabled) {
    if (m_nativeHdrEnabled == enabled) {
        return;
    }
    m_nativeHdrEnabled = enabled;
    emit viewportStateChanged();
    syncNativeHdrViewport();
    update();
}

void HdrImageItem::setBgMode(int mode) {
    const int clamped = std::clamp(mode, 0, 3);
    if (m_bgMode == clamped) {
        return;
    }
    m_bgMode = clamped;
    emit renderParamsChanged();
    syncNativeHdrViewport();
    update();
}

void HdrImageItem::setMirrorX(bool mirror) {
    if (m_mirrorX == mirror) {
        return;
    }
    m_mirrorX = mirror;
    emit renderParamsChanged();
    syncNativeHdrViewport();
    update();
}

void HdrImageItem::setViewportStageRect(const QRectF& rect) {
    if (m_viewportStageRect == rect) {
        return;
    }
    m_viewportStageRect = rect;
    emit viewportStateChanged();
    syncNativeHdrViewport();
}

void HdrImageItem::setImageTargetRect(const QRectF& rect) {
    if (m_imageTargetRect == rect) {
        return;
    }
    m_imageTargetRect = rect;
    emit viewportStateChanged();
    syncNativeHdrViewport();
}

void HdrImageItem::scheduleDecode() {
    ++m_requestSeq;
    clearBuffers();

    if (!m_active || m_sourcePath.trimmed().isEmpty()) {
        m_status = QStringLiteral("idle");
        m_errorMessage.clear();
        emit loadStateChanged();
        syncNativeHdrViewport();
        update();
        return;
    }

    // 优先命中内存 HDR RGBA16F LRU 缓存（选图预解码或翻页回看时 0ms 直出）
    const QString cacheKey = MediaRegistry::hdrCacheKey(m_sourcePath, m_maxEdge, m_rawLinearDevelop);
    if (auto* reg = MediaRegistry::globalInstance()) {
        HdrPreviewEntry cached;
        if (reg->lookupHdrPreview(cacheKey, &cached) && cached.rgba16fBytes &&
            !cached.size.isEmpty()) {
            m_imageSize = cached.size;
            m_hdrKind = cached.hdrKind;
            m_profileLabel = cached.profileLabel;
            m_maxNits = cached.maxNits;
            m_bitDepth = cached.bitDepth;
            m_isHdr = cached.isHdr;
            m_errorMessage.clear();
            m_rgba16fBytes = std::move(cached.rgba16fBytes);
            ++m_textureGeneration;
            m_status = QStringLiteral("ready");
            emit loadStateChanged();
            syncNativeHdrViewport();
            update();
            return;
        }
    }

    m_status = QStringLiteral("loading");
    m_errorMessage.clear();
    emit loadStateChanged();
    syncNativeHdrViewport();
    update();

    const uint64_t seq = m_requestSeq;
    auto* task = new HdrDecodeTask(
        this, seq, m_sourcePath, static_cast<uint32_t>(m_maxEdge), m_rawLinearDevelop,
        [this, cacheKey](uint64_t doneSeq, HdrDecodePayload payload) {
            if (payload.ok && payload.rgba16fBytes && !payload.size.isEmpty()) {
                if (auto* reg = MediaRegistry::globalInstance()) {
                    HdrPreviewEntry entry;
                    entry.size = payload.size;
                    entry.hdrKind = payload.hdrKind;
                    entry.profileLabel = payload.profileLabel;
                    entry.maxNits = payload.maxNits;
                    entry.bitDepth = payload.bitDepth;
                    entry.isHdr = payload.isHdr;
                    entry.rgba16fBytes = payload.rgba16fBytes;
                    reg->storeHdrPreview(cacheKey, entry);
                }
            }
            if (doneSeq != m_requestSeq || !m_active) {
                return;
            }
            if (payload.ok && payload.rgba16fBytes && !payload.size.isEmpty()) {
                m_imageSize = payload.size;
                m_hdrKind = payload.hdrKind;
                m_profileLabel = payload.profileLabel;
                m_maxNits = payload.maxNits;
                m_bitDepth = payload.bitDepth;
                m_isHdr = payload.isHdr;
                m_errorMessage.clear();
                m_rgba16fBytes = std::move(payload.rgba16fBytes);
                ++m_textureGeneration;
                m_status = QStringLiteral("ready");
            } else {
                m_errorMessage = payload.errorMessage;
                m_status = QStringLiteral("error");
            }
            emit loadStateChanged();
            syncNativeHdrViewport();
            update();
        });
    QThreadPool::globalInstance()->start(task, 2);
}

void HdrImageItem::clearBuffers() {
    m_rgba16fBytes.reset();
    m_imageSize = QSize();
    if (m_hdrViewport) {
        m_hdrViewport->clearPixelBuffer();
    }
}

void HdrImageItem::destroyNativeViewport() {
    if (m_hdrViewport) {
        m_hdrViewport->setViewportActive(false, QRect());
        m_hdrViewport.reset();
    }
    if (m_nativeHdrWindowActive) {
        m_nativeHdrWindowActive = false;
        emit viewportStateChanged();
    }
}

void HdrImageItem::syncNativeHdrViewport() {
    QQuickWindow* win = window();
    const bool wantNative = m_active && m_nativeHdrEnabled && m_status == QStringLiteral("ready") &&
                            m_rgba16fBytes && !m_imageSize.isEmpty() && win != nullptr &&
                            m_viewportStageRect.width() >= 32.0 &&
                            m_viewportStageRect.height() >= 32.0 && m_bgMode != 3;

    if (!wantNative) {
        destroyNativeViewport();
        update();
        return;
    }

    if (!m_hdrViewport) {
        m_hdrViewport = std::make_unique<HdrViewportWindow>(win);
        connect(m_hdrViewport.get(), &HdrViewportWindow::wheelZoomRequested, this,
                [this](double localX, double localY, double deltaY) {
                    emit viewportWheelZoom(m_viewportStageRect.x() + localX,
                                           m_viewportStageRect.y() + localY, deltaY);
                });
        connect(m_hdrViewport.get(), &HdrViewportWindow::dragPanDelta, this,
                &HdrImageItem::viewportPanDelta);
        connect(m_hdrViewport.get(), &HdrViewportWindow::doubleClicked, this,
                &HdrImageItem::viewportDoubleClicked);
        connect(m_hdrViewport.get(), &HdrViewportWindow::pointerActivity, this,
                &HdrImageItem::viewportHovered);
        connect(m_hdrViewport.get(), &HdrViewportWindow::rhiHdrInfoDetected, this,
                [](bool scrgbOk, float maxNits, float sdrWhiteNits) {
                    if (auto* mon = HdrDisplayMonitor::instance()) {
                        mon->applyRhiSwapChainHint(scrgbOk, maxNits, sdrWhiteNits);
                    }
                });
    } else if (m_hdrViewport->parent() != win) {
        m_hdrViewport->setParent(win);
    }

    m_hdrViewport->setPixelBuffer(m_rgba16fBytes, m_imageSize, m_textureGeneration);
    m_hdrViewport->setRenderParams(m_exposureEv, m_maxNits, m_hdrHeadroom, m_toneMapMode,
                                   hdrKindToInt(m_hdrKind), m_sdrScale, true, m_bgMode);

    // 将 imageTargetRect 从窗口坐标换算为 HdrViewportWindow 内部局部坐标，再按真实图像宽高比 PreserveAspectFit
    const QRectF localBox =
        m_imageTargetRect.isEmpty()
            ? QRectF(0.0, 0.0, m_viewportStageRect.width(), m_viewportStageRect.height())
            : m_imageTargetRect.translated(-m_viewportStageRect.topLeft());
    const double imgAspect =
        static_cast<double>(m_imageSize.width()) / static_cast<double>(m_imageSize.height());
    const double boxAspect =
        (localBox.height() > 1.0) ? (localBox.width() / localBox.height()) : imgAspect;
    const double drawW =
        (boxAspect > imgAspect) ? (localBox.height() * imgAspect) : localBox.width();
    const double drawH =
        (boxAspect > imgAspect) ? localBox.height() : (localBox.width() / imgAspect);
    const QRectF fitRect(localBox.x() + (localBox.width() - drawW) * 0.5,
                         localBox.y() + (localBox.height() - drawH) * 0.5, drawW, drawH);

    m_hdrViewport->setImageRect(fitRect, m_mirrorX);
    m_hdrViewport->setViewportActive(true, m_viewportStageRect.toAlignedRect());

    const bool nowActive = m_hdrViewport->isVisible();
    if (m_nativeHdrWindowActive != nowActive) {
        m_nativeHdrWindowActive = nowActive;
        emit viewportStateChanged();
        update();
    }
}

void HdrImageItem::releaseResources() {
    destroyNativeViewport();
    clearBuffers();
}

void HdrImageItem::itemChange(ItemChange change, const ItemChangeData& value) {
    QQuickItem::itemChange(change, value);
    if (change == ItemSceneChange) {
        if (value.window == nullptr) {
            destroyNativeViewport();
        } else {
            syncNativeHdrViewport();
        }
    }
}

int HdrImageItem::hdrKindToInt(const QString& kind) {
    if (kind == QStringLiteral("scene_linear")) return 1;
    if (kind == QStringLiteral("pq")) return 2;
    if (kind == QStringLiteral("hlg")) return 3;
    if (kind == QStringLiteral("gain_map")) return 4;
    return 0;
}

QSGNode* HdrImageItem::updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) {
    Q_UNUSED(data);
    // 若独立 scRGB HDR 子窗口正在展示真 HDR，主窗口内跳过重复纹理绘制，仅在退回 SDR 时立刻接管
    if (!m_active || m_nativeHdrWindowActive || m_status != QStringLiteral("ready") ||
        m_imageSize.isEmpty() || width() <= 0.0 || height() <= 0.0) {
        delete oldNode;
        return nullptr;
    }

    auto* node = static_cast<HdrImageNode*>(oldNode);
    if (node == nullptr) {
        node = new HdrImageNode();
    }

    if (m_rgba16fBytes) {
        // 保留 m_rgba16fBytes 共享引用供 SDR/HDR 0ms 瞬切，离开 Lightbox 时在 clearBuffers() 统一释放
        node->texture()->setPixelData(m_rgba16fBytes, m_imageSize, m_textureGeneration);
    }

    const double itemW = width();
    const double itemH = height();
    const double imgAspect =
        static_cast<double>(m_imageSize.width()) / static_cast<double>(m_imageSize.height());
    const double boxAspect = itemW / itemH;
    const double drawW = (boxAspect > imgAspect) ? (itemH * imgAspect) : itemW;
    const double drawH = (boxAspect > imgAspect) ? itemH : (itemW / imgAspect);
    const QRectF targetRect((itemW - drawW) * 0.5, (itemH - drawH) * 0.5, drawW, drawH);
    node->updateQuad(targetRect);

    SGHdrImageMaterial* mat = node->hdrMaterial();
    mat->setExposureEv(m_exposureEv);
    mat->setMaxNits(m_maxNits);
    mat->setHdrHeadroom(1.0f);
    mat->setToneMapMode(m_toneMapMode);
    mat->setHdrKind(hdrKindToInt(m_hdrKind));
    mat->setSdrScale(m_sdrScale);
    mat->setHdrOutputMode(0);  // 主窗口永远是 SDR 交换链
    node->markDirty(QSGNode::DirtyMaterial);

    return node;
}

}  // namespace miaopic
