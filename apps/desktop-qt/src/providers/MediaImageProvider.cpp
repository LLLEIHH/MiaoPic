#include "providers/MediaImageProvider.h"

#include <QColorSpace>
#include <QCoreApplication>
#include <QElapsedTimer>
#include <QEvent>
#include <QQuickWindow>
#include <QRunnable>
#include <QSGTexture>
#include <QUrlQuery>

#include <algorithm>
#include <limits>
#include <mutex>

#include "miaopic_ffi.h"
#include "platform/DisplayTierProbe.h"

namespace miaopic {

namespace {

struct RustRgbaCleanup {
    uint8_t* ptr = nullptr;
    uintptr_t len = 0;
    uintptr_t cap = 0;
    void* arcCtx = nullptr;
};

void freeRustRgba(void* info) {
    auto* c = static_cast<RustRgbaCleanup*>(info);
    if (!c) return;
    if (c->arcCtx) {
        miaopic_ffi_rgba_arc_free(c->arcCtx);
    } else {
        const uintptr_t effectiveCap = (c->cap > 0) ? c->cap : c->len;
        miaopic_ffi_rgba_vec_free(c->ptr, c->len, effectiveCap);
    }
    delete c;
}

struct FfiImageGuard {
    MiaoFfiImageResult& res;
    bool armed = true;
    ~FfiImageGuard() { releaseNow(); }
    void releaseNow() noexcept {
        if (armed) {
            armed = false;
            miaopic_ffi_image_result_free(res);
        }
    }
};

QString statusNameForError(MiaoFfiErrorCode code) {
    switch (code) {
        case MiaoFfiErrorCode_VolumeOffline: return QStringLiteral("offline");
        case MiaoFfiErrorCode_DecodeFailed: return QStringLiteral("corrupt");
        case MiaoFfiErrorCode_UnsupportedFormat: return QStringLiteral("unsupported");
        case MiaoFfiErrorCode_Cancelled: return QStringLiteral("cancelled");
        default: return QStringLiteral("error");
    }
}

QString takeCString(const char* ptr) { return ptr ? QString::fromUtf8(ptr) : QString(); }

MediaLoadState makeStatusState(const QString& status, double elapsedMs = 0.0,
                               const QString& code = {}, const QString& msg = {}) {
    MediaLoadState st;
    st.status = status;
    st.elapsedMs = elapsedMs;
    st.errorCode = code;
    st.errorMessage = msg;
    return st;
}

uint32_t requestedEdgeFor(const QSize& size) {
    return (size.isValid() && (size.width() > 0 || size.height() > 0))
               ? static_cast<uint32_t>(std::max(size.width(), size.height()))
               : 0U;
}

uint32_t queryPreviewEdgeFor(const QString& rawId) {
    const qsizetype qIdx = rawId.indexOf(QLatin1Char('?'));
    if (qIdx < 0) return 0U;
    QString queryPart = rawId.mid(qIdx + 1);
    if (const qsizetype hIdx = queryPart.indexOf(QLatin1Char('#')); hIdx >= 0) {
        queryPart.truncate(hIdx);
    }
    const QUrlQuery uq(queryPart);
    bool ok = false;
    const int edge = uq.queryItemValue(QStringLiteral("edge")).toInt(&ok);
    return (ok && edge > 0) ? static_cast<uint32_t>(edge) : 0U;
}

/// 将 `MiaoFfiImageResult` 零拷贝移交为 `QImage`（支持预乘 Alpha 与只读 `Arc<[u8]>` 共享缓冲）。
QImage takeZeroCopyImage(MiaoFfiImageResult& ffiRes, double elapsedMs, MediaLoadState* outState) {
    QImage image = wrapRustRgba8Image(ffiRes.rgba_ptr, ffiRes.rgba_len, ffiRes.rgba_cap,
                                      ffiRes.rgba_arc_ctx, ffiRes.width, ffiRes.height,
                                      ffiRes.premultiplied);
    if (image.isNull()) return {};

    if (outState) {
        outState->status = QStringLiteral("ready");
        outState->width = image.width();
        outState->height = image.height();
        outState->naturalWidth = static_cast<int>(ffiRes.natural_width);
        outState->naturalHeight = static_cast<int>(ffiRes.natural_height);
        outState->colorMode = takeCString(ffiRes.color_mode);
        outState->bitDepth = static_cast<int>(ffiRes.bit_depth);
        outState->fromCache = ffiRes.from_cache;
        outState->isCropped = ffiRes.is_cropped;
        outState->thumbBucket = static_cast<int>(ffiRes.thumb_bucket);
        outState->thumbTier =
            ffiRes.thumb_tier == 0 ? QStringLiteral("speed") : QStringLiteral("quality");
        outState->upgradePending = ffiRes.upgrade_pending;
        outState->elapsedMs = elapsedMs;
    }
    return image;
}

QImage extractFfiImage(MiaoFfiImageResult& ffiRes, FfiImageGuard& guard, double elapsedMs,
                       const QString& nullBufferMsg, MediaLoadState* outState, QString* outError) {
    if (ffiRes.status.code != MiaoFfiErrorCode_Ok || !ffiRes.rgba_ptr || ffiRes.width == 0 ||
        ffiRes.height == 0) {
        const MediaLoadState st = makeStatusState(statusNameForError(ffiRes.status.code), elapsedMs,
                                                  takeCString(ffiRes.status.code_str),
                                                  takeCString(ffiRes.status.message));
        guard.releaseNow();
        if (outState) *outState = st;
        if (outError) *outError = st.errorCode + QStringLiteral(": ") + st.errorMessage;
        return {};
    }

    QImage image = takeZeroCopyImage(ffiRes, elapsedMs, outState);
    guard.releaseNow();
    if (image.isNull() && !nullBufferMsg.isEmpty()) {
        const MediaLoadState errSt = makeStatusState(
            QStringLiteral("error"), elapsedMs, QStringLiteral("ERR_DECODE_FAILED"), nullBufferMsg);
        if (outState) *outState = errSt;
        if (outError) *outError = errSt.errorCode + QStringLiteral(": ") + errSt.errorMessage;
    }
    return image;
}

struct ParsedThumbQuery {
    uint32_t bucket = 768;
    uint8_t tier = 1;
    uint8_t displayTier = 2;
    uint8_t priority = 0;
    uint32_t lodMaxEdge = 0;
    uint32_t requestedEdge = 0;
    bool memOnly = false;
    bool cacheOnly = false;
};

ParsedThumbQuery parseThumbQuery(const QString& rawId, const QSize& requestedSize,
                                 const MediaRegistry* registry) {
    ParsedThumbQuery q;
    if (registry) {
        q.tier = registry->thumbTier();
        q.displayTier = registry->displayTier();
        q.bucket = registry->recommendedBucket();
    }
    q.requestedEdge = requestedEdgeFor(requestedSize);

    bool hasExplicitBucket = false;
    if (const qsizetype qIdx = rawId.indexOf(QLatin1Char('?')); qIdx >= 0) {
        QString queryPart = rawId.mid(qIdx + 1);
        if (const qsizetype hIdx = queryPart.indexOf(QLatin1Char('#')); hIdx >= 0) {
            queryPart.truncate(hIdx);
        }
        const QUrlQuery uq(queryPart);
        auto lowerVal = [&uq](const QString& k) { return uq.queryItemValue(k).toLower(); };
        auto flagOn = [&](const QString& k) {
            const QString v = lowerVal(k);
            return v == QStringLiteral("1") || v == QStringLiteral("true");
        };
        auto posInt = [&uq](const QString& k) -> int {
            bool ok = false;
            const int v = uq.queryItemValue(k).toInt(&ok);
            return (ok && v > 0) ? v : 0;
        };

        if (uq.hasQueryItem(QStringLiteral("tier"))) {
            const QString t = lowerVal(QStringLiteral("tier"));
            q.tier = (t == QStringLiteral("speed") || t == QStringLiteral("0")) ? 0 : 1;
        }
        if (const int b = posInt(QStringLiteral("bucket")); b > 0) {
            q.bucket = static_cast<uint32_t>(quantizeStandardBucket(b));
            hasExplicitBucket = true;
        }
        if (const int lod = posInt(QStringLiteral("lod")); lod > 0) {
            q.lodMaxEdge = static_cast<uint32_t>(std::clamp(lod, 512, 2560));
        }
        if (const int edge = posInt(QStringLiteral("edge")); edge > 0 && q.requestedEdge == 0) {
            q.requestedEdge = static_cast<uint32_t>(std::clamp(edge, 128, 2048));
        }
        if (uq.hasQueryItem(QStringLiteral("prio"))) {
            const QString p = lowerVal(QStringLiteral("prio"));
            q.priority = (p == QStringLiteral("med") || p == QStringLiteral("medium") ||
                          p == QStringLiteral("1"))
                             ? 1
                             : ((p == QStringLiteral("low") || p == QStringLiteral("2")) ? 2 : 0);
        }
        q.memOnly = flagOn(QStringLiteral("memOnly"));
        q.cacheOnly = flagOn(QStringLiteral("cacheOnly"));
    }
    // 仅在无注册表上下文且未显式指定 bucket 时由 requestedEdge 推导磁盘桶；
    // 否则保持活跃 recommendedBucket，使 edge/sourceSize 仅做解码期显示缩放、避免次级小图污染低桶缓存。
    if (!hasExplicitBucket && registry == nullptr && q.requestedEdge > 0) {
        q.bucket = static_cast<uint32_t>(quantizeStandardBucket(static_cast<int>(q.requestedEdge)));
    }
    return q;
}

MiaoFfiImageResult resolvePreviewFastFfi(uint64_t taskId, const QString& absPath,
                                         const QString& cacheRoot, const QString& knownFileHash,
                                         uint32_t maxEdge) {
    const QByteArray srcUtf8 = absPath.toUtf8();
    const QByteArray cacheUtf8 = cacheRoot.toUtf8();
    const QByteArray hashUtf8 = knownFileHash.trimmed().toUtf8();
    return miaopic_media_resolve_preview_fast(
        taskId, srcUtf8.constData(), cacheUtf8.constData(),
        hashUtf8.isEmpty() ? nullptr : hashUtf8.constData(), maxEdge);
}

QString normalizeRustThumbKey(const QString& key) {
    static const QString kFolderPreviewPrefix = QStringLiteral("folder-preview/");
    if (key.startsWith(kFolderPreviewPrefix)) {
        return QStringLiteral("asset/") + key.mid(kFolderPreviewPrefix.size());
    }
    return key.contains(QLatin1Char('/')) ? key : (QStringLiteral("asset/") + key);
}

class ZeroCopyImageTextureFactory final : public QQuickTextureFactory {
public:
    explicit ZeroCopyImageTextureFactory(QImage image)
        : m_size(image.size()),
          m_byteCount(static_cast<int>(image.sizeInBytes())),
          m_image(std::move(image)) {}

