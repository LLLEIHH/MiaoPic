#pragma once

#include <QByteArray>
#include <QHash>
#include <QImage>
#include <QObject>
#include <QPair>
#include <QPointer>
#include <QReadWriteLock>
#include <QSize>
#include <QString>
#include <QStringList>
#include <QThreadPool>
#include <QVariantMap>
#include <QVector>

#include <atomic>
#include <cstdint>
#include <functional>
#include <list>
#include <memory>
#include <mutex>
#include <utility>

#include "providers/MediaCachePrimitives.h"
#include "rendering/HdrUniformMath.h"

namespace miaopic {

struct MediaSourceEntry {
    QString sourcePath;
    bool forceOffline = false;
    QString fileHash;
};

/// 零拷贝持有 Rust 分配的线性 `RGBA16F` 像素缓冲（完整 `(ptr, len, cap)` 移交，释放时回调 `miaopic_ffi_rgba16f_vec_free`）。
struct HdrPixelBuffer {
    uint16_t* data = nullptr;
    size_t elementCount = 0;
    size_t capacity = 0;

    HdrPixelBuffer() = default;
    HdrPixelBuffer(uint16_t* ptr, size_t count, size_t cap = 0) noexcept
        : data(ptr), elementCount(count), capacity(cap > 0 ? cap : count) {}
    HdrPixelBuffer(const HdrPixelBuffer&) = delete;
    HdrPixelBuffer& operator=(const HdrPixelBuffer&) = delete;
    ~HdrPixelBuffer();

    [[nodiscard]] qsizetype byteLength() const noexcept {
        return static_cast<qsizetype>(elementCount * sizeof(uint16_t));
    }
    [[nodiscard]] QByteArray rawView() const noexcept {
        return (data && elementCount)
                   ? QByteArray::fromRawData(reinterpret_cast<const char*>(data), byteLength())
                   : QByteArray{};
    }
};

/// 零拷贝持有 Rust 分配的 8-bit `RGBA8` 像素缓冲（释放时回调 `miaopic_ffi_rgba_vec_free`）。
struct Rgba8Buffer {
    uint8_t* data = nullptr;
    size_t byteCount = 0;
    size_t capacity = 0;

    Rgba8Buffer() = default;
    Rgba8Buffer(uint8_t* ptr, size_t len, size_t cap = 0) noexcept
        : data(ptr), byteCount(len), capacity(cap > 0 ? cap : len) {}
    Rgba8Buffer(const Rgba8Buffer&) = delete;
    Rgba8Buffer& operator=(const Rgba8Buffer&) = delete;
    ~Rgba8Buffer();

    [[nodiscard]] qsizetype byteLength() const noexcept { return static_cast<qsizetype>(byteCount); }
    [[nodiscard]] QByteArray rawView() const noexcept {
        return (data && byteCount)
                   ? QByteArray::fromRawData(reinterpret_cast<const char*>(data), byteLength())
                   : QByteArray{};
    }
};

struct HdrPreviewEntry {
    QSize size;
    QString hdrKind;
    QString profileLabel;
    float maxNits = 1000.0f;
    int bitDepth = 8;
    bool isHdr = false;
    int colorSpace = 0;  // 0 = ScRgb, 1 = LinearDisplayP3
    std::shared_ptr<const HdrPixelBuffer> rgba16fBytes;
    // UltraHDR 零 CPU 合成双纹理模式
    bool isGainMapDual = false;
    std::shared_ptr<const Rgba8Buffer> baseRgba8Bytes;
    QSize gainMapSize;
    std::shared_ptr<const Rgba8Buffer> gainMapRgba8Bytes;
    GainMapShaderParams gainMapParams;

    [[nodiscard]] bool hasValidPixels() const noexcept {
        if (size.isEmpty()) return false;
        if (isGainMapDual) {
            return static_cast<bool>(baseRgba8Bytes) && static_cast<bool>(gainMapRgba8Bytes) &&
                   !gainMapSize.isEmpty();
        }
        return static_cast<bool>(rgba16fBytes);
    }
};

/// 零拷贝持有 Rust 共享缓存的 `33×33×33` RGBA16F 3D LUT（释放时回调 `miaopic_ffi_u16_arc_free`）。
struct Lut3DBuffer {
    const uint16_t* data = nullptr;
    size_t elementCount = 0;
    void* arcCtx = nullptr;
    int gridSize = 33;

