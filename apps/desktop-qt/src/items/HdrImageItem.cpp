#include "items/HdrImageItem.h"

#include <QCoreApplication>
#include <QMetaObject>
#include <QPointer>
#include <QQuickWindow>
#include <QRunnable>
#include <QSGGeometry>
#include <QSGGeometryNode>
#include <QThreadPool>
#include <rhi/qrhi.h>

#include <cmath>

#include "controllers/ColorController.h"
#include "platform/HdrDisplayMonitor.h"
#include "providers/MediaImageProvider.h"
#include "providers/MediaRegistry.h"
#include "rendering/HdrViewportWindow.h"
#include "rendering/SGHdrImageMaterial.h"

namespace miaopic {

namespace {

QRectF fitAspectRect(const QRectF& box, const QSize& imgSize) {
    const double imgAspect =
        static_cast<double>(imgSize.width()) / static_cast<double>(imgSize.height());
    const double boxAspect = (box.height() > 1e-6) ? (box.width() / box.height()) : imgAspect;
    const double drawW = (boxAspect > imgAspect) ? (box.height() * imgAspect) : box.width();
    const double drawH = (boxAspect > imgAspect) ? box.height() : (box.width() / imgAspect);
    return {box.x() + (box.width() - drawW) * 0.5, box.y() + (box.height() - drawH) * 0.5, drawW,
            drawH};
}

class HdrImageNode final : public QSGGeometryNode {
public:
    HdrImageNode()
        : m_geometry(QSGGeometry::defaultAttributes_TexturedPoint2D(), 4),
          m_texture(std::make_shared<HdrRhiTexture>(false)),
          m_gainMapTexture(std::make_shared<HdrRhiTexture>(true)),
          m_lutTexture(std::make_shared<Lut3DRhiTexture>()) {
        m_geometry.setDrawingMode(QSGGeometry::DrawTriangleStrip);
        setGeometry(&m_geometry);
        m_material.setTexture(m_texture.get());
        m_material.setGainMapTexture(m_gainMapTexture.get());
        m_material.setLutTexture(m_lutTexture.get());
        setMaterial(&m_material);
    }
    ~HdrImageNode() override {
        if (m_lutTexture) m_lutTexture->releaseRhiResources();
        if (m_gainMapTexture) m_gainMapTexture->releaseRhiResources();
        if (m_texture) m_texture->releaseRhiResources();
    }

    HdrRhiTexture* texture() { return m_texture.get(); }
    [[nodiscard]] std::shared_ptr<HdrRhiTexture> sharedTexture() const { return m_texture; }
    HdrRhiTexture* gainMapTexture() { return m_gainMapTexture.get(); }
    [[nodiscard]] std::shared_ptr<HdrRhiTexture> sharedGainMapTexture() const {
        return m_gainMapTexture;
    }
    Lut3DRhiTexture* lutTexture() { return m_lutTexture.get(); }
    [[nodiscard]] std::shared_ptr<Lut3DRhiTexture> sharedLutTexture() const { return m_lutTexture; }
    SGHdrImageMaterial* hdrMaterial() { return &m_material; }

