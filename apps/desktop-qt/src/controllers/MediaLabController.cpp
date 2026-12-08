#include "controllers/MediaLabController.h"

#include <QCoreApplication>
#include <QDir>
#include <QJSEngine>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMetaObject>
#include <QPointer>
#include <QRunnable>
#include <QStandardPaths>
#include <QThread>

#include <algorithm>
#include <type_traits>

#include "bridge/EngineHandle.h"
#include "miaopic_ffi.h"

namespace miaopic {

static_assert(!std::is_default_constructible_v<MediaLabController>,
              "QML_SINGLETON 必须不可默认构造，确保 Qt 6 调用 create() 工厂方法");

MediaLabController* MediaLabController::s_instance = nullptr;

MediaLabController::MediaLabController(QObject* parent)
    : QObject(parent), m_registry(this), m_pregenPollTimer(this) {
    const int threads = std::clamp(QThread::idealThreadCount(), 2, 8);
    m_pool.setMaxThreadCount(threads);
    m_pregenPollTimer.setInterval(800);
    connect(&m_pregenPollTimer, &QTimer::timeout, this,
            &MediaLabController::refreshThumbCacheStats);
}

MediaLabController::~MediaLabController() {
    shutdown();
}

void MediaLabController::setSingletonInstance(MediaLabController* instance) {
    s_instance = instance;
}

MediaLabController* MediaLabController::create(QQmlEngine* qmlEngine, QJSEngine* jsEngine) {
    Q_UNUSED(qmlEngine);
    Q_UNUSED(jsEngine);
    Q_ASSERT(s_instance != nullptr);
    QJSEngine::setObjectOwnership(s_instance, QJSEngine::CppOwnership);
    return s_instance;
}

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

    initTier2Async();
    refreshThumbCacheStats();

    emit pathsChanged();
}

void MediaLabController::syncThumbEngineConfig(const QString& thumbMode, int displayTierCode,
                                               int recommendedBucket, int diskQuotaMb,
                                               const QString& syncThumbsDir) {
    const uint8_t tierU8 = (thumbMode == QStringLiteral("speed")) ? 0 : 1;
    const uint8_t dispU8 = static_cast<uint8_t>(std::clamp(displayTierCode, 0, 3));
    const uint32_t bucketU32 = static_cast<uint32_t>(std::clamp(recommendedBucket, 384, 1024));
    m_registry.setThumbPolicy(tierU8, dispU8, bucketU32);

    if (m_cacheDir.isEmpty()) {
        return;
    }
    const QByteArray cacheUtf8 = m_cacheDir.toUtf8();
    const QByteArray syncUtf8 = syncThumbsDir.trimmed().toUtf8();
    const char* syncPtr = syncUtf8.isEmpty() ? nullptr : syncUtf8.constData();
    (void)FfiCallResult::takeRaw(miaopic_thumb_configure(
        cacheUtf8.constData(), tierU8, dispU8, static_cast<uint64_t>(std::max(512, diskQuotaMb)),
        syncPtr));
    refreshThumbCacheStats();
}

void MediaLabController::startNasThumbPrewarm(const QString& dbPath, const QString& nasSyncDir) {
    if (m_cacheDir.isEmpty() || dbPath.isEmpty() || nasSyncDir.isEmpty()) {
        return;
    }
    const QByteArray cacheUtf8 = m_cacheDir.toUtf8();
    const QByteArray dbUtf8 = dbPath.toUtf8();
    const QByteArray syncUtf8 = nasSyncDir.toUtf8();
    (void)FfiCallResult::takeRaw(miaopic_thumb_start_nas_prewarm(
        cacheUtf8.constData(), dbUtf8.constData(), syncUtf8.constData()));
    refreshThumbCacheStats();
}

void MediaLabController::cancelNasThumbPrewarm() {
    if (m_cacheDir.isEmpty()) {
        return;
    }
    const QByteArray cacheUtf8 = m_cacheDir.toUtf8();
    (void)FfiCallResult::takeRaw(miaopic_thumb_cancel_nas_prewarm(cacheUtf8.constData()));
}

void MediaLabController::setBackgroundPregenTarget(const QString& dbPath, int bucket) {
    m_lastPregenDbPath = dbPath;
    m_lastPregenBucket = std::clamp(bucket, 384, 1024);
}

void MediaLabController::startBackgroundThumbPregen(const QString& dbPath, int bucket) {
    setBackgroundPregenTarget(dbPath, bucket);
    if (m_cacheDir.isEmpty() || m_lastPregenDbPath.isEmpty()) {
        return;
    }
    const QByteArray cacheUtf8 = m_cacheDir.toUtf8();
    const QByteArray dbUtf8 = m_lastPregenDbPath.toUtf8();
    (void)FfiCallResult::takeRaw(miaopic_thumb_start_bg_pregen(
        cacheUtf8.constData(), dbUtf8.constData(), static_cast<uint32_t>(m_lastPregenBucket)));
    refreshThumbCacheStats();
    if (!m_pregenPollTimer.isActive()) {
        m_pregenPollTimer.start();
    }
}

