#pragma once

#include <QByteArray>
#include <QHash>
#include <QImage>
#include <QObject>
#include <QPointer>
#include <QReadWriteLock>
#include <QSize>
#include <QString>
#include <QStringList>
#include <QThreadPool>
#include <QVariantMap>

#include <atomic>
#include <cstdint>
#include <functional>
#include <memory>
#include <mutex>
#include <vector>

namespace miaopic {

/// 已注册的可出图素材来源条目（用于把 `image://miaopic-thumb/<key>` 映射到磁盘路径与已知内容哈希）。
struct MediaSourceEntry {
    QString sourcePath;
    bool forceOffline = false;
    QString fileHash;
};

/// 零拷贝持有 Rust 分配的线性 `RGBA16F` 像素缓冲（释放时直接回调 `miaopic_ffi_rgba16f_free`）。
struct HdrPixelBuffer {
    uint16_t* data = nullptr;
    size_t elementCount = 0;

    HdrPixelBuffer() = default;
    HdrPixelBuffer(uint16_t* ptr, size_t count) noexcept : data(ptr), elementCount(count) {}
    HdrPixelBuffer(const HdrPixelBuffer&) = delete;
    HdrPixelBuffer& operator=(const HdrPixelBuffer&) = delete;
    ~HdrPixelBuffer();

    [[nodiscard]] qsizetype byteLength() const noexcept {
        return static_cast<qsizetype>(elementCount * sizeof(uint16_t));
    }

    [[nodiscard]] QByteArray rawView() const noexcept {
        if (data == nullptr || elementCount == 0) {
            return {};
        }
        return QByteArray::fromRawData(reinterpret_cast<const char*>(data), byteLength());
    }
};

/// 内存 HDR 线性 `RGBA16F` 预览缓存项（供选中预解码、Lightbox N±1 翻页秒开与 0ms HDR↔SDR 切换复用）。
struct HdrPreviewEntry {
    QSize size;
    QString hdrKind;
    QString profileLabel;
    float maxNits = 1000.0f;
    int bitDepth = 8;
    bool isHdr = false;
    std::shared_ptr<const HdrPixelBuffer> rgba16fBytes;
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
    bool isCropped = false;
    int thumbBucket = 0;
    QString thumbTier;
    bool upgradePending = false;
    double elapsedMs = 0.0;
    QString errorCode;
    QString errorMessage;

    [[nodiscard]] QVariantMap toVariantMap() const;
};

class MediaRegistry;

struct SdrPreviewWaiter {
    std::shared_ptr<std::atomic_bool> cancelled;
    std::function<void(QImage, MediaLoadState, QString)> onDone;
};

struct HdrPreviewWaiter {
    std::shared_ptr<std::atomic_bool> cancelled;
    std::function<void(bool, HdrPreviewEntry, QString)> onDone;
};

/// 供工作线程安全持有的媒体注册表共享内核（`std::shared_ptr` 生命周期，彻底消除工作线程解引用
/// `QPointer<MediaRegistry>` 的 TOCTOU UAF）。GUI 信号投递一律经 `QCoreApplication::instance()`
/// 回主线程后再检查 `owner`。
class MediaRegistryState final : public std::enable_shared_from_this<MediaRegistryState> {
public:
    explicit MediaRegistryState(MediaRegistry* owner);

    void markDestroyed() noexcept;
    [[nodiscard]] bool isAlive() const noexcept { return m_alive.load(std::memory_order_acquire); }

    void setCacheRoot(const QString& cacheRoot);
    [[nodiscard]] QString cacheRoot() const;

    void setThumbPolicy(uint8_t tier, uint8_t displayTier, uint32_t recommendedBucket);
    [[nodiscard]] uint8_t thumbTier() const;
    [[nodiscard]] uint8_t displayTier() const;
    [[nodiscard]] uint32_t recommendedBucket() const;

    void notifyThumbUpgraded(const QString& assetKey, int bucket, const QString& tier);

    void registerSource(const QString& key, const QString& sourcePath, bool forceOffline = false,
                        const QString& fileHash = QString());
    void replaceSourcesWithPrefix(const QString& prefix,
                                  const QHash<QString, MediaSourceEntry>& entries);
    void removeSourcesWithPrefix(const QString& prefix);
    void clearSources();
    [[nodiscard]] bool lookupSource(const QString& key, MediaSourceEntry* outEntry) const;

    void updateState(const QString& key, const QString& kind, const MediaLoadState& state);
    void resetAllStates();
    [[nodiscard]] MediaLoadState stateFor(const QString& key, const QString& kind) const;

    void storePreviewImage(const QString& key, const QImage& image);
    [[nodiscard]] bool lookupPreviewImage(const QString& key, QImage* outImage) const;
    [[nodiscard]] bool hasPreviewImage(const QString& key) const;
    void invalidatePreviewForAsset(const QString& key, const QString& absPath);
    void clearPreviewCache();

