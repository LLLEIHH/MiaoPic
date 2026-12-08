#include "controllers/SyncController.h"

#include <QCoreApplication>
#include <QCryptographicHash>
#include <QDateTime>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJSEngine>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMetaObject>
#include <QPointer>
#include <QRunnable>
#include <QSaveFile>
#include <QStandardPaths>
#include <QThreadPool>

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

SyncController::SyncController(QObject* parent)
    : QObject(parent), m_autoSyncTimer(this), m_mutationSyncDebounce(this) {
    m_autoSyncTimer.setSingleShot(false);
    m_autoSyncTimer.setInterval(20'000);
    connect(&m_autoSyncTimer, &QTimer::timeout, this, [this]() {
        if (m_autoSync && syncSupported() && !m_remotePath.isEmpty() && !m_syncing &&
            m_library != nullptr && m_library->libraryOpen() && !m_library->readOnly()) {
            syncNowInternal(true);
        }
    });

    m_mutationSyncDebounce.setSingleShot(true);
    m_mutationSyncDebounce.setInterval(2500);
    connect(&m_mutationSyncDebounce, &QTimer::timeout, this, [this]() {
        if (m_autoSync && syncSupported() && !m_remotePath.isEmpty() && !m_syncing &&
            m_library != nullptr && m_library->libraryOpen() && !m_library->readOnly()) {
            syncNowInternal(true);
        }
    });
}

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
        connect(m_library, &LibraryController::dataMutated, this,
                &SyncController::onLibraryDataMutated);
        connect(m_library, &LibraryController::lockConflictChanged, this, [this]() {
            if (m_library != nullptr && !m_library->lockConflictOpen()) {
                updateAutoSyncTimerState();
            }
        });
        if (m_library->libraryOpen()) {
            onLibraryStateUpdated();
        }
    }
}

void SyncController::onLibraryDataMutated() {
    if (m_autoSync && syncSupported() && !m_remotePath.isEmpty() && m_library != nullptr &&
        m_library->libraryOpen() && !m_library->readOnly()) {
        m_mutationSyncDebounce.start();
    }
}

