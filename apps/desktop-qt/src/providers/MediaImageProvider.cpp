#include "providers/MediaImageProvider.h"

#include <QColorSpace>
#include <QCoreApplication>
#include <QElapsedTimer>
#include <QMetaObject>
#include <QPointer>
#include <QQuickWindow>
#include <QRunnable>
#include <QSGTexture>
#include <QUrlQuery>

#include <algorithm>
#include <cstdint>
#include <functional>
#include <limits>

#include "miaopic_ffi.h"
#include "platform/DisplayTierProbe.h"

namespace miaopic {

namespace {

struct RustRgbaCleanup {
    uint8_t* ptr = nullptr;
    uintptr_t len = 0;
    void* arcCtx = nullptr;
};

void freeRustRgba(void* info) {
    auto* cleanup = static_cast<RustRgbaCleanup*>(info);
    if (cleanup != nullptr) {
        if (cleanup->arcCtx != nullptr) {
            miaopic_ffi_rgba_arc_free(cleanup->arcCtx);
        } else {
            miaopic_ffi_rgba_free(cleanup->ptr, cleanup->len);
        }
        delete cleanup;
    }
}

QString statusNameForError(MiaoFfiErrorCode code) {
    switch (code) {
        case MiaoFfiErrorCode_VolumeOffline:
            return QStringLiteral("offline");
        case MiaoFfiErrorCode_DecodeFailed:
            return QStringLiteral("corrupt");
        case MiaoFfiErrorCode_UnsupportedFormat:
            return QStringLiteral("unsupported");
        case MiaoFfiErrorCode_Cancelled:
            return QStringLiteral("cancelled");
        default:
            return QStringLiteral("error");
    }
}

QString takeCString(const char* ptr) {
    return ptr != nullptr ? QString::fromUtf8(ptr) : QString();
}

/// 将 `MiaoFfiImageResult` 零拷贝移交为 `QImage`（支持 `RGBA8888_Premultiplied` 与只读 `Arc<[u8]>` 共享缓冲）。
QImage takeZeroCopyImage(MiaoFfiImageResult& ffiRes, double elapsedMs, MediaLoadState* outState) {
    const uint64_t expectedBytes =
        static_cast<uint64_t>(ffiRes.width) * static_cast<uint64_t>(ffiRes.height) * 4ULL;
    if (ffiRes.rgba_ptr == nullptr || ffiRes.width == 0 || ffiRes.height == 0 ||
        ffiRes.width > static_cast<uint32_t>(std::numeric_limits<int>::max() / 4) ||
        ffiRes.height > static_cast<uint32_t>(std::numeric_limits<int>::max()) ||
        static_cast<uint64_t>(ffiRes.rgba_len) < expectedBytes) {
        return {};
    }

    auto* cleanup = new RustRgbaCleanup{ffiRes.rgba_ptr, ffiRes.rgba_len, ffiRes.rgba_arc_ctx};
    const int imgW = static_cast<int>(ffiRes.width);
    const int imgH = static_cast<int>(ffiRes.height);
    const qsizetype stride = static_cast<qsizetype>(ffiRes.width) * 4;
    const QImage::Format fmt =
        ffiRes.premultiplied ? QImage::Format_RGBA8888_Premultiplied : QImage::Format_RGBA8888;

    // 共享 `Arc<[u8]>` 必须构造为只读 `const uchar*`（`ro_data = true`）杜绝可变别名 UB；
    // 且不对只读共享缓冲调用 `setColorSpace()`，避免 Qt 6 `detach()` 触发整图深拷贝。
    QImage image =
        (ffiRes.rgba_arc_ctx != nullptr)
            ? QImage(static_cast<const uchar*>(ffiRes.rgba_ptr), imgW, imgH, stride, fmt,
                     &freeRustRgba, cleanup)
            : QImage(ffiRes.rgba_ptr, imgW, imgH, stride, fmt, &freeRustRgba, cleanup);

    if (image.isNull()) {
        freeRustRgba(cleanup);
        ffiRes.rgba_ptr = nullptr;
        ffiRes.rgba_len = 0;
        ffiRes.rgba_arc_ctx = nullptr;
        return {};
    }

    if (ffiRes.rgba_arc_ctx == nullptr) {
        image.setColorSpace(QColorSpace::SRgb);
    }

    // 像素所有权已移交 QImage，置空后再释放元数据字符串
    ffiRes.rgba_ptr = nullptr;
    ffiRes.rgba_len = 0;
    ffiRes.rgba_arc_ctx = nullptr;

    if (outState != nullptr) {
        outState->status = QStringLiteral("ready");
        outState->width = imgW;
        outState->height = imgH;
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
    if (registry != nullptr) {
        q.tier = registry->thumbTier();
        q.displayTier = registry->displayTier();
        q.bucket = registry->recommendedBucket();
    }

    if (requestedSize.isValid() && (requestedSize.width() > 0 || requestedSize.height() > 0)) {
        q.requestedEdge =
            static_cast<uint32_t>(std::max(requestedSize.width(), requestedSize.height()));
    }

    bool hasExplicitBucket = false;
    const qsizetype qIdx = rawId.indexOf(QLatin1Char('?'));
    if (qIdx >= 0) {
        QString queryPart = rawId.mid(qIdx + 1);
        const qsizetype hashIdx = queryPart.indexOf(QLatin1Char('#'));
        if (hashIdx >= 0) {
            queryPart.truncate(hashIdx);
        }
        const QUrlQuery uq(queryPart);
        if (uq.hasQueryItem(QStringLiteral("tier"))) {
            const QString t = uq.queryItemValue(QStringLiteral("tier")).toLower();
            q.tier = (t == QStringLiteral("speed") || t == QStringLiteral("0")) ? 0 : 1;
        }
        if (uq.hasQueryItem(QStringLiteral("bucket"))) {
            bool ok = false;
            const int b = uq.queryItemValue(QStringLiteral("bucket")).toInt(&ok);
            if (ok && b > 0) {
                q.bucket = static_cast<uint32_t>(quantizeStandardBucket(b));
                hasExplicitBucket = true;
            }
        }
        if (uq.hasQueryItem(QStringLiteral("lod"))) {
            bool ok = false;
            const int lod = uq.queryItemValue(QStringLiteral("lod")).toInt(&ok);
            if (ok && lod > 0) {
                q.lodMaxEdge = static_cast<uint32_t>(std::clamp(lod, 512, 2560));
            }
        }
        if (uq.hasQueryItem(QStringLiteral("prio"))) {
            const QString p = uq.queryItemValue(QStringLiteral("prio")).toLower();
            if (p == QStringLiteral("med") || p == QStringLiteral("medium") ||
                p == QStringLiteral("1")) {
                q.priority = 1;
            } else if (p == QStringLiteral("low") || p == QStringLiteral("2")) {
                q.priority = 2;
            } else {
                q.priority = 0;
            }
        }
        if (uq.hasQueryItem(QStringLiteral("memOnly"))) {
            const QString m = uq.queryItemValue(QStringLiteral("memOnly")).toLower();
            q.memOnly = (m == QStringLiteral("1") || m == QStringLiteral("true"));
        }
        if (uq.hasQueryItem(QStringLiteral("cacheOnly"))) {
            const QString c = uq.queryItemValue(QStringLiteral("cacheOnly")).toLower();
            q.cacheOnly = (c == QStringLiteral("1") || c == QStringLiteral("true"));
        }
    }
    if (!hasExplicitBucket && q.requestedEdge > 0) {
        q.bucket = static_cast<uint32_t>(quantizeStandardBucket(static_cast<int>(q.requestedEdge)));
    }
    return q;
}

void deliverToResponse(QPointer<MediaImageResponse> resp, QImage image, QString error,
                       std::function<void(MediaImageResponse*, QImage, QString)> fn) {
    // 投递至长生命周期的 GUI 应用实例，仅在主线程回调内解引用 QPointer（彻底消除跨线程 TOCTOU UAF）
    QObject* dispatcher = QCoreApplication::instance();
    if (dispatcher == nullptr) {
        return;
    }
    QMetaObject::invokeMethod(
        dispatcher,
        [resp, img = std::move(image), err = std::move(error), fn = std::move(fn)]() mutable {
            if (resp) {
                fn(resp.data(), std::move(img), std::move(err));
            }
        },
        Qt::QueuedConnection);
}

}  // namespace

struct RustThumbCallbackCtx {
    QPointer<MediaImageResponse> response;
    std::shared_ptr<MediaRegistryState> registryState;
    std::shared_ptr<std::atomic_bool> cancelled;
    QString key;
    QElapsedTimer timer;

