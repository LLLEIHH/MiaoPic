#include "items/MasonryThumbItem.h"

#include <QCoreApplication>
#include <QEvent>
#include <QMetaObject>
#include <QQuickWindow>
#include <QRunnable>
#include <QSGNode>
#include <QSGSimpleTextureNode>
#include <QSGTexture>
#include <QSGTextureProvider>

#include <algorithm>
#include <cmath>
#include <mutex>
#include <utility>

#include "controllers/ColorController.h"
#include "miaopic_ffi.h"
#include "platform/DisplayTierProbe.h"
#include "providers/MediaImageProvider.h"
#include "providers/MediaRegistry.h"
#include "rendering/SGRoundedThumbMaterial.h"

namespace miaopic {

class ThumbRootNode;

struct ThumbGpuState {
    ThumbRootNode* ownerNode = nullptr;
    std::unique_ptr<SGRoundedThumbQuadNode> rhiNode;
    std::unique_ptr<QSGSimpleTextureNode> fallbackNode;
    std::unique_ptr<QSGTexture> tex;
    QSize texSize;
    uint64_t uploadedGen = 0;
    std::atomic<uint64_t> epoch{0};

    void clearOnRenderThread();
};

class ThumbRootNode final : public QSGNode {
public:
    ThumbRootNode() : state(std::make_shared<ThumbGpuState>()) { state->ownerNode = this; }

    ~ThumbRootNode() override {
        if (state) {
            state->clearOnRenderThread();
            state->ownerNode = nullptr;
        }
    }

    std::shared_ptr<ThumbGpuState> state;
};

void ThumbGpuState::clearOnRenderThread() {
    if (rhiNode) {
        if (ownerNode) ownerNode->removeChildNode(rhiNode.get());
        rhiNode.reset();
    }
    if (fallbackNode) {
        if (ownerNode) ownerNode->removeChildNode(fallbackNode.get());
        fallbackNode.reset();
    }
    tex.reset();
    texSize = {};
    uploadedGen = 0;
}

namespace {

struct FfiThumbGuard {
    MiaoFfiImageResult& res;
    bool armed = true;
    ~FfiThumbGuard() { releaseNow(); }
    void releaseNow() noexcept {
        if (armed) {
            armed = false;
            miaopic_ffi_image_result_free(res);
        }
    }
};

QEvent::Type thumbDeliverEventType() noexcept {
    static const int kType = QEvent::registerEventType();
    return static_cast<QEvent::Type>(kType);
}

class ThumbDeliverEvent final : public QEvent {
public:
    ThumbDeliverEvent(uint64_t gen, bool lod, QImage img, bool fail, bool cancel)
        : QEvent(thumbDeliverEventType()),
          generation(gen),
          isLod(lod),
          image(std::move(img)),
          failed(fail),
          cancelled(cancel) {}

    uint64_t generation = 0;
    bool isLod = false;
    QImage image;
    bool failed = false;
    bool cancelled = false;
};

QString extractThumbRegistryKey(const QString& sourceUrl) {
    static const QString kMiaoPrefix = QStringLiteral("image://miaopic-thumb/");
    static const QString kShortPrefix = QStringLiteral("image://thumb/");
    QString raw = sourceUrl;
    if (raw.startsWith(kMiaoPrefix, Qt::CaseInsensitive)) {
        raw = raw.mid(kMiaoPrefix.size());
    } else if (raw.startsWith(kShortPrefix, Qt::CaseInsensitive)) {
        raw = raw.mid(kShortPrefix.size());
    }
    return MediaRegistry::normalizeImageId(raw);
}

QString normalizeRustThumbKey(const QString& key) {
    static const QString kFolderPrefix = QStringLiteral("folder-preview/");
    if (key.startsWith(kFolderPrefix)) {
        return QStringLiteral("asset/") + key.mid(kFolderPrefix.size());
    }
    return key.contains(QLatin1Char('/')) ? key : (QStringLiteral("asset/") + key);
}

uint8_t parsePriorityCode(const QString& prio) noexcept {
    if (prio == QStringLiteral("med") || prio == QStringLiteral("medium") ||
        prio == QStringLiteral("1")) {
        return 1;
    }
    if (prio == QStringLiteral("low") || prio == QStringLiteral("2")) {
        return 2;
    }
    return 0;
}

}  // namespace

struct MasonryThumbItem::DeliveryGate {
    std::mutex mu;
    MasonryThumbItem* item = nullptr;
};

struct MasonryThumbItem::RustThumbCtx {
    std::shared_ptr<DeliveryGate> gate;
    std::shared_ptr<std::atomic_bool> cancelled;
    uint64_t generation = 0;
    bool isLod = false;