void MediaLabController::cancelBackgroundThumbPregen() {
    m_pregenPollTimer.stop();
    if (m_cacheDir.isEmpty()) {
        return;
    }
    const QByteArray cacheUtf8 = m_cacheDir.toUtf8();
    (void)FfiCallResult::takeRaw(miaopic_thumb_cancel_bg_pregen(cacheUtf8.constData()));
    refreshThumbCacheStats();
}

void MediaLabController::setFastScrolling(bool fast) {
    if (m_cacheDir.isEmpty()) {
        return;
    }
    const QByteArray cacheUtf8 = m_cacheDir.toUtf8();
    (void)FfiCallResult::takeRaw(miaopic_thumb_set_fast_scrolling(cacheUtf8.constData(), fast));
}

void MediaLabController::triggerBackgroundThumbPregenNow() {
    if (!m_lastPregenDbPath.isEmpty()) {
        startBackgroundThumbPregen(m_lastPregenDbPath, m_lastPregenBucket);
    }
}

void MediaLabController::stopBackgroundThumbPregenNow() {
    cancelBackgroundThumbPregen();
}

void MediaLabController::shutdown() {
    m_shuttingDown.store(true, std::memory_order_release);
    m_pregenPollTimer.stop();
    m_rustEventHandle.invalidate();
    (void)FfiCallResult::takeRaw(miaopic_thumb_set_upgrade_callback(nullptr, nullptr));
    m_pool.clear();
    m_pool.waitForDone();
    (void)FfiCallResult::takeRaw(miaopic_thumb_shutdown_all());
    if (MediaRegistry::globalInstance() == &m_registry) {
        MediaRegistry::setGlobalInstance(nullptr);
    }
    m_registry.setDecodePool(nullptr);
}

ThumbImageProvider* MediaLabController::createThumbProvider() {
    return new ThumbImageProvider(&m_registry, &m_pool);
}

PreviewImageProvider* MediaLabController::createPreviewProvider() {
    return new PreviewImageProvider(&m_registry, &m_pool);
}

void MediaLabController::refreshThumbCacheStats() {
    if (m_cacheDir.isEmpty() || m_statsRefreshInFlight ||
        m_shuttingDown.load(std::memory_order_acquire)) {
        return;
    }
    m_statsRefreshInFlight = true;
    const QString cacheDir = m_cacheDir;
    QPointer<MediaLabController> self(this);
    m_pool.start(QRunnable::create([self, cacheDir]() {
        const QByteArray cacheUtf8 = cacheDir.toUtf8();
        const FfiCallResult res = FfiCallResult::takeRaw(miaopic_thumb_stats(cacheUtf8.constData()));
        const bool ok = res.isOk();
        const QJsonObject obj = ok ? QJsonDocument::fromJson(res.payloadJsonUtf8).object()
                                   : QJsonObject();
        if (QObject* app = QCoreApplication::instance(); app != nullptr) {
            QMetaObject::invokeMethod(
                app,
                [self, ok, obj]() {
                    if (!self) {
                        return;
                    }
                    self->m_statsRefreshInFlight = false;
                    if (ok && !self->m_shuttingDown.load(std::memory_order_acquire)) {
                        self->applyThumbCacheStatsPayload(obj);
                    }
                },
                Qt::QueuedConnection);
        }
    }));
}

