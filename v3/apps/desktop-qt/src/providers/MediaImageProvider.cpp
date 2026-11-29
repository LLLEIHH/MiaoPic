#include "providers/MediaImageProvider.h"

#include <QColorSpace>
#include <QElapsedTimer>
#include <QMetaObject>
#include <QPointer>
#include <QRunnable>

#include <algorithm>
#include <cstdint>

#include "miaopic_ffi.h"

namespace miaopic {

namespace {

struct RustRgbaCleanup {
    uint8_t* ptr = nullptr;
    uintptr_t len = 0;
};

void freeRustRgba(void* info) {
    auto* cleanup = static_cast<RustRgbaCleanup*>(info);
    if (cleanup != nullptr) {
        miaopic_ffi_rgba_free(cleanup->ptr, cleanup->len);
        delete cleanup;
    }
}

QString kindName(MediaResolveMode mode) {
    return mode == MediaResolveMode::Preview ? QStringLiteral("preview")
                                             : QStringLiteral("thumb");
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

}  // namespace

/// 后台线程池解码任务（绝不阻塞 Qt GUI 主线程）。
class MediaDecodeTask final : public QRunnable {
public:
    MediaDecodeTask(QPointer<MediaImageResponse> response,
                    std::shared_ptr<std::atomic_bool> cancelled, MediaRegistry* registry,
                    MediaResolveMode mode, QString rawId, QSize requestedSize)
        : m_response(std::move(response)),
          m_cancelled(std::move(cancelled)),
          m_registry(registry),
          m_mode(mode),
          m_rawId(std::move(rawId)),
          m_requestedSize(requestedSize) {
        setAutoDelete(true);
    }

    void run() override {
        const QString key = MediaRegistry::normalizeImageId(m_rawId);
        const QString kind = kindName(m_mode);

        if (m_cancelled->load(std::memory_order_relaxed)) {
            if (m_registry != nullptr) {
                MediaLoadState st;
                st.status = QStringLiteral("cancelled");
                m_registry->updateState(key, kind, st);
            }
            deliver({}, QStringLiteral("ERR_CANCELLED: 请求已取消"));
            return;
        }

        if (m_registry == nullptr) {
            deliver({}, QStringLiteral("ERR_UNKNOWN: MediaRegistry 未初始化"));
            return;
        }

        MediaSourceEntry entry;
        if (!m_registry->lookupSource(key, &entry)) {
            MediaLoadState st;
            st.status = QStringLiteral("error");
            st.errorCode = QStringLiteral("ERR_ASSET_NOT_FOUND");
            st.errorMessage = QStringLiteral("未注册的素材标识: %1").arg(key);
            m_registry->updateState(key, kind, st);
            deliver({}, st.errorCode + QStringLiteral(": ") + st.errorMessage);
            return;
        }

        if (entry.forceOffline) {
            MediaLoadState st;
            st.status = QStringLiteral("offline");
            st.errorCode = QStringLiteral("ERR_VOLUME_OFFLINE");
            st.errorMessage = QStringLiteral("素材所在磁盘卷已离线，元数据已保留");
            m_registry->updateState(key, kind, st);
            deliver({}, st.errorCode + QStringLiteral(": ") + st.errorMessage);
            return;
        }

        {
            MediaLoadState loading;
            loading.status = QStringLiteral("loading");
            m_registry->updateState(key, kind, loading);
        }

        QElapsedTimer timer;
        timer.start();

        const QByteArray srcUtf8 = entry.sourcePath.toUtf8();
        const QByteArray cacheUtf8 = m_registry->cacheRoot().toUtf8();
        uint32_t maxEdge = 0;
        if (m_requestedSize.isValid() &&
            (m_requestedSize.width() > 0 || m_requestedSize.height() > 0)) {
            maxEdge = static_cast<uint32_t>(
                std::max(m_requestedSize.width(), m_requestedSize.height()));
        }

        MiaoFfiImageResult ffiRes =
            m_mode == MediaResolveMode::Preview
                ? miaopic_media_resolve_preview(srcUtf8.constData(), cacheUtf8.constData(), maxEdge)
                : miaopic_media_resolve_thumb(srcUtf8.constData(), cacheUtf8.constData(), maxEdge);

        const double elapsedMs = static_cast<double>(timer.nsecsElapsed()) / 1'000'000.0;

        if (m_cancelled->load(std::memory_order_relaxed)) {
            miaopic_ffi_image_result_free(ffiRes);
            MediaLoadState st;
            st.status = QStringLiteral("cancelled");
            st.elapsedMs = elapsedMs;
            m_registry->updateState(key, kind, st);
            deliver({}, QStringLiteral("ERR_CANCELLED: 解码完成前请求已取消"));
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
            m_registry->updateState(key, kind, st);
            deliver({}, st.errorCode + QStringLiteral(": ") + st.errorMessage);
            return;
        }

        // 零拷贝移交 Rust RGBA8 像素缓冲所有权给 QImage（由 QImage 释放时回调 miaopic_ffi_rgba_free）
        auto* cleanup = new RustRgbaCleanup{ffiRes.rgba_ptr, ffiRes.rgba_len};
        const int imgW = static_cast<int>(ffiRes.width);
        const int imgH = static_cast<int>(ffiRes.height);
        const qsizetype stride = static_cast<qsizetype>(ffiRes.width) * 4;

        QImage image(ffiRes.rgba_ptr, imgW, imgH, stride, QImage::Format_RGBA8888, &freeRustRgba,
                     cleanup);
        image.setColorSpace(QColorSpace::SRgb);

        // 已将 rgba_ptr 移交 QImage，置空后释放其余元数据字符串
        ffiRes.rgba_ptr = nullptr;
        ffiRes.rgba_len = 0;

        MediaLoadState ready;
        ready.status = QStringLiteral("ready");
        ready.width = imgW;
        ready.height = imgH;
        ready.naturalWidth = static_cast<int>(ffiRes.natural_width);
        ready.naturalHeight = static_cast<int>(ffiRes.natural_height);
        ready.colorMode = takeCString(ffiRes.color_mode);
        ready.bitDepth = static_cast<int>(ffiRes.bit_depth);
        ready.fromCache = ffiRes.from_cache;
        ready.elapsedMs = elapsedMs;
        miaopic_ffi_image_result_free(ffiRes);

        m_registry->updateState(key, kind, ready);
        if (m_mode == MediaResolveMode::Preview && (maxEdge == 0 || maxEdge == 2560)) {
            m_registry->storePreviewImage(key, image);
        }
        deliver(std::move(image), {});
    }

private:
    void deliver(QImage image, QString error) {
        if (!m_response) {
            return;
        }
        QPointer<MediaImageResponse> resp = m_response;
        QMetaObject::invokeMethod(
            resp,
            [resp, img = std::move(image), err = std::move(error)]() mutable {
                if (resp) {
                    resp->complete(std::move(img), std::move(err));
                }
            },
            Qt::QueuedConnection);
    }