    QSGTexture* createTexture(QQuickWindow* window) const override {
        // 不在 const 方法内篡改 m_image：满足多窗口/上下文丢失重传及 image() 只读不变量。
        return (window && !m_image.isNull()) ? window->createTextureFromImage(m_image) : nullptr;
    }

    [[nodiscard]] QSize textureSize() const override { return m_size; }
    [[nodiscard]] int textureByteCount() const override { return m_byteCount; }
    [[nodiscard]] QImage image() const override { return m_image; }

private:
    QSize m_size;
    int m_byteCount = 0;
    QImage m_image;
};

QEvent::Type mediaDeliverEventType() noexcept {
    static const int kType = QEvent::registerEventType();
    return static_cast<QEvent::Type>(kType);
}

class MediaDeliverEvent final : public QEvent {
public:
    MediaDeliverEvent(QImage img, QString err)
        : QEvent(mediaDeliverEventType()), image(std::move(img)), error(std::move(err)) {}

    QImage image;
    QString error;
};

}  // namespace

struct MediaImageResponse::DeliveryGate {
    std::mutex mu;
    MediaImageResponse* resp = nullptr;
    bool delivered = false;
};

struct RustThumbCallbackCtx {
    std::shared_ptr<MediaImageResponse::DeliveryGate> gate;
    std::shared_ptr<MediaRegistryState> registryState;
    std::shared_ptr<std::atomic_bool> cancelled;
    QString key;
    QElapsedTimer timer;