void MediaLabController::applyThumbCacheStatsPayload(const QJsonObject& obj) {
    m_thumbDiskFileCount = obj.value(QStringLiteral("fileCount")).toInt();
    m_thumbDiskUsedMb =
        static_cast<double>(obj.value(QStringLiteral("totalBytes")).toInteger()) / (1024.0 * 1024.0);
    m_thumbMemUsedMb =
        static_cast<double>(obj.value(QStringLiteral("memoryBytes")).toInteger()) / (1024.0 * 1024.0);
    m_thumbMemBudgetMb =
        static_cast<double>(obj.value(QStringLiteral("memoryBudgetBytes")).toInteger()) /
        (1024.0 * 1024.0);
    m_thumbWorkerCount = obj.value(QStringLiteral("workerCount")).toInt(2);
    const int nasHydrated = obj.value(QStringLiteral("nasHydrated")).toInt();
    const int nasUploaded = obj.value(QStringLiteral("nasUploaded")).toInt();
    const bool prewarmActive = obj.value(QStringLiteral("prewarmActive")).toBool();
    const int prewarmDone = obj.value(QStringLiteral("prewarmDone")).toInt();
    const int prewarmTotal = obj.value(QStringLiteral("prewarmTotal")).toInt();
    m_thumbPregenActive = obj.value(QStringLiteral("pregenActive")).toBool();
    m_thumbPregenPaused = obj.value(QStringLiteral("pregenPaused")).toBool();
    m_thumbPregenQuotaReached = obj.value(QStringLiteral("pregenQuotaReached")).toBool();
    m_thumbPregenDone = obj.value(QStringLiteral("pregenDone")).toInt();
    m_thumbPregenGenerated = obj.value(QStringLiteral("pregenGenerated")).toInt();
    m_thumbPregenTotal = obj.value(QStringLiteral("pregenTotal")).toInt();

    if (m_thumbPregenActive) {
        if (m_thumbPregenTotal > 0) {
            if (m_thumbPregenPaused) {
                m_thumbPregenSummary =
                    QStringLiteral("浏览优先 · 后台已暂避让行（%1 / %2）")
                        .arg(m_thumbPregenDone)
                        .arg(m_thumbPregenTotal);
            } else {
                m_thumbPregenSummary =
                    QStringLiteral("后台静默预生成中 %1 / %2（新增 %3）")
                        .arg(m_thumbPregenDone)
                        .arg(m_thumbPregenTotal)
                        .arg(m_thumbPregenGenerated);
            }
        } else {
            m_thumbPregenSummary = QStringLiteral("正在扫描待预生成素材...");
        }
        if (!m_pregenPollTimer.isActive()) {
            m_pregenPollTimer.start();
        }
    } else {
        if (m_pregenPollTimer.isActive()) {
            m_pregenPollTimer.stop();
        }
        if (m_thumbPregenQuotaReached) {
            m_thumbPregenSummary =
                QStringLiteral("已达缓存配额安全水位（85%），已就绪 %1 / %2")
                    .arg(m_thumbPregenDone)
                    .arg(m_thumbPregenTotal);
        } else if (m_thumbPregenTotal > 0 && m_thumbPregenDone >= m_thumbPregenTotal) {
            m_thumbPregenSummary =
                QStringLiteral("全库 %1 项素材缩略图已就绪").arg(m_thumbPregenTotal);
        } else {
            m_thumbPregenSummary = QStringLiteral("空闲 · 导入素材后自动在后台低占用生成");
        }
    }

    m_thumbCacheSummary =
        QStringLiteral("磁盘 %1 MB（%2 张）· 内存 LRU %3 / %4 MB · %5 核池")
            .arg(m_thumbDiskUsedMb, 0, 'f', 1)
            .arg(m_thumbDiskFileCount)
            .arg(m_thumbMemUsedMb, 0, 'f', 1)
            .arg(m_thumbMemBudgetMb, 0, 'f', 0)
            .arg(m_thumbWorkerCount);
    if (prewarmActive && prewarmTotal > 0) {
        m_thumbCacheSummary +=
            QStringLiteral(" · NAS 预热 %1/%2").arg(prewarmDone).arg(prewarmTotal);
    } else if (nasHydrated > 0 || nasUploaded > 0) {
        m_thumbCacheSummary +=
            QStringLiteral(" · NAS L2.5 拉取 %1 / 回传 %2").arg(nasHydrated).arg(nasUploaded);
    }
    emit thumbStatsChanged();
}

void MediaLabController::clearThumbCache() {
    if (m_cacheDir.isEmpty()) {
        return;
    }
    const QString cacheDir = m_cacheDir;
    m_registry.clearPreviewCache();
    m_registry.resetAllStates();

    // 在后台线程池执行磁盘目录递归清理，严禁阻塞 GUI 主线程
    QPointer<MediaLabController> self(this);
    m_pool.start(QRunnable::create([self, cacheDir]() {
        const QByteArray cacheUtf8 = cacheDir.toUtf8();
        (void)FfiCallResult::takeRaw(miaopic_thumb_clear_all(cacheUtf8.constData()));
        QDir(cacheDir + QStringLiteral("/previews")).removeRecursively();
        if (QCoreApplication::instance() != nullptr) {
            QMetaObject::invokeMethod(
                QCoreApplication::instance(),
                [self]() {
                    if (self) {
                        self->refreshThumbCacheStats();
                        emit self->thumbCacheCleared();
                    }
                },
                Qt::QueuedConnection);
        }
    }));
}