void SyncController::updateAutoSyncTimerState() {
    const bool shouldRun = m_autoSync && syncSupported() && !m_remotePath.isEmpty() &&
                           m_library != nullptr && m_library->libraryOpen() &&
                           !m_library->readOnly();
    if (shouldRun) {
        if (!m_autoSyncTimer.isActive()) {
            m_autoSyncTimer.start();
        }
    } else {
        m_autoSyncTimer.stop();
        m_mutationSyncDebounce.stop();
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
        return QDir(customConfigDir).filePath(QStringLiteral("v3-recent-libraries.json"));
    }
    const QString envDir = qEnvironmentVariable("MIAOPIC_CONFIG_DIR");
    if (!envDir.isEmpty()) {
        QDir().mkpath(envDir);
        return QDir(envDir).filePath(QStringLiteral("v3-recent-libraries.json"));
    }
    QDir probe(QCoreApplication::applicationDirPath());
    for (int depth = 0; depth < 7; ++depth) {
        if (QDir(probe.filePath(QStringLiteral(".app-config"))).exists()) {
            return probe.filePath(QStringLiteral(".app-config/v3-recent-libraries.json"));
        }
        if (!probe.cdUp()) break;
    }
    const QString appData = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    QDir().mkpath(appData);
    return QDir(appData).filePath(QStringLiteral("v3-recent-libraries.json"));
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
    return QDir::temp().filePath(QStringLiteral("miaopic-v3-sync-cache"));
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
    const bool libOpen = (m_library != nullptr && m_library->libraryOpen() && !dbPath.isEmpty());
    const QString curKey = libOpen ? canonicalCompareKey(dbPath) : QString();

    // 若库已关闭或切换了目标 DB，立即同步清空旧库的 NAS/托管同步状态、关闭旧库白板并释放预览缓存，防止串库污染
    if (curKey != m_lastSyncedDbKey) {
        const QString prevKey = m_lastSyncedDbKey;
        m_lastSyncedDbKey = curKey;
        ++m_libraryGen;
        ++m_statusSeq;
        m_autoSyncTimer.stop();
        m_mutationSyncDebounce.stop();
        if (!prevKey.isEmpty()) {
            if (m_board != nullptr && m_board->boardOpen()) {
                m_board->closeBoard();
            }
            if (m_mediaRegistry != nullptr) {
                m_mediaRegistry->clearPreviewCache();
            }
        }
        const bool hadSyncMeta = m_isManagedLibrary || m_isNasShared || !m_nasRootPath.isEmpty() ||
                                 !m_remotePath.isEmpty();
        m_isManagedLibrary = false;
        m_isNasShared = false;
        m_managedRootPath.clear();
        m_nasRootPath.clear();
        m_lastSyncedAt = 0;
        m_trackedDevices = 0;
        m_remotePath.clear();
        m_deviceId.clear();
        m_thinClient = false;
        m_autoSync = false;
        m_lastError.clear();
        if (hadSyncMeta) {
            emit syncStateChanged();
        }
    }

    if (libOpen) {
        const QString pendingManagedKey = canonicalCompareKey(m_pendingManagedDbPath);
        const bool isPendingManaged = !pendingManagedKey.isEmpty() && pendingManagedKey == curKey;
        const QString pendingIndexedKey = canonicalCompareKey(m_pendingIndexedDbPath);
        const bool isPendingIndexed = !pendingIndexedKey.isEmpty() && pendingIndexedKey == curKey;
        const QString pendingNasKey = canonicalCompareKey(m_pendingNasDbPath);
        const bool isPendingNas = !pendingNasKey.isEmpty() && pendingNasKey == curKey;

        const QString nameHint = isPendingManaged
                                     ? m_pendingManagedName
                                     : (isPendingIndexed
                                            ? m_pendingIndexedName
                                            : (isPendingNas ? m_pendingNasName
                                                            : m_library->libraryName()));
        recordRecentLibrary(dbPath, nameHint,
                            isPendingNas ? m_pendingNasRootPath : QString(), isPendingNas);

        if (isPendingManaged) {
            const QString hint = m_pendingManagedName;
            m_pendingManagedDbPath.clear();
            m_pendingManagedName.clear();
            ensureManagedRoot(hint);
            return;
        }
        if (isPendingIndexed) {
            const QString hint = m_pendingIndexedName;
            m_pendingIndexedDbPath.clear();
            m_pendingIndexedName.clear();
            ensureIndexedRoot(hint);
            return;
        }
        if (isPendingNas) {
            const QString nasRoot = m_pendingNasRootPath;
            const QString hint = m_pendingNasName;
            m_pendingNasDbPath.clear();
            m_pendingNasRootPath.clear();
            m_pendingNasName.clear();
            initNasSharedRoot(nasRoot, hint);
            return;
        }
        refreshSyncStatus();
    } else {
        updateAutoSyncTimerState();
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
        m_board->flushDirtyPatchSync();
    }
    ++m_libraryGen;
    ++m_statusSeq;
    m_autoSyncTimer.stop();
    m_mutationSyncDebounce.stop();
    m_lastReport.clear();
    m_lastSyncSummary.clear();
    emit lastReportChanged();

    // 不提前清空旧库同步状态：仅待 openLibrary 真正成功后由 onLibraryStateUpdated 同步重置，
    // 若新库 ERR_DB_LOCKED 被用户取消，旧库同步状态完好保留！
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
    m_pendingIndexedDbPath.clear();
    m_pendingIndexedName.clear();
    m_pendingNasDbPath.clear();
    m_pendingNasRootPath.clear();
    m_pendingNasName.clear();
    m_pendingManagedDbPath = dbPath;
    m_pendingManagedName = cleanName.isEmpty() ? QDir(targetDir).dirName() : cleanName;
    switchLibrary(dbPath);
}

void SyncController::createIndexedLibrary(const QString& dirOrUrl) {
    const QString targetDir = normalizePathOrUrl(dirOrUrl);
    if (targetDir.isEmpty()) {
        showToast(QStringLiteral("请先选择索引素材库的保存文件夹"), QStringLiteral("warning"));
        return;
    }
    QDir().mkpath(targetDir);
    QString folderName = QDir(targetDir).dirName().trimmed();
    if (folderName.isEmpty() || folderName == QStringLiteral(".")) {
        folderName = QFileInfo(targetDir).absoluteFilePath();
    }
    const QString dbPath = QDir(targetDir).filePath(QStringLiteral("library.db"));
    m_pendingManagedDbPath.clear();
    m_pendingManagedName.clear();
    m_pendingNasDbPath.clear();
    m_pendingNasRootPath.clear();
    m_pendingNasName.clear();
    m_pendingIndexedDbPath = dbPath;
    m_pendingIndexedName = folderName;
    switchLibrary(dbPath);
}

