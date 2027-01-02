#include "controllers/PluginStoreController.h"

#include <QDesktopServices>
#include <QDir>
#include <QHash>
#include <QJsonArray>
#include <QJsonObject>
#include <QStandardPaths>
#include <QUrl>

#include <algorithm>
#include <optional>

#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "controllers/PluginController.h"
#include "controllers/UpdateController.h"
#include "miaopic_ffi.h"
#include "video/VideoRuntimeLoader.h"

namespace miaopic {

namespace {

struct ParsedSemVer {
    quint64 major = 0;
    quint64 minor = 0;
    quint64 patch = 0;
    QString prerelease;
};

std::optional<ParsedSemVer> parseSemVer(const QString& raw) {
    QString s = raw.trimmed();
    if (s.startsWith(QLatin1Char('v')) || s.startsWith(QLatin1Char('V'))) {
        s.remove(0, 1);
    }
    if (s.isEmpty()) return std::nullopt;
    const int plusIdx = s.indexOf(QLatin1Char('+'));
    if (plusIdx >= 0) s = s.left(plusIdx).trimmed();

    QString pre;
    const int dashIdx = s.indexOf(QLatin1Char('-'));
    if (dashIdx >= 0) {
        pre = s.mid(dashIdx + 1).trimmed();
        s = s.left(dashIdx).trimmed();
    }
    const QStringList parts = s.split(QLatin1Char('.'));
    if (parts.size() < 2 || parts.size() > 3) return std::nullopt;

    bool ok0 = false, ok1 = false, ok2 = true;
    const quint64 maj = parts[0].toULongLong(&ok0);
    const quint64 min = parts[1].toULongLong(&ok1);
    const quint64 pat = parts.size() == 3 ? parts[2].toULongLong(&ok2) : 0;
    if (!ok0 || !ok1 || !ok2) return std::nullopt;
    return ParsedSemVer{maj, min, pat, pre};
}

int comparePrerelease(const QString& a, const QString& b) {
    const QStringList pa = a.split(QLatin1Char('.'));
    const QStringList pb = b.split(QLatin1Char('.'));
    const int n = std::max(pa.size(), pb.size());
    for (int i = 0; i < n; ++i) {
        if (i >= pa.size()) return -1;
        if (i >= pb.size()) return 1;
        bool naOk = false, nbOk = false;
        const quint64 na = pa[i].toULongLong(&naOk);
        const quint64 nb = pb[i].toULongLong(&nbOk);
        if (naOk && nbOk) {
            if (na != nb) return na < nb ? -1 : 1;
        } else if (naOk != nbOk) {
            return naOk ? -1 : 1;
        } else {
            const int c = pa[i].compare(pb[i]);
            if (c != 0) return c < 0 ? -1 : 1;
        }
    }
    return 0;
}

bool isSemVerNewer(const QString& latest, const QString& installed) {
    const auto a = parseSemVer(latest);
    const auto b = parseSemVer(installed);
    if (!a.has_value() || !b.has_value()) return false;
    if (a->major != b->major) return a->major > b->major;
    if (a->minor != b->minor) return a->minor > b->minor;
    if (a->patch != b->patch) return a->patch > b->patch;
    if (a->prerelease.isEmpty() && b->prerelease.isEmpty()) return false;
    if (a->prerelease.isEmpty()) return true;
    if (b->prerelease.isEmpty()) return false;
    return comparePrerelease(a->prerelease, b->prerelease) > 0;
}

bool isHighRiskPermission(const QString& perm) {
    return perm == QStringLiteral("library:write") || perm == QStringLiteral("fs:write") ||
           perm == QStringLiteral("network") || perm == QStringLiteral("clipboard");
}

}  // namespace

PluginStoreController::PluginStoreController(QObject* parent) : QObject(parent) {}

PluginStoreController::~PluginStoreController() {
    m_progressEventHandle.invalidate();
    shutdown();
}

void PluginStoreController::initialize(EngineController* engineCtrl, PluginController* pluginCtrl,
                                       UpdateController* updateCtrl, AppShellController* shellCtrl,
                                       const QString& customConfigDir) {
    m_engine = engineCtrl;
    m_plugins = pluginCtrl;
    m_updater = updateCtrl;
    m_shell = shellCtrl;
    m_customConfigDir = customConfigDir.trimmed();
    m_shuttingDown = false;
    m_cachePath = resolveCachePath();
    m_downloadDir = resolveDownloadDir();

    m_progressEventHandle.bind(this);
    miaopic_plugin_store_register_progress_listener(&PluginStoreController::onFfiEvent,
                                                    m_progressEventHandle.asUserData());

    if (m_plugins != nullptr) {
        connect(m_plugins, &PluginController::pluginsChanged, this,
                &PluginStoreController::rebuildMergedItems);
    }
}

void PluginStoreController::shutdown() {
    if (m_shuttingDown) return;
    m_shuttingDown = true;
    m_progressEventHandle.invalidate();
    miaopic_plugin_store_cancel_download();
    miaopic_plugin_store_register_progress_listener(nullptr, nullptr);
}

QString PluginStoreController::currentSourceMode() const {
    return m_updater != nullptr ? m_updater->updateSource() : QStringLiteral("auto");
}

QString PluginStoreController::resolveCachePath() const {
    return AppPaths::resolveConfigFile(m_customConfigDir,
                                       QStringLiteral("plugin-store-cache.json"),
                                       QStringLiteral("plugin-store-cache.json"));
}

QString PluginStoreController::resolveDownloadDir() const {
    if (!m_customConfigDir.isEmpty()) {
        return QDir(m_customConfigDir).filePath(QStringLiteral("plugin-downloads"));
    }
    QString base = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    if (base.isEmpty()) {
        base = QStandardPaths::writableLocation(QStandardPaths::TempLocation);
    }
    return QDir(base).filePath(QStringLiteral("plugin-downloads"));
}

double PluginStoreController::downloadProgress() const noexcept {
    if (m_activeStage == QStringLiteral("verifying")) return 0.96;
    if (m_activeStage == QStringLiteral("installing")) return 0.99;
    if (m_totalBytes > 0 && m_downloadedBytes >= 0) {
        const double ratio =
            static_cast<double>(m_downloadedBytes) / static_cast<double>(m_totalBytes);
        return std::clamp(ratio * 0.95, 0.0, 0.95);
    }
    return -1.0;
}

void PluginStoreController::onFfiEvent(const char* eventType, const char* payloadJson,
                                       void* userData) noexcept {
    if (eventType == nullptr || payloadJson == nullptr) return;
    if (std::strcmp(eventType, "plugin_store.download_progress") != 0) return;
    const QByteArray payloadUtf8(payloadJson);
    SafeEventHandle::postToGui<PluginStoreController>(
        userData, [payloadUtf8](PluginStoreController* self) {
            self->handleProgressOnGui(payloadUtf8);
        });
}

void PluginStoreController::handleProgressOnGui(const QByteArray& payloadUtf8) {
    if (m_shuttingDown || !m_busy) return;
    const QJsonObject obj = JsonUtil::parseObject(payloadUtf8);
    if (obj.isEmpty()) return;
    const QString pid = obj.value(QStringLiteral("pluginId")).toString();
    if (!pid.isEmpty() && !m_activePluginId.isEmpty() && pid != m_activePluginId) return;

    const QString stage = obj.value(QStringLiteral("stage")).toString();
    if (!stage.isEmpty() && stage != m_activeStage) {
        m_activeStage = stage;
        emit transferStateChanged();
    }
    const qint64 dl = static_cast<qint64>(obj.value(QStringLiteral("downloadedBytes")).toDouble(0));
    const qint64 tot = static_cast<qint64>(obj.value(QStringLiteral("totalBytes")).toDouble(0));
    if (dl != m_downloadedBytes || tot != m_totalBytes) {
        m_downloadedBytes = dl;
        m_totalBytes = tot;
        emit progressChanged();
    }
}

void PluginStoreController::setTransferState(bool busy, const QString& pluginId,
                                             const QString& stage) {
    if (m_busy == busy && m_activePluginId == pluginId && m_activeStage == stage) return;
    m_busy = busy;
    m_activePluginId = busy ? pluginId : QString();
    m_activeStage = busy ? stage : QString();
    emit transferStateChanged();
}

void PluginStoreController::resetProgress() {
    if (m_downloadedBytes == 0 && m_totalBytes == 0) return;
    m_downloadedBytes = 0;
    m_totalBytes = 0;
    emit progressChanged();
}

void PluginStoreController::showToast(const QString& text, const QString& tone) {
    if (m_shell != nullptr && !text.isEmpty()) m_shell->showToast(text, tone);
}

void PluginStoreController::ensureCatalogLoaded() {
    if (m_shuttingDown || m_loading) return;
    const qint64 nowMs = QDateTime::currentMSecsSinceEpoch();
    const bool needsNetwork =
        m_lastNetworkFetchMs <= 0 || (nowMs - m_lastNetworkFetchMs) >= kCatalogRefreshCooldownMs;

    if (!m_loadedOnce) {
        fetchCatalogInternal(true, needsNetwork);
    } else if (needsNetwork) {
        fetchCatalogInternal(false, false);
    }
}

void PluginStoreController::refreshCatalog(bool forceRefresh) {
    if (m_shuttingDown) return;
    if (m_loading && !forceRefresh) return;
    fetchCatalogInternal(false, false);
}

void PluginStoreController::fetchCatalogInternal(bool cacheOnly, bool chainNetworkRefresh) {
    if (m_engine == nullptr || !m_engine->ready()) return;

    const uint64_t seq = ++m_fetchSeq;
    if (!cacheOnly) {
        PropUtil::setAndEmit(m_loading, true, this, &PluginStoreController::loadingChanged);
        PropUtil::setAndEmit(m_errorMessage, QString(), this,
                             &PluginStoreController::errorMessageChanged);
    }

    const QJsonObject req{
        {QStringLiteral("sourceMode"), currentSourceMode()},
        {QStringLiteral("cachePath"), m_cachePath},
        {QStringLiteral("cacheOnly"), cacheOnly},
    };

    FfiAsync::dispatchOrFail(
        m_engine->engineHandle(), m_engine->dispatcher(), this,
        miaopic_plugin_store_fetch_catalog_async,
        [this, seq, cacheOnly, chainNetworkRefresh](const FfiCallResult& res) {
            if (m_shuttingDown || seq != m_fetchSeq) return;
            if (!cacheOnly) {
                PropUtil::setAndEmit(m_loading, false, this,
                                     &PluginStoreController::loadingChanged);
            }

            if (!res.isOk()) {
                if (!cacheOnly) {
                    PropUtil::setAndEmit(m_loadedOnce, true, this,
                                         &PluginStoreController::loadedOnceChanged);
                    PropUtil::setAndEmit(m_errorMessage, res.message, this,
                                         &PluginStoreController::errorMessageChanged);
                }
                return;
            }

            const QJsonObject obj = JsonUtil::parseObject(res.payloadJsonUtf8);
            const bool hasCache = obj.value(QStringLiteral("hasCache")).toBool(false);
            if (!cacheOnly || hasCache) {
                m_rawItems = obj.value(QStringLiteral("plugins")).toArray().toVariantList();
                m_fromCache = obj.value(QStringLiteral("fromCache")).toBool(false);
                m_usedSource = obj.value(QStringLiteral("usedSource")).toString();
                m_updatedAt = obj.value(QStringLiteral("updatedAt")).toString();
                m_staleWarning = obj.value(QStringLiteral("staleWarning")).toString();
                if (!cacheOnly && !m_fromCache) {
                    m_lastNetworkFetchMs = QDateTime::currentMSecsSinceEpoch();
                }
                PropUtil::setAndEmit(m_loadedOnce, true, this,
                                     &PluginStoreController::loadedOnceChanged);
                PropUtil::setAndEmit(m_errorMessage, QString(), this,
                                     &PluginStoreController::errorMessageChanged);
                emit catalogMetaChanged();
                rebuildMergedItems();
            }

            if (cacheOnly && chainNetworkRefresh) {
                fetchCatalogInternal(false, false);
            }
        },
        [this, seq, cacheOnly](const FfiCallResult& sub) {
            if (m_shuttingDown || seq != m_fetchSeq) return;
            if (!cacheOnly) {
                PropUtil::setAndEmit(m_loading, false, this,
                                     &PluginStoreController::loadingChanged);
                PropUtil::setAndEmit(m_errorMessage, sub.message, this,
                                     &PluginStoreController::errorMessageChanged);
            }
        },
        JsonUtil::toCompact(req).constData());
}

void PluginStoreController::applyRawCatalogForTest(const QVariantList& rawPlugins,
                                                   const QString& updatedAt, bool fromCache) {
    m_rawItems = rawPlugins;
    m_updatedAt = updatedAt;
    m_fromCache = fromCache;
    m_usedSource = fromCache ? QStringLiteral("cache") : QStringLiteral("test");
    m_staleWarning.clear();
    PropUtil::setAndEmit(m_loadedOnce, true, this, &PluginStoreController::loadedOnceChanged);
    PropUtil::setAndEmit(m_errorMessage, QString(), this,
                         &PluginStoreController::errorMessageChanged);
    emit catalogMetaChanged();
    rebuildMergedItems();
}

void PluginStoreController::rebuildMergedItems() {
    struct LocalPluginInfo {
        QString version;
        bool official = false;
        bool enabled = true;
    };
    QHash<QString, LocalPluginInfo> localById;
    if (m_plugins != nullptr) {
        const QVariantList localList = m_plugins->plugins();
        for (const QVariant& v : localList) {
            const QVariantMap pm = v.toMap();
            const QString pid = pm.value(QStringLiteral("id")).toString();
            if (pid.isEmpty()) continue;
            localById.insert(pid, LocalPluginInfo{
                                      pm.value(QStringLiteral("version")).toString(),
                                      pm.value(QStringLiteral("official"), false).toBool(),
                                      pm.value(QStringLiteral("enabled"), true).toBool(),
                                  });
        }
    }

    QVariantList merged;
    merged.reserve(m_rawItems.size());
    int updCount = 0;

    for (const QVariant& rv : m_rawItems) {
        QVariantMap item = rv.toMap();
        const QString pid = item.value(QStringLiteral("id")).toString();
        const QString storeVer = item.value(QStringLiteral("version")).toString();
        const bool compatible = item.value(QStringLiteral("compatible"), true).toBool();

        QString installState = QStringLiteral("not_installed");
        QString installedVersion;
        bool installedEnabled = false;
        bool isUpdateAvailable = false;

        if (const auto it = localById.constFind(pid); it != localById.constEnd()) {
            installedVersion = it->version;
            installedEnabled = it->enabled;
            if (it->official) {
                installState = QStringLiteral("official_builtin");
            } else if (!compatible) {
                installState = QStringLiteral("incompatible");
            } else if (isSemVerNewer(storeVer, it->version)) {
                installState = QStringLiteral("update_available");
                isUpdateAvailable = true;
                ++updCount;
            } else {
                installState = QStringLiteral("installed");
            }
        } else if (!compatible) {
            installState = QStringLiteral("incompatible");
        }

        QStringList highRiskPerms;
        const QVariantList perms = item.value(QStringLiteral("permissions")).toList();
        for (const QVariant& pv : perms) {
            const QString p = pv.toString();
            if (isHighRiskPermission(p)) highRiskPerms.append(p);
        }

        item.insert(QStringLiteral("installState"), installState);
        item.insert(QStringLiteral("installedVersion"), installedVersion);
        item.insert(QStringLiteral("installedEnabled"), installedEnabled);
        item.insert(QStringLiteral("isUpdateAvailable"), isUpdateAvailable);
        item.insert(QStringLiteral("hasHighRiskPerms"), !highRiskPerms.isEmpty());
        item.insert(QStringLiteral("highRiskPerms"), highRiskPerms);
        merged.append(item);
    }

    m_items = std::move(merged);
    m_updateCount = updCount;
    emit itemsChanged();
}

void PluginStoreController::installPlugin(const QString& pluginId) {
    if (m_shuttingDown || m_engine == nullptr || !m_engine->ready() || m_plugins == nullptr) return;
    const QString pid = pluginId.trimmed();
    if (pid.isEmpty()) return;

    if (m_busy) {
        showToast(QStringLiteral("当前已有商店插件正在下载或安装，请稍候"),
                  QStringLiteral("warning"));
        return;
    }
    if (m_plugins->running() && m_plugins->runningPluginId() == pid) {
        showToast(QStringLiteral("请先中止该插件正在运行的任务后再安装或更新"),
                  QStringLiteral("warning"));
        return;
    }

    QVariantMap target;
    for (const QVariant& v : m_items) {
        const QVariantMap m = v.toMap();
        if (m.value(QStringLiteral("id")).toString() == pid) {
            target = m;
            break;
        }
    }
    if (target.isEmpty()) {
        showToast(QStringLiteral("未在插件商店目录中找到该插件"), QStringLiteral("error"));
        return;
    }
    const QString state = target.value(QStringLiteral("installState")).toString();
    if (state == QStringLiteral("official_builtin")) {
        showToast(QStringLiteral("该插件已随主程序内置，无需重复安装"), QStringLiteral("info"));
        return;
    }
    if (state == QStringLiteral("incompatible")) {
        const QString reason = target.value(QStringLiteral("incompatibilityReason")).toString();
        showToast(reason.isEmpty() ? QStringLiteral("该插件暂不兼容当前版本") : reason,
                  QStringLiteral("warning"));
        return;
    }

    const QString userDir = m_plugins->userPluginsDir();
    if (userDir.isEmpty()) {
        showToast(QStringLiteral("无法确定用户插件安装目录"), QStringLiteral("error"));
        return;
    }

    QJsonArray permsArr;
    for (const QVariant& pv : target.value(QStringLiteral("permissions")).toList()) {
        permsArr.append(pv.toString());
    }

    const qint64 expectedSize =
        static_cast<qint64>(target.value(QStringLiteral("packageSize")).toDouble(0));
    const QJsonObject req{
        {QStringLiteral("pluginId"), pid},
        {QStringLiteral("expectedVersion"), target.value(QStringLiteral("version")).toString()},
        {QStringLiteral("expectedPermissions"), permsArr},
        {QStringLiteral("downloadUrl"), target.value(QStringLiteral("packageUrl")).toString()},
        {QStringLiteral("expectedSha256"), target.value(QStringLiteral("packageSha256")).toString()},
        {QStringLiteral("expectedSize"), expectedSize},
        {QStringLiteral("sourceMode"), currentSourceMode()},
        {QStringLiteral("downloadDir"), m_downloadDir},
        {QStringLiteral("userPluginsDir"), userDir},
        {QStringLiteral("officialDirs"), JsonUtil::nonEmptyStringArray(m_plugins->officialDirs())},
        {QStringLiteral("binDirs"), JsonUtil::nonEmptyStringArray(m_plugins->binDirs())},
    };

    const bool isVideoEngine = (pid == QLatin1String(kVideoEnginePluginId));
    if (isVideoEngine) {
        m_plugins->prepareUnloadVideoEngine();
    }

    m_downloadedBytes = 0;
    m_totalBytes = expectedSize;
    emit progressChanged();
    setTransferState(true, pid, QStringLiteral("downloading"));

    FfiAsync::dispatchOrFail(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_plugin_store_install_async,
        [this, pid, isVideoEngine](const FfiCallResult& res) {
            setTransferState(false);
            resetProgress();
            if (m_shuttingDown) return;

            if (!res.isOk()) {
                if (isVideoEngine && m_plugins != nullptr) {
                    m_plugins->syncVideoEngineRuntime();
                }
                const bool cancelled = (res.code == MiaoFfiErrorCode_Cancelled);
                showToast(res.message,
                          cancelled ? QStringLiteral("info") : QStringLiteral("error"));
                emit pluginInstallCompleted(pid, false, res.message);
                return;
            }

            const QVariantMap report = JsonUtil::parseObject(res.payloadJsonUtf8).toVariantMap();
            const QString name = report.value(QStringLiteral("name"), pid).toString();
            const QString ver = report.value(QStringLiteral("version")).toString();
            const bool replaced = report.value(QStringLiteral("replaced")).toBool();
            const QString prevVer = report.value(QStringLiteral("previousVersion")).toString();
            const bool resolved = report.value(QStringLiteral("entryResolved"), true).toBool();

            QString toast;
            if (replaced && !prevVer.isEmpty()) {
                toast = QStringLiteral("已更新插件：%1（v%2 → v%3）").arg(name, prevVer, ver);
            } else if (replaced) {
                toast = QStringLiteral("已重装插件：%1（v%2）").arg(name, ver);
            } else {
                toast = QStringLiteral("已安装插件：%1（v%2）").arg(name, ver);
            }
            if (!resolved) {
                if (const QString warn = report.value(QStringLiteral("entryError")).toString();
                    !warn.isEmpty()) {
                    toast += QStringLiteral(" · 注意：%1").arg(warn);
                }
            }
            showToast(toast, resolved ? QStringLiteral("success") : QStringLiteral("warning"));
            if (m_plugins != nullptr) {
                m_plugins->onStorePluginInstalled(pid);
            }
            emit pluginInstallCompleted(pid, true, toast);
        },
        [this, pid, isVideoEngine](const FfiCallResult& sub) {
            setTransferState(false);
            resetProgress();
            if (isVideoEngine && m_plugins != nullptr) {
                m_plugins->syncVideoEngineRuntime();
            }
            showToast(sub.message, QStringLiteral("error"));
            emit pluginInstallCompleted(pid, false, sub.message);
        },
        JsonUtil::toCompact(req).constData());
}

void PluginStoreController::cancelDownload() {
    if (!m_busy) return;
    miaopic_plugin_store_cancel_download();
}

void PluginStoreController::openStoreRepo() const {
    QDesktopServices::openUrl(QUrl(repoUrl()));
}

void PluginStoreController::openExternalUrl(const QString& url) const {
    const QString trimmed = url.trimmed();
    if (!trimmed.startsWith(QStringLiteral("https://"))) return;
    QDesktopServices::openUrl(QUrl(trimmed));
}

}  // namespace miaopic