    Lut3DBuffer() = default;
    Lut3DBuffer(const uint16_t* ptr, size_t count, void* ctx, int grid) noexcept
        : data(ptr), elementCount(count), arcCtx(ctx), gridSize(grid) {}
    Lut3DBuffer(const Lut3DBuffer&) = delete;
    Lut3DBuffer& operator=(const Lut3DBuffer&) = delete;
    ~Lut3DBuffer();

    [[nodiscard]] qsizetype byteLength() const noexcept {
        return static_cast<qsizetype>(elementCount * sizeof(uint16_t));
    }
    [[nodiscard]] const char* rawBytes() const noexcept {
        return reinterpret_cast<const char*>(data);
    }
};

struct MediaLoadState {
    QString status = QStringLiteral("idle");
    int width = 0, height = 0, naturalWidth = 0, naturalHeight = 0;
    QString colorMode;
    int bitDepth = 0;
    bool fromCache = false, isCropped = false;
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

/// 供工作线程安全持有的媒体注册表共享内核（`std::shared_ptr` 生命周期，消除跨线程 UAF）。
class MediaRegistryState final : public std::enable_shared_from_this<MediaRegistryState> {
public:
    explicit MediaRegistryState(MediaRegistry* owner);

    void markDestroyed() noexcept;
    void cancelAllPreviews() noexcept;
    [[nodiscard]] bool isAlive() const noexcept { return m_alive.load(std::memory_order_acquire); }
    [[nodiscard]] uint64_t sourceEpoch() const noexcept { return m_sourceEpoch.load(std::memory_order_acquire); }

    void setCacheRoot(const QString& root) { QWriteLocker l(&m_sourceLock); m_cacheRoot = root; }
    [[nodiscard]] QString cacheRoot() const { QReadLocker l(&m_sourceLock); return m_cacheRoot; }

    void setThumbPolicy(uint8_t tier, uint8_t displayTier, uint32_t recommendedBucket) noexcept {
        m_thumbTier.store(tier, std::memory_order_relaxed);
        m_displayTier.store(displayTier, std::memory_order_relaxed);
        m_recommendedBucket.store(recommendedBucket, std::memory_order_relaxed);
    }
    [[nodiscard]] uint8_t thumbTier() const noexcept { return m_thumbTier.load(std::memory_order_relaxed); }
    [[nodiscard]] uint8_t displayTier() const noexcept { return m_displayTier.load(std::memory_order_relaxed); }
    [[nodiscard]] uint32_t recommendedBucket() const noexcept { return m_recommendedBucket.load(std::memory_order_relaxed); }

    void notifyThumbUpgraded(const QString& assetKey, int bucket, const QString& tier);
    void registerSource(const QString& key, const QString& sourcePath, bool forceOffline = false,
                        const QString& fileHash = QString());
    void updateSourceFileHash(const QString& key, const QString& fileHash);
    void upsertSources(const QVector<QPair<QString, MediaSourceEntry>>& entries);
    void replaceSourcesWithPrefix(const QString& prefix, const QHash<QString, MediaSourceEntry>& entries);
    void removeSourcesWithPrefix(const QString& prefix) { replaceSourcesWithPrefix(prefix, {}); }
    [[nodiscard]] bool lookupSource(const QString& key, MediaSourceEntry* outEntry) const;

    void setStateTrackingEnabled(bool enabled) noexcept {
        m_stateTrackingEnabled.store(enabled, std::memory_order_relaxed);
    }
    [[nodiscard]] bool isStateTrackingEnabled() const noexcept {
        return m_stateTrackingEnabled.load(std::memory_order_relaxed) ||
               m_stateListenerCount.load(std::memory_order_relaxed) > 0;
    }
    void updateState(const QString& key, const QString& kind, const MediaLoadState& state);
    void resetAllStates();
    [[nodiscard]] MediaLoadState stateFor(const QString& key, const QString& kind) const {
        QReadLocker l(&m_stateLock);
        const auto it = m_states.constFind(kind + QLatin1Char(':') + key);
        return it != m_states.constEnd() ? it.value().first : MediaLoadState{};
    }

    static constexpr int64_t kCombinedPreviewMaxBytes = 96LL * 1024 * 1024;