    static void onComplete(uint64_t /*taskId*/, MiaoFfiImageResult ffiRes, void* userData) {
        std::unique_ptr<RustThumbCallbackCtx> ctx(static_cast<RustThumbCallbackCtx*>(userData));
        if (!ctx) {
            miaopic_ffi_image_result_free(ffiRes);
            return;
        }
        const double elapsedMs = static_cast<double>(ctx->timer.nsecsElapsed()) / 1'000'000.0;
        const QString kind = QStringLiteral("thumb");

        if (ctx->cancelled->load(std::memory_order_relaxed)) {
            miaopic_ffi_image_result_free(ffiRes);
            if (ctx->registryState && ctx->registryState->isAlive()) {
                MediaLoadState st;
                st.status = QStringLiteral("cancelled");
                st.elapsedMs = elapsedMs;
                ctx->registryState->updateState(ctx->key, kind, st);
            }
            deliverToResponse(
                ctx->response, {}, QStringLiteral("ERR_CANCELLED: 缩略图任务已取消"),
                [](MediaImageResponse* r, QImage img, QString err) {
                    r->complete(std::move(img), std::move(err));
                });
            return;
        }

        if (ffiRes.status.code != MiaoFfiErrorCode_Ok || ffiRes.rgba_ptr == nullptr ||
            ffiRes.width == 0 || ffiRes.height == 0) {
            MediaLoadState st;
            st.status = statusNameForError(ffiRes.status.code);
            st.errorCode = takeCString(ffiRes.status.code_str);
            st.errorMessage = takeCString(ffiRes.status.message);
            st.elapsedMs = elapsedMs;
            miaopic_ffi_image_result_free(ffiRes);
            if (ctx->registryState && ctx->registryState->isAlive()) {
                ctx->registryState->updateState(ctx->key, kind, st);
            }
            deliverToResponse(
                ctx->response, {}, st.errorCode + QStringLiteral(": ") + st.errorMessage,
                [](MediaImageResponse* r, QImage img, QString err) {
                    r->complete(std::move(img), std::move(err));
                });
            return;
        }

        MediaLoadState ready;
        QImage image = takeZeroCopyImage(ffiRes, elapsedMs, &ready);
        miaopic_ffi_image_result_free(ffiRes);

        if (image.isNull()) {
            ready.status = QStringLiteral("error");
            ready.errorCode = QStringLiteral("ERR_DECODE_FAILED");
            ready.errorMessage = QStringLiteral("缩略图像素缓冲区无效或零拷贝封装失败");
            ready.elapsedMs = elapsedMs;
            if (ctx->registryState && ctx->registryState->isAlive()) {
                ctx->registryState->updateState(ctx->key, kind, ready);
            }
            deliverToResponse(
                ctx->response, {}, ready.errorCode + QStringLiteral(": ") + ready.errorMessage,
                [](MediaImageResponse* r, QImage img, QString err) {
                    r->complete(std::move(img), std::move(err));
                });
            return;
        }

        if (ctx->registryState && ctx->registryState->isAlive()) {
            ctx->registryState->updateState(ctx->key, kind, ready);
        }
        deliverToResponse(
            ctx->response, std::move(image), {},
            [](MediaImageResponse* r, QImage img, QString err) {
                r->complete(std::move(img), std::move(err));
            });
    }
};

/// 预览图后台线程池解码任务（Singleflight leader：一次解码服务所有同图等待者，支持原子取消与已知哈希快路径）。
class MediaDecodeTask final : public QRunnable {
public:
    MediaDecodeTask(std::shared_ptr<MediaRegistryState> registryState, QString flightKey,
                    QString key, MediaSourceEntry entry, uint32_t effectiveEdge, uint64_t taskId,
                    std::shared_ptr<std::atomic_bool> taskCancelled)
        : m_registryState(std::move(registryState)),
          m_flightKey(std::move(flightKey)),
          m_key(std::move(key)),
          m_entry(std::move(entry)),
          m_effectiveEdge(effectiveEdge),
          m_taskId(taskId),
          m_taskCancelled(std::move(taskCancelled)) {
        setAutoDelete(true);
    }

