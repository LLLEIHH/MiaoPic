#include "controllers/MediaLabController.h"

#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJSEngine>
#include <QJsonDocument>
#include <QJsonObject>
#include <QThread>
#include <QTimer>

#include <algorithm>
#include <type_traits>

#include "bridge/EngineHandle.h"
#include "miaopic_ffi.h"

namespace miaopic {

static_assert(!std::is_default_constructible_v<MediaLabController>,
              "QML_SINGLETON 必须不可默认构造，确保 Qt 6 调用 create() 工厂方法");

MediaLabController* MediaLabController::s_instance = nullptr;

MediaLabController::MediaLabController(QObject* parent) : QObject(parent), m_registry(this) {
    const int threads = std::clamp(QThread::idealThreadCount(), 2, 8);
    m_pool.setMaxThreadCount(threads);

    connect(&m_registry, &MediaRegistry::mediaStateChanged, this, [this]() {
        ++m_stateRevision;
        emit stateRevisionChanged();
    });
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
    MediaRegistry::setGlobalInstance(&m_registry);
    m_fixturesDir = resolveFixturesDir();
    m_cacheDir = resolveCacheDir();
    QDir().mkpath(m_cacheDir);
    m_registry.setCacheRoot(m_cacheDir);

    initTier2();
    registerFixtureSamples();

    emit pathsChanged();
    emit samplesChanged();
}

void MediaLabController::shutdown() {
    if (MediaRegistry::globalInstance() == &m_registry) {
        MediaRegistry::setGlobalInstance(nullptr);
    }
    m_pool.clear();
    m_pool.waitForDone(3000);
}

ThumbImageProvider* MediaLabController::createThumbProvider() {
    return new ThumbImageProvider(&m_registry, &m_pool);
}

PreviewImageProvider* MediaLabController::createPreviewProvider() {
    return new PreviewImageProvider(&m_registry, &m_pool);
}

void MediaLabController::clearCacheAndReload() {
    QDir(m_cacheDir + QStringLiteral("/thumb")).removeRecursively();
    QDir(m_cacheDir + QStringLiteral("/preview")).removeRecursively();
    m_registry.resetAllStates();
    ++m_reloadRevision;
    emit reloadRevisionChanged();
}

void MediaLabController::reloadAll() {
    ++m_reloadRevision;
    emit reloadRevisionChanged();
}

void MediaLabController::triggerCancelBurst() {
    ++m_reloadRevision;
    emit reloadRevisionChanged();
    QTimer::singleShot(15, this, [this]() {
        ++m_reloadRevision;
        emit reloadRevisionChanged();
    });
}

QVariantMap MediaLabController::stateFor(const QString& key, const QString& kind) const {
    return m_registry.stateFor(key, kind).toVariantMap();
}

QString MediaLabController::resolveFixturesDir() const {
    const QString envDir = qEnvironmentVariable("MIAOPIC_FIXTURES_DIR");
    if (!envDir.isEmpty() && QDir(envDir).exists()) {
        return QDir(envDir).absolutePath();
    }

    QDir probe(QCoreApplication::applicationDirPath());
    for (int depth = 0; depth < 7; ++depth) {
        const QString candidate = probe.filePath(QStringLiteral("test-fixtures"));
        if (QDir(candidate).exists()) {
            return QDir(candidate).absolutePath();
        }
        const QString v2Candidate = probe.filePath(QStringLiteral("v2-qt/test-fixtures"));
        if (QDir(v2Candidate).exists()) {
            return QDir(v2Candidate).absolutePath();
        }
        if (!probe.cdUp()) {
            break;
        }
    }
    return QString();
}

QString MediaLabController::resolveCacheDir() const {
    const QString envCache = qEnvironmentVariable("MIAOPIC_CACHE_DIR");
    if (!envCache.isEmpty()) {
        return QDir(envCache).absolutePath();
    }
    if (!m_fixturesDir.isEmpty()) {
        QDir repoDir(m_fixturesDir);
        repoDir.cdUp();  // v2-qt
        repoDir.cdUp();  // repo root
        return repoDir.filePath(QStringLiteral(".media-cache/v2-step02"));
    }
    return QDir::temp().filePath(QStringLiteral("miaopic-v2-cache"));
}

void MediaLabController::initTier2() {
    const FfiCallResult res = FfiCallResult::takeRaw(miaopic_media_init_tier2(nullptr, nullptr, 0));
    if (!res.isOk()) {
        m_tier2Available = false;
        m_tier2Summary = QStringLiteral("Tier 1 原生（Tier 2 探测失败）");
        emit tier2Changed();
        return;
    }

    const QJsonDocument doc = QJsonDocument::fromJson(res.payloadJson.toUtf8());
    const QJsonObject obj = doc.object();
    m_tier2Available = obj.value(QStringLiteral("available")).toBool(false);
    if (m_tier2Available) {
        const QString src = obj.value(QStringLiteral("source")).toString();
        m_tier2Summary = QStringLiteral("Tier 1 + Tier 2 ImageMagick (%1)").arg(src);
    } else {
        m_tier2Summary = QStringLiteral("Tier 1 纯 Rust 原生（未检测到 ImageMagick）");
    }
    emit tier2Changed();
}

void MediaLabController::registerFixtureSamples() {
    m_registry.clearSources();
    m_samples.clear();

    struct FixtureSpec {
        const char* file;
        const char* title;
        const char* tag;
        const char* refFile;
    };

    static constexpr FixtureSpec kFixtures[] = {
        {"test.png", "PNG 标准样张", "PNG · RGB8", nullptr},
        {"test.jpg", "JPEG 标准样张", "JPG · RGB8", nullptr},
        {"test.svg", "SVG 矢量栅格化", "SVG · resvg", nullptr},
        {"s1_rgb8.psd", "8-bit RGB PSD", "PSD · RGB8 快路径", "s1_rgb8.ref.png"},
        {"s2_cmyk8.psd", "8-bit CMYK PSD", "PSD · CMYK8 + ICC", nullptr},
        {"s4_rgb16.psd", "16-bit RGB PSD", "PSD · RGB16 原生", "s4_rgb16.ref.png"},
        {"s5_cmyk16.psd", "16-bit CMYK PSD", "PSD · CMYK16 + ICC", nullptr},
        {"c_cyan.gracol.png", "GRACoL 青色样本", "PNG · 印刷青", nullptr},
        {"testcmyk.psd", "CMYK 实测稿", "PSD · CMYK", nullptr},
        {"test16.psd", "16-bit 实测稿", "PSD · 16-bit", nullptr},
    };

    const QDir dir(m_fixturesDir);
    for (const auto& spec : kFixtures) {
        const QString fileName = QString::fromUtf8(spec.file);
        const QString fullPath = dir.filePath(fileName);
        if (!QFileInfo::exists(fullPath)) {
            continue;
        }
        const QString key = QStringLiteral("fixture/") + fileName;
        m_registry.registerSource(key, fullPath, false);

        QString refKey;
        if (spec.refFile != nullptr) {
            const QString refName = QString::fromUtf8(spec.refFile);
            const QString refPath = dir.filePath(refName);
            if (QFileInfo::exists(refPath)) {
                refKey = QStringLiteral("fixture/") + refName;
                m_registry.registerSource(refKey, refPath, false);
            }
        }

        m_samples.append(QVariantMap{
            {QStringLiteral("key"), key},
            {QStringLiteral("fileName"), fileName},
            {QStringLiteral("title"), QString::fromUtf8(spec.title)},
            {QStringLiteral("tag"), QString::fromUtf8(spec.tag)},
            {QStringLiteral("refKey"), refKey},
            {QStringLiteral("simulatedError"), false},
        });
    }

    // 额外注册两个边界状态验证卡片：离线卷 + 损坏文件
    const QString offlineKey = QStringLiteral("probe/offline_volume");
    m_registry.registerSource(offlineKey, QStringLiteral("Z:/offline-disk/demo.psd"), true);
    m_samples.append(QVariantMap{
        {QStringLiteral("key"), offlineKey},
        {QStringLiteral("fileName"), QStringLiteral("Z:/offline-disk/demo.psd")},
        {QStringLiteral("title"), QStringLiteral("离线卷状态验证")},
        {QStringLiteral("tag"), QStringLiteral("ERR_VOLUME_OFFLINE")},
        {QStringLiteral("refKey"), QString()},
        {QStringLiteral("simulatedError"), true},
    });

    const QString corruptPath = QDir(m_cacheDir).filePath(QStringLiteral("_probe_corrupt.png"));
    if (!QFileInfo::exists(corruptPath)) {
        QFile f(corruptPath);
        if (f.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
            f.write("\x89PNG\r\n\x1a\nCORRUPT_MIAOPIC_PROBE");
        }
    }
    const QString corruptKey = QStringLiteral("probe/corrupt_png");
    m_registry.registerSource(corruptKey, corruptPath, false);
    m_samples.append(QVariantMap{
        {QStringLiteral("key"), corruptKey},
        {QStringLiteral("fileName"), QStringLiteral("_probe_corrupt.png")},
        {QStringLiteral("title"), QStringLiteral("损坏文件状态验证")},
        {QStringLiteral("tag"), QStringLiteral("ERR_DECODE_FAILED")},
        {QStringLiteral("refKey"), QString()},
        {QStringLiteral("simulatedError"), true},
    });
}

}  // namespace miaopic