    void storePreviewImage(const QString& k, const QImage& img) {
        if (!k.isEmpty() && !img.isNull()) {
            withPreviewLock([&] {
                m_previewCache.insert(k, img);
                while (m_previewCache.totalBytes() + m_hdrPreviewCache.totalBytes() >
                           kCombinedPreviewMaxBytes &&
                       m_hdrPreviewCache.evictOldest()) {
                }
            });
        }
    }
    [[nodiscard]] bool lookupPreviewImage(const QString& k, QImage* out) const {
        return !k.isEmpty() && withPreviewLock([&] { return m_previewCache.lookup(k, out); });
    }
    [[nodiscard]] bool hasPreviewImage(const QString& k) const {
        return !k.isEmpty() && withPreviewLock([&] { return m_previewCache.contains(k); });
    }
    [[nodiscard]] int64_t previewCacheBytes() const {
        return withPreviewLock([&] { return m_previewCache.totalBytes(); });
    }
    void invalidatePreviewForAsset(const QString& k, const QString& p) { evictPreviewAndBumpEpoch({k}, {p}); }
    void clearPreviewCache() { withPreviewLock([&] { m_previewCache.clear(); m_hdrPreviewCache.clear(); }); }

    void storeHdrPreview(const QString& k, const HdrPreviewEntry& e) {
        if (!k.isEmpty() && e.hasValidPixels()) {
            withPreviewLock([&] {
                m_hdrPreviewCache.insert(k, e);
                while (m_previewCache.totalBytes() + m_hdrPreviewCache.totalBytes() >
                           kCombinedPreviewMaxBytes &&
                       m_previewCache.evictOldest()) {
                }
            });
        }
    }
    [[nodiscard]] bool lookupHdrPreview(const QString& k, HdrPreviewEntry* out) const {
        return !k.isEmpty() && withPreviewLock([&] { return m_hdrPreviewCache.lookup(k, out); });
    }
    [[nodiscard]] bool hasHdrPreview(const QString& k) const {
        return !k.isEmpty() && withPreviewLock([&] { return m_hdrPreviewCache.contains(k); });
    }
    [[nodiscard]] int64_t hdrPreviewCacheBytes() const {
        return withPreviewLock([&] { return m_hdrPreviewCache.totalBytes(); });
    }

    void setDecodePool(QThreadPool* pool) noexcept { m_decodePool.store(pool, std::memory_order_release); }
    [[nodiscard]] QThreadPool* decodePool() const noexcept { return m_decodePool.load(std::memory_order_acquire); }

    [[nodiscard]] bool joinOrStartSdrPreview(const QString& flightKey, SdrPreviewWaiter waiter,
                                             uint64_t* outTaskId, std::shared_ptr<std::atomic_bool>* outTaskCancelled);
    void finishSdrPreview(const QString& flightKey, uint64_t taskId, const QImage& image,
                          const MediaLoadState& state, const QString& error);
    void cancelSdrPreviewWaiter(const QString& flightKey, const std::shared_ptr<std::atomic_bool>& waiterFlag);

    [[nodiscard]] bool joinOrStartHdrPreview(const QString& hdrKey, HdrPreviewWaiter waiter,
                                             uint64_t* outTaskId, std::shared_ptr<std::atomic_bool>* outTaskCancelled);
    void finishHdrPreview(const QString& hdrKey, uint64_t taskId, bool ok,
                          const HdrPreviewEntry& entry, const QString& error);
    void cancelHdrPreviewWaiter(const QString& hdrKey, const std::shared_ptr<std::atomic_bool>& waiterFlag);

    void incrementStateListener() noexcept { m_stateListenerCount.fetch_add(1, std::memory_order_relaxed); }
    void decrementStateListener() noexcept {
        int cur = m_stateListenerCount.load(std::memory_order_relaxed);
        while (cur > 0 && !m_stateListenerCount.compare_exchange_weak(cur, cur - 1, std::memory_order_relaxed)) {}
    }
    void setStateListenerCount(int count) noexcept {
        m_stateListenerCount.store(count > 0 ? count : 0, std::memory_order_relaxed);
    }

private:
    template <typename Fn>
    auto withPreviewLock(Fn&& fn) const -> decltype(fn()) {
        std::lock_guard<std::mutex> g(m_previewLock);
        return fn();
    }
    struct PreviewImageBytes {
        int64_t operator()(const QImage& img) const noexcept { return static_cast<int64_t>(img.sizeInBytes()); }
    };
    struct HdrPreviewBytes {
        int64_t operator()(const HdrPreviewEntry& e) const noexcept {
            if (e.isGainMapDual) {
                const int64_t b = e.baseRgba8Bytes ? static_cast<int64_t>(e.baseRgba8Bytes->byteLength()) : 0;
                const int64_t g = e.gainMapRgba8Bytes ? static_cast<int64_t>(e.gainMapRgba8Bytes->byteLength()) : 0;
                return b + g;
            }
            return e.rgba16fBytes ? static_cast<int64_t>(e.rgba16fBytes->byteLength()) : 0;
        }
    };

