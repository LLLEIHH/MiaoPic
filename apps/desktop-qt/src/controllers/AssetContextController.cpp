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
#include <QSaveFile>
#include <QStandardPaths>
#include <QUrl>
#include <QVector>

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

struct ExportAssetItem {
    QString srcPath;
    QString desiredFileName;
};

bool isWindowsReservedStem(const QString& stemUpper) {
    static const QStringList kReserved = {
        QStringLiteral("CON"),  QStringLiteral("PRN"),  QStringLiteral("AUX"),
        QStringLiteral("NUL"),  QStringLiteral("COM1"), QStringLiteral("COM2"),
        QStringLiteral("COM3"), QStringLiteral("COM4"), QStringLiteral("COM5"),
        QStringLiteral("COM6"), QStringLiteral("COM7"), QStringLiteral("COM8"),
        QStringLiteral("COM9"), QStringLiteral("LPT1"), QStringLiteral("LPT2"),
        QStringLiteral("LPT3"), QStringLiteral("LPT4"), QStringLiteral("LPT5"),
        QStringLiteral("LPT6"), QStringLiteral("LPT7"), QStringLiteral("LPT8"),
        QStringLiteral("LPT9"),
    };
    return kReserved.contains(stemUpper);
}

bool extensionsEquivalent(const QString& aLower, const QString& bLower) {
    if (aLower == bLower) return true;
    if ((aLower == QStringLiteral("jpg") && bLower == QStringLiteral("jpeg")) ||
        (aLower == QStringLiteral("jpeg") && bLower == QStringLiteral("jpg"))) {
        return true;
    }
    if ((aLower == QStringLiteral("tif") && bLower == QStringLiteral("tiff")) ||
        (aLower == QStringLiteral("tiff") && bLower == QStringLiteral("tif"))) {
        return true;
    }
    return false;
}

QString sanitizeExportFileName(const QString& rawName, const QString& fallbackExt,
                               const QString& fallbackFileName) {
    QString base = QFileInfo(rawName.trimmed()).fileName();
    for (QChar& ch : base) {
        const ushort code = ch.unicode();
        if (code < 0x20 || ch == u'<' || ch == u'>' || ch == u':' || ch == u'"' || ch == u'/' ||
            ch == u'\\' || ch == u'|' || ch == u'?' || ch == u'*') {
            ch = u'_';
        }
    }
    while (!base.isEmpty() && (base.endsWith(u' ') || base.endsWith(u'.'))) {
        base.chop(1);
    }
    base = base.trimmed();
    if (base.isEmpty() || base == QStringLiteral(".") || base == QStringLiteral("..")) {
        return fallbackFileName;
    }

    const qsizetype firstDot = base.indexOf(u'.');
    const QString stemUpper = (firstDot > 0 ? base.left(firstDot) : base).toUpper();
    if (isWindowsReservedStem(stemUpper)) {
        base.prepend(u'_');
    }

    QString cleanExt = fallbackExt.trimmed();
    while (cleanExt.startsWith(u'.')) {
        cleanExt.remove(0, 1);
    }
    if (!cleanExt.isEmpty()) {
        const QString existingSuffix = QFileInfo(base).suffix().toLower();
        if (existingSuffix.isEmpty() || !extensionsEquivalent(existingSuffix, cleanExt.toLower())) {
            base += QLatin1Char('.') + cleanExt;
        }
    }
    return base;
}

class ExportAssetsTask final : public QRunnable {
public:
    ExportAssetsTask(QPointer<AssetContextController> owner, QVector<ExportAssetItem> items,
                     QString destDir,
                     std::function<void(int, int, const QString&, const QStringList&)> onFinished)
        : m_owner(std::move(owner)),
          m_items(std::move(items)),
          m_destDir(std::move(destDir)),
          m_onFinished(std::move(onFinished)) {
        setAutoDelete(true);
    }

