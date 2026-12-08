#include "controllers/PluginController.h"

#include <QDesktopServices>
#include <QDir>
#include <QJsonDocument>
#include <QJsonObject>
#include <QUrl>

#include "bridge/BridgeDispatcher.h"
#include "controllers/EngineController.h"
#include "miaopic_ffi.h"

namespace miaopic {

QString PluginController::urlToLocalPath(const QUrl& url) const {
    if (url.isLocalFile()) {
        return QDir::toNativeSeparators(url.toLocalFile());
    }
    return url.toString();
}

QString PluginController::resolveLocalPathInput(const QString& pathOrUrl) const {
    const QString trimmed = pathOrUrl.trimmed();
    if (trimmed.isEmpty()) return QString();
    if (trimmed.startsWith(QStringLiteral("file://"), Qt::CaseInsensitive)) {
        const QUrl u(trimmed);
        if (u.isLocalFile()) return u.toLocalFile();
    }
    return trimmed;
}

void PluginController::openUserPluginsDir() {
    if (m_userPluginsDir.isEmpty()) return;
    QDir().mkpath(m_userPluginsDir);
    QDesktopServices::openUrl(QUrl::fromLocalFile(m_userPluginsDir));
}

void PluginController::inspectPluginSource(const QString& pathOrUrl) {
    if (m_engine == nullptr || !m_engine->ready()) return;
    const QString localPath = resolveLocalPathInput(pathOrUrl);
    if (localPath.isEmpty()) {
        emit pluginInspectCompleted(false, QVariantMap(), QStringLiteral("请选择有效的插件包或插件目录"));
        return;
    }

    QJsonObject req = baseRootsPayload();
    req.insert(QStringLiteral("sourcePath"), localPath);
    req.insert(QStringLiteral("userPluginsDir"), m_userPluginsDir);
    const QByteArray reqBytes = QJsonDocument(req).toJson(QJsonDocument::Compact);
    BridgeDispatcher& dispatcher = m_engine->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        if (!res.isOk()) {
            emit pluginInspectCompleted(false, QVariantMap(), res.message);
            showToast(res.message, QStringLiteral("error"));
            return;
        }
        const QVariantMap preview =
            QJsonDocument::fromJson(res.payloadJsonUtf8).object().toVariantMap();
        emit pluginInspectCompleted(true, preview, QString());
    });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_plugin_inspect_source_async(
        m_engine->engineHandle().raw(), reqId, reqBytes.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        dispatcher.cancelRequest(reqId);
        emit pluginInspectCompleted(false, QVariantMap(), sub.message);
    }
}

void PluginController::importPlugin(const QString& pathOrUrl, bool overwrite) {
    if (m_engine == nullptr || !m_engine->ready()) return;
    const QString localPath = resolveLocalPathInput(pathOrUrl);
    if (localPath.isEmpty()) {
        emit pluginImportCompleted(false, QVariantMap(), QStringLiteral("请选择有效的插件包或插件目录"));
        return;
    }
    if (m_userPluginsDir.isEmpty()) {
        emit pluginImportCompleted(false, QVariantMap(), QStringLiteral("无法确定用户插件安装目录"));
        return;
    }

    setImporting(true);
    QJsonObject req = baseRootsPayload();
    req.insert(QStringLiteral("sourcePath"), localPath);
    req.insert(QStringLiteral("userPluginsDir"), m_userPluginsDir);
    req.insert(QStringLiteral("overwrite"), overwrite);
    const QByteArray reqBytes = QJsonDocument(req).toJson(QJsonDocument::Compact);
    BridgeDispatcher& dispatcher = m_engine->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        setImporting(false);
        if (!res.isOk()) {
            showToast(res.message, QStringLiteral("error"));
            emit pluginImportCompleted(false, QVariantMap(), res.message);
            return;
        }
        const QVariantMap report =
            QJsonDocument::fromJson(res.payloadJsonUtf8).object().toVariantMap();
        const QString pid = report.value(QStringLiteral("pluginId")).toString();
        const QString name = report.value(QStringLiteral("name")).toString();
        const QString ver = report.value(QStringLiteral("version")).toString();
        const bool replaced = report.value(QStringLiteral("replaced")).toBool();
        const QString prevVer = report.value(QStringLiteral("previousVersion")).toString();
        const bool resolved = report.value(QStringLiteral("entryResolved")).toBool();

        // 导入/升级后自动确保该插件处于启用状态
        if (!pid.isEmpty() && m_disabledIds.remove(pid)) {
            saveDisabledIds();
        }
        if (!m_userDirs.contains(m_userPluginsDir)) {
            m_userDirs.append(m_userPluginsDir);
        }

        QString toast;
        if (replaced && !prevVer.isEmpty()) {
            toast = QStringLiteral("已更新插件：%1（v%2 → v%3）").arg(name, prevVer, ver);
        } else if (replaced) {
            toast = QStringLiteral("已覆盖导入插件：%1（v%2）").arg(name, ver);
        } else {
            toast = QStringLiteral("已导入插件：%1（v%2）").arg(name, ver);
        }
        if (!resolved) {
            const QString warn = report.value(QStringLiteral("entryError")).toString();
            if (!warn.isEmpty()) {
                toast += QStringLiteral(" · 注意：%1").arg(warn);
            }
        }
        showToast(toast, resolved ? QStringLiteral("success") : QStringLiteral("warning"));
        refreshPlugins();
        emit pluginImportCompleted(true, report, QString());
    });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_plugin_import_async(
        m_engine->engineHandle().raw(), reqId, reqBytes.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        dispatcher.cancelRequest(reqId);
        setImporting(false);
        emit pluginImportCompleted(false, QVariantMap(), sub.message);
    }
}

