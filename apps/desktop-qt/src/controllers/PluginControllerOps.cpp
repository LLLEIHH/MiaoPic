#include "controllers/PluginController.h"

#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMetaMethod>

#include <algorithm>

#include "bridge/BridgeDispatcher.h"
#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "controllers/OrganizeController.h"
#include "miaopic_ffi.h"

namespace miaopic {

namespace {

QJsonArray toJsonStringArray(const QStringList& list) {
    QJsonArray arr;
    for (const QString& s : list) {
        if (!s.isEmpty()) arr.append(s);
    }
    return arr;
}

}  // namespace

void PluginController::setPluginEnabled(const QString& pluginId, bool enabled) {
    if (pluginId.isEmpty()) return;
    if (enabled) {
        m_disabledIds.remove(pluginId);
    } else {
        m_disabledIds.insert(pluginId);
    }
    for (int i = 0; i < m_plugins.size(); ++i) {
        QVariantMap m = m_plugins[i].toMap();
        if (m.value(QStringLiteral("id")).toString() == pluginId) {
            m.insert(QStringLiteral("enabled"), enabled);
            m_plugins[i] = m;
        }
    }
    rebuildActionLists();
    saveDisabledIds();
    emit pluginsChanged();
    refreshPlugins();
    showToast(enabled ? QStringLiteral("已启用插件：%1").arg(pluginId)
                      : QStringLiteral("已停用插件：%1").arg(pluginId),
              QStringLiteral("info"));
}

QVariantMap PluginController::findActionMeta(const QString& pluginId, const QString& actionId,
                                             QVariantMap* outSettings) const {
    for (const QVariant& pv : m_plugins) {
        const QVariantMap p = pv.toMap();
        if (p.value(QStringLiteral("id")).toString() != pluginId) continue;
        if (outSettings != nullptr) {
            *outSettings = p.value(QStringLiteral("settingValues")).toMap();
        }
        const QVariantList actions = p.value(QStringLiteral("actions")).toList();
        for (const QVariant& av : actions) {
            const QVariantMap act = av.toMap();
            if (act.value(QStringLiteral("id")).toString() == actionId) {
                QVariantMap copy = act;
                copy.insert(QStringLiteral("pluginName"),
                            p.value(QStringLiteral("name")).toString());
                return copy;
            }
        }
    }
    return {};
}

void PluginController::runAction(const QString& pluginId, const QString& actionId,
                                 const QStringList& assetIds, const QVariantMap& options,
                                 const QString& placement) {
    if (m_engine == nullptr || !m_engine->ready() || pluginId.isEmpty() || actionId.isEmpty()) {
        return;
    }
    if (m_disabledIds.contains(pluginId)) {
        showToast(QStringLiteral("插件已停用，请先在插件管理中启用"), QStringLiteral("warning"));
        return;
    }

    // 声明了交互式 `inputs` 的动作：在 UI 层监听了 actionInputRequested 且未传入显式 options 时先弹出参数与二次确认弹窗
    if (options.isEmpty() &&
        isSignalConnected(QMetaMethod::fromSignal(&PluginController::actionInputRequested))) {
        QVariantMap pluginSettings;
        const QVariantMap actMeta = findActionMeta(pluginId, actionId, &pluginSettings);
        if (!actMeta.value(QStringLiteral("inputs")).toList().isEmpty()) {
            const QString sel = actMeta.value(QStringLiteral("selection")).toString().toLower();
            if (assetIds.isEmpty() && sel != QStringLiteral("none")) {
                showToast(QStringLiteral("请先选择至少一张图片再执行「%1」")
                              .arg(actMeta.value(QStringLiteral("title")).toString()),
                          QStringLiteral("info"));
                return;
            }
            emit actionInputRequested(pluginId, actionId, actMeta, assetIds, placement,
                                      pluginSettings);
            return;
        }
    }

    setRunning(true, pluginId);
    QJsonObject req = baseRootsPayload();
    req.insert(QStringLiteral("pluginId"), pluginId);
    req.insert(QStringLiteral("actionId"), actionId);
    req.insert(QStringLiteral("assetIds"), toJsonStringArray(assetIds));
    req.insert(QStringLiteral("options"), QJsonObject::fromVariantMap(options));
    if (!placement.isEmpty()) {
        req.insert(QStringLiteral("placement"), placement);
    }
    if (m_library != nullptr && !m_library->activeFolderId().isEmpty()) {
        req.insert(QStringLiteral("currentFolderId"), m_library->activeFolderId());
    }
    const QString dataDir = pluginDataDirFor(pluginId);
    if (!dataDir.isEmpty()) {
        req.insert(QStringLiteral("dataDir"), dataDir);
    }

    const QByteArray reqBytes = QJsonDocument(req).toJson(QJsonDocument::Compact);
    const QByteArray dbUtf8 = currentDbPath().toUtf8();
    const char* dbPtr = dbUtf8.isEmpty() ? nullptr : dbUtf8.constData();
    BridgeDispatcher& dispatcher = m_engine->dispatcher();

    const uint64_t reqId =
        dispatcher.registerRequest(this, [this, pluginId, actionId, assetIds](const FfiCallResult& res) {
            m_runningReqId = 0;
            setRunning(false);
            if (!res.isOk()) {
                m_lastSummary = res.message;
                emit lastSummaryChanged();
                showToast(res.message, QStringLiteral("error"));
                emit actionCompleted(pluginId, actionId, false, res.message);
                return;
            }
            const QJsonObject root = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
            const QString summary = root.value(QStringLiteral("summary")).toString();
            const QString tone =
                root.value(QStringLiteral("toastTone")).toString(QStringLiteral("success"));
            m_lastSummary = summary;
            emit lastSummaryChanged();
            showToast(summary, tone.isEmpty() ? QStringLiteral("success") : tone);

            if (root.contains(QStringLiteral("magickStatus"))) {
                m_magickStatus =
                    root.value(QStringLiteral("magickStatus")).toObject().toVariantMap();
                emit magickStatusChanged();
            }
            if (root.value(QStringLiteral("refreshLibrary")).toBool() && m_library != nullptr) {
                // notifyDataMutated() 内部已执行 refreshSnapshot()，移除二次冗余快照刷新
                m_library->notifyDataMutated();
                if (m_organize != nullptr && !m_organize->activeDetailAssetId().isEmpty()) {
                    m_organize->loadAssetDetail(m_organize->activeDetailAssetId());
                }
            }
            if (root.value(QStringLiteral("refreshInspector")).toBool()) {
                const QString targetId =
                    !m_metaAssetId.isEmpty()
                        ? m_metaAssetId
                        : (assetIds.isEmpty() ? QString() : assetIds.first());
                if (!targetId.isEmpty()) {
                    loadAssetMeta(targetId);
                }
            }
            emit actionCompleted(pluginId, actionId, true, summary);
        });

    m_runningReqId = reqId;
    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_plugin_run_action_async(
        m_engine->engineHandle().raw(), reqId, dbPtr, reqBytes.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        m_runningReqId = 0;
        dispatcher.cancelRequest(reqId);
        setRunning(false);
        showToast(sub.message, QStringLiteral("error"));
    }
}

void PluginController::cancelRunningAction() {
    if (!m_running || m_runningReqId == 0) return;
    if (miaopic_plugin_cancel_action(m_runningReqId)) {
        showToast(QStringLiteral("正在中止插件动作..."), QStringLiteral("info"));
    }
}

void PluginController::configureMagick(const QString& userPath, int maxConcurrency) {
    if (m_engine == nullptr || !m_engine->ready()) return;
    setRunning(true, QStringLiteral("miaopic.format-imagemagick"));

    QString imPluginDir;
    for (const QVariant& v : m_plugins) {
        const QVariantMap m = v.toMap();
        if (m.value(QStringLiteral("id")).toString() ==
            QStringLiteral("miaopic.format-imagemagick")) {
            imPluginDir = m.value(QStringLiteral("pluginDir")).toString();
            break;
        }
    }

    QJsonObject req;
    req.insert(QStringLiteral("userPath"), userPath.trimmed());
    req.insert(QStringLiteral("pluginDir"), imPluginDir);
    req.insert(QStringLiteral("maxConcurrency"), std::clamp(maxConcurrency, 1, 4));
    const QByteArray reqBytes = QJsonDocument(req).toJson(QJsonDocument::Compact);
    const QByteArray dbUtf8 = currentDbPath().toUtf8();
    const char* dbPtr = dbUtf8.isEmpty() ? nullptr : dbUtf8.constData();
    BridgeDispatcher& dispatcher = m_engine->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        setRunning(false);
        if (!res.isOk()) {
            showToast(res.message, QStringLiteral("error"));
            return;
        }
        const QJsonObject root = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        m_magickStatus = root.toVariantMap();
        emit magickStatusChanged();

        const bool avail = m_magickStatus.value(QStringLiteral("available")).toBool();
        showToast(avail ? QStringLiteral("ImageMagick Tier 2 已就绪（%1）")
                              .arg(m_magickStatus.value(QStringLiteral("source")).toString())
                        : QStringLiteral("未检测到 magick.exe，保持 Tier 1 纯 Rust 通道"),
                  avail ? QStringLiteral("success") : QStringLiteral("info"));
    });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_plugin_configure_magick_async(
        m_engine->engineHandle().raw(), reqId, dbPtr, reqBytes.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        dispatcher.cancelRequest(reqId);
        setRunning(false);
    }
}

