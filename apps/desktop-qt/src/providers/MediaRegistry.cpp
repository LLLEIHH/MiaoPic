#include "providers/MediaRegistry.h"

#include <QCoreApplication>
#include <QMetaMethod>
#include <QMetaObject>
#include <QUrl>

#include "miaopic_ffi.h"

namespace miaopic {

namespace {

bool sourceChanged(const MediaSourceEntry& prev, const QString& nextPath, const QString& nextHash,
                   bool nextOffline) {
    return prev.sourcePath != nextPath ||
           (!nextHash.isEmpty() && !prev.fileHash.isEmpty() && prev.fileHash != nextHash) ||
           (nextOffline && !prev.forceOffline);
}

MediaLoadState cancelledLoadState(MediaLoadState base = {}) {
    base.status = QStringLiteral("cancelled");
    return base;
}

void cancelSdr(SdrPreviewWaiter& w, const MediaLoadState& st = {},
               const QString& msg = QStringLiteral("ERR_CANCELLED: 预览请求已取消")) {
    w.onDone({}, cancelledLoadState(st), msg);
}

void cancelHdr(HdrPreviewWaiter& w,
               const QString& msg = QStringLiteral("ERR_CANCELLED: HDR 预览请求已取消")) {
    w.onDone(false, {}, msg);
}

const QMetaMethod& stateChangedMetaMethod() {
    static const QMetaMethod kSig = QMetaMethod::fromSignal(&MediaRegistry::mediaStateChanged);
    return kSig;
}

}  // namespace

HdrPixelBuffer::~HdrPixelBuffer() {
    if (data != nullptr && (capacity > 0 || elementCount > 0)) {
        const size_t effectiveCap = (capacity > 0) ? capacity : elementCount;
        miaopic_ffi_rgba16f_vec_free(data, elementCount, effectiveCap);
        data = nullptr;
        elementCount = 0;
        capacity = 0;
    }
}

Rgba8Buffer::~Rgba8Buffer() {
    if (data != nullptr && (capacity > 0 || byteCount > 0)) {
        const size_t effectiveCap = (capacity > 0) ? capacity : byteCount;
        miaopic_ffi_rgba_vec_free(data, byteCount, effectiveCap);
        data = nullptr;
        byteCount = 0;
        capacity = 0;
    }
}

Lut3DBuffer::~Lut3DBuffer() {
    if (arcCtx != nullptr) {
        miaopic_ffi_u16_arc_free(arcCtx);
        arcCtx = nullptr;
        data = nullptr;
        elementCount = 0;
    }
}

QVariantMap MediaLoadState::toVariantMap() const {
    return {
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

MediaRegistryState::MediaRegistryState(MediaRegistry* owner)
    : m_owner(owner),
      m_previewCache(3, 64LL * 1024 * 1024),
      m_hdrPreviewCache(2, 96LL * 1024 * 1024) {}

void MediaRegistryState::cancelAllPreviews() noexcept {
    const QString msg = QStringLiteral("ERR_CANCELLED: 预览请求已取消");
    m_sdrFlights.drainAll(&miaopic_preview_cancel,
                          [&msg](SdrPreviewWaiter& w) { cancelSdr(w, {}, msg); });
    m_hdrFlights.drainAll(&miaopic_preview_cancel,
                          [&msg](HdrPreviewWaiter& w) { cancelHdr(w, msg); });
}

void MediaRegistryState::markDestroyed() noexcept {
    m_alive.store(false, std::memory_order_release);
    cancelAllPreviews();
}

void MediaRegistryState::dispatchToOwner(std::function<void(MediaRegistry*)> fn) {
    if (!m_alive.load(std::memory_order_acquire)) return;
    QObject* app = QCoreApplication::instance();
    if (app == nullptr) return;
    auto self = shared_from_this();
    QMetaObject::invokeMethod(
        app,
        [self = std::move(self), fn = std::move(fn)]() {
            if (self->m_alive.load(std::memory_order_acquire) && self->m_owner) {
                fn(self->m_owner.data());
            }
        },
        Qt::QueuedConnection);
}

void MediaRegistryState::notifyThumbUpgraded(const QString& assetKey, int bucket,
                                             const QString& tier) {
    dispatchToOwner([assetKey, bucket, tier](MediaRegistry* owner) {
        emit owner->thumbUpgraded(assetKey, bucket, tier);
    });
}

void MediaRegistryState::evictPreviewAndBumpEpoch(const QStringList& previewKeys,
                                                  const QStringList& hdrPaths) {
    std::lock_guard<std::mutex> previewGuard(m_previewLock);
    for (const QString& k : previewKeys) {
        if (!k.isEmpty()) m_previewCache.erase(k);
    }
    for (const QString& p : hdrPaths) {
        if (p.isEmpty()) continue;
        const QString prefix = p + QLatin1Char('|');
        m_hdrPreviewCache.eraseIf([&prefix](const QString& k) { return k.startsWith(prefix); });
    }
    m_sourceEpoch.fetch_add(1, std::memory_order_release);
}

void MediaRegistryState::registerSource(const QString& key, const QString& sourcePath,
                                        bool forceOffline, const QString& fileHash) {
    QWriteLocker locker(&m_sourceLock);
    QString effectiveHash = fileHash;
    QString oldPath;
    bool changed = false;
    if (const auto it = m_sources.constFind(key); it != m_sources.constEnd()) {
        oldPath = it.value().sourcePath;
        if (effectiveHash.isEmpty() && oldPath == sourcePath) effectiveHash = it.value().fileHash;
        changed = sourceChanged(it.value(), sourcePath, effectiveHash, forceOffline);
    }
    m_sources.insert(key, MediaSourceEntry{sourcePath, forceOffline, effectiveHash});
    if (changed) {
        QStringList paths{oldPath};
        if (sourcePath != oldPath) paths.append(sourcePath);
        evictPreviewAndBumpEpoch({key}, paths);
    }
}

void MediaRegistryState::updateSourceFileHash(const QString& key, const QString& fileHash) {
    if (key.isEmpty() || fileHash.isEmpty()) return;
    QWriteLocker locker(&m_sourceLock);
    const auto it = m_sources.find(key);
    if (it != m_sources.end() && it.value().fileHash.isEmpty()) {
        it.value().fileHash = fileHash;
    }
}

void MediaRegistryState::upsertSources(const QVector<QPair<QString, MediaSourceEntry>>& entries) {
    if (entries.isEmpty()) return;

    // 读锁快速预检：筛选/排序/二次快照若映射未变则零写锁短路，不阻塞并发缩略图工作线程
    QVector<qsizetype> dirtyIndices;
    {
        QReadLocker readLocker(&m_sourceLock);
        for (qsizetype i = 0; i < entries.size(); ++i) {
            const auto& [key, next] = entries.at(i);
            const auto it = m_sources.constFind(key);
            if (it == m_sources.constEnd()) {
                dirtyIndices.append(i);
                continue;
            }
            const MediaSourceEntry& prev = it.value();
            const QString& effectiveHash =
                (next.fileHash.isEmpty() && prev.sourcePath == next.sourcePath) ? prev.fileHash
                                                                                : next.fileHash;
            if (prev.sourcePath != next.sourcePath || prev.forceOffline != next.forceOffline ||
                prev.fileHash != effectiveHash) {
                dirtyIndices.append(i);
            }
        }
    }
    if (dirtyIndices.isEmpty()) return;

    QWriteLocker writeLocker(&m_sourceLock);
    QStringList evictPreviewKeys;
    QStringList evictHdrPaths;
    for (const qsizetype i : dirtyIndices) {
        const auto& [key, next] = entries.at(i);
        QString effectiveHash = next.fileHash;
        QString oldPath;
        bool changed = false;
        if (const auto it = m_sources.constFind(key); it != m_sources.constEnd()) {
            oldPath = it.value().sourcePath;
            if (effectiveHash.isEmpty() && oldPath == next.sourcePath) {
                effectiveHash = it.value().fileHash;
            }
            if (it.value().sourcePath == next.sourcePath &&
                it.value().forceOffline == next.forceOffline &&
                it.value().fileHash == effectiveHash) {
                continue;
            }
            changed = sourceChanged(it.value(), next.sourcePath, effectiveHash, next.forceOffline);
        }
        m_sources.insert(key, MediaSourceEntry{next.sourcePath, next.forceOffline, effectiveHash});
        if (changed) {
            evictPreviewKeys.append(key);
            if (!oldPath.isEmpty()) evictHdrPaths.append(oldPath);
            if (next.sourcePath != oldPath && !next.sourcePath.isEmpty()) {
                evictHdrPaths.append(next.sourcePath);
            }
        }
    }
    if (!evictPreviewKeys.isEmpty()) {
        evictPreviewAndBumpEpoch(evictPreviewKeys, evictHdrPaths);
    }
}

void MediaRegistryState::replaceSourcesWithPrefix(const QString& prefix,
                                                  const QHash<QString, MediaSourceEntry>& entries) {
    QWriteLocker locker(&m_sourceLock);
    QStringList evictPreviewKeys;
    QStringList evictHdrPaths;
    for (auto it = m_sources.begin(); it != m_sources.end();) {
        if (!it.key().startsWith(prefix)) {
            ++it;
            continue;
        }
        const auto nextIt = entries.constFind(it.key());
        if (nextIt == entries.constEnd()) {
            evictPreviewKeys.append(it.key());
            evictHdrPaths.append(it.value().sourcePath);
            it = m_sources.erase(it);
        } else {
            if (sourceChanged(it.value(), nextIt.value().sourcePath, nextIt.value().fileHash,
                              nextIt.value().forceOffline)) {
                evictPreviewKeys.append(it.key());
                evictHdrPaths.append(it.value().sourcePath);
                if (nextIt.value().sourcePath != it.value().sourcePath) {
                    evictHdrPaths.append(nextIt.value().sourcePath);
                }
            }
            ++it;
        }
    }
    for (auto it = entries.cbegin(); it != entries.cend(); ++it) {
        m_sources.insert(it.key(), it.value());
    }
    if (!evictPreviewKeys.isEmpty()) {
        evictPreviewAndBumpEpoch(evictPreviewKeys, evictHdrPaths);
    }
}

bool MediaRegistryState::lookupSource(const QString& key, MediaSourceEntry* outEntry) const {
    QReadLocker locker(&m_sourceLock);
    auto it = m_sources.constFind(key);
    if (it == m_sources.constEnd() && !key.contains(QLatin1Char('/'))) {
        it = m_sources.constFind(QStringLiteral("asset/") + key);
    }
    if (it == m_sources.constEnd()) return false;
    if (outEntry != nullptr) *outEntry = it.value();
    return true;
}

void MediaRegistryState::updateState(const QString& key, const QString& kind,
                                     const MediaLoadState& state) {
    const int listeners = m_stateListenerCount.load(std::memory_order_relaxed);
    if (!m_stateTrackingEnabled.load(std::memory_order_relaxed) && listeners <= 0) {
        return;
    }
    {
        QWriteLocker locker(&m_stateLock);
        constexpr qsizetype kMaxStateEntries = 512;
        const QString sk = kind + QLatin1Char(':') + key;
        if (auto it = m_states.find(sk); it != m_states.end()) {
            it.value().first = state;
            m_stateLru.splice(m_stateLru.begin(), m_stateLru, it.value().second);
        } else {
            while (m_states.size() >= kMaxStateEntries && !m_stateLru.empty()) {
                const QString oldest = m_stateLru.back();
                m_stateLru.pop_back();
                m_states.remove(oldest);
            }
            m_stateLru.push_front(sk);
            m_states.insert(sk, {state, m_stateLru.begin()});
        }
    }
    if (listeners > 0) {
        dispatchToOwner([key, kind](MediaRegistry* o) { emit o->mediaStateChanged(key, kind); });
    }
}

void MediaRegistryState::resetAllStates() {
    {
        QWriteLocker locker(&m_stateLock);
        m_states.clear();
        m_stateLru.clear();
    }
    if (m_stateListenerCount.load(std::memory_order_relaxed) > 0) {
        dispatchToOwner([](MediaRegistry* o) { emit o->mediaStateChanged({}, {}); });
    }
}

bool MediaRegistryState::joinOrStartSdrPreview(const QString& flightKey, SdrPreviewWaiter waiter,
                                               uint64_t* outTaskId,
                                               std::shared_ptr<std::atomic_bool>* outTaskCancelled) {
    return m_sdrFlights.joinOrStart(flightKey, std::move(waiter), &MediaRegistry::nextPreviewTaskId,
                                    outTaskId, outTaskCancelled,
                                    [](SdrPreviewWaiter& w) { cancelSdr(w); });
}

void MediaRegistryState::finishSdrPreview(const QString& flightKey, uint64_t taskId,
                                          const QImage& image, const MediaLoadState& state,
                                          const QString& error) {
    m_sdrFlights.finish(
        flightKey, taskId, [&](SdrPreviewWaiter& w) { w.onDone(image, state, error); },
        [&](SdrPreviewWaiter& w) { cancelSdr(w, state); });
}

void MediaRegistryState::cancelSdrPreviewWaiter(
    const QString& flightKey, const std::shared_ptr<std::atomic_bool>& waiterFlag) {
    m_sdrFlights.cancelWaiter(flightKey, waiterFlag, &miaopic_preview_cancel);
}

bool MediaRegistryState::joinOrStartHdrPreview(const QString& hdrKey, HdrPreviewWaiter waiter,
                                               uint64_t* outTaskId,
                                               std::shared_ptr<std::atomic_bool>* outTaskCancelled) {
    return m_hdrFlights.joinOrStart(hdrKey, std::move(waiter), &MediaRegistry::nextPreviewTaskId,
                                    outTaskId, outTaskCancelled,
                                    [](HdrPreviewWaiter& w) { cancelHdr(w); });
}

void MediaRegistryState::finishHdrPreview(const QString& hdrKey, uint64_t taskId, bool ok,
                                          const HdrPreviewEntry& entry, const QString& error) {
    m_hdrFlights.finish(
        hdrKey, taskId, [&](HdrPreviewWaiter& w) { w.onDone(ok, entry, error); },
        [](HdrPreviewWaiter& w) { cancelHdr(w); });
}

void MediaRegistryState::cancelHdrPreviewWaiter(
    const QString& hdrKey, const std::shared_ptr<std::atomic_bool>& waiterFlag) {
    m_hdrFlights.cancelWaiter(hdrKey, waiterFlag, &miaopic_preview_cancel);
}

std::atomic<MediaRegistry*> MediaRegistry::s_globalInstance{nullptr};

MediaRegistry::MediaRegistry(QObject* parent)
    : QObject(parent), m_state(std::make_shared<MediaRegistryState>(this)) {}

MediaRegistry::~MediaRegistry() {
    if (m_state) m_state->markDestroyed();
    MediaRegistry* expected = this;
    s_globalInstance.compare_exchange_strong(expected, nullptr, std::memory_order_acq_rel);
}

void MediaRegistry::setGlobalInstance(MediaRegistry* instance) noexcept {
    s_globalInstance.store(instance, std::memory_order_release);
}

MediaRegistry* MediaRegistry::globalInstance() noexcept {
    return s_globalInstance.load(std::memory_order_acquire);
}

void MediaRegistry::connectNotify(const QMetaMethod& signal) {
    if (m_state && signal == stateChangedMetaMethod()) {
        m_state->incrementStateListener();
    }
    QObject::connectNotify(signal);
}

void MediaRegistry::disconnectNotify(const QMetaMethod& signal) {
    if (m_state && signal == stateChangedMetaMethod()) {
        m_state->decrementStateListener();
    } else if (m_state && !signal.isValid()) {
        auto state = m_state;
        QPointer<MediaRegistry> self(this);
        if (QObject* app = QCoreApplication::instance();
            app != nullptr && !QCoreApplication::closingDown()) {
            QMetaObject::invokeMethod(
                app,
                [self, state]() {
                    if (self) {
                        state->setStateListenerCount(
                            self->receivers(SIGNAL(mediaStateChanged(QString,QString))));
                    }
                },
                Qt::QueuedConnection);
        }
    }
    QObject::disconnectNotify(signal);
}

QString MediaRegistry::hdrCacheKey(const QString& absPath, int maxEdge, bool rawLinear) {
    return QStringLiteral("%1|%2|%3").arg(absPath).arg(maxEdge).arg(rawLinear ? 1 : 0);
}

uint64_t MediaRegistry::nextPreviewTaskId() noexcept {
    static std::atomic<uint64_t> s_taskId{1};
    return s_taskId.fetch_add(1, std::memory_order_relaxed);
}

QString MediaRegistry::normalizeImageId(const QString& rawId) {
    QString clean = rawId;
    if (const qsizetype qIdx = clean.indexOf(QLatin1Char('?')); qIdx >= 0) clean.truncate(qIdx);
    if (const qsizetype hIdx = clean.indexOf(QLatin1Char('#')); hIdx >= 0) clean.truncate(hIdx);
    return QUrl::fromPercentEncoding(clean.toUtf8());
}

}  // namespace miaopic
