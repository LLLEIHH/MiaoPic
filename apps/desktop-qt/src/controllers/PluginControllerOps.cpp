#include "controllers/PluginController.h"

#include <QCoreApplication>
#include <QDesktopServices>
#include <QDir>
#include <QJsonObject>
#include <QMetaMethod>
#include <QStandardPaths>
#include <QUrl>

#include <algorithm>
#include <memory>

#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "controllers/OrganizeController.h"
#include "miaopic_ffi.h"

namespace miaopic {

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
    showToast((enabled ? QStringLiteral("已启用插件：%1") : QStringLiteral("已停用插件：%1"))
                  .arg(pluginId),
              QStringLiteral("info"));
}

QVariantMap PluginController::findActionMeta(const QString& pluginId, const QString& actionId,
                                             QVariantMap* outSettings) const {
    for (const QVariant& pv : m_plugins) {
        const QVariantMap p = pv.toMap();
        if (p.value(QStringLiteral("id")).toString() != pluginId) continue;
        if (outSettings != nullptr) *outSettings = p.value(QStringLiteral("settingValues")).toMap();
        for (const QVariant& av : p.value(QStringLiteral("actions")).toList()) {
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
    req.insert(QStringLiteral("assetIds"), JsonUtil::nonEmptyStringArray(assetIds));
    req.insert(QStringLiteral("options"), QJsonObject::fromVariantMap(options));
    if (!placement.isEmpty()) req.insert(QStringLiteral("placement"), placement);
    if (m_library != nullptr && !m_library->activeFolderId().isEmpty()) {
        req.insert(QStringLiteral("currentFolderId"), m_library->activeFolderId());
    }
    if (const QString dataDir = pluginDataDirFor(pluginId); !dataDir.isEmpty()) {
        req.insert(QStringLiteral("dataDir"), dataDir);
    }

    const uint64_t epoch = m_library != nullptr ? m_library->libraryEpoch() : 0;
    const QByteArray reqBytes = JsonUtil::toCompact(req);
    const QByteArray dbUtf8 = currentDbPath().toUtf8();
    auto reqIdHolder = std::make_shared<uint64_t>(0);

    FfiAsync::submit(
        m_engine->dispatcher(), this,
        [&](uint64_t reqId, MiaoFfiAsyncCallback cb, void* tok) {
            *reqIdHolder = reqId;
            m_runningReqId = reqId;
            return miaopic_plugin_run_action_async(m_engine->engineHandle().raw(), reqId,
                                                   FfiAsync::cStrOrNull(dbUtf8),
                                                   reqBytes.constData(), cb, tok);
        },
        [this, reqIdHolder, epoch, pluginId, actionId, assetIds](const FfiCallResult& res) {
            if (m_runningReqId == *reqIdHolder) {
                m_runningReqId = 0;
                setRunning(false);
            }
            if (!res.isOk()) {
                m_lastSummary = res.message;
                emit lastSummaryChanged();
                showToast(res.message, QStringLiteral("error"));
                emit actionCompleted(pluginId, actionId, false, res.message);
                return;
            }
            const QJsonObject root = JsonUtil::parseObject(res.payloadJsonUtf8);
            const QString summary = root.value(QStringLiteral("summary")).toString();
            const QString tone =
                root.value(QStringLiteral("toastTone")).toString(QStringLiteral("success"));
            m_lastSummary = summary;
            emit lastSummaryChanged();
            showToast(summary, tone.isEmpty() ? QStringLiteral("success") : tone);

            const bool sameLibrary = (m_library == nullptr || m_library->libraryEpoch() == epoch);
            if (sameLibrary && root.value(QStringLiteral("refreshLibrary")).toBool() &&
                m_library != nullptr) {
                m_library->notifyDataMutated();
                if (m_organize != nullptr && !m_organize->activeDetailAssetId().isEmpty()) {
                    m_organize->loadAssetDetail(m_organize->activeDetailAssetId());
                }
            }
            if (sameLibrary && root.value(QStringLiteral("refreshInspector")).toBool()) {
                const QString targetId =
                    !m_metaAssetId.isEmpty()
                        ? m_metaAssetId
                        : (assetIds.isEmpty() ? QString() : assetIds.first());
                if (!targetId.isEmpty()) loadAssetMeta(targetId);
            }
            emit actionCompleted(pluginId, actionId, true, summary);
        },
        [this](const FfiCallResult& sub) {
            m_runningReqId = 0;
            setRunning(false);
            showToast(sub.message, QStringLiteral("error"));
        });
}

void PluginController::cancelRunningAction() {
    if (!m_running || m_runningReqId == 0) return;
    if (miaopic_plugin_cancel_action(m_runningReqId)) {
        showToast(QStringLiteral("正在中止插件动作..."), QStringLiteral("info"));
    }
}

void PluginController::cleanupPluginData(const QString& pluginId) {
    if (m_engine == nullptr || !m_engine->ready() || pluginId.isEmpty()) return;
    if (m_library != nullptr && m_library->readOnly()) {
        showToast(QStringLiteral("当前素材库处于只读模式，禁止清理插件数据"),
                  QStringLiteral("error"));
        return;
    }
    const QString dbPath = currentDbPath();
    if (dbPath.isEmpty()) return;

    const uint64_t epoch = m_library != nullptr ? m_library->libraryEpoch() : 0;
    FfiAsync::dispatchJson(
        m_engine->engineHandle(), m_engine->dispatcher(), this, miaopic_plugin_cleanup_data_async,
        [this, epoch]() { return m_library == nullptr || m_library->libraryEpoch() == epoch; },
        [this](const QJsonObject& root) {
            showToast(QStringLiteral("已清理插件数据（KV %1 项 / 扩展元数据 %2 项）")
                          .arg(root.value(QStringLiteral("kvDeleted")).toInt())
                          .arg(root.value(QStringLiteral("metaDeleted")).toInt()),
                      QStringLiteral("success"));
            if (!m_metaAssetId.isEmpty()) loadAssetMeta(m_metaAssetId);
        },
        [this](const FfiCallResult& res) { showToast(res.message, QStringLiteral("error")); },
        dbPath.toUtf8().constData(), pluginId.toUtf8().constData());
}

void PluginController::refreshL3Codecs() {
    const QString appL3 = QDir(QCoreApplication::applicationDirPath()).filePath(QStringLiteral("codecs-l3"));
    if (QDir(appL3).exists()) {
        const QByteArray utf8 = QDir::toNativeSeparators(appL3).toUtf8();
        miaopic_ffi_result_free(miaopic_media_register_l3_dir(utf8.constData()));
    }
    if (!QStandardPaths::isTestModeEnabled()) {
        const QString appData = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
        if (!appData.isEmpty()) {
            const QString userL3 = QDir(appData).filePath(QStringLiteral("codecs-l3"));
            if (QDir(userL3).exists()) {
                const QByteArray utf8 = QDir::toNativeSeparators(userL3).toUtf8();
                miaopic_ffi_result_free(miaopic_media_register_l3_dir(utf8.constData()));
            }
        }
    }

    MiaoFfiResult raw = miaopic_media_list_l3_codecs();
    if (raw.code == MiaoFfiErrorCode_Ok && raw.payload_json != nullptr) {
        const QByteArray json(raw.payload_json);
        m_l3CodecStatus = JsonUtil::parseObject(json).toVariantMap();
        emit l3CodecStatusChanged();
    }
    miaopic_ffi_result_free(raw);
}

void PluginController::openL3CodecsDir() {
    const QString appData = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    if (appData.isEmpty()) return;
    const QString userL3 = QDir(appData).filePath(QStringLiteral("codecs-l3"));
    QDir().mkpath(userL3);
    QDesktopServices::openUrl(QUrl::fromLocalFile(userL3));
}

}  // namespace miaopic