void PluginController::cleanupPluginData(const QString& pluginId) {
    if (m_engine == nullptr || !m_engine->ready() || pluginId.isEmpty()) return;
    const QString dbPath = currentDbPath();
    if (dbPath.isEmpty()) return;

    BridgeDispatcher& dispatcher = m_engine->dispatcher();
    const QByteArray dbUtf8 = dbPath.toUtf8();
    const QByteArray pidUtf8 = pluginId.toUtf8();

    const uint64_t reqId = dispatcher.registerRequest(this, [this](const FfiCallResult& res) {
        if (!res.isOk()) {
            showToast(res.message, QStringLiteral("error"));
            return;
        }
        const QJsonObject root = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
        const int kvDel = root.value(QStringLiteral("kvDeleted")).toInt();
        const int metaDel = root.value(QStringLiteral("metaDeleted")).toInt();
        showToast(QStringLiteral("已清理插件数据（KV %1 项 / 扩展元数据 %2 项）")
                      .arg(kvDel)
                      .arg(metaDel),
                  QStringLiteral("success"));
        if (!m_metaAssetId.isEmpty()) {
            loadAssetMeta(m_metaAssetId);
        }
    });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_plugin_cleanup_data_async(
        m_engine->engineHandle().raw(), reqId, dbUtf8.constData(), pidUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

}  // namespace miaopic
