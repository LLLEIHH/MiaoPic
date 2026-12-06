#pragma once

#include <QByteArray>
#include <QImage>
#include <QPointer>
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

/// 异步出图响应对象：
/// - 缩略图模式：0ms 内存 LRU 零拷贝命中，否则直投 Rust 多级 LIFO 调度器并输出预乘 Alpha `QImage`；
/// - 预览图模式：复用 Qt 后台线程池调用 Rust `miaopic-ffi` 解码并零拷贝构造 `QImage`。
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
    friend struct RustThumbCallbackCtx;

    void startThumbRequest(MediaRegistry* registry, const QString& rawId, QSize requestedSize);
    void complete(QImage image, QString error);

    QImage m_image;
    QString m_errorString;
    std::shared_ptr<std::atomic_bool> m_cancelled;
    std::atomic<uint64_t> m_rustTaskId{0};
    QByteArray m_rustCacheRootUtf8;
    QPointer<MediaRegistry> m_registry;
    QString m_previewFlightKey;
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

/// `image://miaopic-thumb/...` & `image://thumb/...` 缩略图异步提供器（LIFO + 离散桶 + 预乘 Alpha 零拷贝）。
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

/// 构造统一的 SDR 预览 Singleflight 键（将 `maxEdge == 0` 归一化为 `2560`，确保 `PreviewImageProvider` 与 `TransferController` 100% 合流）。
[[nodiscard]] inline QString makeSdrPreviewFlightKey(const QString& key, uint32_t maxEdge) {
    const uint32_t effectiveEdge = (maxEdge == 0) ? 2560U : maxEdge;
    return key + QLatin1Char('|') + QString::number(effectiveEdge);
}

/// 后台极速解码单张高清预览（快格式直出内存像素，慢格式已知哈希零原图读盘，支持任务取消）。
[[nodiscard]] QImage decodeRustPreviewToImage(const QString& absPath, const QString& cacheRoot,
                                              uint32_t maxEdge = 2560,
                                              MediaLoadState* outState = nullptr,
                                              const QString& knownFileHash = QString(),
                                              uint64_t taskId = 0);

}  // namespace miaopic