    static void onComplete(uint64_t /*taskId*/, MiaoFfiImageResult ffiRes,
                           void* userData) noexcept {
        FfiThumbGuard ffiGuard{ffiRes};
        try {
            std::unique_ptr<RustThumbCtx> ctx(static_cast<RustThumbCtx*>(userData));
            if (!ctx || !ctx->gate || QCoreApplication::instance() == nullptr) {
                return;
            }

            const bool wasCancelled =
                (ctx->cancelled && ctx->cancelled->load(std::memory_order_relaxed)) ||
                ffiRes.status.code == MiaoFfiErrorCode_Cancelled;

            QImage img;
            bool failed = false;
            if (!wasCancelled) {
                if (ffiRes.status.code == MiaoFfiErrorCode_Ok && ffiRes.rgba_ptr &&
                    ffiRes.width > 0 && ffiRes.height > 0) {
                    img = wrapRustRgba8Image(ffiRes.rgba_ptr, ffiRes.rgba_len, ffiRes.rgba_cap,
                                             ffiRes.rgba_arc_ctx, ffiRes.width, ffiRes.height,
                                             ffiRes.premultiplied);
                    failed = img.isNull();
                } else {
                    failed = true;
                }
            }
            ffiGuard.releaseNow();

            std::lock_guard<std::mutex> lock(ctx->gate->mu);
            if (ctx->gate->item != nullptr) {
                QCoreApplication::postEvent(
                    ctx->gate->item, new ThumbDeliverEvent(ctx->generation, ctx->isLod,
                                                           std::move(img), failed, wasCancelled));
            }
        } catch (...) {
            // 严禁 C++ 异常跨越 extern "C" 边界传播至 Rust 缩略图工作线程
        }
    }
};

MasonryThumbItem::MasonryThumbItem(QQuickItem* parent)
    : QQuickItem(parent), m_deliveryGate(std::make_shared<DeliveryGate>()) {
    setFlag(ItemHasContents, true);
    {
        std::lock_guard<std::mutex> lock(m_deliveryGate->mu);
        m_deliveryGate->item = this;
    }
    if (auto* colorCtrl = ColorController::singletonSlot()) {
        connect(colorCtrl, &ColorController::displayColorChanged, this, [this]() {
            if (m_active && m_ready) update();
        });
    }
}

MasonryThumbItem::~MasonryThumbItem() {
    if (m_deliveryGate) {
        std::lock_guard<std::mutex> lock(m_deliveryGate->mu);
        m_deliveryGate->item = nullptr;
    }
    cancelAllTasks();
    m_pendingImage = QImage();
}

void MasonryThumbItem::setActive(bool active) {
    if (m_active == active) return;
    m_active = active;
    emit configChanged();
    if (!m_active) {
        deactivateAndClear(true);
    } else {
        scheduleRequestSync();
    }
}

void MasonryThumbItem::setSourceUrl(const QString& url) {
    if (m_sourceUrl == url) return;
    m_sourceUrl = url;
    emit configChanged();
    if (m_sourceUrl.isEmpty()) {
        deactivateAndClear(true);
    } else if (m_active) {
        scheduleRequestSync();
    }
}

void MasonryThumbItem::setThumbMode(const QString& mode) {
    if (m_thumbMode == mode) return;
    m_thumbMode = mode;
    emit configChanged();
    if (m_active) scheduleRequestSync();
}

void MasonryThumbItem::setBucket(int bucket) {
    const int q = quantizeStandardBucket(bucket);
    if (m_bucket == q) return;
    m_bucket = q;
    emit configChanged();
    if (m_active) scheduleRequestSync();
}

void MasonryThumbItem::setThumbRevision(int rev) {
    if (m_thumbRevision == rev) return;
    m_thumbRevision = rev;
    emit configChanged();
    if (m_active) scheduleRequestSync();
}

void MasonryThumbItem::setPriority(const QString& prio) {
    if (m_priority == prio) return;
    m_priority = prio;
    emit configChanged();
}

void MasonryThumbItem::setDisplayEdge(int edge) {
    const int clamped = std::max(0, edge);
    if (m_displayEdge == clamped) return;
    m_displayEdge = clamped;
    emit configChanged();
    if (m_active) scheduleRequestSync();
}

void MasonryThumbItem::setCacheOnly(bool cacheOnly) {
    if (m_cacheOnly == cacheOnly) return;
    m_cacheOnly = cacheOnly;
    emit configChanged();
    if (m_active && !m_cacheOnly && !m_ready) {
        scheduleRequestSync();
    }
}

void MasonryThumbItem::setWantLod(bool wantLod) {
    if (m_wantLod == wantLod) return;
    m_wantLod = wantLod;
    emit configChanged();
    if (!m_wantLod) {
        cancelLodTask();
    } else if (m_active && m_ready && !m_lodLoaded) {
        scheduleRequestSync();
    }
}

void MasonryThumbItem::setLodEdge(int edge) {
    const int clamped = std::clamp(edge, 512, 2560);
    if (m_lodEdge == clamped) return;
    m_lodEdge = clamped;
    emit configChanged();
    if (m_active && m_ready && m_wantLod && m_requestedLodKey.lodEdge != m_lodEdge) {
        m_lodLoaded = false;
        scheduleRequestSync();
    }
}

void MasonryThumbItem::setFitMode(qreal fitMode) {
    if (std::abs(m_fitMode - fitMode) < 1e-4) return;
    m_fitMode = fitMode;
    emit renderParamsChanged();
    if (m_active && m_ready) update();
}

void MasonryThumbItem::setTopRadius(qreal radius) {
    if (std::abs(m_topRadius - radius) < 1e-4) return;
    m_topRadius = radius;
    emit renderParamsChanged();
    if (m_active && m_ready) update();
}

void MasonryThumbItem::setBottomRadius(qreal radius) {
    if (std::abs(m_bottomRadius - radius) < 1e-4) return;
    m_bottomRadius = radius;
    emit renderParamsChanged();
    if (m_active && m_ready) update();
}

void MasonryThumbItem::setLutSource(QQuickItem* item) {
    if (m_lutSource == item) return;
    m_lutSource = item;
    emit renderParamsChanged();
    if (m_active) update();
}

void MasonryThumbItem::setLutEnabled(bool enabled) {
    if (m_lutEnabled == enabled) return;
    m_lutEnabled = enabled;
    emit renderParamsChanged();
    if (m_active) update();
}

void MasonryThumbItem::scheduleRequestSync() {
    m_syncDirty = true;
    if (window() != nullptr && isVisible()) {
        polish();
    }
}

void MasonryThumbItem::updatePolish() {
    if (!m_syncDirty) return;
    m_syncDirty = false;
    syncRequestsNow();
}

void MasonryThumbItem::itemChange(ItemChange change, const ItemChangeData& value) {
    QQuickItem::itemChange(change, value);
    if (change == ItemSceneChange) {
        if (value.window != nullptr) {
            if (m_active && !m_sourceUrl.isEmpty() && (m_syncDirty || !m_ready || m_gpuLostNeedsReload)) {
                m_syncDirty = true;
                polish();
            }
        } else {
            cancelAllTasks();
            m_pendingImage = QImage();
        }
    } else if (change == ItemVisibleHasChanged) {
        if (!value.boolValue) {
            deactivateAndClear(true);
        } else if (m_active && !m_sourceUrl.isEmpty()) {
            m_syncDirty = true;
            if (window() != nullptr) polish();
        }
    }
}

void MasonryThumbItem::cancelBaseTask() {
    if (m_baseCancelled) {
        m_baseCancelled->store(true, std::memory_order_relaxed);
        m_baseCancelled.reset();
    }
    if (const uint64_t tid = m_baseTaskId.exchange(0, std::memory_order_acq_rel);
        tid > 0 && !m_rustCacheRootUtf8.isEmpty()) {
        miaopic_thumb_cancel(m_rustCacheRootUtf8.constData(), tid);
    }
    m_baseInFlight = false;
}

void MasonryThumbItem::cancelLodTask() {
    if (m_lodCancelled) {
        m_lodCancelled->store(true, std::memory_order_relaxed);
        m_lodCancelled.reset();
    }
    if (const uint64_t tid = m_lodTaskId.exchange(0, std::memory_order_acq_rel);
        tid > 0 && !m_rustCacheRootUtf8.isEmpty()) {
        miaopic_thumb_cancel(m_rustCacheRootUtf8.constData(), tid);
    }
    m_lodInFlight = false;
}

void MasonryThumbItem::cancelAllTasks() {
    cancelBaseTask();
    cancelLodTask();
}

void MasonryThumbItem::bumpGpuEpoch() {
    if (auto st = m_gpuState.lock()) {
        st->epoch.fetch_add(1, std::memory_order_acq_rel);
    }
}

void MasonryThumbItem::releaseGpuTextureAsync() {
    QQuickWindow* win = window();
    if (!win) return;
    auto st = m_gpuState.lock();
    if (!st) return;
    const uint64_t targetEpoch = st->epoch.fetch_add(1, std::memory_order_acq_rel) + 1;
    std::weak_ptr<ThumbGpuState> weakSt = st;
    win->scheduleRenderJob(
        QRunnable::create([weakSt, targetEpoch]() {
            if (auto locked = weakSt.lock()) {
                if (locked->epoch.load(std::memory_order_acquire) == targetEpoch) {
                    locked->clearOnRenderThread();
                }
            }
        }),
        QQuickWindow::BeforeSynchronizingStage);
}

void MasonryThumbItem::deactivateAndClear(bool releaseGpu) {
    m_syncDirty = false;
    cancelAllTasks();
    ++m_baseGen;
    ++m_lodGen;
    m_pendingImage = QImage();
    m_requestedBaseKey = {};
    m_requestedLodKey = {};
    m_requestedBaseCacheOnly = false;
    m_gpuLostNeedsReload = false;
    m_clearTexture = true;

    const bool statusDirty = m_ready || m_failed || m_decodedWidth != 0 || m_decodedHeight != 0 ||
                             m_lodLoaded;
    m_ready = false;
    m_failed = false;
    m_decodedWidth = 0;
    m_decodedHeight = 0;
    m_lodLoaded = false;
    if (statusDirty) emit statusChanged();

    if (releaseGpu) {
        releaseGpuTextureAsync();
    }
    update();
}

void MasonryThumbItem::syncRequestsNow() {
    if (!m_active || !isVisible() || m_sourceUrl.isEmpty()) {
        deactivateAndClear(true);
        return;
    }

    const BaseKey nextBase{m_sourceUrl, m_thumbMode, m_bucket, m_thumbRevision, m_displayEdge};
    const bool urlChanged = (nextBase.sourceUrl != m_requestedBaseKey.sourceUrl);
    const bool baseSpecChanged = (nextBase != m_requestedBaseKey);
    const bool retryAfterCacheOnly = (!m_cacheOnly && m_requestedBaseCacheOnly && !m_ready);
    const bool needBaseLaunch =
        baseSpecChanged || retryAfterCacheOnly || m_gpuLostNeedsReload ||
        (!m_ready && !m_failed && !m_baseInFlight);

    if (needBaseLaunch) {
        cancelBaseTask();
        cancelLodTask();
        m_requestedBaseKey = nextBase;
        m_requestedBaseCacheOnly = m_cacheOnly;
        m_requestedLodKey = {};
        m_lodLoaded = false;
        m_gpuLostNeedsReload = false;

        if (urlChanged) {
            m_pendingImage = QImage();
            m_clearTexture = true;
            const bool statusDirty =
                m_ready || m_failed || m_decodedWidth != 0 || m_decodedHeight != 0;
            m_ready = false;
            m_failed = false;
            m_decodedWidth = 0;
            m_decodedHeight = 0;
            if (statusDirty) emit statusChanged();
            update();
        }
        launchRequest(false);
    }

    if (m_ready && m_wantLod && m_lodEdge > 0 && m_thumbMode == QStringLiteral("quality")) {
        const LodKey nextLod{m_sourceUrl, m_bucket, m_thumbRevision, m_lodEdge};
        if (nextLod != m_requestedLodKey || (!m_lodLoaded && !m_lodInFlight)) {
            cancelLodTask();
            m_requestedLodKey = nextLod;
            m_lodLoaded = false;
            launchRequest(true);
        }
    }
}

void MasonryThumbItem::launchRequest(bool isLod) {
    MediaRegistry* registry = MediaRegistry::globalInstance();
    if (!registry) return;

    const QString key = extractThumbRegistryKey(m_sourceUrl);
    MediaSourceEntry entry;
    if (!registry->lookupSource(key, &entry) || entry.forceOffline) {
        if (!isLod) {
            m_ready = false;
            m_failed = true;
            emit statusChanged();
        }
        return;
    }

    const QByteArray aidUtf8 = normalizeRustThumbKey(key).toUtf8();
    const QByteArray srcUtf8 = entry.sourcePath.toUtf8();
    const QByteArray hashUtf8 = entry.fileHash.trimmed().toUtf8();
    m_rustCacheRootUtf8 = registry->cacheRoot().toUtf8();

    const uint32_t effBucket = static_cast<uint32_t>(quantizeStandardBucket(m_bucket));
    const uint8_t tierCode = (m_thumbMode == QStringLiteral("speed")) ? 0u : 1u;
    const uint32_t reqEdge =
        (!isLod && m_displayEdge > 0 && static_cast<uint32_t>(m_displayEdge) < effBucket)
            ? static_cast<uint32_t>(m_displayEdge)
            : 0u;
    const uint32_t lodMaxEdge =
        isLod ? static_cast<uint32_t>(std::clamp(m_lodEdge, 512, 2560)) : 0u;

    const MiaoFfiThumbRequest ffiReq{aidUtf8.constData(),
                                     srcUtf8.constData(),
                                     m_rustCacheRootUtf8.constData(),
                                     hashUtf8.isEmpty() ? nullptr : hashUtf8.constData(),
                                     effBucket,
                                     tierCode,
                                     registry->displayTier(),
                                     isLod ? static_cast<uint8_t>(0) : parsePriorityCode(m_priority),
                                     lodMaxEdge,
                                     reqEdge,
                                     !isLod && m_cacheOnly};

    const uint64_t gen = isLod ? (++m_lodGen) : (++m_baseGen);

    // 0ms 内存 LRU 同步快路径（updatePolish 紧接 updatePaintNode，当帧零延迟上传）
    MiaoFfiImageResult memHit = miaopic_thumb_try_mem_hit(ffiReq);
    {
        FfiThumbGuard memGuard{memHit};
        if (memHit.status.code == MiaoFfiErrorCode_Ok && memHit.rgba_ptr && memHit.width > 0 &&
            memHit.height > 0) {
            QImage image = wrapRustRgba8Image(memHit.rgba_ptr, memHit.rgba_len, memHit.rgba_cap,
                                              memHit.rgba_arc_ctx, memHit.width, memHit.height,
                                              memHit.premultiplied);
            memGuard.releaseNow();
            if (!image.isNull()) {
                handleDelivery(gen, isLod, std::move(image), false, false);
                return;
            }
        }
    }

    auto cancelFlag = std::make_shared<std::atomic_bool>(false);
    if (isLod) {
        m_lodCancelled = cancelFlag;
        m_lodInFlight = true;
    } else {
        m_baseCancelled = cancelFlag;
        m_baseInFlight = true;
    }

    auto* ctx = new RustThumbCtx{m_deliveryGate, std::move(cancelFlag), gen, isLod};
    const uint64_t tid =
        miaopic_thumb_submit_async(ffiReq, &RustThumbCtx::onComplete, ctx);
    if (isLod) {
        m_lodTaskId.store(tid, std::memory_order_release);
    } else {
        m_baseTaskId.store(tid, std::memory_order_release);
    }
}

bool MasonryThumbItem::event(QEvent* ev) {
    if (ev != nullptr && ev->type() == thumbDeliverEventType()) {
        auto* deliver = static_cast<ThumbDeliverEvent*>(ev);
        handleDelivery(deliver->generation, deliver->isLod, std::move(deliver->image),
                       deliver->failed, deliver->cancelled);
        return true;
    }
    return QQuickItem::event(ev);
}

void MasonryThumbItem::handleDelivery(uint64_t generation, bool isLod, QImage image, bool failed,
                                      bool cancelled) {
    if (isLod) {
        if (generation != m_lodGen) return;
        m_lodInFlight = false;
        m_lodTaskId.store(0, std::memory_order_release);
        if (!m_active || !isVisible() || !m_ready || !m_wantLod || cancelled || failed ||
            image.isNull()) {
            return;
        }
        const int prevShort = std::min(m_decodedWidth, m_decodedHeight);
        const int nextShort = std::min(image.width(), image.height());
        const int64_t prevArea =
            static_cast<int64_t>(m_decodedWidth) * static_cast<int64_t>(m_decodedHeight);
        const int64_t nextArea =
            static_cast<int64_t>(image.width()) * static_cast<int64_t>(image.height());
        // 防反向降级：LOD 新图的短边不得低于已上屏基础纹理，且短边或总像素面积必须有实质提升
        if (prevShort > 0 &&
            (nextShort < prevShort || (nextShort == prevShort && nextArea <= prevArea))) {
            m_lodLoaded = true;
            return;
        }
        m_decodedWidth = image.width();
        m_decodedHeight = image.height();
        m_pendingImage = std::move(image);
        ++m_pendingGen;
        m_clearTexture = false;
        m_gpuLostNeedsReload = false;
        m_lodLoaded = true;
        bumpGpuEpoch();
        emit statusChanged();
        update();
        return;
    }

    if (generation != m_baseGen) return;
    m_baseInFlight = false;
    m_baseTaskId.store(0, std::memory_order_release);
    if (!m_active || !isVisible() || cancelled) return;

    if (failed || image.isNull()) {
        if (!m_requestedBaseCacheOnly) {
            const bool changed = m_ready || !m_failed;
            m_ready = false;
            m_failed = true;
            if (changed) emit statusChanged();
        }
        return;
    }

    m_decodedWidth = image.width();
    m_decodedHeight = image.height();
    m_pendingImage = std::move(image);
    ++m_pendingGen;
    m_clearTexture = false;
    m_gpuLostNeedsReload = false;
    m_ready = true;
    m_failed = false;
    bumpGpuEpoch();
    emit statusChanged();
    update();

    if (m_wantLod && m_lodEdge > 0 && !m_lodLoaded && m_thumbMode == QStringLiteral("quality")) {
        scheduleRequestSync();
    }
}

void MasonryThumbItem::reloadAfterGpuReset() {
    if (!m_active || !isVisible() || m_sourceUrl.isEmpty()) return;
    if (!m_gpuLostNeedsReload) return;
    m_syncDirty = true;
    if (window() != nullptr) {
        polish();
    } else {
        syncRequestsNow();
    }
}

void MasonryThumbItem::releaseResources() {
    releaseGpuTextureAsync();
    if (m_active && m_ready) {
        m_gpuLostNeedsReload = true;
        m_lodLoaded = false;
        QMetaObject::invokeMethod(this, &MasonryThumbItem::reloadAfterGpuReset,
                                  Qt::QueuedConnection);
    }
}

QSGNode* MasonryThumbItem::updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) {
    Q_UNUSED(data);
    QQuickWindow* win = window();
    if (!m_active || !win || width() <= 0.0 || height() <= 0.0 || m_clearTexture) {
        delete oldNode;
        return nullptr;
    }

    auto* root = oldNode ? static_cast<ThumbRootNode*>(oldNode) : new ThumbRootNode();
    m_gpuState = root->state;

    bool uploadedNew = false;
    if (!m_pendingImage.isNull() && root->state->uploadedGen != m_pendingGen) {
        const qreal dpr = std::max<qreal>(1.0, win->effectiveDevicePixelRatio());
        const qreal physW = std::max<qreal>(1.0, width() * dpr);
        const qreal physH = std::max<qreal>(1.0, height() * dpr);
        // 仅当质量档且源像素显著超过显示物理尺寸（> 1.45×）时启用 Mipmap，避免常规缩略图额外生成 33% Mip 链与 RT 绑定
        const bool wantMipmap =
            (m_thumbMode == QStringLiteral("quality")) &&
            (static_cast<qreal>(m_pendingImage.width()) > physW * 1.45 ||
             static_cast<qreal>(m_pendingImage.height()) > physH * 1.45);

        QQuickWindow::CreateTextureOptions opts = QQuickWindow::TextureHasAlphaChannel;
        if (wantMipmap) {
            opts |= QQuickWindow::TextureHasMipmaps;
        }
        const QSize imgSize = m_pendingImage.size();
        std::unique_ptr<QSGTexture> nextTex(win->createTextureFromImage(m_pendingImage, opts));
        // 立刻释放 CPU QImage（Rust Arc<[u8]> 引用），由 QSGPlainTexture 在本帧渲染提交后释放，零卡片常驻 CPU 像素
        m_pendingImage = QImage();
        if (nextTex) {
            nextTex->setFiltering(QSGTexture::Linear);
            nextTex->setMipmapFiltering(wantMipmap ? QSGTexture::Linear : QSGTexture::None);
            nextTex->setHorizontalWrapMode(QSGTexture::ClampToEdge);
            nextTex->setVerticalWrapMode(QSGTexture::ClampToEdge);
            // 单槽位替换：LOD 就绪上传时立刻销毁旧 base 纹理
            root->state->tex = std::move(nextTex);
            root->state->texSize = imgSize;
            root->state->uploadedGen = m_pendingGen;
            uploadedNew = true;
        }
    }

    if (!root->state->tex) {
        if (m_ready && !m_gpuLostNeedsReload && !m_baseInFlight && m_pendingImage.isNull()) {
            m_gpuLostNeedsReload = true;
            QMetaObject::invokeMethod(this, &MasonryThumbItem::reloadAfterGpuReset,
                                      Qt::QueuedConnection);
        }
        return root;
    }

    const QRectF bounds(0.0, 0.0, width(), height());
    if (win->rhi() != nullptr) {
        if (root->state->fallbackNode) {
            root->removeChildNode(root->state->fallbackNode.get());
            root->state->fallbackNode.reset();
        }
        if (!root->state->rhiNode) {
            root->state->rhiNode = std::make_unique<SGRoundedThumbQuadNode>();
            root->state->rhiNode->setFlag(QSGNode::OwnedByParent, false);
            root->appendChildNode(root->state->rhiNode.get());
        }
        QSGTextureProvider* tp = (m_lutEnabled && m_lutSource && m_lutSource->isTextureProvider())
                                     ? m_lutSource->textureProvider()
                                     : nullptr;
        QSGTexture* lutTex = tp ? tp->texture() : nullptr;
        root->state->rhiNode->bindLutProvider(tp, m_lutEnabled);
        root->state->rhiNode->setQuadRect(bounds);
        root->state->rhiNode->syncMaterial(
            root->state->tex.get(), lutTex, static_cast<float>(width()),
            static_cast<float>(height()),
            static_cast<float>(std::max(1, root->state->texSize.width())),
            static_cast<float>(std::max(1, root->state->texSize.height())),
            static_cast<float>(m_fitMode), static_cast<float>(m_topRadius),
            static_cast<float>(m_bottomRadius), m_lutEnabled && lutTex != nullptr, uploadedNew);
    } else {
        if (root->state->rhiNode) {
            root->removeChildNode(root->state->rhiNode.get());
            root->state->rhiNode.reset();
        }
        if (!root->state->fallbackNode) {
            root->state->fallbackNode = std::make_unique<QSGSimpleTextureNode>();
            root->state->fallbackNode->setFlag(QSGNode::OwnedByParent, false);
            root->state->fallbackNode->setOwnsTexture(false);
            root->state->fallbackNode->setFiltering(QSGTexture::Linear);
            root->appendChildNode(root->state->fallbackNode.get());
        }
        root->state->fallbackNode->setTexture(root->state->tex.get());
        root->state->fallbackNode->setRect(bounds);
    }
    return root;
}

}  // namespace miaopic
