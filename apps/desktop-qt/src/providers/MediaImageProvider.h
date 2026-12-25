#pragma once

#include <QByteArray>
#include <QEvent>
#include <QImage>
#include <QQuickAsyncImageProvider>
#include <QQuickImageResponse>
#include <QSize>
#include <QString>
#include <QThreadPool>

#include <atomic>
#include <cstdint>
#include <memory>

#include "providers/MediaRegistry.h"

namespace miaopic {

enum class MediaResolveMode {
    Thumb,
    Preview,
};

/// 异步出图响应对象（缩略图：0ms 内存 LRU + Rust LIFO 调度；预览图：线程池 + Singleflight + 零拷贝）。
class MediaImageResponse final : public QQuickImageResponse {
    Q_OBJECT

public:
    MediaImageResponse(MediaRegistry* registry, QThreadPool* pool, MediaResolveMode mode,
                       QString rawId, QSize requestedSize);
    ~MediaImageResponse() override;

    [[nodiscard]] QQuickTextureFactory* textureFactory() const override;
    [[nodiscard]] QString errorString() const override { return m_errorString; }
    void cancel() override;

protected:
    bool event(QEvent* ev) override;

private:
    struct DeliveryGate;
    friend struct RustThumbCallbackCtx;

    static void deliver(const std::shared_ptr<DeliveryGate>& gate, QImage image, QString error);
    bool resolveSourceOrFail(MediaRegistry* registry, const QString& key, const QString& kind,
                             MediaSourceEntry* outEntry);
    void startThumbRequest(MediaRegistry* registry, const QString& rawId, QSize requestedSize);
    void startPreviewRequest(MediaRegistry* registry, QThreadPool* pool, const QString& rawId,
                             QSize requestedSize);
    void complete(QImage image, QString error);

    QImage m_image;
    QString m_errorString;
    std::shared_ptr<std::atomic_bool> m_cancelled;
    std::shared_ptr<DeliveryGate> m_deliveryGate;
    std::atomic<uint64_t> m_rustTaskId{0};
    QByteArray m_rustCacheRootUtf8;
    std::shared_ptr<MediaRegistryState> m_registryState;
    QString m_previewFlightKey;
};

class MediaImageProvider : public QQuickAsyncImageProvider {
public:
    MediaImageProvider(MediaRegistry* registry, QThreadPool* pool, MediaResolveMode mode)
        : m_registry(registry), m_pool(pool), m_mode(mode) {}

    QQuickImageResponse* requestImageResponse(const QString& id,
                                              const QSize& requestedSize) override {
        return new MediaImageResponse(m_registry, m_pool, m_mode, id, requestedSize);
    }

private:
    MediaRegistry* m_registry = nullptr;
    QThreadPool* m_pool = nullptr;
    MediaResolveMode m_mode = MediaResolveMode::Thumb;
};

class ThumbImageProvider final : public MediaImageProvider {
public:
    ThumbImageProvider(MediaRegistry* registry, QThreadPool* pool)
        : MediaImageProvider(registry, pool, MediaResolveMode::Thumb) {}
};

class PreviewImageProvider final : public MediaImageProvider {
public:
    PreviewImageProvider(MediaRegistry* registry, QThreadPool* pool)
        : MediaImageProvider(registry, pool, MediaResolveMode::Preview) {}
};

[[nodiscard]] inline QString makeSdrPreviewFlightKey(const QString& key, uint32_t maxEdge) {
    return key + QLatin1Char('|') + QString::number(maxEdge == 0 ? 2560U : maxEdge);
}

[[nodiscard]] QImage wrapRustRgba8Image(uint8_t*& ptr, uintptr_t& len, uintptr_t& cap,
                                        void*& arcCtx, uint32_t width, uint32_t height,
                                        bool premultiplied);

[[nodiscard]] QImage wrapRustRgba8Image(uint8_t*& ptr, uintptr_t& len, uintptr_t& cap,
                                        uint32_t width, uint32_t height, bool premultiplied);

[[nodiscard]] QImage toGrayscaleRgba8(const QImage& src);

[[nodiscard]] bool decodeHdrEntrySync(const QString& sourcePath, uint32_t maxEdge, bool rawLinear,
                                      uint64_t taskId, HdrPreviewEntry& outEntry,
                                      QString& outError);

[[nodiscard]] QImage decodeRustPreviewToImage(const QString& absPath, const QString& cacheRoot,
                                              uint32_t maxEdge = 2560,
                                              MediaLoadState* outState = nullptr,
                                              const QString& knownFileHash = QString(),
                                              uint64_t taskId = 0);

}  // namespace miaopic
