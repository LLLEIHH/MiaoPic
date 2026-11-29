#include "controllers/AssetContextController.h"

#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJSEngine>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMetaObject>
#include <QPointer>
#include <QProcess>
#include <QRunnable>
#include <QStandardPaths>
#include <QUrl>

#include <algorithm>
#include <type_traits>

#include "controllers/AppShellController.h"
#include "controllers/BoardController.h"
#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "controllers/OrganizeController.h"
#include "providers/MediaRegistry.h"

namespace miaopic {

static_assert(!std::is_default_constructible_v<AssetContextController>,
              "QML_SINGLETON 必须不可默认构造，确保 Qt 6 调用 create() 工厂方法");

AssetContextController* AssetContextController::s_instance = nullptr;

namespace {

class ExportAssetsTask final : public QRunnable {
public:
    ExportAssetsTask(QPointer<AssetContextController> owner, QStringList srcPaths, QString destDir)
        : m_owner(std::move(owner)),
          m_srcPaths(std::move(srcPaths)),
          m_destDir(std::move(destDir)) {
        setAutoDelete(true);
    }

    void run() override {
        QDir dir(m_destDir);
        dir.mkpath(QStringLiteral("."));
        int exported = 0;
        int failed = 0;

        for (const QString& src : m_srcPaths) {
            const QFileInfo fi(src);
            if (!fi.isFile()) {
                ++failed;
                continue;
            }
            const QString base = fi.completeBaseName();
            const QString ext = fi.suffix();
            QString target = dir.filePath(fi.fileName());
            int suffix = 1;
            while (QFileInfo::exists(target)) {
                const QString cand = ext.isEmpty()
                                         ? QStringLiteral("%1 (%2)").arg(base).arg(suffix)
                                         : QStringLiteral("%1 (%2).%3").arg(base).arg(suffix).arg(ext);
                target = dir.filePath(cand);
                ++suffix;
            }
            if (QFile::copy(src, target)) {
                ++exported;
            } else {
                ++failed;
            }
        }

        if (m_owner) {
            QPointer<AssetContextController> self = m_owner;
            QMetaObject::invokeMethod(
                self,
                [self, exported, failed, dest = m_destDir]() {
                    if (!self) return;
                    const QString msg =
                        failed == 0
                            ? QStringLiteral("已导出 %1 张原图至 %2").arg(exported).arg(dest)
                            : QStringLiteral("已导出 %1 张，失败 %2 张").arg(exported).arg(failed);
                    emit self->exportCompleted(exported, failed, dest);
                    QMetaObject::invokeMethod(self, "busyChanged");
                    if (exported > 0) {
                        self->property("busy");  // keep moc quiet
                    }
                    Q_UNUSED(msg);
                },
                Qt::QueuedConnection);
        }
    }

private:
    QPointer<AssetContextController> m_owner;
    QStringList m_srcPaths;
    QString m_destDir;
};

}  // namespace

AssetContextController::AssetContextController(QObject* parent) : QObject(parent) {}

void AssetContextController::setSingletonInstance(AssetContextController* instance) {
    s_instance = instance;
}

AssetContextController* AssetContextController::create(QQmlEngine* qmlEngine, QJSEngine* jsEngine) {
    Q_UNUSED(qmlEngine);
    Q_UNUSED(jsEngine);
    Q_ASSERT(s_instance != nullptr);
    QJSEngine::setObjectOwnership(s_instance, QJSEngine::CppOwnership);
    return s_instance;
}

void AssetContextController::initialize(EngineController* engineCtrl,
                                        LibraryController* libraryCtrl,
                                        OrganizeController* organizeCtrl,
                                        BoardController* boardCtrl, MediaRegistry* mediaRegistry,
                                        QThreadPool* workerPool, AppShellController* shellCtrl,
                                        const QString& customConfigDir) {
    m_engine = engineCtrl;
    m_library = libraryCtrl;
    m_organize = organizeCtrl;
    m_board = boardCtrl;
    m_mediaRegistry = mediaRegistry;
    m_pool = workerPool;
    m_shell = shellCtrl;
    m_configFilePath = resolveConfigFile(customConfigDir);
    loadExternalEditors();
}

QString AssetContextController::normalizePathOrUrl(const QString& input) const {
    const QString trimmed = input.trimmed();
    if (trimmed.isEmpty()) return {};
    const QUrl url(trimmed);
    if (url.isValid() && url.isLocalFile()) {
        return QDir::cleanPath(QDir::fromNativeSeparators(url.toLocalFile()));
    }
    return QDir::cleanPath(QDir::fromNativeSeparators(trimmed));
}

QString AssetContextController::resolveConfigFile(const QString& customConfigDir) const {
    if (!customConfigDir.isEmpty()) {
        QDir().mkpath(customConfigDir);
        return QDir(customConfigDir).filePath(QStringLiteral("config.json"));
    }
    const QString envDir = qEnvironmentVariable("MIAOPIC_CONFIG_DIR");
    if (!envDir.isEmpty()) {
        QDir().mkpath(envDir);
        return QDir(envDir).filePath(QStringLiteral("config.json"));
    }
    QDir probe(QCoreApplication::applicationDirPath());
    for (int depth = 0; depth < 7; ++depth) {
        if (QDir(probe.filePath(QStringLiteral(".app-config"))).exists()) {
            return probe.filePath(QStringLiteral(".app-config/config.json"));
        }
        if (!probe.cdUp()) break;
    }
    const QString appData = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    QDir().mkpath(appData);
    return QDir(appData).filePath(QStringLiteral("config.json"));
}

QVariantList AssetContextController::detectDefaultEditors() const {
    QVariantList found;
#ifdef Q_OS_WIN
    const QString pf = qEnvironmentVariable("ProgramFiles", QStringLiteral("C:/Program Files"));
    const QDir adobeDir(pf + QStringLiteral("/Adobe"));
    if (adobeDir.exists()) {
        const QStringList psDirs = adobeDir.entryList(
            {QStringLiteral("Adobe Photoshop*")}, QDir::Dirs | QDir::NoDotAndDotDot, QDir::Name);
        for (auto it = psDirs.crbegin(); it != psDirs.crend(); ++it) {
            const QString exe = adobeDir.filePath(*it + QStringLiteral("/Photoshop.exe"));
            if (QFileInfo::exists(exe)) {
                found.append(QVariantMap{
                    {QStringLiteral("name"), QStringLiteral("Adobe Photoshop")},
                    {QStringLiteral("path"), QDir::cleanPath(exe)},
                });
                break;
            }
        }
    }
    const QList<QPair<QString, QString>> candidates = {
        {QStringLiteral("Paint.NET"), pf + QStringLiteral("/paint.net/paintdotnet.exe")},
        {QStringLiteral("Krita"), pf + QStringLiteral("/Krita (x64)/bin/krita.exe")},
        {QStringLiteral("Affinity Photo 2"), pf + QStringLiteral("/Affinity/Photo 2/Photo.exe")},
    };
    for (const auto& pair : candidates) {
        if (QFileInfo::exists(pair.second)) {
            found.append(QVariantMap{
                {QStringLiteral("name"), pair.first},
                {QStringLiteral("path"), QDir::cleanPath(pair.second)},
            });
        }
    }
#endif
    return found;
}

void AssetContextController::loadExternalEditors() {
    QVariantList list;
    QFile f(m_configFilePath);
    if (f.open(QIODevice::ReadOnly)) {
        const QJsonObject root = QJsonDocument::fromJson(f.readAll()).object();
        const QJsonArray arr = root.value(QStringLiteral("externalEditors")).toArray();
        for (const QJsonValue& v : arr) {
            if (!v.isObject()) continue;
            const QJsonObject o = v.toObject();
            const QString path = normalizePathOrUrl(o.value(QStringLiteral("path")).toString());
            if (path.isEmpty()) continue;
            const QString name = o.value(QStringLiteral("name")).toString().trimmed();
            list.append(QVariantMap{
                {QStringLiteral("name"), name.isEmpty() ? QFileInfo(path).completeBaseName() : name},
                {QStringLiteral("path"), path},
            });
        }
    }
    if (list.isEmpty()) {
        list = detectDefaultEditors();
    }
    m_externalEditors = list;
    emit externalEditorsChanged();
}

void AssetContextController::saveExternalEditors() const {
    if (m_configFilePath.isEmpty()) return;
    QJsonObject root;
    QFile rf(m_configFilePath);
    if (rf.open(QIODevice::ReadOnly)) {
        root = QJsonDocument::fromJson(rf.readAll()).object();
        rf.close();
    }
    QJsonArray arr;
    for (const QVariant& v : m_externalEditors) {
        const QVariantMap m = v.toMap();
        QJsonObject o;
        o.insert(QStringLiteral("name"), m.value(QStringLiteral("name")).toString());
        o.insert(QStringLiteral("path"), m.value(QStringLiteral("path")).toString());
        arr.append(o);
    }
    root.insert(QStringLiteral("externalEditors"), arr);
    QDir().mkpath(QFileInfo(m_configFilePath).absolutePath());
    QFile wf(m_configFilePath);
    if (wf.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        wf.write(QJsonDocument(root).toJson(QJsonDocument::Indented));
    }
}

void AssetContextController::addExternalEditor(const QString& name, const QString& exePathOrUrl) {
    const QString path = normalizePathOrUrl(exePathOrUrl);
    if (path.isEmpty() || !QFileInfo::exists(path)) {
        showToast(QStringLiteral("所选应用程序路径无效"), QStringLiteral("error"));
        return;
    }
    const QString label = name.trimmed().isEmpty() ? QFileInfo(path).completeBaseName() : name.trimmed();
    QVariantList next;
    next.append(QVariantMap{{QStringLiteral("name"), label}, {QStringLiteral("path"), path}});
    for (const QVariant& v : m_externalEditors) {
        const QVariantMap m = v.toMap();
        if (m.value(QStringLiteral("path")).toString().compare(path, Qt::CaseInsensitive) != 0) {
            next.append(m);
        }
    }
    m_externalEditors = next;
    saveExternalEditors();
    emit externalEditorsChanged();
}

void AssetContextController::openWithEditor(const QString& assetId, const QString& editorPath) {
    if (m_library == nullptr || assetId.isEmpty() || editorPath.isEmpty()) return;
    const QVariantMap meta = m_library->assetById(assetId);
    const QString absPath = meta.value(QStringLiteral("absPath")).toString();
    if (meta.value(QStringLiteral("isOffline")).toBool() || !QFileInfo::exists(absPath)) {
        showToast(QStringLiteral("原图不可访问或所在卷已离线"), QStringLiteral("error"));
        return;
    }
    const QString cleanExe = normalizePathOrUrl(editorPath);
    if (!QProcess::startDetached(cleanExe, {QDir::toNativeSeparators(absPath)})) {
        showToast(QStringLiteral("无法启动外部程序：") + QFileInfo(cleanExe).fileName(),
                  QStringLiteral("error"));
    }
}

void AssetContextController::openWithSystemPicker(const QString& assetId) {
    if (m_library == nullptr || assetId.isEmpty()) return;
    const QVariantMap meta = m_library->assetById(assetId);
    const QString absPath = meta.value(QStringLiteral("absPath")).toString();
    if (meta.value(QStringLiteral("isOffline")).toBool() || !QFileInfo::exists(absPath)) {
        showToast(QStringLiteral("原图不可访问或所在卷已离线"), QStringLiteral("error"));
        return;
    }
#ifdef Q_OS_WIN
    const QString native = QDir::toNativeSeparators(absPath);
    QProcess::startDetached(QStringLiteral("rundll32.exe"),
                            {QStringLiteral("shell32.dll,OpenAs_RunDLL"), native});
#endif
}

void AssetContextController::exportAssetsToDir(const QStringList& assetIds,
                                               const QString& destDirOrUrl) {
    if (m_library == nullptr || assetIds.isEmpty()) return;
    const QString destDir = normalizePathOrUrl(destDirOrUrl);
    if (destDir.isEmpty()) return;

    QStringList srcPaths;
    for (const QString& aid : assetIds) {
        const QVariantMap m = m_library->assetById(aid);
        if (!m.value(QStringLiteral("isOffline")).toBool()) {
            const QString p = m.value(QStringLiteral("absPath")).toString();
            if (!p.isEmpty()) srcPaths.append(p);
        }
    }
    if (srcPaths.isEmpty()) {
        showToast(QStringLiteral("所选素材均处于离线状态，无法导出"), QStringLiteral("error"));
        return;
    }
    setBusy(true);
    QObject::connect(
        this, &AssetContextController::exportCompleted, this,
        [this](int exported, int failed, const QString& dest) {
            setBusy(false);
            if (failed == 0) {
                showToast(QStringLiteral("已导出 %1 张原图至 %2").arg(exported).arg(dest),
                          QStringLiteral("ok"));
            } else {
                showToast(QStringLiteral("已导出 %1 张，失败 %2 张").arg(exported).arg(failed),
                          QStringLiteral("error"));
            }
        },
        Qt::SingleShotConnection);

    QThreadPool* targetPool = m_pool != nullptr ? m_pool : QThreadPool::globalInstance();
    targetPool->start(new ExportAssetsTask(this, srcPaths, destDir));
}

QString AssetContextController::currentDbPath() const {
    return m_library != nullptr ? m_library->currentDbPath() : QString();
}

QString AssetContextController::currentCacheRoot() const {
    if (m_mediaRegistry != nullptr && !m_mediaRegistry->cacheRoot().isEmpty()) {
        return m_mediaRegistry->cacheRoot();
    }
    const QString dbPath = currentDbPath();
    return dbPath.isEmpty() ? QString()
                            : QDir(QFileInfo(dbPath).absolutePath()).filePath(QStringLiteral(".cache"));
}

void AssetContextController::setBusy(bool value) {
    if (m_busy == value) return;
    m_busy = value;
    emit busyChanged();
}

void AssetContextController::showToast(const QString& msg, const QString& tone) {
    if (m_shell != nullptr && !msg.isEmpty()) {
        m_shell->showToast(msg, tone);
    }
}

}  // namespace miaopic
