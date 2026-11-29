#include "providers/MediaRegistry.h"

#include <QMetaObject>
#include <QReadLocker>
#include <QUrl>
#include <QWriteLocker>

namespace miaopic {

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
        {QStringLiteral("elapsedMs"), elapsedMs},
        {QStringLiteral("errorCode"), errorCode},
        {QStringLiteral("errorMessage"), errorMessage},
    };
}

MediaRegistry* MediaRegistry::s_globalInstance = nullptr;

MediaRegistry::MediaRegistry(QObject* parent) : QObject(parent) {}

void MediaRegistry::setGlobalInstance(MediaRegistry* instance) noexcept {
    s_globalInstance = instance;
}

MediaRegistry* MediaRegistry::globalInstance() noexcept {
    return s_globalInstance;
}

void MediaRegistry::setCacheRoot(const QString& cacheRoot) {
    QWriteLocker locker(&m_lock);
    m_cacheRoot = cacheRoot;
}

QString MediaRegistry::cacheRoot() const {
    QReadLocker locker(&m_lock);
    return m_cacheRoot;
}

void MediaRegistry::registerSource(const QString& key, const QString& sourcePath,
                                   bool forceOffline) {
    QWriteLocker locker(&m_lock);
    m_sources.insert(key, MediaSourceEntry{sourcePath, forceOffline});
}

void MediaRegistry::removeSourcesWithPrefix(const QString& prefix) {
    QWriteLocker locker(&m_lock);
    for (auto it = m_sources.begin(); it != m_sources.end();) {
        if (it.key().startsWith(prefix)) {
            if (const auto pit = m_previewCache.find(it.key()); pit != m_previewCache.end()) {
                m_previewCacheBytes -= pit.value().sizeInBytes();
                m_previewCache.erase(pit);
                m_previewLruOrder.removeAll(it.key());
            }
            it = m_sources.erase(it);
        } else {
            ++it;
        }
    }
}

void MediaRegistry::clearSources() {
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

bool MediaRegistry::lookupSource(const QString& key, MediaSourceEntry* outEntry) const {
    QReadLocker locker(&m_lock);
    auto it = m_sources.constFind(key);
    if (it == m_sources.constEnd()) {
        return false;
    }
    if (outEntry != nullptr) {
        *outEntry = it.value();
    }
    return true;
}

void MediaRegistry::updateState(const QString& key, const QString& kind,
                                const MediaLoadState& state) {
    {
        QWriteLocker locker(&m_lock);
        m_states.insert(stateKey(key, kind), state);
    }
    QMetaObject::invokeMethod(
        this, [this, key, kind]() { emit mediaStateChanged(key, kind); }, Qt::QueuedConnection);
}

void MediaRegistry::resetAllStates() {
    {
        QWriteLocker locker(&m_lock);
        m_states.clear();
    }
    QMetaObject::invokeMethod(
        this, [this]() { emit mediaStateChanged(QString(), QString()); }, Qt::QueuedConnection);
}

MediaLoadState MediaRegistry::stateFor(const QString& key, const QString& kind) const {
    QReadLocker locker(&m_lock);
    return m_states.value(stateKey(key, kind));
}

void MediaRegistry::storePreviewImage(const QString& key, const QImage& image) {
    if (key.isEmpty() || image.isNull()) {
        return;
    }
    QWriteLocker locker(&m_lock);
    if (const auto it = m_previewCache.find(key); it != m_previewCache.end()) {
        m_previewCacheBytes -= it.value().sizeInBytes();
        m_previewLruOrder.removeAll(key);
    }
    m_previewCache.insert(key, image);
    m_previewLruOrder.append(key);
    m_previewCacheBytes += image.sizeInBytes();
    evictPreviewCacheLocked();
}

bool MediaRegistry::lookupPreviewImage(const QString& key, QImage* outImage) const {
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

bool MediaRegistry::hasPreviewImage(const QString& key) const {
    if (key.isEmpty()) {
        return false;
    }
    QReadLocker locker(&m_lock);
    return m_previewCache.contains(key);
}

void MediaRegistry::clearPreviewCache() {
    QWriteLocker locker(&m_lock);
    m_previewCache.clear();
    m_previewLruOrder.clear();
    m_previewCacheBytes = 0;
    m_hdrPreviewCache.clear();
    m_hdrLruOrder.clear();
    m_hdrCacheBytes = 0;
}

QString MediaRegistry::hdrCacheKey(const QString& absPath, int maxEdge, bool rawLinear) {
    return QStringLiteral("%1|%2|%3").arg(absPath).arg(maxEdge).arg(rawLinear ? 1 : 0);
}

void MediaRegistry::storeHdrPreview(const QString& key, const HdrPreviewEntry& entry) {
    if (key.isEmpty() || !entry.rgba16fBytes || entry.size.isEmpty()) {
        return;
    }
    QWriteLocker locker(&m_lock);
    if (const auto it = m_hdrPreviewCache.find(key); it != m_hdrPreviewCache.end()) {
        if (it.value().rgba16fBytes) {
            m_hdrCacheBytes -= it.value().rgba16fBytes->size();
        }
        m_hdrLruOrder.removeAll(key);
    }
    m_hdrPreviewCache.insert(key, entry);
    m_hdrLruOrder.append(key);
    m_hdrCacheBytes += entry.rgba16fBytes->size();
    evictHdrPreviewCacheLocked();
}

bool MediaRegistry::lookupHdrPreview(const QString& key, HdrPreviewEntry* outEntry) const {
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

bool MediaRegistry::hasHdrPreview(const QString& key) const {
    if (key.isEmpty()) {
        return false;
    }
    QReadLocker locker(&m_lock);
    return m_hdrPreviewCache.contains(key);
}

void MediaRegistry::clearHdrPreviewCache() {
    QWriteLocker locker(&m_lock);
    m_hdrPreviewCache.clear();
    m_hdrLruOrder.clear();
    m_hdrCacheBytes = 0;
}

void MediaRegistry::evictHdrPreviewCacheLocked() {
    constexpr int kMaxHdrEntries = 5;
    constexpr int64_t kMaxHdrBytes = 140LL * 1024 * 1024;
    while (!m_hdrLruOrder.isEmpty() &&
           (m_hdrLruOrder.size() > kMaxHdrEntries ||
            (m_hdrCacheBytes > kMaxHdrBytes && m_hdrLruOrder.size() > 1))) {
        const QString oldest = m_hdrLruOrder.takeFirst();
        if (const auto it = m_hdrPreviewCache.find(oldest); it != m_hdrPreviewCache.end()) {
            if (it.value().rgba16fBytes) {
                m_hdrCacheBytes -= it.value().rgba16fBytes->size();
            }
            m_hdrPreviewCache.erase(it);
        }
    }
    if (m_hdrCacheBytes < 0) {
        m_hdrCacheBytes = 0;
    }
}

void MediaRegistry::evictPreviewCacheLocked() {
    constexpr int kMaxPreviewEntries = 8;
    constexpr int64_t kMaxPreviewBytes = 128LL * 1024 * 1024;
    while (!m_previewLruOrder.isEmpty() &&
           (m_previewLruOrder.size() > kMaxPreviewEntries ||
            (m_previewCacheBytes > kMaxPreviewBytes && m_previewLruOrder.size() > 1))) {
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

QString MediaRegistry::stateKey(const QString& key, const QString& kind) {
    return kind + QLatin1Char(':') + key;
}

}  // namespace miaopic