    void run() override {
        const QString kind = QStringLiteral("preview");
        if (!m_registryState || !m_registryState->isAlive()) {
            return;
        }

        if (m_taskCancelled && m_taskCancelled->load(std::memory_order_relaxed)) {
            MediaLoadState st;
            st.status = QStringLiteral("cancelled");
            m_registryState->updateState(m_key, kind, st);
            m_registryState->finishSdrPreview(m_flightKey, m_taskId, {}, st,
                                              QStringLiteral("ERR_CANCELLED: 请求已取消"));
            return;
        }

        {
            MediaLoadState loading;
            loading.status = QStringLiteral("loading");
            m_registryState->updateState(m_key, kind, loading);
        }

        QElapsedTimer timer;
        timer.start();

        const QByteArray srcUtf8 = m_entry.sourcePath.toUtf8();
        const QByteArray cacheUtf8 = m_registryState->cacheRoot().toUtf8();
        const QByteArray knownHashUtf8 = m_entry.fileHash.trimmed().toUtf8();
        const char* knownHashPtr = knownHashUtf8.isEmpty() ? nullptr : knownHashUtf8.constData();

        MiaoFfiImageResult ffiRes = miaopic_media_resolve_preview_fast(
            m_taskId, srcUtf8.constData(), cacheUtf8.constData(), knownHashPtr, m_effectiveEdge);
        const double elapsedMs = static_cast<double>(timer.nsecsElapsed()) / 1'000'000.0;

        if ((m_taskCancelled && m_taskCancelled->load(std::memory_order_relaxed)) ||
            ffiRes.status.code == MiaoFfiErrorCode_Cancelled) {
            miaopic_ffi_image_result_free(ffiRes);
            MediaLoadState st;
            st.status = QStringLiteral("cancelled");
            st.elapsedMs = elapsedMs;
            m_registryState->updateState(m_key, kind, st);
            m_registryState->finishSdrPreview(m_flightKey, m_taskId, {}, st,
                                              QStringLiteral("ERR_CANCELLED: 解码完成前请求已取消"));
            return;
        }

        if (ffiRes.status.code != MiaoFfiErrorCode_Ok || ffiRes.rgba_ptr == nullptr ||
            ffiRes.width == 0 || ffiRes.height == 0) {
            MediaLoadState st;
            st.status = statusNameForError(ffiRes.status.code);
            st.errorCode = takeCString(ffiRes.status.code_str);
            st.errorMessage = takeCString(ffiRes.status.message);
            st.elapsedMs = elapsedMs;
            miaopic_ffi_image_result_free(ffiRes);
            m_registryState->updateState(m_key, kind, st);
            m_registryState->finishSdrPreview(m_flightKey, m_taskId, {}, st,
                                              st.errorCode + QStringLiteral(": ") + st.errorMessage);
            return;
        }

        MediaLoadState ready;
        QImage image = takeZeroCopyImage(ffiRes, elapsedMs, &ready);
        miaopic_ffi_image_result_free(ffiRes);

        if (image.isNull()) {
            ready.status = QStringLiteral("error");
            ready.errorCode = QStringLiteral("ERR_DECODE_FAILED");
            ready.errorMessage = QStringLiteral("预览像素缓冲区无效或零拷贝封装失败");
            ready.elapsedMs = elapsedMs;
            m_registryState->updateState(m_key, kind, ready);
            m_registryState->finishSdrPreview(
                m_flightKey, m_taskId, {}, ready,
                ready.errorCode + QStringLiteral(": ") + ready.errorMessage);
            return;
        }

        m_registryState->updateState(m_key, kind, ready);
        if (m_effectiveEdge == 2560) {
            m_registryState->storePreviewImage(m_key, image);
        }
        m_registryState->finishSdrPreview(m_flightKey, m_taskId, image, ready, {});
    }

private:
    std::shared_ptr<MediaRegistryState> m_registryState;
    QString m_flightKey;
    QString m_key;
    MediaSourceEntry m_entry;
    uint32_t m_effectiveEdge = 2560;
    uint64_t m_taskId = 0;
    std::shared_ptr<std::atomic_bool> m_taskCancelled;
};

MediaImageResponse::MediaImageResponse(MediaRegistry* registry, QThreadPool* pool,
                                       MediaResolveMode mode, QString rawId, QSize requestedSize)
    : m_cancelled(std::make_shared<std::atomic_bool>(false)),
      m_registryState(registry != nullptr ? registry->sharedState() : nullptr) {
    if (mode == MediaResolveMode::Thumb) {
        startThumbRequest(registry, rawId, requestedSize);
        return;
    }

    const QString key = MediaRegistry::normalizeImageId(rawId);
    const QString kind = QStringLiteral("preview");
    if (registry == nullptr) {
        deliverToResponse(
            this, {}, QStringLiteral("ERR_UNKNOWN: MediaRegistry 未初始化"),
            [](MediaImageResponse* r, QImage img, QString err) {
                r->complete(std::move(img), std::move(err));
            });
        return;
    }

    const uint32_t maxEdge =
        (requestedSize.isValid() && (requestedSize.width() > 0 || requestedSize.height() > 0))
            ? static_cast<uint32_t>(std::max(requestedSize.width(), requestedSize.height()))
            : 0;
    const uint32_t effectiveEdge = (maxEdge == 0) ? 2560U : maxEdge;

    if (effectiveEdge == 2560) {
        QImage cached;
        if (registry->lookupPreviewImage(key, &cached)) {
            deliverToResponse(
                this, std::move(cached), {},
                [](MediaImageResponse* r, QImage img, QString err) {
                    r->complete(std::move(img), std::move(err));
                });
            return;
        }
    }

    MediaSourceEntry entry;
    if (!registry->lookupSource(key, &entry)) {
        MediaLoadState st;
        st.status = QStringLiteral("error");
        st.errorCode = QStringLiteral("ERR_ASSET_NOT_FOUND");
        st.errorMessage = QStringLiteral("未注册的素材标识: %1").arg(key);
        registry->updateState(key, kind, st);
        deliverToResponse(
            this, {}, st.errorCode + QStringLiteral(": ") + st.errorMessage,
            [](MediaImageResponse* r, QImage img, QString err) {
                r->complete(std::move(img), std::move(err));
            });
        return;
    }

    if (entry.forceOffline) {
        MediaLoadState st;
        st.status = QStringLiteral("offline");
        st.errorCode = QStringLiteral("ERR_VOLUME_OFFLINE");
        st.errorMessage = QStringLiteral("素材所在磁盘卷已离线，元数据已保留");
        registry->updateState(key, kind, st);
        deliverToResponse(
            this, {}, st.errorCode + QStringLiteral(": ") + st.errorMessage,
            [](MediaImageResponse* r, QImage img, QString err) {
                r->complete(std::move(img), std::move(err));
            });
        return;
    }

    m_previewFlightKey = makeSdrPreviewFlightKey(key, effectiveEdge);
    QPointer<MediaImageResponse> self(this);
    MediaRegistry::SdrPreviewWaiter waiter;
    waiter.cancelled = m_cancelled;
    waiter.onDone = [self](QImage img, const MediaLoadState&, QString err) {
        deliverToResponse(
            self, std::move(img), std::move(err),
            [](MediaImageResponse* r, QImage doneImg, QString doneErr) {
                r->complete(std::move(doneImg), std::move(doneErr));
            });
    };

    uint64_t taskId = 0;
    std::shared_ptr<std::atomic_bool> taskCancelled;
    if (!registry->joinOrStartSdrPreview(m_previewFlightKey, std::move(waiter), &taskId,
                                         &taskCancelled)) {
        // 已有同图预热/解码正在进行，直接合流等待，0 重复解码
        return;
    }

    auto* task = new MediaDecodeTask(m_registryState, m_previewFlightKey, key, std::move(entry),
                                     effectiveEdge, taskId, std::move(taskCancelled));
    QThreadPool* targetPool =
        pool != nullptr ? pool : (registry->decodePool() != nullptr ? registry->decodePool()
                                                                    : QThreadPool::globalInstance());
    targetPool->start(task, 2);
}

void MediaImageResponse::startThumbRequest(MediaRegistry* registry, const QString& rawId,
                                           QSize requestedSize) {
    const QString key = MediaRegistry::normalizeImageId(rawId);
    const QString kind = QStringLiteral("thumb");

    if (registry == nullptr) {
        deliverToResponse(
            this, {}, QStringLiteral("ERR_UNKNOWN: MediaRegistry 未初始化"),
            [](MediaImageResponse* r, QImage img, QString err) {
                r->complete(std::move(img), std::move(err));
            });
        return;
    }

    MediaSourceEntry entry;
    if (!registry->lookupSource(key, &entry)) {
        MediaLoadState st;
        st.status = QStringLiteral("error");
        st.errorCode = QStringLiteral("ERR_ASSET_NOT_FOUND");
        st.errorMessage = QStringLiteral("未注册的素材标识: %1").arg(key);
        registry->updateState(key, kind, st);
        deliverToResponse(
            this, {}, st.errorCode + QStringLiteral(": ") + st.errorMessage,
            [](MediaImageResponse* r, QImage img, QString err) {
                r->complete(std::move(img), std::move(err));
            });
        return;
    }

    if (entry.forceOffline) {
        MediaLoadState st;
        st.status = QStringLiteral("offline");
        st.errorCode = QStringLiteral("ERR_VOLUME_OFFLINE");
        st.errorMessage = QStringLiteral("素材所在磁盘卷已离线，元数据已保留");
        registry->updateState(key, kind, st);
        deliverToResponse(
            this, {}, st.errorCode + QStringLiteral(": ") + st.errorMessage,
            [](MediaImageResponse* r, QImage img, QString err) {
                r->complete(std::move(img), std::move(err));
            });
        return;
    }

    const ParsedThumbQuery q = parseThumbQuery(rawId, requestedSize, registry);
    // 统一将 `folder-preview/{id}` 与短协议 `image://thumb/{id}` 归一化为 `asset/{id}`，
    // 与主画廊卡片及后台预生成共享同一 Rust 内存 LRU 与 SQLite 索引键（零重复解码、切目录 0ms 命中）。
    QString rustAssetKey;
    static const QString kFolderPreviewPrefix = QStringLiteral("folder-preview/");
    if (key.startsWith(kFolderPreviewPrefix)) {
        rustAssetKey = QStringLiteral("asset/") + key.mid(kFolderPreviewPrefix.size());
    } else if (key.contains(QLatin1Char('/'))) {
        rustAssetKey = key;
    } else {
        rustAssetKey = QStringLiteral("asset/") + key;
    }
    const QByteArray aidUtf8 = rustAssetKey.toUtf8();
    const QByteArray srcUtf8 = entry.sourcePath.toUtf8();
    const QByteArray knownHashUtf8 = entry.fileHash.trimmed().toUtf8();
    const char* knownHashPtr = knownHashUtf8.isEmpty() ? nullptr : knownHashUtf8.constData();
    m_rustCacheRootUtf8 = registry->cacheRoot().toUtf8();

    const MiaoFfiThumbRequest ffiReq{
        aidUtf8.constData(),
        srcUtf8.constData(),
        m_rustCacheRootUtf8.constData(),
        knownHashPtr,
        q.bucket,
        q.tier,
        q.displayTier,
        q.priority,
        q.lodMaxEdge,
        q.requestedEdge,
        q.cacheOnly,
    };

    // 1) 0ms 同步探测 Rust 内存 LRU（零拷贝命中直接投递，不进工作队列）
    QElapsedTimer memTimer;
    memTimer.start();
    MiaoFfiImageResult memHit = miaopic_thumb_try_mem_hit(ffiReq);
    if (memHit.status.code == MiaoFfiErrorCode_Ok && memHit.rgba_ptr != nullptr &&
        memHit.width > 0 && memHit.height > 0) {
        const double elapsedMs = static_cast<double>(memTimer.nsecsElapsed()) / 1'000'000.0;
        MediaLoadState ready;
        QImage image = takeZeroCopyImage(memHit, elapsedMs, &ready);
        miaopic_ffi_image_result_free(memHit);
        registry->updateState(key, kind, ready);
        deliverToResponse(
            this, std::move(image), {},
            [](MediaImageResponse* r, QImage img, QString err) {
                r->complete(std::move(img), std::move(err));
            });
        return;
    }
    miaopic_ffi_image_result_free(memHit);

    // 1.5) 高速滚动/拖拽滚动条期间仅允许 0ms 内存 LRU 命中，未命中则暂缓磁盘/原图解码，彻底消除过境解码风暴
    if (q.memOnly) {
        deliverToResponse(
            this, {}, QStringLiteral("ERR_DEFERRED_SCROLL: 高速滚动暂缓磁盘解码"),
            [](MediaImageResponse* r, QImage img, QString err) {
                r->complete(std::move(img), std::move(err));
            });
        return;
    }

    // 2) 未命中内存 -> 投递 Rust 多级 LIFO 调度器异步解码（高速滚动 cacheOnly=1 时仅读本机 SSD WebP 缓存，零原图解码）
    if (!q.cacheOnly) {
        MediaLoadState loading;
        loading.status = QStringLiteral("loading");
        registry->updateState(key, kind, loading);
    }

    auto* ctx = new RustThumbCallbackCtx{};
    ctx->response = this;
    ctx->registryState = m_registryState;
    ctx->cancelled = m_cancelled;
    ctx->key = key;
    ctx->timer.start();

    const uint64_t tid =
        miaopic_thumb_submit_async(ffiReq, &RustThumbCallbackCtx::onComplete, ctx);
    m_rustTaskId.store(tid, std::memory_order_release);
}

QImage decodeRustPreviewToImage(const QString& absPath, const QString& cacheRoot, uint32_t maxEdge,
                                MediaLoadState* outState, const QString& knownFileHash,
                                uint64_t taskId) {
    QElapsedTimer timer;
    timer.start();

    const QByteArray srcUtf8 = absPath.toUtf8();
    const QByteArray cacheUtf8 = cacheRoot.toUtf8();
    const QByteArray knownHashUtf8 = knownFileHash.trimmed().toUtf8();
    const char* knownHashPtr = knownHashUtf8.isEmpty() ? nullptr : knownHashUtf8.constData();
    MiaoFfiImageResult ffiRes = miaopic_media_resolve_preview_fast(
        taskId, srcUtf8.constData(), cacheUtf8.constData(), knownHashPtr, maxEdge);
    const double elapsedMs = static_cast<double>(timer.nsecsElapsed()) / 1'000'000.0;

    if (ffiRes.status.code != MiaoFfiErrorCode_Ok || ffiRes.rgba_ptr == nullptr ||
        ffiRes.width == 0 || ffiRes.height == 0) {
        if (outState != nullptr) {
            outState->status = statusNameForError(ffiRes.status.code);
            outState->errorCode = takeCString(ffiRes.status.code_str);
            outState->errorMessage = takeCString(ffiRes.status.message);
            outState->elapsedMs = elapsedMs;
        }
        miaopic_ffi_image_result_free(ffiRes);
        return {};
    }

    QImage image = takeZeroCopyImage(ffiRes, elapsedMs, outState);
    miaopic_ffi_image_result_free(ffiRes);
    return image;
}

class ZeroCopyImageTextureFactory final : public QQuickTextureFactory {
public:
    explicit ZeroCopyImageTextureFactory(QImage image)
        : m_size(image.size()),
          m_byteCount(static_cast<int>(image.sizeInBytes())),
          m_image(std::move(image)) {}