    void run() override {
        QDir dir(m_destDir);
        dir.mkpath(QStringLiteral("."));
        int exported = 0;
        int failed = 0;
        QStringList exportedNames;
        exportedNames.reserve(m_items.size());

        for (const ExportAssetItem& item : m_items) {
            const QFileInfo fi(item.srcPath);
            if (!fi.isFile()) {
                ++failed;
                continue;
            }
            const QString desiredName =
                item.desiredFileName.isEmpty() ? fi.fileName() : item.desiredFileName;
            const qsizetype lastDot = desiredName.lastIndexOf(u'.');
            const QString stem = lastDot > 0 ? desiredName.left(lastDot) : desiredName;
            const QString extWithDot = lastDot > 0 ? desiredName.mid(lastDot) : QString();

            QString target = dir.filePath(desiredName);
            int suffix = 1;
            while (QFileInfo::exists(target)) {
                const QString cand =
                    QStringLiteral("%1 (%2)%3").arg(stem).arg(suffix).arg(extWithDot);
                target = dir.filePath(cand);
                ++suffix;
            }
            if (QFile::copy(item.srcPath, target)) {
                ++exported;
                exportedNames.append(QFileInfo(target).fileName());
            } else {
                ++failed;
            }
        }

        QObject* dispatcher = QCoreApplication::instance();
        if (dispatcher != nullptr && m_onFinished) {
            QPointer<AssetContextController> self = m_owner;
            auto cb = std::move(m_onFinished);
            QMetaObject::invokeMethod(
                dispatcher,
                [self, cb = std::move(cb), exported, failed, dest = m_destDir,
                 names = std::move(exportedNames)]() {
                    if (!self) return;
                    cb(exported, failed, dest, names);
                },
                Qt::QueuedConnection);
        }
    }

private:
    QPointer<AssetContextController> m_owner;
    QVector<ExportAssetItem> m_items;
    QString m_destDir;
    std::function<void(int, int, const QString&, const QStringList&)> m_onFinished;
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
    QSaveFile wf(m_configFilePath);
    if (wf.open(QIODevice::WriteOnly)) {
        wf.write(QJsonDocument(root).toJson(QJsonDocument::Indented));
        wf.commit();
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

void AssetContextController::removeExternalEditor(const QString& editorPath) {
    const QString norm = normalizePathOrUrl(editorPath);
    if (norm.isEmpty()) return;
    QVariantList next;
    bool removed = false;
    for (const QVariant& v : m_externalEditors) {
        const QVariantMap m = v.toMap();
        if (m.value(QStringLiteral("path")).toString().compare(norm, Qt::CaseInsensitive) == 0) {
            removed = true;
            continue;
        }
        next.append(m);
    }
    if (!removed) return;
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

    QVector<ExportAssetItem> items;
    items.reserve(assetIds.size());
    for (const QString& aid : assetIds) {
        const QVariantMap m = m_library->assetById(aid);
        if (!m.value(QStringLiteral("isOffline")).toBool()) {
            const QString p = m.value(QStringLiteral("absPath")).toString();
            if (!p.isEmpty()) {
                const QFileInfo fi(p);
                const QString diskExt = fi.suffix();
                const QString fallbackExt =
                    !diskExt.isEmpty() ? diskExt : m.value(QStringLiteral("ext")).toString().toLower();
                const QString origName = m.value(QStringLiteral("fileName")).toString();
                const QString desiredName =
                    sanitizeExportFileName(origName, fallbackExt, fi.fileName());
                items.append(ExportAssetItem{p, desiredName});
            }
        }
    }
    if (items.isEmpty()) {
        showToast(QStringLiteral("所选素材均处于离线状态，无法导出"), QStringLiteral("error"));
        return;
    }
    setBusy(true);

    QPointer<AssetContextController> self(this);
    QThreadPool* targetPool = m_pool != nullptr ? m_pool : QThreadPool::globalInstance();
    targetPool->start(new ExportAssetsTask(
        this, std::move(items), destDir,
        [self](int exported, int failed, const QString& dest, const QStringList& names) {
            if (self) {
                self->onExportTaskFinished(exported, failed, dest, names);
            }
        }));
}

void AssetContextController::onExportTaskFinished(int exported, int failed, const QString& destDir,
                                                  const QStringList& exportedNames) {
    setBusy(false);
    if (exported > 0) {
        const QString firstName = exportedNames.isEmpty() ? QString() : exportedNames.first();
        QString msg;
        if (exported == 1 && !firstName.isEmpty()) {
            msg = failed == 0
                      ? QStringLiteral("已成功导出 %1").arg(firstName)
                      : QStringLiteral("已成功导出 %1（失败 %2 张）").arg(firstName).arg(failed);
        } else if (!firstName.isEmpty()) {
            msg = failed == 0
                      ? QStringLiteral("已成功导出 %1 等 %2 张图片").arg(firstName).arg(exported)
                      : QStringLiteral("已成功导出 %1 等 %2 张图片（失败 %3 张）")
                            .arg(firstName)
                            .arg(exported)
                            .arg(failed);
        } else {
            msg = failed == 0
                      ? QStringLiteral("已成功导出 %1 张图片").arg(exported)
                      : QStringLiteral("已成功导出 %1 张图片（失败 %2 张）").arg(exported).arg(failed);
        }
        showDockNotice(msg);
    } else {
        showToast(QStringLiteral("导出图片失败（%1 张）").arg(failed), QStringLiteral("error"));
    }
    emit exportCompleted(exported, failed, destDir);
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

void AssetContextController::showDockNotice(const QString& msg) {
    if (m_shell != nullptr && !msg.isEmpty()) {
        m_shell->showDockNotice(msg);
    }
}

}  // namespace miaopic
