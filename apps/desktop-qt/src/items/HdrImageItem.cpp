#include "items/HdrImageItem.h"

#include <QCoreApplication>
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
          m_texture(std::make_shared<HdrRhiTexture>()) {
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
    [[nodiscard]] std::shared_ptr<HdrRhiTexture> sharedTexture() const { return m_texture; }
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
    std::shared_ptr<HdrRhiTexture> m_texture;
    SGHdrImageMaterial m_material;
};

class HdrDecodeTask final : public QRunnable {
public:
    HdrDecodeTask(std::shared_ptr<MediaRegistryState> registryState, QString cacheKey, QString path,
                  uint32_t maxEdge, bool rawLinear, uint64_t taskId,
                  std::shared_ptr<std::atomic_bool> taskCancelled)
        : m_registryState(std::move(registryState)),
          m_cacheKey(std::move(cacheKey)),
          m_path(std::move(path)),
          m_maxEdge(maxEdge),
          m_rawLinear(rawLinear),
          m_taskId(taskId),
          m_taskCancelled(std::move(taskCancelled)) {
        setAutoDelete(true);
    }

    void run() override {
        if (!m_registryState || !m_registryState->isAlive()) {
            return;
        }
        if (m_taskCancelled && m_taskCancelled->load(std::memory_order_relaxed)) {
            m_registryState->finishHdrPreview(m_cacheKey, m_taskId, false, {},
                                              QStringLiteral("ERR_CANCELLED: HDR 解码已取消"));
            return;
        }

        const QByteArray pathUtf8 = m_path.toUtf8();
        MiaoFfiHdrImageResult res = miaopic_media_resolve_hdr_preview_cancellable(
            m_taskId, pathUtf8.constData(), m_maxEdge, m_rawLinear);

        bool ok = false;
        HdrPreviewEntry entry;
        QString errorMessage;

        if (res.status.code == MiaoFfiErrorCode_Ok && res.rgba16f_ptr != nullptr && res.width > 0 &&
            res.height > 0 && res.rgba16f_len > 0) {
            ok = true;
            entry.size = QSize(static_cast<int>(res.width), static_cast<int>(res.height));
            entry.hdrKind = res.hdr_kind != nullptr ? QString::fromUtf8(res.hdr_kind)
                                                    : QStringLiteral("none");
            entry.profileLabel = res.profile_label != nullptr
                                     ? QString::fromUtf8(res.profile_label)
                                     : QString();
            entry.maxNits = res.max_nits;
            entry.bitDepth = static_cast<int>(res.bit_depth);
            entry.isHdr = res.is_hdr;
            // 零拷贝移交 Rust 分配的 RGBA16F 缓冲所有权，免除 52MB 分配与 memcpy
            entry.rgba16fBytes = std::make_shared<HdrPixelBuffer>(res.rgba16f_ptr, res.rgba16f_len);
            res.rgba16f_ptr = nullptr;
            res.rgba16f_len = 0;
            m_registryState->storeHdrPreview(m_cacheKey, entry);
        } else {
            ok = false;
            errorMessage = res.status.message != nullptr ? QString::fromUtf8(res.status.message)
                                                         : QStringLiteral("HDR 解码失败");
        }
        miaopic_ffi_hdr_image_result_free(res);
        m_registryState->finishHdrPreview(m_cacheKey, m_taskId, ok, entry, errorMessage);
    }

private:
    std::shared_ptr<MediaRegistryState> m_registryState;
    QString m_cacheKey;
    QString m_path;
    uint32_t m_maxEdge = 2560;
    bool m_rawLinear = false;
    uint64_t m_taskId = 0;
    std::shared_ptr<std::atomic_bool> m_taskCancelled;
};

}  // namespace

HdrImageItem::HdrImageItem(QQuickItem* parent) : QQuickItem(parent) {
    setFlag(ItemHasContents, true);
}