    void storeHdrPreview(const QString& key, const HdrPreviewEntry& entry);
    [[nodiscard]] bool lookupHdrPreview(const QString& key, HdrPreviewEntry* outEntry) const;
    [[nodiscard]] bool hasHdrPreview(const QString& key) const;
    void clearHdrPreviewCache();

    void setDecodePool(QThreadPool* pool) noexcept;
    [[nodiscard]] QThreadPool* decodePool() const noexcept;

    [[nodiscard]] bool joinOrStartSdrPreview(const QString& flightKey, SdrPreviewWaiter waiter,
                                             uint64_t* outTaskId,
                                             std::shared_ptr<std::atomic_bool>* outTaskCancelled);
    void finishSdrPreview(const QString& flightKey, uint64_t taskId, const QImage& image,
                          const MediaLoadState& state, const QString& error);
    void cancelSdrPreviewWaiter(const QString& flightKey,
                                const std::shared_ptr<std::atomic_bool>& waiterFlag);

    [[nodiscard]] bool joinOrStartHdrPreview(const QString& hdrKey, HdrPreviewWaiter waiter,
                                             uint64_t* outTaskId,
                                             std::shared_ptr<std::atomic_bool>* outTaskCancelled);
    void finishHdrPreview(const QString& hdrKey, uint64_t taskId, bool ok,
                          const HdrPreviewEntry& entry, const QString& error);
    void cancelHdrPreviewWaiter(const QString& hdrKey,
                                const std::shared_ptr<std::atomic_bool>& waiterFlag);

    void incrementStateListener() noexcept {
        m_stateListenerCount.fetch_add(1, std::memory_order_relaxed);
    }
    void decrementStateListener() noexcept {
        int cur = m_stateListenerCount.load(std::memory_order_relaxed);
        while (cur > 0 && !m_stateListenerCount.compare_exchange_weak(
                              cur, cur - 1, std::memory_order_relaxed)) {
        }
    }
    void resetStateListenerCount() noexcept {
        m_stateListenerCount.store(0, std::memory_order_relaxed);
    }

private:
    struct SdrPreviewFlight {
        uint64_t taskId = 0;
        std::shared_ptr<std::atomic_bool> taskCancelled;
        std::vector<SdrPreviewWaiter> waiters;
    };
    struct HdrPreviewFlight {
        uint64_t taskId = 0;
        std::shared_ptr<std::atomic_bool> taskCancelled;
        std::vector<HdrPreviewWaiter> waiters;
    };

    static QString stateKey(const QString& key, const QString& kind);
    void evictPreviewCacheLocked();
    void evictHdrPreviewCacheLocked();
    void evictHdrCacheByPathLocked(const QString& absPath);

    std::atomic<bool> m_alive{true};
    QPointer<MediaRegistry> m_owner;

    mutable QReadWriteLock m_lock;
    std::atomic<int> m_stateListenerCount{0};
    QString m_cacheRoot;
    uint8_t m_thumbTier = 1;           // 0 = Speed, 1 = Quality
    uint8_t m_displayTier = 2;         // 0=S, 1=M, 2=L, 3=XL
    uint32_t m_recommendedBucket = 768;
    QHash<QString, MediaSourceEntry> m_sources;
    QHash<QString, MediaLoadState> m_states;
    mutable QHash<QString, QImage> m_previewCache;
    mutable QStringList m_previewLruOrder;
    mutable int64_t m_previewCacheBytes = 0;

    mutable QHash<QString, HdrPreviewEntry> m_hdrPreviewCache;
    mutable QStringList m_hdrLruOrder;
    mutable int64_t m_hdrCacheBytes = 0;

    std::atomic<QThreadPool*> m_decodePool{nullptr};
    mutable std::mutex m_flightMutex;
    QHash<QString, std::shared_ptr<SdrPreviewFlight>> m_sdrFlights;
    QHash<QString, std::shared_ptr<HdrPreviewFlight>> m_hdrFlights;
};

/// 线程安全的媒体路径注册表与状态中心。
///
/// 供 `ThumbImageProvider` / `PreviewImageProvider`（后台线程池通过 `sharedState()` 持有）与
/// QML 视图控制器（GUI 主线程读取状态并监听变更信号）共享。
class MediaRegistry : public QObject {
    Q_OBJECT

public:
    using SdrPreviewWaiter = miaopic::SdrPreviewWaiter;
    using HdrPreviewWaiter = miaopic::HdrPreviewWaiter;

    explicit MediaRegistry(QObject* parent = nullptr);
    ~MediaRegistry() override;

    [[nodiscard]] std::shared_ptr<MediaRegistryState> sharedState() const noexcept {
        return m_state;
    }

    static void setGlobalInstance(MediaRegistry* instance) noexcept;
    [[nodiscard]] static MediaRegistry* globalInstance() noexcept;

    void setCacheRoot(const QString& cacheRoot);
    [[nodiscard]] QString cacheRoot() const;