    void dispatchToOwner(std::function<void(MediaRegistry*)> fn);
    void evictPreviewAndBumpEpoch(const QStringList& previewKeys, const QStringList& hdrPaths);

    std::atomic<bool> m_alive{true};
    std::atomic<uint64_t> m_sourceEpoch{1};
    QPointer<MediaRegistry> m_owner;

    // 细粒度同步原语（严格锁序：m_sourceLock -> m_previewLock；m_stateLock 与 singleflight 独立）
    std::atomic<uint8_t> m_thumbTier{1};
    std::atomic<uint8_t> m_displayTier{2};
    std::atomic<uint32_t> m_recommendedBucket{768};

    mutable QReadWriteLock m_sourceLock;
    QString m_cacheRoot;
    QHash<QString, MediaSourceEntry> m_sources;

    mutable QReadWriteLock m_stateLock;
    std::atomic<bool> m_stateTrackingEnabled{true};
    std::atomic<int> m_stateListenerCount{0};
    std::list<QString> m_stateLru;
    QHash<QString, std::pair<MediaLoadState, std::list<QString>::iterator>> m_states;

    mutable std::mutex m_previewLock;
    mutable ByteBoundedLruCache<QString, QImage, PreviewImageBytes> m_previewCache;
    mutable ByteBoundedLruCache<QString, HdrPreviewEntry, HdrPreviewBytes> m_hdrPreviewCache;

    std::atomic<QThreadPool*> m_decodePool{nullptr};
    SingleflightMap<SdrPreviewWaiter> m_sdrFlights;
    SingleflightMap<HdrPreviewWaiter> m_hdrFlights;
};

/// 线程安全的媒体路径注册表与状态中心（QObject 门面）。
class MediaRegistry : public QObject {
    Q_OBJECT

public:
    using SdrPreviewWaiter = miaopic::SdrPreviewWaiter;
    using HdrPreviewWaiter = miaopic::HdrPreviewWaiter;

    explicit MediaRegistry(QObject* parent = nullptr);
    ~MediaRegistry() override;

    [[nodiscard]] std::shared_ptr<MediaRegistryState> sharedState() const noexcept { return m_state; }
    static void setGlobalInstance(MediaRegistry* instance) noexcept;
    [[nodiscard]] static MediaRegistry* globalInstance() noexcept;

    void setCacheRoot(const QString& root) { m_state->setCacheRoot(root); }
    [[nodiscard]] QString cacheRoot() const { return m_state->cacheRoot(); }
    void setThumbPolicy(uint8_t tier, uint8_t displayTier, uint32_t bucket) { m_state->setThumbPolicy(tier, displayTier, bucket); }
    [[nodiscard]] uint8_t thumbTier() const { return m_state->thumbTier(); }
    [[nodiscard]] uint8_t displayTier() const { return m_state->displayTier(); }
    [[nodiscard]] uint32_t recommendedBucket() const { return m_state->recommendedBucket(); }
    void notifyThumbUpgraded(const QString& key, int bucket, const QString& tier) { m_state->notifyThumbUpgraded(key, bucket, tier); }

    void registerSource(const QString& key, const QString& path, bool forceOffline = false, const QString& fileHash = QString()) {
        m_state->registerSource(key, path, forceOffline, fileHash);
    }
    void updateSourceFileHash(const QString& key, const QString& fileHash) {
        m_state->updateSourceFileHash(key, fileHash);
    }
    void upsertSources(const QVector<QPair<QString, MediaSourceEntry>>& entries) {
        m_state->upsertSources(entries);
    }
    void replaceSourcesWithPrefix(const QString& prefix, const QHash<QString, MediaSourceEntry>& entries) {
        m_state->replaceSourcesWithPrefix(prefix, entries);
    }
    void removeSourcesWithPrefix(const QString& prefix) { m_state->removeSourcesWithPrefix(prefix); }
    [[nodiscard]] bool lookupSource(const QString& key, MediaSourceEntry* out) const { return m_state->lookupSource(key, out); }

