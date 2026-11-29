#pragma once

#include <QByteArray>
#include <QHash>
#include <QImage>
#include <QObject>
#include <QReadWriteLock>
#include <QSize>
#include <QString>
#include <QStringList>
#include <QVariantMap>

#include <cstdint>
#include <memory>

namespace miaopic {

/// 已注册的可出图素材来源条目（用于把 `image://miaopic-thumb/<key>` 映射到磁盘路径）。
struct MediaSourceEntry {
    QString sourcePath;
    bool forceOffline = false;
};

/// 内存 HDR 线性 `RGBA16F` 预览缓存项（供选中预解码、Lightbox N±1 翻页秒开与 0ms HDR↔SDR 切换复用）。
struct HdrPreviewEntry {
    QSize size;
    QString hdrKind;
    QString profileLabel;
    float maxNits = 1000.0f;
    int bitDepth = 8;
    bool isHdr = false;
    std::shared_ptr<const QByteArray> rgba16fBytes;
};

/// 单张素材在出图管线中的实时状态与解码指标。
struct MediaLoadState {
    QString status = QStringLiteral("idle");  // idle | loading | ready | offline | corrupt | unsupported | cancelled | error
    int width = 0;
    int height = 0;
    int naturalWidth = 0;
    int naturalHeight = 0;
    QString colorMode;
    int bitDepth = 0;
    bool fromCache = false;
    double elapsedMs = 0.0;
    QString errorCode;
    QString errorMessage;

    [[nodiscard]] QVariantMap toVariantMap() const;
};

/// 线程安全的媒体路径注册表与状态中心。
///
/// 供 `ThumbImageProvider` / `PreviewImageProvider`（后台线程池读/写状态）与
/// QML 视图控制器（GUI 主线程读取状态并监听变更信号）共享。
class MediaRegistry : public QObject {
    Q_OBJECT

public:
    explicit MediaRegistry(QObject* parent = nullptr);

    static void setGlobalInstance(MediaRegistry* instance) noexcept;
    [[nodiscard]] static MediaRegistry* globalInstance() noexcept;

    void setCacheRoot(const QString& cacheRoot);
    [[nodiscard]] QString cacheRoot() const;

    void registerSource(const QString& key, const QString& sourcePath, bool forceOffline = false);
    void removeSourcesWithPrefix(const QString& prefix);
    void clearSources();
    [[nodiscard]] bool lookupSource(const QString& key, MediaSourceEntry* outEntry) const;

    void updateState(const QString& key, const QString& kind, const MediaLoadState& state);
    void resetAllStates();
    [[nodiscard]] MediaLoadState stateFor(const QString& key, const QString& kind) const;

    /// 内存高清预览 `QImage` LRU 缓存（供后台选中预解码与 Lightbox 空格秒开复用，上限 8 张 / 128MB）。
    void storePreviewImage(const QString& key, const QImage& image);
    [[nodiscard]] bool lookupPreviewImage(const QString& key, QImage* outImage) const;
    [[nodiscard]] bool hasPreviewImage(const QString& key) const;
    void clearPreviewCache();

    /// 内存线性 HDR `RGBA16F` LRU 缓存（供选图预热与 Lightbox 空格/翻页 0ms 秒开，上限 5 张 / 140MB）。
    [[nodiscard]] static QString hdrCacheKey(const QString& absPath, int maxEdge, bool rawLinear);
    void storeHdrPreview(const QString& key, const HdrPreviewEntry& entry);
    [[nodiscard]] bool lookupHdrPreview(const QString& key, HdrPreviewEntry* outEntry) const;
    [[nodiscard]] bool hasHdrPreview(const QString& key) const;
    void clearHdrPreviewCache();

    /// 从 `image://` 传入的 `id` 中剥离可选 `?rev=...` 刷新查询串，返回归一化注册键。
    [[nodiscard]] static QString normalizeImageId(const QString& rawId);

signals:
    void mediaStateChanged(const QString& key, const QString& kind);

private:
    static QString stateKey(const QString& key, const QString& kind);
    void evictPreviewCacheLocked();
    void evictHdrPreviewCacheLocked();

    mutable QReadWriteLock m_lock;
    QString m_cacheRoot;
    QHash<QString, MediaSourceEntry> m_sources;
    QHash<QString, MediaLoadState> m_states;
    mutable QHash<QString, QImage> m_previewCache;
    mutable QStringList m_previewLruOrder;
    mutable int64_t m_previewCacheBytes = 0;

    mutable QHash<QString, HdrPreviewEntry> m_hdrPreviewCache;
    mutable QStringList m_hdrLruOrder;
    mutable int64_t m_hdrCacheBytes = 0;

    static MediaRegistry* s_globalInstance;
};

}  // namespace miaopic
