#include "controllers/SyncController.h"

#include <QCoreApplication>
#include <QDateTime>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJSEngine>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QStandardPaths>

#include <type_traits>

#include "controllers/AppShellController.h"
#include "controllers/BoardController.h"
#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "providers/MediaRegistry.h"

namespace miaopic {

static_assert(!std::is_default_constructible_v<SyncController>,
              "QML_SINGLETON 必须不可默认构造，确保 Qt 6 调用 create() 工厂方法");

SyncController* SyncController::s_instance = nullptr;

namespace {

constexpr int kMaxRecentLibraries = 12;

QString canonicalCompareKey(const QString& path) {
    return QDir::cleanPath(QDir::fromNativeSeparators(path)).toLower();
}

QString deriveLibraryName(const QString& dbPath) {
    const QFileInfo fi(dbPath);
    const QString parentName = fi.dir().dirName();
    if (!parentName.isEmpty() && parentName != QStringLiteral(".")) {
        return parentName;
    }
    return fi.completeBaseName().isEmpty() ? QStringLiteral("MiaoPic 素材库") : fi.completeBaseName();
}

}  // namespace

SyncController::SyncController(QObject* parent) : QObject(parent) {}

void SyncController::setSingletonInstance(SyncController* instance) {
    s_instance = instance;
}

SyncController* SyncController::create(QQmlEngine* qmlEngine, QJSEngine* jsEngine) {
    Q_UNUSED(qmlEngine);
    Q_UNUSED(jsEngine);
    Q_ASSERT(s_instance != nullptr);
    QJSEngine::setObjectOwnership(s_instance, QJSEngine::CppOwnership);
    return s_instance;
}

void SyncController::initialize(EngineController* engineCtrl, LibraryController* libraryCtrl,
                                BoardController* boardCtrl, MediaRegistry* mediaRegistry,
                                AppShellController* shellCtrl, const QString& customConfigDir) {
    m_engine = engineCtrl;
    m_library = libraryCtrl;
    m_board = boardCtrl;
    m_mediaRegistry = mediaRegistry;
    m_shell = shellCtrl;
    m_recentFilePath = resolveRecentFile(customConfigDir);

    loadRecentLibraries();

    if (m_library != nullptr) {
        connect(m_library, &LibraryController::libraryStateChanged, this,
                &SyncController::onLibraryStateUpdated);
        if (m_library->libraryOpen()) {
            onLibraryStateUpdated();
        }
    }
}

QString SyncController::normalizePathOrUrl(const QString& input) const {
    const QString trimmed = input.trimmed();
    if (trimmed.isEmpty()) return {};
    const QUrl url(trimmed);
    if (url.isValid() && url.isLocalFile()) {
        return QDir::cleanPath(QDir::fromNativeSeparators(url.toLocalFile()));
    }
    return QDir::cleanPath(QDir::fromNativeSeparators(trimmed));
}

QString SyncController::resolveRecentFile(const QString& customConfigDir) const {
    if (!customConfigDir.isEmpty()) {
        QDir().mkpath(customConfigDir);
        return QDir(customConfigDir).filePath(QStringLiteral("v2-recent-libraries.json"));
    }
    const QString envDir = qEnvironmentVariable("MIAOPIC_CONFIG_DIR");
    if (!envDir.isEmpty()) {
        QDir().mkpath(envDir);
        return QDir(envDir).filePath(QStringLiteral("v2-recent-libraries.json"));
    }
    QDir probe(QCoreApplication::applicationDirPath());
    for (int depth = 0; depth < 7; ++depth) {
        if (QDir(probe.filePath(QStringLiteral(".app-config"))).exists()) {
            return probe.filePath(QStringLiteral(".app-config/v2-recent-libraries.json"));
        }
        if (!probe.cdUp()) break;
    }
    const QString appData = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    QDir().mkpath(appData);
    return QDir(appData).filePath(QStringLiteral("v2-recent-libraries.json"));
}

QString SyncController::currentDbPath() const {
    return (m_library != nullptr) ? m_library->currentDbPath() : QString();
}

QString SyncController::currentCacheRoot() const {
    if (m_mediaRegistry != nullptr && !m_mediaRegistry->cacheRoot().isEmpty()) {
        return m_mediaRegistry->cacheRoot();
    }
    const QString dbPath = currentDbPath();
    if (!dbPath.isEmpty()) {
        return QDir(QFileInfo(dbPath).absolutePath()).filePath(QStringLiteral(".cache"));
    }
    return QDir::temp().filePath(QStringLiteral("miaopic-v2-sync-cache"));
}

QString SyncController::lastSyncedAtText() const {
    if (m_lastSyncedAt <= 0) {
        return QStringLiteral("尚未同步");
    }
    return QDateTime::fromMSecsSinceEpoch(m_lastSyncedAt).toString(QStringLiteral("yyyy-MM-dd HH:mm:ss"));
}

void SyncController::setSyncing(bool value) {
    if (m_syncing == value) return;
    m_syncing = value;
    emit syncingChanged();
}

void SyncController::showToast(const QString& text, const QString& tone) {
    if (m_shell != nullptr && !text.isEmpty()) {
        m_shell->showToast(text, tone);
    }
}

void SyncController::onLibraryStateUpdated() {
    const QString dbPath = currentDbPath();
    if (m_library != nullptr && m_library->libraryOpen() && !dbPath.isEmpty()) {
        const QString pendingKey = canonicalCompareKey(m_pendingManagedDbPath);
        const bool isPending = !pendingKey.isEmpty() && pendingKey == canonicalCompareKey(dbPath);
        const QString nameHint = isPending ? m_pendingManagedName : m_library->libraryName();
        recordRecentLibrary(dbPath, nameHint);

        if (isPending) {
            const QString hint = m_pendingManagedName;
            m_pendingManagedDbPath.clear();
            m_pendingManagedName.clear();
            ensureManagedRoot(hint);
            return;
        }
        refreshSyncStatus();
    } else {
        refreshRecentEntriesMeta();
        emit recentLibrariesChanged();
    }
}

void SyncController::switchLibrary(const QString& dbPath) {
    if (m_library == nullptr) return;
    const QString normalized = normalizePathOrUrl(dbPath);
    if (normalized.isEmpty()) return;

    if (m_library->libraryOpen() &&
        canonicalCompareKey(normalized) == canonicalCompareKey(currentDbPath())) {
        showToast(QStringLiteral("已在当前素材库中"), QStringLiteral("info"));
        return;
    }

    if (m_board != nullptr) {
        m_board->flushDirtyPatch();
    }
    m_isManagedLibrary = false;
    m_managedRootPath.clear();
    m_lastSyncedAt = 0;
    m_trackedDevices = 0;
    m_remotePath.clear();
    m_deviceId.clear();
    m_thinClient = false;
    m_autoSync = false;
    m_lastError.clear();
    emit syncStateChanged();

    m_lastReport.clear();
    m_lastSyncSummary.clear();
    emit lastReportChanged();

    m_library->openLibrary(normalized, false, false);
}

void SyncController::openLibraryFromDir(const QString& dirOrUrl) {
    const QString normalized = normalizePathOrUrl(dirOrUrl);
    if (normalized.isEmpty()) return;
    const QFileInfo fi(normalized);
    if (fi.isFile() && normalized.endsWith(QStringLiteral(".db"), Qt::CaseInsensitive)) {
        switchLibrary(normalized);
    } else {
        switchLibrary(QDir(normalized).filePath(QStringLiteral("library.db")));
    }
}

void SyncController::createManagedLibrary(const QString& dirOrUrl, const QString& libraryName) {
    const QString baseDir = normalizePathOrUrl(dirOrUrl);
    if (baseDir.isEmpty()) {
        showToast(QStringLiteral("请先选择新建托管库目录"), QStringLiteral("warning"));
        return;
    }
    const QString cleanName = libraryName.trimmed();
    QString targetDir = baseDir;
    if (!cleanName.isEmpty() && QFileInfo(baseDir).fileName() != cleanName) {
        targetDir = QDir(baseDir).filePath(cleanName);
    }
    QDir().mkpath(targetDir);
    const QString dbPath = QDir(targetDir).filePath(QStringLiteral("library.db"));
    m_pendingManagedDbPath = dbPath;
    m_pendingManagedName = cleanName.isEmpty() ? QDir(targetDir).dirName() : cleanName;
    switchLibrary(dbPath);
}

void SyncController::removeRecentLibrary(const QString& dbPath) {
    const QString key = canonicalCompareKey(dbPath);
    if (key.isEmpty()) return;
    if (key == canonicalCompareKey(currentDbPath())) {
        showToast(QStringLiteral("无法移除当前已打开的素材库"), QStringLiteral("warning"));
        return;
    }
    QVariantList next;
    for (const QVariant& item : m_recentLibraries) {
        const QVariantMap m = item.toMap();
        if (canonicalCompareKey(m.value(QStringLiteral("dbPath")).toString()) != key) {
            next.append(m);
        }
    }
    m_recentLibraries = next;
    saveRecentLibraries();
    emit recentLibrariesChanged();
}

void SyncController::recordRecentLibrary(const QString& dbPath, const QString& nameHint) {
    const QString normalized = normalizePathOrUrl(dbPath);
    const QString key = canonicalCompareKey(normalized);
    if (key.isEmpty()) return;

    QString displayName = nameHint.trimmed();
    if (displayName.isEmpty() || displayName == QStringLiteral("未打开素材库")) {
        displayName = deriveLibraryName(normalized);
    }

    QVariantList next;
    QVariantMap entry;
    entry.insert(QStringLiteral("dbPath"), normalized);
    entry.insert(QStringLiteral("dirPath"), QFileInfo(normalized).absolutePath());
    entry.insert(QStringLiteral("name"), displayName);
    entry.insert(QStringLiteral("lastOpenedAt"), QDateTime::currentMSecsSinceEpoch());
    next.append(entry);

    for (const QVariant& item : m_recentLibraries) {
        const QVariantMap m = item.toMap();
        if (canonicalCompareKey(m.value(QStringLiteral("dbPath")).toString()) == key) {
            continue;
        }
        next.append(m);
        if (next.size() >= kMaxRecentLibraries) break;
    }
    m_recentLibraries = next;
    refreshRecentEntriesMeta();
    saveRecentLibraries();
    emit recentLibrariesChanged();
}

void SyncController::refreshRecentEntriesMeta() {
    const QString activeKey = canonicalCompareKey(currentDbPath());
    for (int i = 0; i < m_recentLibraries.size(); ++i) {
        QVariantMap m = m_recentLibraries[i].toMap();
        const QString dbPath = m.value(QStringLiteral("dbPath")).toString();
        m.insert(QStringLiteral("exists"), QFileInfo::exists(dbPath));
        m.insert(QStringLiteral("isCurrent"),
                 !activeKey.isEmpty() && canonicalCompareKey(dbPath) == activeKey);
        m_recentLibraries[i] = m;
    }
}

void SyncController::loadRecentLibraries() {
    m_recentLibraries.clear();
    if (m_recentFilePath.isEmpty()) return;
    QFile f(m_recentFilePath);
    if (!f.open(QIODevice::ReadOnly)) return;
    const QJsonDocument doc = QJsonDocument::fromJson(f.readAll());
    if (!doc.isArray()) return;
    for (const QJsonValue& val : doc.array()) {
        if (!val.isObject()) continue;
        const QJsonObject obj = val.toObject();
        const QString dbPath = normalizePathOrUrl(obj.value(QStringLiteral("dbPath")).toString());
        if (dbPath.isEmpty()) continue;
        QVariantMap m;
        m.insert(QStringLiteral("dbPath"), dbPath);
        m.insert(QStringLiteral("dirPath"), QFileInfo(dbPath).absolutePath());
        m.insert(QStringLiteral("name"),
                 obj.value(QStringLiteral("name")).toString(deriveLibraryName(dbPath)));
        m.insert(QStringLiteral("lastOpenedAt"),
                 static_cast<qint64>(obj.value(QStringLiteral("lastOpenedAt")).toDouble(0)));
        m_recentLibraries.append(m);
    }
    refreshRecentEntriesMeta();
    emit recentLibrariesChanged();
}

void SyncController::saveRecentLibraries() const {
    if (m_recentFilePath.isEmpty()) return;
    QDir().mkpath(QFileInfo(m_recentFilePath).absolutePath());
    QJsonArray arr;
    for (const QVariant& v : m_recentLibraries) {
        const QVariantMap m = v.toMap();
        QJsonObject obj;
        obj.insert(QStringLiteral("dbPath"), m.value(QStringLiteral("dbPath")).toString());
        obj.insert(QStringLiteral("name"), m.value(QStringLiteral("name")).toString());
        obj.insert(QStringLiteral("lastOpenedAt"),
                   static_cast<double>(m.value(QStringLiteral("lastOpenedAt")).toLongLong()));
        arr.append(obj);
    }
    QFile f(m_recentFilePath);
    if (f.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        f.write(QJsonDocument(arr).toJson(QJsonDocument::Indented));
    }
}

}  // namespace miaopic
