#include "controllers/MediaLabController.h"

#include <QDir>
#include <QJsonObject>
#include <QStandardPaths>
#include <QThread>

#include <algorithm>

#include "miaopic_ffi.h"

namespace miaopic {

MediaLabController::MediaLabController(QObject* parent)
    : QObject(parent), m_registry(this), m_pregenPollTimer(this) {
    // 前台交互预览并发严格受限于 min(物理核数估算, 4)，避免多线程抢占 UI/QRhi 渲染线程
    m_pool.setMaxThreadCount(std::clamp(QThread::idealThreadCount() / 2, 2, 4));
    m_pregenPollTimer.setInterval(800);
    connect(&m_pregenPollTimer, &QTimer::timeout, this,
            &MediaLabController::refreshThumbCacheStats);
}

MediaLabController::~MediaLabController() { shutdown(); }

void MediaLabController::initialize() {
    m_shuttingDown.store(false, std::memory_order_release);
    MediaRegistry::setGlobalInstance(&m_registry);
    m_registry.setDecodePool(&m_pool);
    m_cacheDir = resolveCacheDir();
    QDir().mkpath(m_cacheDir);
    m_registry.setCacheRoot(m_cacheDir);

    m_rustEventHandle.bind(this);
    (void)FfiCallResult::takeRaw(miaopic_thumb_set_upgrade_callback(
        &MediaLabController::onRustThumbEventStatic, m_rustEventHandle.asUserData()));

    refreshThumbCacheStats();
    emit pathsChanged();
}

void MediaLabController::syncThumbEngineConfig(const QString& thumbMode, int displayTierCode,
                                               int recommendedBucket, int diskQuotaMb,
                                               const QString& syncThumbsDir) {
    if (m_shuttingDown.load(std::memory_order_acquire)) return;
    const uint8_t tierU8 = (thumbMode == QStringLiteral("speed")) ? 0 : 1;
    const uint8_t dispU8 = static_cast<uint8_t>(std::clamp(displayTierCode, 0, 3));
    const uint32_t bucketU32 = static_cast<uint32_t>(std::clamp(recommendedBucket, 384, 1024));
    m_registry.setThumbPolicy(tierU8, dispU8, bucketU32);
    if (m_cacheDir.isEmpty()) return;

    const QByteArray syncUtf8 = syncThumbsDir.trimmed().toUtf8();
    (void)FfiCallResult::takeRaw(miaopic_thumb_configure(
        m_cacheDir.toUtf8().constData(), tierU8, dispU8,
        static_cast<uint64_t>(std::max(512, diskQuotaMb)), FfiAsync::cStrOrNull(syncUtf8)));
    refreshThumbCacheStats();
}

void MediaLabController::startNasThumbPrewarm(const QString& dbPath, const QString& nasSyncDir) {
    if (m_shuttingDown.load(std::memory_order_acquire) || m_cacheDir.isEmpty() ||
        dbPath.isEmpty() || nasSyncDir.isEmpty()) {
        return;
    }
    (void)FfiCallResult::takeRaw(miaopic_thumb_start_nas_prewarm(
        m_cacheDir.toUtf8().constData(), dbPath.toUtf8().constData(),
        nasSyncDir.toUtf8().constData()));
    refreshThumbCacheStats();
}

void MediaLabController::cancelNasThumbPrewarm() {
    if (!m_cacheDir.isEmpty()) {
        (void)FfiCallResult::takeRaw(miaopic_thumb_cancel_nas_prewarm(m_cacheDir.toUtf8().constData()));
    }
}

void MediaLabController::startBackgroundThumbPregen(const QString& dbPath, int bucket) {
    setBackgroundPregenTarget(dbPath, bucket);
    if (m_shuttingDown.load(std::memory_order_acquire) || m_cacheDir.isEmpty() ||
        m_lastPregenDbPath.isEmpty()) {
        return;
    }
    (void)FfiCallResult::takeRaw(miaopic_thumb_start_bg_pregen(
        m_cacheDir.toUtf8().constData(), m_lastPregenDbPath.toUtf8().constData(),
        static_cast<uint32_t>(m_lastPregenBucket)));
    refreshThumbCacheStats();
    if (!m_pregenPollTimer.isActive()) m_pregenPollTimer.start();
}

void MediaLabController::cancelBackgroundThumbPregen() {
    m_pregenPollTimer.stop();
    if (m_cacheDir.isEmpty()) return;
    (void)FfiCallResult::takeRaw(miaopic_thumb_cancel_bg_pregen(m_cacheDir.toUtf8().constData()));
    refreshThumbCacheStats();
}

void MediaLabController::setFastScrolling(bool fast) {
    if (!m_shuttingDown.load(std::memory_order_acquire) && !m_cacheDir.isEmpty()) {
        (void)FfiCallResult::takeRaw(
            miaopic_thumb_set_fast_scrolling(m_cacheDir.toUtf8().constData(), fast));
    }
}

void MediaLabController::shutdown() {
    m_shuttingDown.store(true, std::memory_order_release);
    m_pregenPollTimer.stop();
    m_rustEventHandle.invalidate();
    (void)FfiCallResult::takeRaw(miaopic_thumb_set_upgrade_callback(nullptr, nullptr));
    m_pool.clear();
    m_pool.waitForDone();
    (void)FfiCallResult::takeRaw(miaopic_thumb_shutdown_all());
    if (MediaRegistry::globalInstance() == &m_registry) MediaRegistry::setGlobalInstance(nullptr);
    m_registry.setDecodePool(nullptr);
}

void MediaLabController::refreshThumbCacheStats() {
    if (m_cacheDir.isEmpty() || m_statsRefreshInFlight ||
        m_shuttingDown.load(std::memory_order_acquire)) {
        return;
    }
    m_statsRefreshInFlight = true;
    UiAsync::runOnPool(
        &m_pool, this,
        [cacheDir = m_cacheDir]() -> std::pair<bool, QJsonObject> {
            const FfiCallResult res =
                FfiCallResult::takeRaw(miaopic_thumb_stats(cacheDir.toUtf8().constData()));
            return {res.isOk(),
                    res.isOk() ? JsonUtil::parseObject(res.payloadJsonUtf8) : QJsonObject{}};
        },
        [this](std::pair<bool, QJsonObject> r) {
            m_statsRefreshInFlight = false;
            if (r.first && !m_shuttingDown.load(std::memory_order_acquire)) {
                applyThumbCacheStatsPayload(r.second);
            }
        });
}

void MediaLabController::applyThumbCacheStatsPayload(const QJsonObject& obj) {
    constexpr double kMb = 1024.0 * 1024.0;
    auto iv = [&obj](const char* k, int def = 0) { return obj.value(QLatin1String(k)).toInt(def); };
    auto bv = [&obj](const char* k) { return obj.value(QLatin1String(k)).toBool(); };
    auto mb = [&obj](const char* k) {
        return static_cast<double>(obj.value(QLatin1String(k)).toInteger()) / kMb;
    };
    m_thumbDiskFileCount = iv("fileCount");
    m_thumbDiskUsedMb = mb("totalBytes");
    m_thumbMemUsedMb = mb("memoryBytes");
    m_thumbMemBudgetMb = mb("memoryBudgetBytes");
    m_thumbWorkerCount = iv("workerCount", 2);
    const int nasHydrated = iv("nasHydrated"), nasUploaded = iv("nasUploaded");
    const bool prewarmActive = bv("prewarmActive");
    const int prewarmDone = iv("prewarmDone"), prewarmTotal = iv("prewarmTotal");
    m_thumbPregenActive = bv("pregenActive");
    m_thumbPregenPaused = bv("pregenPaused");
    m_thumbPregenQuotaReached = bv("pregenQuotaReached");
    m_thumbPregenDone = iv("pregenDone");
    m_thumbPregenGenerated = iv("pregenGenerated");
    m_thumbPregenTotal = iv("pregenTotal");

    if (m_thumbPregenActive) {
        m_thumbPregenSummary =
            m_thumbPregenTotal <= 0
                ? QStringLiteral("正在扫描待预生成素材...")
                : (m_thumbPregenPaused
                       ? QStringLiteral("浏览优先 · 后台已暂避让行（%1 / %2）")
                             .arg(m_thumbPregenDone)
                             .arg(m_thumbPregenTotal)
                       : QStringLiteral("后台静默预生成中 %1 / %2（新增 %3）")
                             .arg(m_thumbPregenDone)
                             .arg(m_thumbPregenTotal)
                             .arg(m_thumbPregenGenerated));
        if (!m_pregenPollTimer.isActive()) m_pregenPollTimer.start();
    } else {
        m_pregenPollTimer.stop();
        m_thumbPregenSummary =
            m_thumbPregenQuotaReached
                ? QStringLiteral("已达缓存配额安全水位（85%），已就绪 %1 / %2")
                      .arg(m_thumbPregenDone)
                      .arg(m_thumbPregenTotal)
            : (m_thumbPregenTotal > 0 && m_thumbPregenDone >= m_thumbPregenTotal)
                ? QStringLiteral("全库 %1 项素材缩略图已就绪").arg(m_thumbPregenTotal)
                : QStringLiteral("空闲 · 导入素材后自动在后台低占用生成");
    }

    m_thumbCacheSummary =
        QStringLiteral("磁盘 %1 MB（%2 张）· 内存 LRU %3 / %4 MB · %5 核池")
            .arg(m_thumbDiskUsedMb, 0, 'f', 1)
            .arg(m_thumbDiskFileCount)
            .arg(m_thumbMemUsedMb, 0, 'f', 1)
            .arg(m_thumbMemBudgetMb, 0, 'f', 0)
            .arg(m_thumbWorkerCount);
    if (prewarmActive && prewarmTotal > 0) {
        m_thumbCacheSummary += QStringLiteral(" · NAS 预热 %1/%2").arg(prewarmDone).arg(prewarmTotal);
    } else if (nasHydrated > 0 || nasUploaded > 0) {
        m_thumbCacheSummary +=
            QStringLiteral(" · NAS L2.5 拉取 %1 / 回传 %2").arg(nasHydrated).arg(nasUploaded);
    }
    emit thumbStatsChanged();
}

void MediaLabController::clearThumbCache() {
    if (m_cacheDir.isEmpty()) return;
    m_registry.clearPreviewCache();
    m_registry.resetAllStates();
    UiAsync::runOnPool(
        &m_pool, this,
        [cacheDir = m_cacheDir]() {
            (void)FfiCallResult::takeRaw(miaopic_thumb_clear_all(cacheDir.toUtf8().constData()));
            QDir(cacheDir + QStringLiteral("/previews")).removeRecursively();
        },
        [this]() {
            refreshThumbCacheStats();
            emit thumbCacheCleared();
        });
}

void MediaLabController::trimMemory(int targetMb) {
    m_registry.clearPreviewCache();
    if (m_cacheDir.isEmpty()) return;
    const uint64_t targetBytes = static_cast<uint64_t>(std::max(0, targetMb)) * 1024ULL * 1024ULL;
    (void)FfiCallResult::takeRaw(
        miaopic_thumb_trim_memory(m_cacheDir.toUtf8().constData(), targetBytes));
    refreshThumbCacheStats();
}

void MediaLabController::onRustThumbEventStatic(const char* eventType, const char* payloadJson,
                                                void* userData) noexcept {
    try {
        if (eventType == nullptr || payloadJson == nullptr || userData == nullptr) return;
        if (QString::fromUtf8(eventType) != QStringLiteral("thumb:upgraded")) return;
        const QJsonObject obj = JsonUtil::parseObject(QByteArray(payloadJson));
        const QString assetKey = obj.value(QStringLiteral("assetId")).toString();
        if (assetKey.isEmpty()) return;
        const int bucket = obj.value(QStringLiteral("bucket")).toInt();
        const QString tier = obj.value(QStringLiteral("tier")).toString();
        SafeEventHandle::postToGui<MediaLabController>(
            userData, [assetKey, bucket, tier](MediaLabController* self) {
                emit self->m_registry.thumbUpgraded(assetKey, bucket, tier);
            });
    } catch (...) {
        // 严禁 C++ 异常跨越 extern "C" 回调边界
    }
}

QString MediaLabController::resolveCacheDir() const {
    if (const QString envCache = qEnvironmentVariable("MIAOPIC_CACHE_DIR"); !envCache.isEmpty()) {
        return QDir(envCache).absolutePath();
    }
    if (const QString root = AppPaths::findAncestorContaining(QStringLiteral("v3"));
        !root.isEmpty()) {
        return QDir(root).filePath(QStringLiteral(".media-cache/v3-thumbs"));
    }
    if (const QString cacheLoc = QStandardPaths::writableLocation(QStandardPaths::CacheLocation);
        !cacheLoc.isEmpty()) {
        return QDir(cacheLoc).filePath(QStringLiteral("thumbs-cache"));
    }
    if (const QString appData = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
        !appData.isEmpty()) {
        return QDir(appData).filePath(QStringLiteral("cache"));
    }
    return QDir::home().filePath(QStringLiteral(".miaopic/cache"));
}

}  // namespace miaopic