    static void onComplete(uint64_t /*taskId*/, MiaoFfiImageResult ffiRes,
                           void* userData) noexcept {
        FfiImageGuard ffiGuard{ffiRes};
        try {
            std::unique_ptr<RustThumbCallbackCtx> ctx(
                static_cast<RustThumbCallbackCtx*>(userData));
            if (!ctx) return;

            const bool trackState = ctx->registryState && ctx->registryState->isAlive() &&
                                    ctx->registryState->isStateTrackingEnabled();
            const double elapsedMs =
                (trackState && ctx->timer.isValid())
                    ? (static_cast<double>(ctx->timer.nsecsElapsed()) / 1'000'000.0)
                    : 0.0;
            MediaLoadState st;
            QString err;
            QImage image;
            if (ctx->cancelled->load(std::memory_order_relaxed)) {
                ffiGuard.releaseNow();
                if (trackState) st = makeStatusState(QStringLiteral("cancelled"), elapsedMs);
                err = QStringLiteral("ERR_CANCELLED: 缩略图任务已取消");
            } else {
                image = extractFfiImage(ffiRes, ffiGuard, elapsedMs,
                                        QStringLiteral("缩略图像素缓冲区无效或零拷贝封装失败"),
                                        trackState ? &st : nullptr, &err);
            }
            if (trackState) {
                ctx->registryState->updateState(ctx->key, QStringLiteral("thumb"), st);
            }
            MediaImageResponse::deliver(ctx->gate, std::move(image), std::move(err));
        } catch (...) {
            // 严禁 C++ 异常跨越 extern "C" 边界传播至 Rust 缩略图工作线程
        }
    }
};

void MediaImageResponse::deliver(const std::shared_ptr<DeliveryGate>& gate, QImage image,
                                 QString error) {
    // 通过互斥门控直接向响应对象所属线程（QQuickPixmapReader 工作线程或测试主线程）投递自定义事件：
    // 消除跨线程 QPointer TOCTOU UAF，并避免每张缩略图经由 GUI 主线程事件循环中转
    if (!gate || QCoreApplication::instance() == nullptr) return;
    std::lock_guard<std::mutex> lock(gate->mu);
    if (gate->resp == nullptr || gate->delivered) return;
    gate->delivered = true;
    QCoreApplication::postEvent(gate->resp,
                                new MediaDeliverEvent(std::move(image), std::move(error)));
}

MediaImageResponse::MediaImageResponse(MediaRegistry* registry, QThreadPool* pool,
                                       MediaResolveMode mode, QString rawId, QSize requestedSize)
    : m_cancelled(std::make_shared<std::atomic_bool>(false)),
      m_deliveryGate(std::make_shared<DeliveryGate>()),
      m_registryState(registry ? registry->sharedState() : nullptr) {
    {
        std::lock_guard<std::mutex> lock(m_deliveryGate->mu);
        m_deliveryGate->resp = this;
    }
    if (mode == MediaResolveMode::Thumb) {
        startThumbRequest(registry, rawId, requestedSize);
    } else {
        startPreviewRequest(registry, pool, rawId, requestedSize);
    }
}

MediaImageResponse::~MediaImageResponse() {
    // 先在互斥锁内将投递门控置空（早于 cancel() 与 ~QObject()），确保任意后台线程均不会再向析构中对象投递事件
    if (m_deliveryGate) {
        std::lock_guard<std::mutex> lock(m_deliveryGate->mu);
        m_deliveryGate->resp = nullptr;
    }
    cancel();
}

bool MediaImageResponse::event(QEvent* ev) {
    if (ev != nullptr && ev->type() == mediaDeliverEventType()) {
        auto* deliverEv = static_cast<MediaDeliverEvent*>(ev);
        complete(std::move(deliverEv->image), std::move(deliverEv->error));
        return true;
    }
    return QQuickImageResponse::event(ev);
}

bool MediaImageResponse::resolveSourceOrFail(MediaRegistry* registry, const QString& key,
                                             const QString& kind, MediaSourceEntry* outEntry) {
    if (!registry || !m_registryState || !m_registryState->isAlive()) {
        deliver(m_deliveryGate, {}, QStringLiteral("ERR_CANCELLED: 媒体服务未初始化或正在关闭"));
        return false;
    }
    auto failWith = [&](const MediaLoadState& st) {
        if (registry->isStateTrackingEnabled()) registry->updateState(key, kind, st);
        deliver(m_deliveryGate, {}, st.errorCode + QStringLiteral(": ") + st.errorMessage);
        return false;
    };
    if (!registry->lookupSource(key, outEntry)) {
        return failWith(makeStatusState(QStringLiteral("error"), 0.0,
                                        QStringLiteral("ERR_ASSET_NOT_FOUND"),
                                        QStringLiteral("未注册的素材标识: %1").arg(key)));
    }
    if (outEntry->forceOffline) {
        return failWith(makeStatusState(QStringLiteral("offline"), 0.0,
                                        QStringLiteral("ERR_VOLUME_OFFLINE"),
                                        QStringLiteral("素材所在磁盘卷已离线，元数据已保留")));
    }
    return true;
}

void MediaImageResponse::startPreviewRequest(MediaRegistry* registry, QThreadPool* pool,
                                             const QString& rawId, QSize requestedSize) {
    const QString key = MediaRegistry::normalizeImageId(rawId);
    MediaSourceEntry entry;
    // 先校验素材存在性与离线状态，再查内存预览缓存（避免离线/已删除素材被旧预览缓存短路）
    if (!resolveSourceOrFail(registry, key, QStringLiteral("preview"), &entry)) return;

    const uint32_t queryEdge = queryPreviewEdgeFor(rawId);
    const uint32_t reqEdge = (queryEdge > 0) ? queryEdge : requestedEdgeFor(requestedSize);
    const uint32_t effectiveEdge = (reqEdge == 0) ? 2560U : std::clamp(reqEdge, 256U, 8192U);
    if (effectiveEdge == 2560) {
        QImage cached;
        if (registry->lookupPreviewImage(key, &cached)) {
            deliver(m_deliveryGate, std::move(cached), {});
            return;
        }
    }

    const uint64_t sourceEpoch = m_registryState ? m_registryState->sourceEpoch() : 0;
    m_previewFlightKey = makeSdrPreviewFlightKey(key, effectiveEdge);
    auto gate = m_deliveryGate;
    uint64_t taskId = 0;
    std::shared_ptr<std::atomic_bool> taskCancelled;
    if (!registry->joinOrStartSdrPreview(
            m_previewFlightKey,
            {m_cancelled, [gate](QImage img, const MediaLoadState&, QString err) {
                 deliver(gate, std::move(img), std::move(err));
             }},
            &taskId, &taskCancelled)) {
        return;
    }

    QThreadPool* targetPool =
        pool ? pool : (registry->decodePool() ? registry->decodePool() : QThreadPool::globalInstance());
    targetPool->start(
        QRunnable::create([state = m_registryState, flightKey = m_previewFlightKey, key,
                           entry = std::move(entry), effectiveEdge, taskId, sourceEpoch,
                           taskCancelled = std::move(taskCancelled)]() {
            const QString kind = QStringLiteral("preview");
            if (!state || !state->isAlive()) return;
            const bool trackState = state->isStateTrackingEnabled();
            auto finishCancelled = [&](double ms, const QString& msg) {
                const MediaLoadState st =
                    trackState ? makeStatusState(QStringLiteral("cancelled"), ms) : MediaLoadState{};
                if (trackState) state->updateState(key, kind, st);
                state->finishSdrPreview(flightKey, taskId, {}, st, msg);
            };
            if (taskCancelled && taskCancelled->load(std::memory_order_relaxed)) {
                finishCancelled(0.0, QStringLiteral("ERR_CANCELLED: 请求已取消"));
                return;
            }
            if (trackState) state->updateState(key, kind, makeStatusState(QStringLiteral("loading")));

            QElapsedTimer timer;
            if (trackState) timer.start();
            MiaoFfiImageResult ffiRes = resolvePreviewFastFfi(
                taskId, entry.sourcePath, state->cacheRoot(), entry.fileHash, effectiveEdge);
            FfiImageGuard ffiGuard{ffiRes};
            const double elapsedMs =
                trackState ? (static_cast<double>(timer.nsecsElapsed()) / 1'000'000.0) : 0.0;

            if ((taskCancelled && taskCancelled->load(std::memory_order_relaxed)) ||
                ffiRes.status.code == MiaoFfiErrorCode_Cancelled) {
                ffiGuard.releaseNow();
                finishCancelled(elapsedMs, QStringLiteral("ERR_CANCELLED: 解码完成前请求已取消"));
                return;
            }

            MediaLoadState st;
            QString err;
            QImage image = extractFfiImage(
                ffiRes, ffiGuard, elapsedMs, QStringLiteral("预览像素缓冲区无效或零拷贝封装失败"),
                trackState ? &st : nullptr, &err);
            if (trackState) state->updateState(key, kind, st);
            if (image.isNull()) {
                state->finishSdrPreview(flightKey, taskId, {}, st, err);
                return;
            }
            if (effectiveEdge == 2560 && state->sourceEpoch() == sourceEpoch) {
                state->storePreviewImage(key, image);
            }
            state->finishSdrPreview(flightKey, taskId, image, st, {});
        }),
        2);
}

void MediaImageResponse::startThumbRequest(MediaRegistry* registry, const QString& rawId,
                                           QSize requestedSize) {
    const QString key = MediaRegistry::normalizeImageId(rawId);
    const QString kind = QStringLiteral("thumb");
    MediaSourceEntry entry;
    if (!resolveSourceOrFail(registry, key, kind, &entry)) return;

    const ParsedThumbQuery q = parseThumbQuery(rawId, requestedSize, registry);
    const QByteArray aidUtf8 = normalizeRustThumbKey(key).toUtf8();
    const QByteArray srcUtf8 = entry.sourcePath.toUtf8();
    const QByteArray hashUtf8 = entry.fileHash.trimmed().toUtf8();
    m_rustCacheRootUtf8 = registry->cacheRoot().toUtf8();

    const MiaoFfiThumbRequest ffiReq{aidUtf8.constData(),
                                     srcUtf8.constData(),
                                     m_rustCacheRootUtf8.constData(),
                                     hashUtf8.isEmpty() ? nullptr : hashUtf8.constData(),
                                     q.bucket,
                                     q.tier,
                                     q.displayTier,
                                     q.priority,
                                     q.lodMaxEdge,
                                     q.requestedEdge,
                                     q.cacheOnly};

    const bool trackState = registry->isStateTrackingEnabled();
    QElapsedTimer memTimer;
    if (trackState) memTimer.start();
    MiaoFfiImageResult memHit = miaopic_thumb_try_mem_hit(ffiReq);
    {
        FfiImageGuard memGuard{memHit};
        if (memHit.status.code == MiaoFfiErrorCode_Ok && memHit.rgba_ptr && memHit.width > 0 &&
            memHit.height > 0) {
            MediaLoadState ready;
            const double elapsedMs =
                trackState ? (static_cast<double>(memTimer.nsecsElapsed()) / 1'000'000.0) : 0.0;
            QImage image = takeZeroCopyImage(memHit, elapsedMs, trackState ? &ready : nullptr);
            memGuard.releaseNow();
            if (trackState) registry->updateState(key, kind, ready);
            deliver(m_deliveryGate, std::move(image), {});
            return;
        }
    }

    if (q.memOnly) {
        deliver(m_deliveryGate, {}, QStringLiteral("ERR_DEFERRED_SCROLL: 高速滚动暂缓磁盘解码"));
        return;
    }
    if (!q.cacheOnly && trackState) {
        registry->updateState(key, kind, makeStatusState(QStringLiteral("loading")));
    }

    auto* ctx = new RustThumbCallbackCtx{m_deliveryGate, m_registryState, m_cancelled, key, {}};
    if (trackState) ctx->timer.start();
    m_rustTaskId.store(miaopic_thumb_submit_async(ffiReq, &RustThumbCallbackCtx::onComplete, ctx),
                       std::memory_order_release);
}

QImage wrapRustRgba8Image(uint8_t*& ptr, uintptr_t& len, uintptr_t& cap, void*& arcCtx,
                          uint32_t width, uint32_t height, bool premultiplied) {
    const uint64_t expectedBytes =
        static_cast<uint64_t>(width) * static_cast<uint64_t>(height) * 4ULL;
    if (!ptr || width == 0 || height == 0 ||
        width > static_cast<uint32_t>(std::numeric_limits<int>::max() / 4) ||
        height > static_cast<uint32_t>(std::numeric_limits<int>::max()) ||
        static_cast<uint64_t>(len) < expectedBytes) {
        return {};
    }

    const bool isSharedArc = (arcCtx != nullptr);
    auto* cleanup = new RustRgbaCleanup{ptr, len, cap, arcCtx};
    const int imgW = static_cast<int>(width);
    const int imgH = static_cast<int>(height);
    const qsizetype stride = static_cast<qsizetype>(width) * 4;
    const QImage::Format fmt =
        premultiplied ? QImage::Format_RGBA8888_Premultiplied : QImage::Format_RGBA8888;

    // 共享 `Arc<[u8]>` 构造为只读 `const uchar*`，且不调用 `setColorSpace()` 避免 Qt 6 `detach()` 深拷贝。
    QImage image =
        isSharedArc ? QImage(static_cast<const uchar*>(ptr), imgW, imgH, stride, fmt,
                             &freeRustRgba, cleanup)
                    : QImage(ptr, imgW, imgH, stride, fmt, &freeRustRgba, cleanup);

    ptr = nullptr;
    len = 0;
    cap = 0;
    arcCtx = nullptr;
    if (image.isNull()) {
        freeRustRgba(cleanup);
        return {};
    }
    if (!isSharedArc) image.setColorSpace(QColorSpace::SRgb);
    return image;
}

QImage wrapRustRgba8Image(uint8_t*& ptr, uintptr_t& len, uintptr_t& cap, uint32_t width,
                          uint32_t height, bool premultiplied) {
    void* noArc = nullptr;
    return wrapRustRgba8Image(ptr, len, cap, noArc, width, height, premultiplied);
}

QImage toGrayscaleRgba8(const QImage& src) {
    if (src.isNull()) return {};
    const bool premul = (src.format() == QImage::Format_RGBA8888_Premultiplied);
    QImage out = (premul || src.format() == QImage::Format_RGBA8888)
                     ? src.copy()
                     : src.convertToFormat(QImage::Format_RGBA8888_Premultiplied);
    const bool isPremulOut = (out.format() == QImage::Format_RGBA8888_Premultiplied);
    const int h = out.height();
    const int w = out.width();
    for (int y = 0; y < h; ++y) {
        auto* px = out.scanLine(y);
        for (int x = 0; x < w; ++x, px += 4) {
            uint32_t luma = (54u * px[0] + 183u * px[1] + 19u * px[2] + 128u) >> 8;
            if (isPremulOut && luma > px[3]) luma = px[3];
            const auto g = static_cast<uchar>(luma);
            px[0] = px[1] = px[2] = g;
        }
    }
    return out;
}

bool decodeHdrEntrySync(const QString& sourcePath, uint32_t maxEdge, bool rawLinear,
                        uint64_t taskId, HdrPreviewEntry& outEntry, QString& outError) {
    const QByteArray pathUtf8 = sourcePath.toUtf8();
    MiaoFfiHdrImageResult res =
        taskId != 0
            ? miaopic_media_resolve_hdr_preview_cancellable(taskId, pathUtf8.constData(), maxEdge,
                                                            rawLinear)
            : miaopic_media_resolve_hdr_preview(pathUtf8.constData(), maxEdge, rawLinear);
    bool ok = false;
    const bool validMainDims =
        res.width > 0 && res.height > 0 &&
        res.width <= static_cast<uint32_t>(std::numeric_limits<int>::max() / 8) &&
        res.height <= static_cast<uint32_t>(std::numeric_limits<int>::max());
    if (res.status.code == MiaoFfiErrorCode_Ok && validMainDims) {
        const uint64_t mainPixels =
            static_cast<uint64_t>(res.width) * static_cast<uint64_t>(res.height);
        if (res.has_gain_map_dual && res.base_rgba8_ptr != nullptr &&
            res.gainmap_rgba8_ptr != nullptr && res.gainmap_width > 0 &&
            res.gainmap_height > 0 &&
            res.gainmap_width <= static_cast<uint32_t>(std::numeric_limits<int>::max() / 4) &&
            res.gainmap_height <= static_cast<uint32_t>(std::numeric_limits<int>::max()) &&
            mainPixels <= std::numeric_limits<uint64_t>::max() / 4ULL &&
            static_cast<uint64_t>(res.base_rgba8_len) >= mainPixels * 4ULL) {
            const uint64_t gmPixels = static_cast<uint64_t>(res.gainmap_width) *
                                      static_cast<uint64_t>(res.gainmap_height);
            if (gmPixels <= std::numeric_limits<uint64_t>::max() / 4ULL &&
                static_cast<uint64_t>(res.gainmap_rgba8_len) >= gmPixels * 4ULL) {
                ok = true;
                outEntry.isGainMapDual = true;
                outEntry.baseRgba8Bytes = std::make_shared<Rgba8Buffer>(
                    res.base_rgba8_ptr, res.base_rgba8_len, res.base_rgba8_cap);
                outEntry.gainMapSize = QSize(static_cast<int>(res.gainmap_width),
                                             static_cast<int>(res.gainmap_height));
                outEntry.gainMapRgba8Bytes = std::make_shared<Rgba8Buffer>(
                    res.gainmap_rgba8_ptr, res.gainmap_rgba8_len, res.gainmap_rgba8_cap);
                outEntry.gainMapParams.basePrimaries = static_cast<int32_t>(res.base_primaries);
                for (int i = 0; i < 3; ++i) {
                    outEntry.gainMapParams.gainMapMin[static_cast<size_t>(i)] =
                        res.gain_map_min[i];
                    outEntry.gainMapParams.gainMapMax[static_cast<size_t>(i)] =
                        res.gain_map_max[i];
                    outEntry.gainMapParams.gamma[static_cast<size_t>(i)] = res.gain_map_gamma[i];
                    outEntry.gainMapParams.offsetSdr[static_cast<size_t>(i)] =
                        res.gain_map_offset_sdr[i];
                    outEntry.gainMapParams.offsetHdr[static_cast<size_t>(i)] =
                        res.gain_map_offset_hdr[i];
                }
                outEntry.gainMapParams.hdrCapacityMin = res.hdr_capacity_min;
                outEntry.gainMapParams.hdrCapacityMax = res.hdr_capacity_max;
                res.base_rgba8_ptr = nullptr;
                res.base_rgba8_len = res.base_rgba8_cap = 0;
                res.gainmap_rgba8_ptr = nullptr;
                res.gainmap_rgba8_len = res.gainmap_rgba8_cap = 0;
            }
        } else if (res.rgba16f_ptr != nullptr &&
                   mainPixels <= std::numeric_limits<uint64_t>::max() / 8ULL &&
                   static_cast<uint64_t>(res.rgba16f_len) >= mainPixels * 4ULL) {
            ok = true;
            outEntry.isGainMapDual = false;
            outEntry.rgba16fBytes = std::make_shared<HdrPixelBuffer>(
                res.rgba16f_ptr, res.rgba16f_len, res.rgba16f_cap);
            res.rgba16f_ptr = nullptr;
            res.rgba16f_len = res.rgba16f_cap = 0;
        }
        if (ok) {
            outEntry.size = QSize(static_cast<int>(res.width), static_cast<int>(res.height));
            outEntry.hdrKind =
                res.hdr_kind != nullptr ? QString::fromUtf8(res.hdr_kind) : QStringLiteral("none");
            outEntry.profileLabel =
                res.profile_label != nullptr ? QString::fromUtf8(res.profile_label) : QString();
            outEntry.maxNits = res.max_nits;
            outEntry.bitDepth = static_cast<int>(res.bit_depth);
            outEntry.isHdr = res.is_hdr;
            outEntry.colorSpace = static_cast<int>(res.color_space);
        }
    }
    if (!ok) {
        outError = res.status.message != nullptr ? QString::fromUtf8(res.status.message)
                                                 : QStringLiteral("HDR 解码失败");
    }
    miaopic_ffi_hdr_image_result_free(res);
    return ok;
}

QImage decodeRustPreviewToImage(const QString& absPath, const QString& cacheRoot, uint32_t maxEdge,
                                MediaLoadState* outState, const QString& knownFileHash,
                                uint64_t taskId) {
    QElapsedTimer timer;
    timer.start();
    MiaoFfiImageResult ffiRes =
        resolvePreviewFastFfi(taskId, absPath, cacheRoot, knownFileHash, maxEdge);
    FfiImageGuard ffiGuard{ffiRes};
    return extractFfiImage(ffiRes, ffiGuard, static_cast<double>(timer.nsecsElapsed()) / 1'000'000.0,
                           QString(), outState, nullptr);
}

QQuickTextureFactory* MediaImageResponse::textureFactory() const {
    return m_image.isNull() ? nullptr : new ZeroCopyImageTextureFactory(m_image);
}

void MediaImageResponse::cancel() {
    m_cancelled->store(true, std::memory_order_relaxed);
    if (!m_previewFlightKey.isEmpty() && m_registryState) {
        m_registryState->cancelSdrPreviewWaiter(m_previewFlightKey, m_cancelled);
    }
    if (const uint64_t tid = m_rustTaskId.load(std::memory_order_acquire);
        tid > 0 && !m_rustCacheRootUtf8.isEmpty()) {
        miaopic_thumb_cancel(m_rustCacheRootUtf8.constData(), tid);
    }
}

void MediaImageResponse::complete(QImage image, QString error) {
    m_image = std::move(image);
    m_errorString = std::move(error);
    emit finished();
}

}  // namespace miaopic