void PluginController::uninstallPlugin(const QString& pluginId, bool cleanupData) {
    if (m_engine == nullptr || !m_engine->ready() || pluginId.isEmpty()) return;
    if (m_userPluginsDir.isEmpty()) return;

    setImporting(true);
    QJsonObject req;
    req.insert(QStringLiteral("pluginId"), pluginId);
    req.insert(QStringLiteral("userPluginsDir"), m_userPluginsDir);
    req.insert(QStringLiteral("cleanupData"), cleanupData);
    const QByteArray reqBytes = QJsonDocument(req).toJson(QJsonDocument::Compact);
    const QByteArray dbUtf8 = currentDbPath().toUtf8();
    const char* dbPtr = dbUtf8.isEmpty() ? nullptr : dbUtf8.constData();
    BridgeDispatcher& dispatcher = m_engine->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest(this, [this, pluginId](const FfiCallResult& res) {
        setImporting(false);
        if (!res.isOk()) {
            showToast(res.message, QStringLiteral("error"));
            emit pluginUninstallCompleted(pluginId, false, res.message);
            return;
        }
        if (m_disabledIds.remove(pluginId)) {
            saveDisabledIds();
        }
        const QString msg = QStringLiteral("已卸载插件：%1").arg(pluginId);
        showToast(msg, QStringLiteral("success"));
        refreshPlugins();
        if (!m_metaAssetId.isEmpty()) {
            loadAssetMeta(m_metaAssetId);
        }
        emit pluginUninstallCompleted(pluginId, true, msg);
    });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_plugin_uninstall_async(
        m_engine->engineHandle().raw(), reqId, dbPtr, reqBytes.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        dispatcher.cancelRequest(reqId);
        setImporting(false);
        emit pluginUninstallCompleted(pluginId, false, sub.message);
    }
}

void PluginController::savePluginSettings(const QString& pluginId, const QVariantMap& settings) {
    if (m_engine == nullptr || !m_engine->ready() || pluginId.isEmpty()) return;
    const QString dbPath = currentDbPath();
    if (dbPath.isEmpty()) {
        showToast(QStringLiteral("请先打开素材库再保存插件设置"), QStringLiteral("warning"));
        return;
    }

    QJsonObject req;
    req.insert(QStringLiteral("pluginId"), pluginId);
    req.insert(QStringLiteral("settings"), QJsonObject::fromVariantMap(settings));
    const QByteArray reqBytes = QJsonDocument(req).toJson(QJsonDocument::Compact);
    const QByteArray dbUtf8 = dbPath.toUtf8();
    BridgeDispatcher& dispatcher = m_engine->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest(this, [this, pluginId](const FfiCallResult& res) {
        if (!res.isOk()) {
            showToast(res.message, QStringLiteral("error"));
            emit pluginSettingsSaved(pluginId, false);
            return;
        }
        showToast(QStringLiteral("已保存插件设置：%1").arg(pluginId), QStringLiteral("success"));
        refreshPlugins();
        emit pluginSettingsSaved(pluginId, true);
    });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_plugin_save_settings_async(
        m_engine->engineHandle().raw(), reqId, dbUtf8.constData(), reqBytes.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        dispatcher.cancelRequest(reqId);
        emit pluginSettingsSaved(pluginId, false);
    }
}

}  // namespace miaopic
