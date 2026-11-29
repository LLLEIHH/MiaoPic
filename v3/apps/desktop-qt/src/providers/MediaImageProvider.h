#pragma once

#include <QImage>
#include <QQuickAsyncImageProvider>
#include <QQuickImageResponse>
#include <QSize>
#include <QString>
#include <QThreadPool>

#include <atomic>
#include <memory>

#include "providers/MediaRegistry.h"

namespace miaopic {

enum class MediaResolveMode {
    Thumb,
    Preview,
};

/// 异步出图响应对象：在独立 `QThreadPool` 线程调用 Rust `miaopic-ffi` 解码并零拷贝构造 `QImage`。
class MediaImageResponse final : public QQuickImageResponse {
    Q_OBJECT

public:
    MediaImageResponse(MediaRegistry* registry, QThreadPool* pool, MediaResolveMode mode,
                       QString rawId, QSize requestedSize);

    [[nodiscard]] QQuickTextureFactory* textureFactory() const override;
    [[nodiscard]] QString errorString() const override;
    void cancel() override;

private:
    friend class MediaDecodeTask;
    void complete(QImage image, QString error);

    QImage m_image;
    QString m_errorString;
    std::shared_ptr<std::atomic_bool> m_cancelled;
};

/// 通用零协议栈异步图像提供器基类。
class MediaImageProvider : public QQuickAsyncImageProvider {
public:
    MediaImageProvider(MediaRegistry* registry, QThreadPool* pool, MediaResolveMode mode);

    QQuickImageResponse* requestImageResponse(const QString& id,
                                              const QSize& requestedSize) override;

private:
    MediaRegistry* m_registry = nullptr;
    QThreadPool* m_pool = nullptr;
    MediaResolveMode m_mode = MediaResolveMode::Thumb;
};

/// `image://miaopic-thumb/...` 缩略图异步提供器（长边 400 WebP 磁盘缓存 + 零拷贝 RGBA8）。
class ThumbImageProvider final : public MediaImageProvider {
public:
    ThumbImageProvider(MediaRegistry* registry, QThreadPool* pool)
        : MediaImageProvider(registry, pool, MediaResolveMode::Thumb) {}
};

/// `image://miaopic-preview/...` 高清预览异步提供器（长边 2560 WebP 磁盘缓存 + 零拷贝 RGBA8）。
class PreviewImageProvider final : public MediaImageProvider {
public:
    PreviewImageProvider(MediaRegistry* registry, QThreadPool* pool)
        : MediaImageProvider(registry, pool, MediaResolveMode::Preview) {}
};

/// 后台预解码单张高清预览（写入 Rust WebP 磁盘缓存并零拷贝封装 `QImage`，供内存 LRU 复用）。
[[nodiscard]] QImage decodeRustPreviewToImage(const QString& absPath, const QString& cacheRoot,
                                              uint32_t maxEdge = 2560,
                                              MediaLoadState* outState = nullptr);

}  // namespace miaopic