void MediaLabController::evictThumbCacheNow(int quotaMb) {
    if (m_cacheDir.isEmpty()) {
        return;
    }
    const QString cacheDir = m_cacheDir;
    const uint64_t quota = static_cast<uint64_t>(std::max(1, quotaMb));
    QPointer<MediaLabController> self(this);
    m_pool.start(QRunnable::create([self, cacheDir, quota]() {
        const QByteArray cacheUtf8 = cacheDir.toUtf8();
        (void)FfiCallResult::takeRaw(miaopic_thumb_evict_now(cacheUtf8.constData(), quota));
        if (QCoreApplication::instance() != nullptr) {
            QMetaObject::invokeMethod(
                QCoreApplication::instance(),
                [self]() {
                    if (self) {
                        self->refreshThumbCacheStats();
                    }
                },
                Qt::QueuedConnection);
        }
    }));
}

void MediaLabController::trimMemory(int targetMb) {
    m_registry.clearPreviewCache();
    if (m_cacheDir.isEmpty()) {
        return;
    }
    const QByteArray cacheUtf8 = m_cacheDir.toUtf8();
    const uint64_t targetBytes =
        static_cast<uint64_t>(std::max(0, targetMb)) * 1024ULL * 1024ULL;
    (void)FfiCallResult::takeRaw(
        miaopic_thumb_trim_memory(cacheUtf8.constData(), targetBytes));
    refreshThumbCacheStats();
}

void MediaLabController::releaseThumbEngine() {
    m_registry.clearPreviewCache();
    if (m_cacheDir.isEmpty()) {
        return;
    }
    const QByteArray cacheUtf8 = m_cacheDir.toUtf8();
    (void)FfiCallResult::takeRaw(miaopic_thumb_release(cacheUtf8.constData()));
}

void MediaLabController::onRustThumbEventStatic(const char* eventType, const char* payloadJson,
                                                void* userData) {
    if (eventType == nullptr || payloadJson == nullptr || userData == nullptr) {
        return;
    }
    if (QString::fromUtf8(eventType) != QStringLiteral("thumb:upgraded")) {
        return;
    }
    const QJsonObject obj = QJsonDocument::fromJson(QByteArray(payloadJson)).object();
    const QString assetKey = obj.value(QStringLiteral("assetId")).toString();
    const int bucket = obj.value(QStringLiteral("bucket")).toInt();
    const QString tier = obj.value(QStringLiteral("tier")).toString();
    if (assetKey.isEmpty()) {
        return;
    }
    SafeEventHandle::postToGui<MediaLabController>(
        userData, [assetKey, bucket, tier](MediaLabController* self) {
            emit self->m_registry.thumbUpgraded(assetKey, bucket, tier);
        });
}

QString MediaLabController::resolveCacheDir() const {
    const QString envCache = qEnvironmentVariable("MIAOPIC_CACHE_DIR");
    if (!envCache.isEmpty()) {
        return QDir(envCache).absolutePath();
    }
    QDir probe(QCoreApplication::applicationDirPath());
    for (int depth = 0; depth < 7; ++depth) {
        if (QDir(probe.filePath(QStringLiteral("v3"))).exists()) {
            return probe.filePath(QStringLiteral(".media-cache/v3-thumbs"));
        }
        if (!probe.cdUp()) {
            break;
        }
    }
    const QString cacheLoc = QStandardPaths::writableLocation(QStandardPaths::CacheLocation);
    if (!cacheLoc.isEmpty()) {
        return QDir(cacheLoc).filePath(QStringLiteral("thumbs-cache"));
    }
    const QString appData = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    if (!appData.isEmpty()) {
        return QDir(appData).filePath(QStringLiteral("cache"));
    }
    return QDir::home().filePath(QStringLiteral(".miaopic/cache"));
}

void MediaLabController::initTier2Async() {
    QPointer<MediaLabController> self(this);
    m_pool.start(QRunnable::create([self]() {
        const FfiCallResult res = FfiCallResult::takeRaw(miaopic_media_init_tier2(nullptr, nullptr, 0));
        bool available = false;
        QString summary = QStringLiteral("Tier 1 原生（Tier 2 探测失败）");
        if (res.isOk()) {
            const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
            available = obj.value(QStringLiteral("available")).toBool(false);
            if (available) {
                const QString src = obj.value(QStringLiteral("source")).toString();
                summary = QStringLiteral("Tier 1 + Tier 2 ImageMagick (%1)").arg(src);
            } else {
                summary = QStringLiteral("Tier 1 纯 Rust 原生（未检测到 ImageMagick）");
            }
        }
        if (QCoreApplication::instance() != nullptr) {
            QMetaObject::invokeMethod(
                QCoreApplication::instance(),
                [self, available, summary]() {
                    if (self) {
                        self->m_tier2Available = available;
                        self->m_tier2Summary = summary;
                        emit self->tier2Changed();
                    }
                },
                Qt::QueuedConnection);
        }
    }));
}

}  // namespace miaopic