    QSGTexture* createTexture(QQuickWindow* window) const override {
        if (window == nullptr || m_image.isNull()) {
            return nullptr;
        }
        QSGTexture* tex = window->createTextureFromImage(m_image);
        // 上传 GPU 纹理后立刻释放 CPU 侧像素缓冲引用，消除缩略图/预览图双份内存常驻
        if (tex != nullptr) {
            m_image = QImage();
        }
        return tex;
    }

    [[nodiscard]] QSize textureSize() const override { return m_size; }

    [[nodiscard]] int textureByteCount() const override { return m_byteCount; }

    [[nodiscard]] QImage image() const override { return m_image; }

private:
    QSize m_size;
    int m_byteCount = 0;
    mutable QImage m_image;
};

QQuickTextureFactory* MediaImageResponse::textureFactory() const {
    return m_image.isNull() ? nullptr : new ZeroCopyImageTextureFactory(m_image);
}

QString MediaImageResponse::errorString() const {
    return m_errorString;
}

void MediaImageResponse::cancel() {
    m_cancelled->store(true, std::memory_order_relaxed);
    if (!m_previewFlightKey.isEmpty() && m_registryState) {
        m_registryState->cancelSdrPreviewWaiter(m_previewFlightKey, m_cancelled);
    }
    const uint64_t tid = m_rustTaskId.load(std::memory_order_acquire);
    if (tid > 0 && !m_rustCacheRootUtf8.isEmpty()) {
        miaopic_thumb_cancel(m_rustCacheRootUtf8.constData(), tid);
    }
}

void MediaImageResponse::complete(QImage image, QString error) {
    m_image = std::move(image);
    m_errorString = std::move(error);
    emit finished();
}

MediaImageProvider::MediaImageProvider(MediaRegistry* registry, QThreadPool* pool,
                                       MediaResolveMode mode)
    : m_registry(registry), m_pool(pool), m_mode(mode) {}

QQuickImageResponse* MediaImageProvider::requestImageResponse(const QString& id,
                                                              const QSize& requestedSize) {
    return new MediaImageResponse(m_registry, m_pool, m_mode, id, requestedSize);
}

}  // namespace miaopic