    void updateQuad(const QRectF& r) {
        auto* v = m_geometry.vertexDataAsTexturedPoint2D();
        const float x0 = static_cast<float>(r.left()), y0 = static_cast<float>(r.top());
        const float x1 = static_cast<float>(r.right()), y1 = static_cast<float>(r.bottom());
        v[0].set(x0, y0, 0.0f, 0.0f);
        v[1].set(x0, y1, 0.0f, 1.0f);
        v[2].set(x1, y0, 1.0f, 0.0f);
        v[3].set(x1, y1, 1.0f, 1.0f);
        markDirty(QSGNode::DirtyGeometry);
    }

private:
    QSGGeometry m_geometry;
    std::shared_ptr<HdrRhiTexture> m_texture;
    std::shared_ptr<HdrRhiTexture> m_gainMapTexture;
    std::shared_ptr<Lut3DRhiTexture> m_lutTexture;
    SGHdrImageMaterial m_material;
};

}  // namespace

HdrImageItem::HdrImageItem(QQuickItem* parent) : QQuickItem(parent) {
    setFlag(ItemHasContents, true);
    if (auto* colorCtrl = ColorController::singletonSlot()) {
        connect(colorCtrl, &ColorController::canvasLutChanged, this, &HdrImageItem::refreshCanvasLut,
                Qt::UniqueConnection);
    }
}

HdrImageItem::~HdrImageItem() {
    cancelActiveHdrWaiter();
    destroyNativeViewport(false);
    clearBuffers();
}

void HdrImageItem::cancelActiveHdrWaiter() {
    if (!m_activeHdrWaiterCancel) return;
    if (auto* reg = MediaRegistry::globalInstance()) {
        reg->cancelHdrPreviewWaiter(m_activeHdrFlightKey, m_activeHdrWaiterCancel);
    } else {
        m_activeHdrWaiterCancel->store(true, std::memory_order_relaxed);
    }
    m_activeHdrWaiterCancel.reset();
    m_activeHdrFlightKey.clear();
}

void HdrImageItem::setFloatRenderParam(float& field, float value, float lo, float hi) {
    const float clamped = std::clamp(value, lo, hi);
    if (std::abs(field - clamped) < 1e-4f) return;
    field = clamped;
    emit renderParamsChanged();
    syncNativeHdrViewport();
    update();
}

bool HdrImageItem::hasValidCurrentPixels() const noexcept {
    if (m_imageSize.isEmpty()) return false;
    return m_isGainMapDual
               ? (static_cast<bool>(m_baseRgba8Bytes) && static_cast<bool>(m_gainMapRgba8Bytes) &&
                  !m_gainMapSize.isEmpty())
               : static_cast<bool>(m_rgba16fBytes);
}

void HdrImageItem::setSourcePath(const QString& path) {
    if (m_sourcePath == path) return;
    m_sourcePath = path;
    emit sourceChanged();
    scheduleDecode();
}

void HdrImageItem::setMaxEdge(int maxEdge) {
    const int clamped = std::clamp(maxEdge, 256, 8192);
    if (m_maxEdge == clamped) return;
    m_maxEdge = clamped;
    emit sourceChanged();
    if (!m_active || m_sourcePath.trimmed().isEmpty() || m_status == QStringLiteral("idle")) {
        return;
    }
    const bool keepExisting = (m_status == QStringLiteral("ready") && hasValidCurrentPixels());
    scheduleDecode(keepExisting);
}

void HdrImageItem::setActive(bool active) {
    if (m_active == active) return;
    m_active = active;
    emit activeChanged();
    if (!m_active) {
        ++m_requestSeq;
        cancelActiveHdrWaiter();
        if (m_hdrViewport) {
            m_hdrViewport->setLutBuffer(nullptr, 0, false);
            if (m_hdrViewport->isRhiFailed()) {
                destroyNativeViewport();
            } else {
                // Lightbox 关闭或切出广色域/HDR 管线时彻底释放次级 QRhi 设备与 RGBA16F SwapChain 显存
                m_hdrViewport->setViewportActive(false, QRect());
            }
        }
        if (m_nativeHdrWindowActive) {
            m_nativeHdrWindowActive = false;
            emit viewportStateChanged();
        }
        clearBuffers();
        m_sdrLutBuffer.reset();
        m_hdrLutBuffer.reset();
        m_sdrLutActive = false;
        m_hdrLutActive = false;
        m_lutDirty = true;
        releaseSceneGraphTextureAsync();
        m_status = QStringLiteral("idle");
        emit loadStateChanged();
        update();
    } else {
        if (m_lutDirty) refreshCanvasLut();
        scheduleDecode();
    }
}

void HdrImageItem::prepareForSwitch() {
    ++m_requestSeq;
    cancelActiveHdrWaiter();
    if (m_hdrViewport) {
        if (!m_active) {
            m_hdrViewport->setViewportActive(false, QRect());
        } else {
            m_hdrViewport->hideForSwitch();
        }
    }
    if (m_nativeHdrWindowActive) {
        m_nativeHdrWindowActive = false;
        emit viewportStateChanged();
    }
    // 仍在 HDR 活跃会话内切图时保留 HdrViewportWindow 现有 GPU 纹理以便同规格就地复用，避免反复销毁/重建显存
    clearBuffers(/*releaseViewportGpu=*/!m_active);
    releaseSceneGraphTextureAsync();
    if (m_status != QStringLiteral("idle")) {
        m_status = QStringLiteral("idle");
        emit loadStateChanged();
    }
    update();
}

void HdrImageItem::applyReadyEntry(HdrPreviewEntry entry) {
    m_imageSize = entry.size;
    m_hdrKind = entry.hdrKind;
    m_profileLabel = entry.profileLabel;
    m_maxNits = entry.maxNits;
    m_bitDepth = entry.bitDepth;
    m_isHdr = entry.isHdr;
    m_colorSpace = entry.colorSpace;
    m_isGainMapDual = entry.isGainMapDual;
    m_rgba16fBytes = std::move(entry.rgba16fBytes);
    m_baseRgba8Bytes = std::move(entry.baseRgba8Bytes);
    m_gainMapSize = entry.gainMapSize;
    m_gainMapRgba8Bytes = std::move(entry.gainMapRgba8Bytes);
    m_gainMapParams = entry.gainMapParams;
    ++m_textureGeneration;
    m_status = QStringLiteral("ready");
}

void HdrImageItem::refreshCanvasLut() {
    if (!m_active) {
        m_lutDirty = true;
        m_sdrLutActive = m_hdrLutActive = false;
        m_sdrLutBuffer.reset();
        m_hdrLutBuffer.reset();
        return;
    }
    m_lutDirty = false;
    auto* colorCtrl = ColorController::singletonSlot();
    if (!colorCtrl) {
        m_sdrLutActive = m_hdrLutActive = false;
        m_sdrLutBuffer.reset();
        m_hdrLutBuffer.reset();
        return;
    }
    bool nextSdrActive = false;
    bool nextHdrActive = false;
    m_sdrLutBuffer = colorCtrl->buildCanvasLut3D(false, &nextSdrActive);
    m_hdrLutBuffer = colorCtrl->buildCanvasLut3D(true, &nextHdrActive);
    m_sdrLutActive = nextSdrActive && static_cast<bool>(m_sdrLutBuffer);
    m_hdrLutActive = nextHdrActive && static_cast<bool>(m_hdrLutBuffer);
    ++m_lutGeneration;
    syncNativeHdrViewport();
    update();
}

void HdrImageItem::scheduleDecode(bool keepExistingWhileLoading) {
    ++m_requestSeq;
    cancelActiveHdrWaiter();
    if (!keepExistingWhileLoading) {
        clearBuffers(/*releaseViewportGpu=*/!m_active);
    }

    auto notifySyncUpdate = [this]() {
        emit loadStateChanged();
        syncNativeHdrViewport();
        update();
    };

    if (!m_active || m_sourcePath.trimmed().isEmpty()) {
        clearBuffers(/*releaseViewportGpu=*/true);
        m_status = QStringLiteral("idle");
        notifySyncUpdate();
        return;
    }

    const QString cacheKey = MediaRegistry::hdrCacheKey(m_sourcePath, m_maxEdge, m_rawLinearDevelop);
    auto* reg = MediaRegistry::globalInstance();
    if (reg) {
        HdrPreviewEntry cached;
        if (reg->lookupHdrPreview(cacheKey, &cached) && cached.hasValidPixels()) {
            applyReadyEntry(std::move(cached));
            notifySyncUpdate();
            return;
        }
    }

    if (!keepExistingWhileLoading) {
        m_status = QStringLiteral("loading");
        notifySyncUpdate();
    }

    const uint64_t seq = m_requestSeq;
    QPointer<HdrImageItem> self(this);
    auto deliverResult = [self, seq, keepExistingWhileLoading](bool ok, HdrPreviewEntry entry,
                                                               QString /*errorMessage*/) {
        QObject* dispatcher = QCoreApplication::instance();
        if (!dispatcher) return;
        QMetaObject::invokeMethod(
            dispatcher,
            [self, seq, keepExistingWhileLoading, ok, entry = std::move(entry)]() mutable {
                if (!self || seq != self->m_requestSeq || !self->m_active) return;
                self->m_activeHdrWaiterCancel.reset();
                self->m_activeHdrFlightKey.clear();
                if (ok && entry.hasValidPixels()) {
                    self->applyReadyEntry(std::move(entry));
                } else if (!keepExistingWhileLoading) {
                    self->m_status = QStringLiteral("error");
                }
                emit self->loadStateChanged();
                self->syncNativeHdrViewport();
                self->update();
            },
            Qt::QueuedConnection);
    };

    const QString path = m_sourcePath;
    const uint32_t edge = static_cast<uint32_t>(m_maxEdge);
    const bool rawLin = m_rawLinearDevelop;

    if (!reg) {
        QThreadPool::globalInstance()->start([path, edge, rawLin, deliverResult]() mutable {
            HdrPreviewEntry entry;
            QString err;
            const bool ok = decodeHdrEntrySync(path, edge, rawLin, 0, entry, err);
            deliverResult(ok, std::move(entry), std::move(err));
        });
        return;
    }

    auto waiterCancel = std::make_shared<std::atomic_bool>(false);
    m_activeHdrFlightKey = cacheKey;
    m_activeHdrWaiterCancel = waiterCancel;

    uint64_t taskId = 0;
    std::shared_ptr<std::atomic_bool> taskCancelled;
    if (!reg->joinOrStartHdrPreview(cacheKey, {waiterCancel, std::move(deliverResult)}, &taskId,
                                    &taskCancelled)) {
        return;
    }

    QThreadPool* targetPool = reg->decodePool() ? reg->decodePool() : QThreadPool::globalInstance();
    targetPool->start(
        QRunnable::create([state = reg->sharedState(), cacheKey, path, edge, rawLin, taskId,
                           epoch = reg->sharedState()->sourceEpoch(),
                           taskCancelled = std::move(taskCancelled)]() {
            if (!state || !state->isAlive()) return;
            if (taskCancelled && taskCancelled->load(std::memory_order_relaxed)) {
                state->finishHdrPreview(cacheKey, taskId, false, {},
                                        QStringLiteral("ERR_CANCELLED: HDR 解码已取消"));
                return;
            }
            HdrPreviewEntry entry;
            QString err;
            const bool ok = decodeHdrEntrySync(path, edge, rawLin, taskId, entry, err);
            // 仅将常规 2560px 基础预览写入跨图 96MB LRU，避免单张全分辨率 RGBA16F 冲刷邻近预热缓存
            if (ok && edge == 2560u && state->sourceEpoch() == epoch) {
                state->storeHdrPreview(cacheKey, entry);
            }
            state->finishHdrPreview(cacheKey, taskId, ok, entry, err);
        }),
        2);
}

void HdrImageItem::clearBuffers(bool releaseViewportGpu) {
    m_rgba16fBytes.reset();
    m_baseRgba8Bytes.reset();
    m_gainMapRgba8Bytes.reset();
    m_isGainMapDual = false;
    m_imageSize = QSize();
    m_gainMapSize = QSize();
    if (m_hdrViewport) {
        if (releaseViewportGpu) {
            m_hdrViewport->clearPixelBuffer();
        } else {
            m_hdrViewport->clearCpuPixelBuffers();
        }
    }
}

void HdrImageItem::releaseSceneGraphTextureAsync() {
    auto weakTex = m_liveSgTexture;
    auto weakGm = m_liveSgGainMapTexture;
    auto weakLut = m_liveSgLutTexture;
    if (weakTex.expired() && weakGm.expired() && weakLut.expired()) return;
    if (QQuickWindow* win = window()) {
        win->scheduleRenderJob(
            QRunnable::create([weakTex, weakGm, weakLut]() {
                if (auto tex = weakTex.lock()) tex->releaseRhiResources();
                if (auto gm = weakGm.lock()) gm->releaseRhiResources();
                if (auto lut = weakLut.lock()) lut->releaseRhiResources();
            }),
            QQuickWindow::BeforeSynchronizingStage);
        win->update();
    }
}

void HdrImageItem::destroyNativeViewport(bool emitSignal) {
    if (m_hdrViewport) {
        HdrViewportWindow* oldViewport = m_hdrViewport.release();
        oldViewport->disconnect(this);
        oldViewport->setViewportActive(false, QRect());
        if (emitSignal) {
            // 延后释放 QWindow C++ 对象，防止嵌套 Win32 show/expose 消息栈内 delete this 闪退
            oldViewport->deleteLater();
        } else {
            delete oldViewport;
        }
    }
    if (m_nativeHdrWindowActive) {
        m_nativeHdrWindowActive = false;
        if (emitSignal) emit viewportStateChanged();
    }
}

void HdrImageItem::syncNativeHdrViewport() {
    QQuickWindow* win = window();
    const bool hasPixels = m_isGainMapDual
                               ? (static_cast<bool>(m_baseRgba8Bytes) &&
                                  static_cast<bool>(m_gainMapRgba8Bytes) && !m_gainMapSize.isEmpty())
                               : static_cast<bool>(m_rgba16fBytes);
    const bool wantNative = m_active && m_nativeHdrEnabled && m_status == QStringLiteral("ready") &&
                            hasPixels && !m_imageSize.isEmpty() && win &&
                            m_viewportStageRect.width() >= 32.0 &&
                            m_viewportStageRect.height() >= 32.0 && m_bgMode != 3;

    if (!wantNative) {
        if (m_hdrViewport) {
            if (m_hdrViewport->isRhiFailed()) {
                destroyNativeViewport();
            } else if (!m_active) {
                m_hdrViewport->setViewportActive(false, QRect());
            } else {
                // Lightbox 保持打开且处于瞬时切图/弹窗/Toast 遮挡期：仅隐藏避免 0ms 闪烁
                m_hdrViewport->hideForSwitch();
            }
        }
        if (m_nativeHdrWindowActive) {
            m_nativeHdrWindowActive = false;
            emit viewportStateChanged();
        }
        update();
        return;
    }

    if (!m_hdrViewport) {
        m_hdrViewport = std::make_unique<HdrViewportWindow>(win);
        connect(m_hdrViewport.get(), &HdrViewportWindow::wheelZoomRequested, this,
                [this](double x, double y, double dy) {
                    emit viewportWheelZoom(m_viewportStageRect.x() + x, m_viewportStageRect.y() + y,
                                           dy);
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
                },
                Qt::QueuedConnection);
        connect(
            m_hdrViewport.get(), &HdrViewportWindow::viewportFallbackRequired, this,
            [this]() {
                if (m_nativeHdrWindowActive) {
                    m_nativeHdrWindowActive = false;
                    emit viewportStateChanged();
                }
                update();
            },
            Qt::QueuedConnection);
        connect(
            m_hdrViewport.get(), &HdrViewportWindow::exposedFramePresented, this,
            [this]() {
                const bool hasCurrentPixels =
                    m_isGainMapDual
                        ? (static_cast<bool>(m_baseRgba8Bytes) &&
                           static_cast<bool>(m_gainMapRgba8Bytes) && !m_gainMapSize.isEmpty())
                        : static_cast<bool>(m_rgba16fBytes);
                if (!m_hdrViewport || !m_active || !m_nativeHdrEnabled ||
                    m_status != QStringLiteral("ready") || !hasCurrentPixels) {
                    return;
                }
                const bool nowActive = m_hdrViewport->isVisible() && !m_hdrViewport->isRhiFailed() &&
                                       m_hdrViewport->hasExposedFrameForCurrent();
                if (nowActive && !m_nativeHdrWindowActive) {
                    m_nativeHdrWindowActive = true;
                    // 原生 HDR 子视口已接管呈现：立即释放主窗口场景图侧冗余 GPU 纹理（节省 30-60MB 显存）
                    releaseSceneGraphTextureAsync();
                    emit viewportStateChanged();
                    update();
                }
            },
            Qt::QueuedConnection);
    } else if (m_hdrViewport->parent() != win) {
        m_hdrViewport->setParent(win);
    }

    if (m_isGainMapDual) {
        m_hdrViewport->setGainMapBuffers(m_baseRgba8Bytes, m_imageSize, m_gainMapRgba8Bytes,
                                         m_gainMapSize, m_gainMapParams, m_textureGeneration);
    } else {
        m_hdrViewport->setPixelBuffer(m_rgba16fBytes, m_imageSize, m_textureGeneration);
    }
    m_hdrViewport->setLutBuffer(m_hdrLutBuffer, m_lutGeneration, m_hdrLutActive);
    m_hdrViewport->setRenderParams(m_exposureEv, m_maxNits, m_hdrHeadroom, m_toneMapMode,
                                   hdrKindToInt(m_hdrKind), m_sdrScale, true, m_bgMode,
                                   m_colorSpace, m_grayscale);

    const QRectF localBox =
        m_imageTargetRect.isEmpty()
            ? QRectF(0.0, 0.0, m_viewportStageRect.width(), m_viewportStageRect.height())
            : m_imageTargetRect.translated(-m_viewportStageRect.topLeft());
    m_hdrViewport->setImageRect(fitAspectRect(localBox, m_imageSize), m_mirrorX, m_mirrorY);
    m_hdrViewport->setViewportActive(true, m_viewportStageRect.toAlignedRect());
    if (!m_hdrViewport) return;

    // 仅在原生 HDR 子视口已实际完成可见首帧 Present 后才隐藏底层 QML SDR 图层，
    // 防止 ShowWindow 尚未被 DWM 合成前出现数帧完全空白的闪烁；
    // 同图原位升档（maxEdge 变化）期间若原生视口已呈现上一帧，保持激活避免主窗口重建冗余 SG 纹理。
    const bool nowActive = m_hdrViewport->isVisible() && !m_hdrViewport->isRhiFailed() &&
                           (m_hdrViewport->hasExposedFrameForCurrent() ||
                            (m_nativeHdrWindowActive && m_hdrViewport->hasAnyExposedFrame()));
    if (m_nativeHdrWindowActive != nowActive) {
        m_nativeHdrWindowActive = nowActive;
        if (nowActive) releaseSceneGraphTextureAsync();
        emit viewportStateChanged();
        update();
    }
}

void HdrImageItem::releaseResources() {
    // 窗口最小化或场景图重建时 Qt 会调用 releaseResources()：仅释放原生视口与 GPU 纹理引用，
    // 保留 CPU 侧像素缓冲与就绪状态，恢复显示后 updatePaintNode(nullptr) 将自动重新上传避免永久黑屏
    destroyNativeViewport();
    m_liveSgTexture.reset();
    m_liveSgGainMapTexture.reset();
    m_liveSgLutTexture.reset();
    if (m_nativeHdrWindowActive) {
        m_nativeHdrWindowActive = false;
        emit viewportStateChanged();
    }
}

void HdrImageItem::itemChange(ItemChange change, const ItemChangeData& value) {
    QQuickItem::itemChange(change, value);
    if (change == ItemSceneChange) {
        if (!value.window) {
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
    const bool hasPixels = m_isGainMapDual
                               ? (static_cast<bool>(m_baseRgba8Bytes) &&
                                  static_cast<bool>(m_gainMapRgba8Bytes) && !m_gainMapSize.isEmpty())
                               : static_cast<bool>(m_rgba16fBytes);
    if (!m_active || m_nativeHdrWindowActive || m_status != QStringLiteral("ready") || !hasPixels ||
        m_imageSize.isEmpty() || width() <= 0.0 || height() <= 0.0) {
        delete oldNode;
        return nullptr;
    }

    if (QRhi* rhi = window() ? window()->rhi() : nullptr;
        rhi != nullptr && !rhi->isFeatureSupported(QRhi::ThreeDimensionalTextures)) {
        delete oldNode;
        QPointer<HdrImageItem> self(this);
        QMetaObject::invokeMethod(
            this,
            [self]() {
                if (!self || !self->m_active || self->m_status == QStringLiteral("error")) return;
                self->m_status = QStringLiteral("error");
                emit self->loadStateChanged();
            },
            Qt::QueuedConnection);
        return nullptr;
    }

    auto* node = oldNode ? static_cast<HdrImageNode*>(oldNode) : new HdrImageNode();
    m_liveSgTexture = node->sharedTexture();
    m_liveSgGainMapTexture = node->sharedGainMapTexture();
    m_liveSgLutTexture = node->sharedLutTexture();

    if (m_isGainMapDual && m_baseRgba8Bytes && m_gainMapRgba8Bytes) {
        node->texture()->setRgba8Data(m_baseRgba8Bytes, m_imageSize, m_textureGeneration);
        node->gainMapTexture()->setRgba8Data(m_gainMapRgba8Bytes, m_gainMapSize, m_textureGeneration);
    } else if (m_rgba16fBytes) {
        node->texture()->setPixelData(m_rgba16fBytes, m_imageSize, m_textureGeneration);
        node->gainMapTexture()->setRgba8Data(nullptr, QSize(), 0);
    }
    if (node->texture()->hasPendingUpload() || node->gainMapTexture()->hasPendingUpload()) {
        if (QQuickWindow* win = window()) {
            std::weak_ptr<HdrRhiTexture> weakTex = node->sharedTexture();
            std::weak_ptr<HdrRhiTexture> weakGm = node->sharedGainMapTexture();
            win->scheduleRenderJob(
                QRunnable::create([weakTex, weakGm]() {
                    if (auto tex = weakTex.lock()) tex->clearUploadedCpuCopy();
                    if (auto gm = weakGm.lock()) gm->clearUploadedCpuCopy();
                }),
                QQuickWindow::AfterRenderingStage);
        }
    }

    node->lutTexture()->setLutData(m_sdrLutActive ? m_sdrLutBuffer : nullptr,
                                   m_sdrLutActive ? m_lutGeneration : 0);
    if (node->lutTexture()->hasPendingUpload()) {
        if (QQuickWindow* win = window()) {
            std::weak_ptr<Lut3DRhiTexture> weakLut = node->sharedLutTexture();
            win->scheduleRenderJob(
                QRunnable::create([weakLut]() {
                    if (auto lut = weakLut.lock()) lut->clearUploadedCpuCopy();
                }),
                QQuickWindow::AfterRenderingStage);
        }
    }

    node->updateQuad(fitAspectRect(QRectF(0.0, 0.0, width(), height()), m_imageSize));

    SGHdrImageMaterial* mat = node->hdrMaterial();
    mat->setExposureEv(m_exposureEv);
    mat->setMaxNits(m_maxNits);
    mat->setHdrHeadroom(1.0f);
    mat->setToneMapMode(m_toneMapMode);
    mat->setHdrKind(hdrKindToInt(m_hdrKind));
    mat->setSdrScale(m_sdrScale);
    mat->setHdrOutputMode(0);
    mat->setInputColorSpace(m_colorSpace);
    mat->setLutEnabled(m_sdrLutActive);
    mat->setGainMapDual(m_isGainMapDual, m_gainMapParams);
    mat->setGrayscale(m_grayscale ? 1.0f : 0.0f);
    node->markDirty(QSGNode::DirtyMaterial);
    return node;
}

}  // namespace miaopic