    QPointer<MediaImageResponse> m_response;
    std::shared_ptr<std::atomic_bool> m_cancelled;
    MediaRegistry* m_registry = nullptr;
    MediaResolveMode m_mode = MediaResolveMode::Thumb;
    QString m_rawId;
    QSize m_requestedSize;
};

MediaImageResponse::MediaImageResponse(MediaRegistry* registry, QThreadPool* pool,
                                       MediaResolveMode mode, QString rawId, QSize requestedSize)
    : m_cancelled(std::make_shared<std::atomic_bool>(false)) {
    const uint32_t maxEdge =
        (requestedSize.isValid() && (requestedSize.width() > 0 || requestedSize.height() > 0))
            ? static_cast<uint32_t>(std::max(requestedSize.width(), requestedSize.height()))
            : 0;
    if (mode == MediaResolveMode::Preview && registry != nullptr &&
        (maxEdge == 0 || maxEdge == 2560)) {
        const QString key = MediaRegistry::normalizeImageId(rawId);
        QImage cached;
        if (registry->lookupPreviewImage(key, &cached)) {
            QPointer<MediaImageResponse> self(this);
            QMetaObject::invokeMethod(
                this,
                [self, img = std::move(cached)]() mutable {
                    if (self) {
                        self->complete(std::move(img), {});
                    }
                },
                Qt::QueuedConnection);
            return;
        }
    }

    auto* task = new MediaDecodeTask(this, m_cancelled, registry, mode, std::move(rawId),
                                     requestedSize);
    const int priority = (mode == MediaResolveMode::Preview) ? 1 : 0;
    if (pool != nullptr) {
        pool->start(task, priority);
    } else {
        QThreadPool::globalInstance()->start(task, priority);
    }
}

QImage decodeRustPreviewToImage(const QString& absPath, const QString& cacheRoot, uint32_t maxEdge,
                                MediaLoadState* outState) {
    QElapsedTimer timer;
    timer.start();

    const QByteArray srcUtf8 = absPath.toUtf8();
    const QByteArray cacheUtf8 = cacheRoot.toUtf8();
    MiaoFfiImageResult ffiRes =
        miaopic_media_resolve_preview(srcUtf8.constData(), cacheUtf8.constData(), maxEdge);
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

    auto* cleanup = new RustRgbaCleanup{ffiRes.rgba_ptr, ffiRes.rgba_len};
    const int imgW = static_cast<int>(ffiRes.width);
    const int imgH = static_cast<int>(ffiRes.height);
    const qsizetype stride = static_cast<qsizetype>(ffiRes.width) * 4;
    QImage image(ffiRes.rgba_ptr, imgW, imgH, stride, QImage::Format_RGBA8888, &freeRustRgba,
                 cleanup);
    image.setColorSpace(QColorSpace::SRgb);
    ffiRes.rgba_ptr = nullptr;
    ffiRes.rgba_len = 0;

    if (outState != nullptr) {
        outState->status = QStringLiteral("ready");
        outState->width = imgW;
        outState->height = imgH;
        outState->naturalWidth = static_cast<int>(ffiRes.natural_width);
        outState->naturalHeight = static_cast<int>(ffiRes.natural_height);
        outState->colorMode = takeCString(ffiRes.color_mode);
        outState->bitDepth = static_cast<int>(ffiRes.bit_depth);
        outState->fromCache = ffiRes.from_cache;
        outState->elapsedMs = elapsedMs;
    }
    miaopic_ffi_image_result_free(ffiRes);
    return image;
}

QQuickTextureFactory* MediaImageResponse::textureFactory() const {
    return m_image.isNull() ? nullptr : QQuickTextureFactory::textureFactoryForImage(m_image);
}

QString MediaImageResponse::errorString() const {
    return m_errorString;
}

void MediaImageResponse::cancel() {
    m_cancelled->store(true, std::memory_order_relaxed);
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