    /// 更新当前缩略图全局默认策略（切换性能档/质量档或屏幕变更时即时生效）。
    void setThumbPolicy(uint8_t tier, uint8_t displayTier, uint32_t recommendedBucket);
    [[nodiscard]] uint8_t thumbTier() const;
    [[nodiscard]] uint8_t displayTier() const;
    [[nodiscard]] uint32_t recommendedBucket() const;

    /// 由 Rust 后台懒升级回调触发，安全跨线程通知 `LibraryController` 精准刷新单卡片版本号。
    void notifyThumbUpgraded(const QString& assetKey, int bucket, const QString& tier);

    void registerSource(const QString& key, const QString& sourcePath, bool forceOffline = false,
                        const QString& fileHash = QString());
    void replaceSourcesWithPrefix(const QString& prefix,
                                  const QHash<QString, MediaSourceEntry>& entries);
    void removeSourcesWithPrefix(const QString& prefix);
    void clearSources();
    [[nodiscard]] bool lookupSource(const QString& key, MediaSourceEntry* outEntry) const;

    void updateState(const QString& key, const QString& kind, const MediaLoadState& state);
    void resetAllStates();
    [[nodiscard]] MediaLoadState stateFor(const QString& key, const QString& kind) const;

    /// 内存高清预览 `QImage` LRU 缓存（供后台选中预解码与 Lightbox 空格秒开复用，上限 3 张 / 64MB）。
    void storePreviewImage(const QString& key, const QImage& image);
    [[nodiscard]] bool lookupPreviewImage(const QString& key, QImage* outImage) const;
    [[nodiscard]] bool hasPreviewImage(const QString& key) const;
    void invalidatePreviewForAsset(const QString& key, const QString& absPath);
    void clearPreviewCache();

    /// 内存线性 HDR `RGBA16F` LRU 缓存（供选图预热与 Lightbox 空格/翻页 0ms 秒开，上限 2 张 / 96MB）。
    [[nodiscard]] static QString hdrCacheKey(const QString& absPath, int maxEdge, bool rawLinear);
    void storeHdrPreview(const QString& key, const HdrPreviewEntry& entry);
    [[nodiscard]] bool lookupHdrPreview(const QString& key, HdrPreviewEntry* outEntry) const;
    [[nodiscard]] bool hasHdrPreview(const QString& key) const;
    void clearHdrPreviewCache();

    /// 统一预览/HDR 后台解码线程池（避免 `HdrImageItem` 与 `TransferController` 分裂在两套线程池互抢 CPU）。
    void setDecodePool(QThreadPool* pool) noexcept;
    [[nodiscard]] QThreadPool* decodePool() const noexcept;

    /// 分配单调递增的 Rust 可取消预览任务 ID（永不为 0）。
    [[nodiscard]] static uint64_t nextPreviewTaskId() noexcept;

    /// SDR 高清预览非阻塞 Singleflight：返回 `true` 表示调用方为首个发起者须投递解码任务；
    /// 返回 `false` 表示已合流至正在进行的同图解码（0 重复解码）。
    [[nodiscard]] bool joinOrStartSdrPreview(const QString& flightKey, SdrPreviewWaiter waiter,
                                             uint64_t* outTaskId,
                                             std::shared_ptr<std::atomic_bool>* outTaskCancelled);
    void finishSdrPreview(const QString& flightKey, uint64_t taskId, const QImage& image,
                          const MediaLoadState& state, const QString& error);
    void cancelSdrPreviewWaiter(const QString& flightKey,
                                const std::shared_ptr<std::atomic_bool>& waiterFlag);

    /// HDR 线性预览非阻塞 Singleflight：合并 `HdrImageItem` 与 `TransferController` 预热请求。
    [[nodiscard]] bool joinOrStartHdrPreview(const QString& hdrKey, HdrPreviewWaiter waiter,
                                             uint64_t* outTaskId,
                                             std::shared_ptr<std::atomic_bool>* outTaskCancelled);
    void finishHdrPreview(const QString& hdrKey, uint64_t taskId, bool ok,
                          const HdrPreviewEntry& entry, const QString& error);
    void cancelHdrPreviewWaiter(const QString& hdrKey,
                                const std::shared_ptr<std::atomic_bool>& waiterFlag);

    /// 从 `image://` 传入的 `id` 中剥离可选 `?tier=...&bucket=...&v=...` 查询串，返回归一化注册键。
    [[nodiscard]] static QString normalizeImageId(const QString& rawId);

signals:
    void mediaStateChanged(const QString& key, const QString& kind);
    void thumbUpgraded(const QString& assetKey, int bucket, const QString& tier);

protected:
    void connectNotify(const QMetaMethod& signal) override;
    void disconnectNotify(const QMetaMethod& signal) override;

private:
    std::shared_ptr<MediaRegistryState> m_state;

    static std::atomic<MediaRegistry*> s_globalInstance;
};

}  // namespace miaopic
