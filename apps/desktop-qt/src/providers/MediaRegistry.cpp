#include "providers/MediaRegistry.h"

#include <QCoreApplication>
#include <QMetaMethod>
#include <QMetaObject>
#include <QReadLocker>
#include <QUrl>
#include <QWriteLocker>

#include "miaopic_ffi.h"

namespace miaopic {

HdrPixelBuffer::~HdrPixelBuffer() {
    if (data != nullptr && elementCount > 0) {
        miaopic_ffi_rgba16f_free(data, elementCount);
        data = nullptr;
        elementCount = 0;
    }
}

QVariantMap MediaLoadState::toVariantMap() const {
    return QVariantMap{
        {QStringLiteral("status"), status},
        {QStringLiteral("width"), width},
        {QStringLiteral("height"), height},
        {QStringLiteral("naturalWidth"), naturalWidth},
        {QStringLiteral("naturalHeight"), naturalHeight},
        {QStringLiteral("colorMode"), colorMode},
        {QStringLiteral("bitDepth"), bitDepth},
        {QStringLiteral("fromCache"), fromCache},
        {QStringLiteral("isCropped"), isCropped},
        {QStringLiteral("thumbBucket"), thumbBucket},
        {QStringLiteral("thumbTier"), thumbTier},
        {QStringLiteral("upgradePending"), upgradePending},
        {QStringLiteral("elapsedMs"), elapsedMs},
        {QStringLiteral("errorCode"), errorCode},
        {QStringLiteral("errorMessage"), errorMessage},
    };
}

// ============================================================================
// MediaRegistryState（跨线程共享内核）
// ============================================================================

MediaRegistryState::MediaRegistryState(MediaRegistry* owner) : m_owner(owner) {}

void MediaRegistryState::markDestroyed() noexcept {
    m_alive.store(false, std::memory_order_release);
}

void MediaRegistryState::setCacheRoot(const QString& cacheRoot) {
    QWriteLocker locker(&m_lock);
    m_cacheRoot = cacheRoot;
}

QString MediaRegistryState::cacheRoot() const {
    QReadLocker locker(&m_lock);
    return m_cacheRoot;
}

void MediaRegistryState::setThumbPolicy(uint8_t tier, uint8_t displayTier,
                                        uint32_t recommendedBucket) {
    QWriteLocker locker(&m_lock);
    m_thumbTier = tier;
    m_displayTier = displayTier;
    m_recommendedBucket = recommendedBucket;
}

uint8_t MediaRegistryState::thumbTier() const {
    QReadLocker locker(&m_lock);
    return m_thumbTier;
}

uint8_t MediaRegistryState::displayTier() const {
    QReadLocker locker(&m_lock);
    return m_displayTier;
}

uint32_t MediaRegistryState::recommendedBucket() const {
    QReadLocker locker(&m_lock);
    return m_recommendedBucket;
}

void MediaRegistryState::notifyThumbUpgraded(const QString& assetKey, int bucket,
                                             const QString& tier) {
    if (!m_alive.load(std::memory_order_acquire)) {
        return;
    }
    QObject* app = QCoreApplication::instance();
    if (app == nullptr) {
        return;
    }
    auto self = shared_from_this();
    QMetaObject::invokeMethod(
        app,
        [self = std::move(self), assetKey, bucket, tier]() {
            if (self->m_alive.load(std::memory_order_acquire) && self->m_owner) {
                emit self->m_owner->thumbUpgraded(assetKey, bucket, tier);
            }
        },
        Qt::QueuedConnection);
}

void MediaRegistryState::registerSource(const QString& key, const QString& sourcePath,
                                        bool forceOffline, const QString& fileHash) {
    QWriteLocker locker(&m_lock);
    QString effectiveHash = fileHash;
    if (effectiveHash.isEmpty()) {
        if (const auto it = m_sources.constFind(key);
            it != m_sources.constEnd() && it.value().sourcePath == sourcePath) {
            effectiveHash = it.value().fileHash;
        }
    }
    m_sources.insert(key, MediaSourceEntry{sourcePath, forceOffline, effectiveHash});
}

void MediaRegistryState::replaceSourcesWithPrefix(const QString& prefix,
                                                  const QHash<QString, MediaSourceEntry>& entries) {
    QWriteLocker locker(&m_lock);
    for (auto it = m_sources.begin(); it != m_sources.end();) {
        if (!it.key().startsWith(prefix)) {
            ++it;
            continue;
        }
        const auto nextIt = entries.constFind(it.key());
        if (nextIt == entries.constEnd()) {
            if (const auto pit = m_previewCache.find(it.key()); pit != m_previewCache.end()) {
                m_previewCacheBytes -= pit.value().sizeInBytes();
                m_previewCache.erase(pit);
                m_previewLruOrder.removeAll(it.key());
            }
            evictHdrCacheByPathLocked(it.value().sourcePath);
            it = m_sources.erase(it);
        } else {
            // 仅当路径或内容哈希发生变化时才失效该条目的高清/HDR 预览缓存
            const bool changed = it.value().sourcePath != nextIt.value().sourcePath ||
                                 (!nextIt.value().fileHash.isEmpty() &&
                                  !it.value().fileHash.isEmpty() &&
                                  it.value().fileHash != nextIt.value().fileHash);
            if (changed) {
                if (const auto pit = m_previewCache.find(it.key()); pit != m_previewCache.end()) {
                    m_previewCacheBytes -= pit.value().sizeInBytes();
                    m_previewCache.erase(pit);
                    m_previewLruOrder.removeAll(it.key());
                }
                evictHdrCacheByPathLocked(it.value().sourcePath);
                if (nextIt.value().sourcePath != it.value().sourcePath) {
                    evictHdrCacheByPathLocked(nextIt.value().sourcePath);
                }
            }
            ++it;
        }
    }
    for (auto it = entries.cbegin(); it != entries.cend(); ++it) {
        m_sources.insert(it.key(), it.value());
    }
    if (m_previewCacheBytes < 0) {
        m_previewCacheBytes = 0;
    }
}

void MediaRegistryState::removeSourcesWithPrefix(const QString& prefix) {
    QWriteLocker locker(&m_lock);
    for (auto it = m_sources.begin(); it != m_sources.end();) {
        if (it.key().startsWith(prefix)) {
            if (const auto pit = m_previewCache.find(it.key()); pit != m_previewCache.end()) {
                m_previewCacheBytes -= pit.value().sizeInBytes();
                m_previewCache.erase(pit);
                m_previewLruOrder.removeAll(it.key());
            }
            evictHdrCacheByPathLocked(it.value().sourcePath);
            it = m_sources.erase(it);
        } else {
            ++it;
        }
    }
    if (m_previewCacheBytes < 0) {
        m_previewCacheBytes = 0;
    }
}

void MediaRegistryState::clearSources() {
    QWriteLocker locker(&m_lock);
    m_sources.clear();
    m_states.clear();
    m_previewCache.clear();
    m_previewLruOrder.clear();
    m_previewCacheBytes = 0;
    m_hdrPreviewCache.clear();
    m_hdrLruOrder.clear();
    m_hdrCacheBytes = 0;
}

bool MediaRegistryState::lookupSource(const QString& key, MediaSourceEntry* outEntry) const {
    QReadLocker locker(&m_lock);
    auto it = m_sources.constFind(key);
    // 兼容短协议 `image://thumb/{asset_id}?...` 自动映射至 `asset/{asset_id}`
    if (it == m_sources.constEnd() && !key.contains(QLatin1Char('/'))) {
        it = m_sources.constFind(QStringLiteral("asset/") + key);
    }
    if (it == m_sources.constEnd()) {
        return false;
    }
    if (outEntry != nullptr) {
        *outEntry = it.value();
    }
    return true;
}

void MediaRegistryState::updateState(const QString& key, const QString& kind,
                                     const MediaLoadState& state) {
    {
        QWriteLocker locker(&m_lock);
        constexpr qsizetype kMaxStateEntries = 512;
        if (m_states.size() >= kMaxStateEntries && !m_states.contains(stateKey(key, kind))) {
            m_states.clear();
        }
        m_states.insert(stateKey(key, kind), state);
    }
    if (m_alive.load(std::memory_order_acquire) &&
        m_stateListenerCount.load(std::memory_order_relaxed) > 0) {
        if (QObject* app = QCoreApplication::instance(); app != nullptr) {
            auto self = shared_from_this();
            QMetaObject::invokeMethod(
                app,
                [self = std::move(self), key, kind]() {
                    if (self->m_alive.load(std::memory_order_acquire) && self->m_owner) {
                        emit self->m_owner->mediaStateChanged(key, kind);
                    }
                },
                Qt::QueuedConnection);
        }
    }
}

void MediaRegistryState::resetAllStates() {
    {
        QWriteLocker locker(&m_lock);
        m_states.clear();
    }
    if (m_alive.load(std::memory_order_acquire) &&
        m_stateListenerCount.load(std::memory_order_relaxed) > 0) {
        if (QObject* app = QCoreApplication::instance(); app != nullptr) {
            auto self = shared_from_this();
            QMetaObject::invokeMethod(
                app,
                [self = std::move(self)]() {
                    if (self->m_alive.load(std::memory_order_acquire) && self->m_owner) {
                        emit self->m_owner->mediaStateChanged(QString(), QString());
                    }
                },
                Qt::QueuedConnection);
        }
    }
}

MediaLoadState MediaRegistryState::stateFor(const QString& key, const QString& kind) const {
    QReadLocker locker(&m_lock);
    return m_states.value(stateKey(key, kind));
}

void MediaRegistryState::storePreviewImage(const QString& key, const QImage& image) {
    if (key.isEmpty() || image.isNull()) {
        return;
    }
    constexpr int64_t kMaxPreviewBytes = 64LL * 1024 * 1024;
    const int64_t bytes = image.sizeInBytes();
    QWriteLocker locker(&m_lock);
    if (const auto it = m_previewCache.find(key); it != m_previewCache.end()) {
        m_previewCacheBytes -= it.value().sizeInBytes();
        m_previewCache.erase(it);
        m_previewLruOrder.removeAll(key);
    }
    if (bytes > kMaxPreviewBytes) {
        if (m_previewCacheBytes < 0) {
            m_previewCacheBytes = 0;
        }
        return;
    }
    m_previewCache.insert(key, image);
    m_previewLruOrder.append(key);
    m_previewCacheBytes += bytes;
    evictPreviewCacheLocked();
}

bool MediaRegistryState::lookupPreviewImage(const QString& key, QImage* outImage) const {
    if (key.isEmpty()) {
        return false;
    }
    QWriteLocker locker(&m_lock);
    const auto it = m_previewCache.constFind(key);
    if (it == m_previewCache.constEnd()) {
        return false;
    }
    if (outImage != nullptr) {
        *outImage = it.value();
    }
    m_previewLruOrder.removeAll(key);
    m_previewLruOrder.append(key);
    return true;
}

bool MediaRegistryState::hasPreviewImage(const QString& key) const {
    if (key.isEmpty()) {
        return false;
    }
    QReadLocker locker(&m_lock);
    return m_previewCache.contains(key);
}

void MediaRegistryState::invalidatePreviewForAsset(const QString& key, const QString& absPath) {
    QWriteLocker locker(&m_lock);
    if (!key.isEmpty()) {
        if (const auto pit = m_previewCache.find(key); pit != m_previewCache.end()) {
            m_previewCacheBytes -= pit.value().sizeInBytes();
            m_previewCache.erase(pit);
            m_previewLruOrder.removeAll(key);
        }
        if (m_previewCacheBytes < 0) {
            m_previewCacheBytes = 0;
        }
    }
    if (!absPath.isEmpty()) {
        evictHdrCacheByPathLocked(absPath);
    }
}

void MediaRegistryState::clearPreviewCache() {
    QWriteLocker locker(&m_lock);
    m_previewCache.clear();
    m_previewLruOrder.clear();
    m_previewCacheBytes = 0;
    m_hdrPreviewCache.clear();
    m_hdrLruOrder.clear();
    m_hdrCacheBytes = 0;
}

void MediaRegistryState::storeHdrPreview(const QString& key, const HdrPreviewEntry& entry) {
    if (key.isEmpty() || !entry.rgba16fBytes || entry.size.isEmpty()) {
        return;
    }
    constexpr int64_t kMaxHdrBytes = 96LL * 1024 * 1024;
    const int64_t bytes = entry.rgba16fBytes->byteLength();
    QWriteLocker locker(&m_lock);
    if (const auto it = m_hdrPreviewCache.find(key); it != m_hdrPreviewCache.end()) {
        if (it.value().rgba16fBytes) {
            m_hdrCacheBytes -= it.value().rgba16fBytes->byteLength();
        }
        m_hdrPreviewCache.erase(it);
        m_hdrLruOrder.removeAll(key);
    }
    if (bytes > kMaxHdrBytes) {
        if (m_hdrCacheBytes < 0) {
            m_hdrCacheBytes = 0;
        }
        return;
    }
    m_hdrPreviewCache.insert(key, entry);
    m_hdrLruOrder.append(key);
    m_hdrCacheBytes += bytes;
    evictHdrPreviewCacheLocked();
}

bool MediaRegistryState::lookupHdrPreview(const QString& key, HdrPreviewEntry* outEntry) const {
    if (key.isEmpty()) {
        return false;
    }
    QWriteLocker locker(&m_lock);
    const auto it = m_hdrPreviewCache.constFind(key);
    if (it == m_hdrPreviewCache.constEnd()) {
        return false;
    }
    if (outEntry != nullptr) {
        *outEntry = it.value();
    }
    m_hdrLruOrder.removeAll(key);
    m_hdrLruOrder.append(key);
    return true;
}

bool MediaRegistryState::hasHdrPreview(const QString& key) const {
    if (key.isEmpty()) {
        return false;
    }
    QReadLocker locker(&m_lock);
    return m_hdrPreviewCache.contains(key);
}

void MediaRegistryState::clearHdrPreviewCache() {
    QWriteLocker locker(&m_lock);
    m_hdrPreviewCache.clear();
    m_hdrLruOrder.clear();
    m_hdrCacheBytes = 0;
}

void MediaRegistryState::setDecodePool(QThreadPool* pool) noexcept {
    m_decodePool.store(pool, std::memory_order_release);
}

QThreadPool* MediaRegistryState::decodePool() const noexcept {
    return m_decodePool.load(std::memory_order_acquire);
}

bool MediaRegistryState::joinOrStartSdrPreview(const QString& flightKey, SdrPreviewWaiter waiter,
                                               uint64_t* outTaskId,
                                               std::shared_ptr<std::atomic_bool>* outTaskCancelled) {
    std::shared_ptr<SdrPreviewFlight> replacedFlight;
    {
        std::lock_guard<std::mutex> guard(m_flightMutex);
        auto it = m_sdrFlights.find(flightKey);
        if (it != m_sdrFlights.end() && it.value()) {
            if (!it.value()->taskCancelled->load(std::memory_order_relaxed)) {
                it.value()->waiters.push_back(std::move(waiter));
                if (outTaskId != nullptr) {
                    *outTaskId = it.value()->taskId;
                }
                if (outTaskCancelled != nullptr) {
                    *outTaskCancelled = it.value()->taskCancelled;
                }
                return false;
            }
            replacedFlight = std::move(it.value());
        }

        auto flight = std::make_shared<SdrPreviewFlight>();
        flight->taskId = MediaRegistry::nextPreviewTaskId();
        flight->taskCancelled = std::make_shared<std::atomic_bool>(false);
        flight->waiters.push_back(std::move(waiter));
        m_sdrFlights.insert(flightKey, flight);

        if (outTaskId != nullptr) {
            *outTaskId = flight->taskId;
        }
        if (outTaskCancelled != nullptr) {
            *outTaskCancelled = flight->taskCancelled;
        }
    }
    if (replacedFlight) {
        MediaLoadState cst;
        cst.status = QStringLiteral("cancelled");
        for (auto& w : replacedFlight->waiters) {
            if (w.onDone) {
                w.onDone({}, cst, QStringLiteral("ERR_CANCELLED: 预览请求已取消"));
            }
        }
    }
    return true;
}

void MediaRegistryState::finishSdrPreview(const QString& flightKey, uint64_t taskId,
                                          const QImage& image, const MediaLoadState& state,
                                          const QString& error) {
    std::shared_ptr<SdrPreviewFlight> flight;
    {
        std::lock_guard<std::mutex> guard(m_flightMutex);
        if (auto it = m_sdrFlights.find(flightKey);
            it != m_sdrFlights.end() && it.value() && it.value()->taskId == taskId) {
            flight = std::move(it.value());
            m_sdrFlights.erase(it);
        }
    }
    if (!flight) {
        return;
    }
    for (auto& w : flight->waiters) {
        if (!w.onDone) {
            continue;
        }
        if (w.cancelled && w.cancelled->load(std::memory_order_relaxed)) {
            MediaLoadState cst = state;
            cst.status = QStringLiteral("cancelled");
            w.onDone({}, cst, QStringLiteral("ERR_CANCELLED: 预览请求已取消"));
        } else {
            w.onDone(image, state, error);
        }
    }
}

void MediaRegistryState::cancelSdrPreviewWaiter(
    const QString& flightKey, const std::shared_ptr<std::atomic_bool>& waiterFlag) {
    if (waiterFlag) {
        waiterFlag->store(true, std::memory_order_relaxed);
    }
    if (flightKey.isEmpty()) {
        return;
    }
    uint64_t cancelTaskId = 0;
    {
        std::lock_guard<std::mutex> guard(m_flightMutex);
        auto it = m_sdrFlights.find(flightKey);
        if (it == m_sdrFlights.end() || !it.value()) {
            return;
        }
        const auto& flight = it.value();
        bool anyActive = false;
        for (const auto& w : flight->waiters) {
            if (!w.cancelled || !w.cancelled->load(std::memory_order_relaxed)) {
                anyActive = true;
                break;
            }
        }
        if (!anyActive && !flight->taskCancelled->exchange(true, std::memory_order_relaxed)) {
            cancelTaskId = flight->taskId;
        }
    }
    if (cancelTaskId != 0) {
        miaopic_preview_cancel(cancelTaskId);
    }
}

bool MediaRegistryState::joinOrStartHdrPreview(const QString& hdrKey, HdrPreviewWaiter waiter,
                                               uint64_t* outTaskId,
                                               std::shared_ptr<std::atomic_bool>* outTaskCancelled) {
    std::shared_ptr<HdrPreviewFlight> replacedFlight;
    {
        std::lock_guard<std::mutex> guard(m_flightMutex);
        auto it = m_hdrFlights.find(hdrKey);
        if (it != m_hdrFlights.end() && it.value()) {
            if (!it.value()->taskCancelled->load(std::memory_order_relaxed)) {
                it.value()->waiters.push_back(std::move(waiter));
                if (outTaskId != nullptr) {
                    *outTaskId = it.value()->taskId;
                }
                if (outTaskCancelled != nullptr) {
                    *outTaskCancelled = it.value()->taskCancelled;
                }
                return false;
            }
            replacedFlight = std::move(it.value());
        }

        auto flight = std::make_shared<HdrPreviewFlight>();
        flight->taskId = MediaRegistry::nextPreviewTaskId();
        flight->taskCancelled = std::make_shared<std::atomic_bool>(false);
        flight->waiters.push_back(std::move(waiter));
        m_hdrFlights.insert(hdrKey, flight);

        if (outTaskId != nullptr) {
            *outTaskId = flight->taskId;
        }
        if (outTaskCancelled != nullptr) {
            *outTaskCancelled = flight->taskCancelled;
        }
    }
    if (replacedFlight) {
        for (auto& w : replacedFlight->waiters) {
            if (w.onDone) {
                w.onDone(false, {}, QStringLiteral("ERR_CANCELLED: HDR 预览请求已取消"));
            }
        }
    }
    return true;
}

void MediaRegistryState::finishHdrPreview(const QString& hdrKey, uint64_t taskId, bool ok,
                                          const HdrPreviewEntry& entry, const QString& error) {
    std::shared_ptr<HdrPreviewFlight> flight;
    {
        std::lock_guard<std::mutex> guard(m_flightMutex);
        if (auto it = m_hdrFlights.find(hdrKey);
            it != m_hdrFlights.end() && it.value() && it.value()->taskId == taskId) {
            flight = std::move(it.value());
            m_hdrFlights.erase(it);
        }
    }
    if (!flight) {
        return;
    }
    for (auto& w : flight->waiters) {
        if (!w.onDone) {
            continue;
        }
        if (w.cancelled && w.cancelled->load(std::memory_order_relaxed)) {
            w.onDone(false, {}, QStringLiteral("ERR_CANCELLED: HDR 预览请求已取消"));
        } else {
            w.onDone(ok, entry, error);
        }
    }
}

void MediaRegistryState::cancelHdrPreviewWaiter(
    const QString& hdrKey, const std::shared_ptr<std::atomic_bool>& waiterFlag) {
    if (waiterFlag) {
        waiterFlag->store(true, std::memory_order_relaxed);
    }
    if (hdrKey.isEmpty()) {
        return;
    }
    uint64_t cancelTaskId = 0;
    {
        std::lock_guard<std::mutex> guard(m_flightMutex);
        auto it = m_hdrFlights.find(hdrKey);
        if (it == m_hdrFlights.end() || !it.value()) {
            return;
        }
        const auto& flight = it.value();
        bool anyActive = false;
        for (const auto& w : flight->waiters) {
            if (!w.cancelled || !w.cancelled->load(std::memory_order_relaxed)) {
                anyActive = true;
                break;
            }
        }
        if (!anyActive && !flight->taskCancelled->exchange(true, std::memory_order_relaxed)) {
            cancelTaskId = flight->taskId;
        }
    }
    if (cancelTaskId != 0) {
        miaopic_preview_cancel(cancelTaskId);
    }
}

void MediaRegistryState::evictHdrCacheByPathLocked(const QString& absPath) {
    if (absPath.isEmpty() || m_hdrPreviewCache.isEmpty()) {
        return;
    }
    const QString prefix = absPath + QLatin1Char('|');
    for (auto it = m_hdrPreviewCache.begin(); it != m_hdrPreviewCache.end();) {
        if (it.key().startsWith(prefix)) {
            if (it.value().rgba16fBytes) {
                m_hdrCacheBytes -= it.value().rgba16fBytes->byteLength();
            }
            m_hdrLruOrder.removeAll(it.key());
            it = m_hdrPreviewCache.erase(it);
        } else {
            ++it;
        }
    }
    if (m_hdrCacheBytes < 0) {
        m_hdrCacheBytes = 0;
    }
}

void MediaRegistryState::evictHdrPreviewCacheLocked() {
    constexpr int kMaxHdrEntries = 2;
    constexpr int64_t kMaxHdrBytes = 96LL * 1024 * 1024;
    while (!m_hdrLruOrder.isEmpty() &&
           (m_hdrLruOrder.size() > kMaxHdrEntries || m_hdrCacheBytes > kMaxHdrBytes)) {
        const QString oldest = m_hdrLruOrder.takeFirst();
        if (const auto it = m_hdrPreviewCache.find(oldest); it != m_hdrPreviewCache.end()) {
            if (it.value().rgba16fBytes) {
                m_hdrCacheBytes -= it.value().rgba16fBytes->byteLength();
            }
            m_hdrPreviewCache.erase(it);
        }
    }
    if (m_hdrCacheBytes < 0) {
        m_hdrCacheBytes = 0;
    }
}

void MediaRegistryState::evictPreviewCacheLocked() {
    constexpr int kMaxPreviewEntries = 3;
    constexpr int64_t kMaxPreviewBytes = 64LL * 1024 * 1024;
    while (!m_previewLruOrder.isEmpty() &&
           (m_previewLruOrder.size() > kMaxPreviewEntries ||
            m_previewCacheBytes > kMaxPreviewBytes)) {
        const QString oldest = m_previewLruOrder.takeFirst();
        if (const auto it = m_previewCache.find(oldest); it != m_previewCache.end()) {
            m_previewCacheBytes -= it.value().sizeInBytes();
            m_previewCache.erase(it);
        }
    }
    if (m_previewCacheBytes < 0) {
        m_previewCacheBytes = 0;
    }
}

QString MediaRegistryState::stateKey(const QString& key, const QString& kind) {
    return kind + QLatin1Char(':') + key;
}

// ============================================================================
// MediaRegistry（QObject 门面）
// ============================================================================

std::atomic<MediaRegistry*> MediaRegistry::s_globalInstance{nullptr};

MediaRegistry::MediaRegistry(QObject* parent)
    : QObject(parent), m_state(std::make_shared<MediaRegistryState>(this)) {}

MediaRegistry::~MediaRegistry() {
    if (m_state) {
        m_state->markDestroyed();
    }
    MediaRegistry* expected = this;
    s_globalInstance.compare_exchange_strong(expected, nullptr, std::memory_order_acq_rel);
}

void MediaRegistry::setGlobalInstance(MediaRegistry* instance) noexcept {
    s_globalInstance.store(instance, std::memory_order_release);
}

MediaRegistry* MediaRegistry::globalInstance() noexcept {
    return s_globalInstance.load(std::memory_order_acquire);
}

void MediaRegistry::setCacheRoot(const QString& cacheRoot) {
    m_state->setCacheRoot(cacheRoot);
}

QString MediaRegistry::cacheRoot() const {
    return m_state->cacheRoot();
}

void MediaRegistry::setThumbPolicy(uint8_t tier, uint8_t displayTier, uint32_t recommendedBucket) {
    m_state->setThumbPolicy(tier, displayTier, recommendedBucket);
}

uint8_t MediaRegistry::thumbTier() const {
    return m_state->thumbTier();
}

uint8_t MediaRegistry::displayTier() const {
    return m_state->displayTier();
}

uint32_t MediaRegistry::recommendedBucket() const {
    return m_state->recommendedBucket();
}

void MediaRegistry::notifyThumbUpgraded(const QString& assetKey, int bucket, const QString& tier) {
    m_state->notifyThumbUpgraded(assetKey, bucket, tier);
}

void MediaRegistry::registerSource(const QString& key, const QString& sourcePath,
                                   bool forceOffline, const QString& fileHash) {
    m_state->registerSource(key, sourcePath, forceOffline, fileHash);
}

void MediaRegistry::replaceSourcesWithPrefix(const QString& prefix,
                                             const QHash<QString, MediaSourceEntry>& entries) {
    m_state->replaceSourcesWithPrefix(prefix, entries);
}

void MediaRegistry::removeSourcesWithPrefix(const QString& prefix) {
    m_state->removeSourcesWithPrefix(prefix);
}

void MediaRegistry::clearSources() {
    m_state->clearSources();
}

bool MediaRegistry::lookupSource(const QString& key, MediaSourceEntry* outEntry) const {
    return m_state->lookupSource(key, outEntry);
}

void MediaRegistry::connectNotify(const QMetaMethod& signal) {
    static const QMetaMethod kStateChangedSignal =
        QMetaMethod::fromSignal(&MediaRegistry::mediaStateChanged);
    if (signal == kStateChangedSignal) {
        m_state->incrementStateListener();
    }
    QObject::connectNotify(signal);
}

void MediaRegistry::disconnectNotify(const QMetaMethod& signal) {
    static const QMetaMethod kStateChangedSignal =
        QMetaMethod::fromSignal(&MediaRegistry::mediaStateChanged);
    if (signal == kStateChangedSignal) {
        m_state->decrementStateListener();
    } else if (!signal.isValid()) {
        auto state = m_state;
        QPointer<MediaRegistry> self(this);
        if (QObject* app = QCoreApplication::instance(); app != nullptr) {
            QMetaObject::invokeMethod(
                app,
                [self, state]() {
                    if (self && !self->isSignalConnected(kStateChangedSignal)) {
                        state->resetStateListenerCount();
                    }
                },
                Qt::QueuedConnection);
        }
    }
    QObject::disconnectNotify(signal);
}

void MediaRegistry::updateState(const QString& key, const QString& kind,
                                const MediaLoadState& state) {
    m_state->updateState(key, kind, state);
}

void MediaRegistry::resetAllStates() {
    m_state->resetAllStates();
}

MediaLoadState MediaRegistry::stateFor(const QString& key, const QString& kind) const {
    return m_state->stateFor(key, kind);
}

void MediaRegistry::storePreviewImage(const QString& key, const QImage& image) {
    m_state->storePreviewImage(key, image);
}

bool MediaRegistry::lookupPreviewImage(const QString& key, QImage* outImage) const {
    return m_state->lookupPreviewImage(key, outImage);
}

bool MediaRegistry::hasPreviewImage(const QString& key) const {
    return m_state->hasPreviewImage(key);
}

void MediaRegistry::invalidatePreviewForAsset(const QString& key, const QString& absPath) {
    m_state->invalidatePreviewForAsset(key, absPath);
}

void MediaRegistry::clearPreviewCache() {
    m_state->clearPreviewCache();
}

QString MediaRegistry::hdrCacheKey(const QString& absPath, int maxEdge, bool rawLinear) {
    return QStringLiteral("%1|%2|%3").arg(absPath).arg(maxEdge).arg(rawLinear ? 1 : 0);
}

void MediaRegistry::storeHdrPreview(const QString& key, const HdrPreviewEntry& entry) {
    m_state->storeHdrPreview(key, entry);
}

bool MediaRegistry::lookupHdrPreview(const QString& key, HdrPreviewEntry* outEntry) const {
    return m_state->lookupHdrPreview(key, outEntry);
}

bool MediaRegistry::hasHdrPreview(const QString& key) const {
    return m_state->hasHdrPreview(key);
}

void MediaRegistry::clearHdrPreviewCache() {
    m_state->clearHdrPreviewCache();
}

void MediaRegistry::setDecodePool(QThreadPool* pool) noexcept {
    m_state->setDecodePool(pool);
}

QThreadPool* MediaRegistry::decodePool() const noexcept {
    return m_state->decodePool();
}

uint64_t MediaRegistry::nextPreviewTaskId() noexcept {
    static std::atomic<uint64_t> s_taskId{1};
    return s_taskId.fetch_add(1, std::memory_order_relaxed);
}

bool MediaRegistry::joinOrStartSdrPreview(const QString& flightKey, SdrPreviewWaiter waiter,
                                          uint64_t* outTaskId,
                                          std::shared_ptr<std::atomic_bool>* outTaskCancelled) {
    return m_state->joinOrStartSdrPreview(flightKey, std::move(waiter), outTaskId, outTaskCancelled);
}

void MediaRegistry::finishSdrPreview(const QString& flightKey, uint64_t taskId,
                                     const QImage& image, const MediaLoadState& state,
                                     const QString& error) {
    m_state->finishSdrPreview(flightKey, taskId, image, state, error);
}

void MediaRegistry::cancelSdrPreviewWaiter(const QString& flightKey,
                                           const std::shared_ptr<std::atomic_bool>& waiterFlag) {
    m_state->cancelSdrPreviewWaiter(flightKey, waiterFlag);
}

bool MediaRegistry::joinOrStartHdrPreview(const QString& hdrKey, HdrPreviewWaiter waiter,
                                          uint64_t* outTaskId,
                                          std::shared_ptr<std::atomic_bool>* outTaskCancelled) {
    return m_state->joinOrStartHdrPreview(hdrKey, std::move(waiter), outTaskId, outTaskCancelled);
}

void MediaRegistry::finishHdrPreview(const QString& hdrKey, uint64_t taskId, bool ok,
                                     const HdrPreviewEntry& entry, const QString& error) {
    m_state->finishHdrPreview(hdrKey, taskId, ok, entry, error);
}

void MediaRegistry::cancelHdrPreviewWaiter(const QString& hdrKey,
                                           const std::shared_ptr<std::atomic_bool>& waiterFlag) {
    m_state->cancelHdrPreviewWaiter(hdrKey, waiterFlag);
}

QString MediaRegistry::normalizeImageId(const QString& rawId) {
    QString clean = rawId;
    const qsizetype qIdx = clean.indexOf(QLatin1Char('?'));
    if (qIdx >= 0) {
        clean.truncate(qIdx);
    }
    const qsizetype hashIdx = clean.indexOf(QLatin1Char('#'));
    if (hashIdx >= 0) {
        clean.truncate(hashIdx);
    }
    return QUrl::fromPercentEncoding(clean.toUtf8());
}

}  // namespace miaopic