HdrImageItem::~HdrImageItem() {
    if (m_activeHdrWaiterCancel) {
        if (auto* reg = MediaRegistry::globalInstance()) {
            reg->cancelHdrPreviewWaiter(m_activeHdrFlightKey, m_activeHdrWaiterCancel);
        } else {
            m_activeHdrWaiterCancel->store(true, std::memory_order_relaxed);
        }
        m_activeHdrWaiterCancel.reset();
        m_activeHdrFlightKey.clear();
    }
    destroyNativeViewport(false);
    releaseSceneGraphTextureAsync();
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
        if (m_activeHdrWaiterCancel) {
            if (auto* reg = MediaRegistry::globalInstance()) {
                reg->cancelHdrPreviewWaiter(m_activeHdrFlightKey, m_activeHdrWaiterCancel);
            } else {
                m_activeHdrWaiterCancel->store(true, std::memory_order_relaxed);
            }
            m_activeHdrWaiterCancel.reset();
            m_activeHdrFlightKey.clear();
        }
        destroyNativeViewport();
        releaseSceneGraphTextureAsync();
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
    if (m_activeHdrWaiterCancel) {
        if (auto* reg = MediaRegistry::globalInstance()) {
            reg->cancelHdrPreviewWaiter(m_activeHdrFlightKey, m_activeHdrWaiterCancel);
        } else {
            m_activeHdrWaiterCancel->store(true, std::memory_order_relaxed);
        }
        m_activeHdrWaiterCancel.reset();
        m_activeHdrFlightKey.clear();
    }
    if (m_hdrViewport) {
        m_hdrViewport->hideForSwitch();
    }
    if (m_nativeHdrWindowActive) {
        m_nativeHdrWindowActive = false;
        emit viewportStateChanged();
    }
    releaseSceneGraphTextureAsync();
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

void HdrImageItem::setMirrorY(bool mirror) {
    if (m_mirrorY == mirror) {
        return;
    }
    m_mirrorY = mirror;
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
    if (m_activeHdrWaiterCancel) {
        if (auto* reg = MediaRegistry::globalInstance()) {
            reg->cancelHdrPreviewWaiter(m_activeHdrFlightKey, m_activeHdrWaiterCancel);
        } else {
            m_activeHdrWaiterCancel->store(true, std::memory_order_relaxed);
        }
        m_activeHdrWaiterCancel.reset();
        m_activeHdrFlightKey.clear();
    }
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
    auto* reg = MediaRegistry::globalInstance();
    if (reg != nullptr) {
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
    QPointer<HdrImageItem> self(this);
    auto deliverResult = [self, seq](bool ok, HdrPreviewEntry entry, QString errorMessage) {
        QObject* dispatcher = QCoreApplication::instance();
        if (dispatcher == nullptr) {
            return;
        }
        QMetaObject::invokeMethod(
            dispatcher,
            [self, seq, ok, entry = std::move(entry), err = std::move(errorMessage)]() mutable {
                if (!self || seq != self->m_requestSeq || !self->m_active) {
                    return;
                }
                self->m_activeHdrWaiterCancel.reset();
                self->m_activeHdrFlightKey.clear();
                if (ok && entry.rgba16fBytes && !entry.size.isEmpty()) {
                    self->m_imageSize = entry.size;
                    self->m_hdrKind = entry.hdrKind;
                    self->m_profileLabel = entry.profileLabel;
                    self->m_maxNits = entry.maxNits;
                    self->m_bitDepth = entry.bitDepth;
                    self->m_isHdr = entry.isHdr;
                    self->m_errorMessage.clear();
                    self->m_rgba16fBytes = std::move(entry.rgba16fBytes);
                    ++self->m_textureGeneration;
                    self->m_status = QStringLiteral("ready");
                } else {
                    self->m_errorMessage = err;
                    self->m_status = QStringLiteral("error");
                }
                emit self->loadStateChanged();
                self->syncNativeHdrViewport();
                self->update();
            },
            Qt::QueuedConnection);
    };

    if (reg == nullptr) {
        // 无全局注册表的极简孤立单测兜底路径
        const QString path = m_sourcePath;
        const uint32_t edge = static_cast<uint32_t>(m_maxEdge);
        const bool rawLin = m_rawLinearDevelop;
        QThreadPool::globalInstance()->start([path, edge, rawLin, deliverResult]() mutable {
            const QByteArray pathUtf8 = path.toUtf8();
            MiaoFfiHdrImageResult res =
                miaopic_media_resolve_hdr_preview(pathUtf8.constData(), edge, rawLin);
            bool ok = false;
            HdrPreviewEntry entry;
            QString err;
            if (res.status.code == MiaoFfiErrorCode_Ok && res.rgba16f_ptr != nullptr &&
                res.width > 0 && res.height > 0 && res.rgba16f_len > 0) {
                ok = true;
                entry.size = QSize(static_cast<int>(res.width), static_cast<int>(res.height));
                entry.hdrKind = res.hdr_kind != nullptr ? QString::fromUtf8(res.hdr_kind)
                                                        : QStringLiteral("none");
                entry.profileLabel = res.profile_label != nullptr
                                         ? QString::fromUtf8(res.profile_label)
                                         : QString();
                entry.maxNits = res.max_nits;
                entry.bitDepth = static_cast<int>(res.bit_depth);
                entry.isHdr = res.is_hdr;
                entry.rgba16fBytes =
                    std::make_shared<HdrPixelBuffer>(res.rgba16f_ptr, res.rgba16f_len);
                res.rgba16f_ptr = nullptr;
                res.rgba16f_len = 0;
            } else {
                err = res.status.message != nullptr ? QString::fromUtf8(res.status.message)
                                                    : QStringLiteral("HDR 解码失败");
            }
            miaopic_ffi_hdr_image_result_free(res);
            deliverResult(ok, std::move(entry), std::move(err));
        });
        return;
    }

    auto waiterCancel = std::make_shared<std::atomic_bool>(false);
    m_activeHdrFlightKey = cacheKey;
    m_activeHdrWaiterCancel = waiterCancel;

    MediaRegistry::HdrPreviewWaiter waiter;
    waiter.cancelled = waiterCancel;
    waiter.onDone = std::move(deliverResult);

    uint64_t taskId = 0;
    std::shared_ptr<std::atomic_bool> taskCancelled;
    if (!reg->joinOrStartHdrPreview(cacheKey, std::move(waiter), &taskId, &taskCancelled)) {
        // 已有同图预热正在进行，直接合流等待，0 重复解码
        return;
    }

    auto* task = new HdrDecodeTask(reg->sharedState(), cacheKey, m_sourcePath,
                                   static_cast<uint32_t>(m_maxEdge), m_rawLinearDevelop, taskId,
                                   std::move(taskCancelled));
    QThreadPool* targetPool =
        reg->decodePool() != nullptr ? reg->decodePool() : QThreadPool::globalInstance();
    targetPool->start(task, 2);
}

void HdrImageItem::clearBuffers() {
    m_rgba16fBytes.reset();
    m_imageSize = QSize();
    if (m_hdrViewport) {
        m_hdrViewport->clearPixelBuffer();
    }
}

void HdrImageItem::releaseSceneGraphTextureAsync() {
    auto weakTex = m_liveSgTexture;
    if (weakTex.expired()) {
        return;
    }
    if (QQuickWindow* win = window()) {
        win->scheduleRenderJob(
            QRunnable::create([weakTex]() {
                if (auto tex = weakTex.lock()) {
                    tex->releaseRhiResources();
                }
            }),
            QQuickWindow::BeforeSynchronizingStage);
        win->update();
    }
}

void HdrImageItem::destroyNativeViewport(bool emitSignal) {
    if (m_hdrViewport) {
        m_hdrViewport->setViewportActive(false, QRect());
        m_hdrViewport.reset();
    }
    if (m_nativeHdrWindowActive) {
        m_nativeHdrWindowActive = false;
        if (emitSignal) {
            emit viewportStateChanged();
        }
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

    m_hdrViewport->setImageRect(fitRect, m_mirrorX, m_mirrorY);
    m_hdrViewport->setViewportActive(true, m_viewportStageRect.toAlignedRect());

    const bool nowActive = m_hdrViewport->isVisible();
    if (m_nativeHdrWindowActive != nowActive) {
        m_nativeHdrWindowActive = nowActive;
        if (nowActive) {
            releaseSceneGraphTextureAsync();
        }
        emit viewportStateChanged();
        update();
    }
}

void HdrImageItem::releaseResources() {
    destroyNativeViewport();
    releaseSceneGraphTextureAsync();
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
    m_liveSgTexture = node->sharedTexture();

    if (m_rgba16fBytes) {
        // 保留 m_rgba16fBytes 共享引用供 SDR/HDR 0ms 瞬切，离开 Lightbox 时在 clearBuffers() 统一释放
        node->texture()->setPixelData(m_rgba16fBytes, m_imageSize, m_textureGeneration);
        if (node->texture()->hasPendingUpload()) {
            if (QQuickWindow* win = window()) {
                std::weak_ptr<HdrRhiTexture> weakTex = node->sharedTexture();
                win->scheduleRenderJob(
                    QRunnable::create([weakTex]() {
                        if (auto tex = weakTex.lock()) {
                            tex->clearUploadedCpuCopy();
                        }
                    }),
                    QQuickWindow::AfterRenderingStage);
            }
        }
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