void SyncController::joinOrCreateNasSharedLibrary(const QString& nasDirOrUrl) {
    const QString nasDir = normalizePathOrUrl(nasDirOrUrl);
    if (nasDir.isEmpty()) {
        showToast(QStringLiteral("请先选择 NAS 共享素材文件夹"), QStringLiteral("warning"));
        return;
    }

    // UNC / SMB 目录可达性探测严禁阻塞 GUI 主线程，交由后台线程探测后回主线程继续
    const uint64_t probeSeq = ++m_nasProbeSeq;
    QPointer<SyncController> self(this);
    QThreadPool::globalInstance()->start(QRunnable::create([self, probeSeq, nasDir]() {
        const QFileInfo fi(nasDir);
        const bool ok = fi.exists() && fi.isDir();
        if (QObject* app = QCoreApplication::instance(); app != nullptr) {
            QMetaObject::invokeMethod(
                app,
                [self, probeSeq, nasDir, ok]() {
                    if (!self || probeSeq != self->m_nasProbeSeq) {
                        return;
                    }
                    if (!ok) {
                        self->showToast(QStringLiteral("所选 NAS 目录不存在或当前无法访问"),
                                        QStringLiteral("error"));
                        return;
                    }
                    self->finishJoinNasSharedLibrary(nasDir);
                },
                Qt::QueuedConnection);
        }
    }));
}

void SyncController::finishJoinNasSharedLibrary(const QString& nasDir) {
    QString folderName = QDir(nasDir).dirName().trimmed();
    if (folderName.isEmpty() || folderName == QStringLiteral(".")) {
        folderName = QStringLiteral("NAS 共享库");
    }

    // 本机工作区目录（存放本机独享的 library.db 与 .cache，绝不往 NAS 写 .db / .miaopic-lock）
    QString baseDir = m_recentFilePath.isEmpty()
                          ? QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation)
                          : QFileInfo(m_recentFilePath).absolutePath();
    if (baseDir.isEmpty()) {
        baseDir = QDir::tempPath();
    }
    QString slug;
    for (const QChar ch : folderName) {
        if (ch.isLetterOrNumber() || ch == QLatin1Char('-') || ch == QLatin1Char('_')) {
            slug.append(ch);
        }
        if (slug.size() >= 20) break;
    }
    if (slug.isEmpty()) slug = QStringLiteral("nas");
    const QByteArray digest =
        QCryptographicHash::hash(canonicalCompareKey(nasDir).toUtf8(), QCryptographicHash::Sha256)
            .toHex()
            .left(10);
    const QString localWorkDir =
        QDir(baseDir).filePath(QStringLiteral("shared-libraries/%1-%2").arg(slug, QString::fromLatin1(digest)));
    QDir().mkpath(localWorkDir);
    const QString localDbPath = QDir(localWorkDir).filePath(QStringLiteral("library.db"));

    m_pendingManagedDbPath.clear();
    m_pendingManagedName.clear();
    m_pendingIndexedDbPath.clear();
    m_pendingIndexedName.clear();
    m_pendingNasDbPath = localDbPath;
    m_pendingNasRootPath = nasDir;
    m_pendingNasName = folderName;

    if (m_library != nullptr && m_library->libraryOpen() &&
        canonicalCompareKey(localDbPath) == canonicalCompareKey(currentDbPath())) {
        m_pendingNasDbPath.clear();
        m_pendingNasRootPath.clear();
        m_pendingNasName.clear();
        initNasSharedRoot(nasDir, folderName);
        return;
    }
    switchLibrary(localDbPath);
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