    void setStateTrackingEnabled(bool enabled) noexcept { m_state->setStateTrackingEnabled(enabled); }
    [[nodiscard]] bool isStateTrackingEnabled() const noexcept { return m_state->isStateTrackingEnabled(); }
    void updateState(const QString& key, const QString& kind, const MediaLoadState& st) { m_state->updateState(key, kind, st); }
    void resetAllStates() { m_state->resetAllStates(); }
    [[nodiscard]] MediaLoadState stateFor(const QString& key, const QString& kind) const { return m_state->stateFor(key, kind); }

    void storePreviewImage(const QString& key, const QImage& img) { m_state->storePreviewImage(key, img); }
    [[nodiscard]] bool lookupPreviewImage(const QString& key, QImage* out) const { return m_state->lookupPreviewImage(key, out); }
    [[nodiscard]] bool hasPreviewImage(const QString& key) const { return m_state->hasPreviewImage(key); }
    [[nodiscard]] int64_t previewCacheBytes() const { return m_state->previewCacheBytes(); }
    void invalidatePreviewForAsset(const QString& key, const QString& absPath) { m_state->invalidatePreviewForAsset(key, absPath); }
    void clearPreviewCache() { m_state->clearPreviewCache(); }

    [[nodiscard]] static QString hdrCacheKey(const QString& absPath, int maxEdge, bool rawLinear);
    void storeHdrPreview(const QString& key, const HdrPreviewEntry& e) { m_state->storeHdrPreview(key, e); }
    [[nodiscard]] bool lookupHdrPreview(const QString& key, HdrPreviewEntry* out) const { return m_state->lookupHdrPreview(key, out); }
    [[nodiscard]] bool hasHdrPreview(const QString& key) const { return m_state->hasHdrPreview(key); }
    [[nodiscard]] int64_t hdrPreviewCacheBytes() const { return m_state->hdrPreviewCacheBytes(); }

    void setDecodePool(QThreadPool* pool) noexcept { m_state->setDecodePool(pool); }
    [[nodiscard]] QThreadPool* decodePool() const noexcept { return m_state->decodePool(); }
    [[nodiscard]] static uint64_t nextPreviewTaskId() noexcept;

    [[nodiscard]] bool joinOrStartSdrPreview(const QString& key, SdrPreviewWaiter w, uint64_t* id,
                                             std::shared_ptr<std::atomic_bool>* cancelled) {
        return m_state->joinOrStartSdrPreview(key, std::move(w), id, cancelled);
    }
    void finishSdrPreview(const QString& key, uint64_t id, const QImage& img, const MediaLoadState& st, const QString& err) {
        m_state->finishSdrPreview(key, id, img, st, err);
    }
    void cancelSdrPreviewWaiter(const QString& key, const std::shared_ptr<std::atomic_bool>& flag) {
        m_state->cancelSdrPreviewWaiter(key, flag);
    }

    [[nodiscard]] bool joinOrStartHdrPreview(const QString& key, HdrPreviewWaiter w, uint64_t* id,
                                             std::shared_ptr<std::atomic_bool>* cancelled) {
        return m_state->joinOrStartHdrPreview(key, std::move(w), id, cancelled);
    }
    void finishHdrPreview(const QString& key, uint64_t id, bool ok, const HdrPreviewEntry& e, const QString& err) {
        m_state->finishHdrPreview(key, id, ok, e, err);
    }
    void cancelHdrPreviewWaiter(const QString& key, const std::shared_ptr<std::atomic_bool>& flag) {
        m_state->cancelHdrPreviewWaiter(key, flag);
    }
    void cancelAllPreviews() noexcept {
        if (m_state) m_state->cancelAllPreviews();
    }
    void markDestroyed() noexcept {
        if (m_state) m_state->markDestroyed();
    }

    [[nodiscard]] static QString normalizeImageId(const QString& rawId);

signals:
    void mediaStateChanged(const QString& key, const QString& kind);
    void thumbUpgraded(const QString& assetKey, int bucket, const QString& tier);
    void assetMetaEnriched(const QString& assetKey, int naturalWidth, int naturalHeight,
                           const QString& fileHash, bool dimsUpdated);

protected:
    void connectNotify(const QMetaMethod& signal) override;
    void disconnectNotify(const QMetaMethod& signal) override;

private:
    std::shared_ptr<MediaRegistryState> m_state;
    static std::atomic<MediaRegistry*> s_globalInstance;
};

}  // namespace miaopic