void SyncController::recordRecentLibrary(const QString& dbPath, const QString& nameHint,
                                         const QString& displayDirOverride, bool nasShared) {
    const QString normalized = normalizePathOrUrl(dbPath);
    const QString key = canonicalCompareKey(normalized);
    if (key.isEmpty()) return;

    // 保留历史条目已记录的 NAS 显示路径与标签（避免每次打开又被本机 workspace 路径覆盖）
    QString existingDirPath;
    bool existingNasShared = false;
    QString existingName;
    for (const QVariant& item : m_recentLibraries) {
        const QVariantMap m = item.toMap();
        if (canonicalCompareKey(m.value(QStringLiteral("dbPath")).toString()) == key) {
            existingDirPath = m.value(QStringLiteral("dirPath")).toString();
            existingNasShared = m.value(QStringLiteral("isNasShared")).toBool();
            existingName = m.value(QStringLiteral("name")).toString();
            break;
        }
    }

    QString displayName = nameHint.trimmed();
    if (displayName.isEmpty() || displayName == QStringLiteral("未打开素材库")) {
        displayName = existingName.isEmpty() ? deriveLibraryName(normalized) : existingName;
    }
    const bool finalNas = nasShared || existingNasShared;
    const QString finalDir = !displayDirOverride.trimmed().isEmpty()
                                 ? normalizePathOrUrl(displayDirOverride)
                                 : (finalNas && !existingDirPath.isEmpty()
                                        ? existingDirPath
                                        : QFileInfo(normalized).absolutePath());

    QVariantList next;
    QVariantMap entry;
    entry.insert(QStringLiteral("dbPath"), normalized);
    entry.insert(QStringLiteral("dirPath"), finalDir);
    entry.insert(QStringLiteral("name"), displayName);
    entry.insert(QStringLiteral("isNasShared"), finalNas);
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
    QStringList pathsToProbe;
    pathsToProbe.reserve(m_recentLibraries.size());
    for (int i = 0; i < m_recentLibraries.size(); ++i) {
        QVariantMap m = m_recentLibraries[i].toMap();
        const QString dbPath = m.value(QStringLiteral("dbPath")).toString();
        const bool isCurrent = !activeKey.isEmpty() && canonicalCompareKey(dbPath) == activeKey;
        m.insert(QStringLiteral("isCurrent"), isCurrent);
        if (!m.contains(QStringLiteral("exists"))) {
            m.insert(QStringLiteral("exists"), true);
        } else if (isCurrent) {
            m.insert(QStringLiteral("exists"), true);
        }
        m_recentLibraries[i] = m;
        pathsToProbe.append(dbPath);
    }

    if (pathsToProbe.isEmpty()) {
        return;
    }

    // 在后台线程探测最近库路径可达性（离线 UNC/NAS 路径单次 stat 可阻塞 GUI 15~30 秒）
    const uint64_t probeSeq = ++m_recentProbeSeq;
    QPointer<SyncController> self(this);
    QThreadPool::globalInstance()->start(QRunnable::create([self, probeSeq, pathsToProbe]() {
        QHash<QString, bool> existsMap;
        existsMap.reserve(pathsToProbe.size());
        for (const QString& p : pathsToProbe) {
            existsMap.insert(canonicalCompareKey(p), QFileInfo::exists(p));
        }
        QObject* app = QCoreApplication::instance();
        if (app == nullptr) {
            return;
        }
        QMetaObject::invokeMethod(
            app,
            [self, probeSeq, existsMap = std::move(existsMap)]() {
                if (!self || probeSeq != self->m_recentProbeSeq) {
                    return;
                }
                bool anyChanged = false;
                for (int i = 0; i < self->m_recentLibraries.size(); ++i) {
                    QVariantMap m = self->m_recentLibraries[i].toMap();
                    const QString key =
                        canonicalCompareKey(m.value(QStringLiteral("dbPath")).toString());
                    auto it = existsMap.constFind(key);
                    if (it != existsMap.constEnd() &&
                        m.value(QStringLiteral("exists"), true).toBool() != it.value()) {
                        m.insert(QStringLiteral("exists"), it.value());
                        self->m_recentLibraries[i] = m;
                        anyChanged = true;
                    }
                }
                if (anyChanged) {
                    emit self->recentLibrariesChanged();
                }
            },
            Qt::QueuedConnection);
    }));
}

void SyncController::loadRecentLibraries() {
    m_recentLibraries.clear();
    if (m_recentFilePath.isEmpty()) return;
    QString readPath = m_recentFilePath;
    if (!QFileInfo::exists(readPath)) {
        // 兼容迁移：若 v3-recent-libraries.json 尚未建立，自动只读导入同目录遗留的旧版历史记录
        const QString legacyPath =
            QFileInfo(readPath).dir().filePath(QStringLiteral("v2-recent-libraries.json"));
        if (QFileInfo::exists(legacyPath)) {
            readPath = legacyPath;
        }
    }
    QFile f(readPath);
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
        const QString savedDir = normalizePathOrUrl(obj.value(QStringLiteral("dirPath")).toString());
        m.insert(QStringLiteral("dirPath"),
                 savedDir.isEmpty() ? QFileInfo(dbPath).absolutePath() : savedDir);
        m.insert(QStringLiteral("isNasShared"), obj.value(QStringLiteral("isNasShared")).toBool(false));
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
        obj.insert(QStringLiteral("dirPath"), m.value(QStringLiteral("dirPath")).toString());
        obj.insert(QStringLiteral("isNasShared"), m.value(QStringLiteral("isNasShared")).toBool());
        obj.insert(QStringLiteral("name"), m.value(QStringLiteral("name")).toString());
        obj.insert(QStringLiteral("lastOpenedAt"),
                   static_cast<double>(m.value(QStringLiteral("lastOpenedAt")).toLongLong()));
        arr.append(obj);
    }
    QSaveFile f(m_recentFilePath);
    if (f.open(QIODevice::WriteOnly)) {
        f.write(QJsonDocument(arr).toJson(QJsonDocument::Indented));
        f.commit();
    }
}

}  // namespace miaopic
