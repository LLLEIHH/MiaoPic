#include "controllers/SyncController.h"

#include <QJsonDocument>
#include <QJsonObject>

#include "bridge/BridgeDispatcher.h"
#include "controllers/EngineController.h"
#include "controllers/LibraryController.h"
#include "miaopic_ffi.h"

namespace miaopic {

void SyncController::applyStatusObject(const QJsonObject& obj) {
    m_isManagedLibrary = obj.value(QStringLiteral("isManagedLibrary")).toBool(false);
    m_managedRootPath = obj.value(QStringLiteral("managedRootPath")).toString();
    m_lastSyncedAt = static_cast<qint64>(obj.value(QStringLiteral("lastSyncedAt")).toDouble(0));
    m_trackedDevices = obj.value(QStringLiteral("trackedDevices")).toInt(0);

    const QJsonObject cfg = obj.value(QStringLiteral("config")).toObject();
    if (!cfg.isEmpty()) {
        m_backendType = cfg.value(QStringLiteral("backendType")).toString(QStringLiteral("fs"));
        m_remotePath = cfg.value(QStringLiteral("remotePath")).toString();
        m_deviceId = cfg.value(QStringLiteral("deviceId")).toString();
        m_thinClient = cfg.value(QStringLiteral("thinClient")).toBool(false);
        m_autoSync = cfg.value(QStringLiteral("autoSync")).toBool(false);
    }
    m_lastError.clear();
    emit syncStateChanged();
}

void SyncController::refreshSyncStatus() {
    if (m_engine == nullptr || !m_engine->ready()) return;
    const QString dbPath = currentDbPath();
    if (dbPath.isEmpty()) return;

    const uint64_t seq = ++m_statusSeq;
    BridgeDispatcher& dispatcher = m_engine->dispatcher();
    const QByteArray dbUtf8 = dbPath.toUtf8();

    const uint64_t reqId = dispatcher.registerRequest([this, seq](const FfiCallResult& res) {
        if (seq != m_statusSeq) return;
        if (!res.isOk()) {
            m_lastError = res.message;
            emit syncStateChanged();
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJson.toUtf8()).object();
        applyStatusObject(obj);
    });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_sync_status_async(
        m_engine->engineHandle().raw(), reqId, dbUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void SyncController::ensureManagedRoot(const QString& nameHint) {
    if (m_engine == nullptr || !m_engine->ready()) return;
    const QString dbPath = currentDbPath();
    if (dbPath.isEmpty()) return;

    BridgeDispatcher& dispatcher = m_engine->dispatcher();
    const QByteArray dbUtf8 = dbPath.toUtf8();
    const QByteArray hintUtf8 = nameHint.trimmed().toUtf8();
    const char* hintPtr = hintUtf8.isEmpty() ? nullptr : hintUtf8.constData();

    const uint64_t reqId = dispatcher.registerRequest([this](const FfiCallResult& res) {
        if (!res.isOk()) {
            m_lastError = res.message;
            emit syncStateChanged();
            showToast(res.message, QStringLiteral("error"));
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJson.toUtf8()).object();
        if (obj.contains(QStringLiteral("status"))) {
            applyStatusObject(obj.value(QStringLiteral("status")).toObject());
        }
        if (m_library != nullptr) {
            m_library->refreshSnapshot();
        }
        showToast(QStringLiteral("托管素材根目录已就绪，可开启跨端增量同步"), QStringLiteral("success"));
    });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_library_ensure_managed_async(
        m_engine->engineHandle().raw(), reqId, dbUtf8.constData(), hintPtr,
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void SyncController::saveSyncConfig(const QString& backendType, const QString& remotePath,
                                    const QString& deviceId, bool thinClient, bool autoSync,
                                    bool ensureManaged) {
    saveSyncConfigInternal(backendType, remotePath, deviceId, thinClient, autoSync, ensureManaged,
                           false);
}

void SyncController::saveAndSync(const QString& backendType, const QString& remotePath,
                                 const QString& deviceId, bool thinClient, bool autoSync) {
    saveSyncConfigInternal(backendType, remotePath, deviceId, thinClient, autoSync, false, true);
}

void SyncController::saveSyncConfigInternal(const QString& backendType, const QString& remotePath,
                                            const QString& deviceId, bool thinClient, bool autoSync,
                                            bool ensureManaged, bool triggerSyncAfter) {
    if (m_engine == nullptr || !m_engine->ready()) return;
    if (triggerSyncAfter && m_syncing) return;
    const QString dbPath = currentDbPath();
    if (dbPath.isEmpty()) return;

    QJsonObject req;
    req.insert(QStringLiteral("backendType"), backendType.trimmed());
    req.insert(QStringLiteral("remotePath"), normalizePathOrUrl(remotePath));
    req.insert(QStringLiteral("deviceId"), deviceId.trimmed());
    req.insert(QStringLiteral("thinClient"), thinClient);
    req.insert(QStringLiteral("autoSync"), autoSync);
    req.insert(QStringLiteral("ensureManagedRoot"), ensureManaged);

    const QByteArray reqBytes = QJsonDocument(req).toJson(QJsonDocument::Compact);
    const QByteArray dbUtf8 = dbPath.toUtf8();
    BridgeDispatcher& dispatcher = m_engine->dispatcher();

    const uint64_t reqId =
        dispatcher.registerRequest([this, triggerSyncAfter](const FfiCallResult& res) {
            if (!res.isOk()) {
                m_lastError = res.message;
                emit syncStateChanged();
                showToast(res.message, QStringLiteral("error"));
                if (triggerSyncAfter) {
                    emit syncCompleted(false, res.message);
                }
                return;
            }
            const QJsonObject obj = QJsonDocument::fromJson(res.payloadJson.toUtf8()).object();
            applyStatusObject(obj);
            if (triggerSyncAfter) {
                syncNow();
            } else {
                showToast(QStringLiteral("增量同步配置已保存"), QStringLiteral("success"));
            }
        });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_sync_configure_async(
        m_engine->engineHandle().raw(), reqId, dbUtf8.constData(), reqBytes.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void SyncController::syncNow() {
    if (m_engine == nullptr || !m_engine->ready() || m_syncing) return;
    const QString dbPath = currentDbPath();
    if (dbPath.isEmpty()) {
        showToast(QStringLiteral("请先打开素材库"), QStringLiteral("warning"));
        return;
    }

    setSyncing(true);
    const QByteArray dbUtf8 = dbPath.toUtf8();
    const QByteArray cacheUtf8 = currentCacheRoot().toUtf8();
    BridgeDispatcher& dispatcher = m_engine->dispatcher();

    const uint64_t reqId = dispatcher.registerRequest([this](const FfiCallResult& res) {
        setSyncing(false);
        if (!res.isOk()) {
            m_lastError = res.message;
            emit syncStateChanged();
            showToast(res.message, QStringLiteral("error"));
            emit syncCompleted(false, res.message);
            return;
        }
        const QJsonObject root = QJsonDocument::fromJson(res.payloadJson.toUtf8()).object();
        if (root.contains(QStringLiteral("status"))) {
            applyStatusObject(root.value(QStringLiteral("status")).toObject());
        }
        const QJsonObject rep = root.value(QStringLiteral("report")).toObject();
        m_lastReport = rep.toVariantMap();
        const int pushed = rep.value(QStringLiteral("pushedOps")).toInt();
        const int applied = rep.value(QStringLiteral("appliedOps")).toInt();
        const int blobsUp = rep.value(QStringLiteral("blobsUploaded")).toInt();
        const int blobsDown = rep.value(QStringLiteral("blobsDownloaded")).toInt();
        const int ms = rep.value(QStringLiteral("elapsedMs")).toInt();
        m_lastSyncSummary =
            QStringLiteral("同步完成：推送 %1 条 / 合并 %2 条，原图 ↑%3 ↓%4（%5 ms）")
                .arg(pushed)
                .arg(applied)
                .arg(blobsUp)
                .arg(blobsDown)
                .arg(ms);
        emit lastReportChanged();
        showToast(m_lastSyncSummary, QStringLiteral("success"));

        if (m_library != nullptr) {
            m_library->refreshSnapshot();
            m_library->refreshOffline();
        }
        emit syncCompleted(true, m_lastSyncSummary);
    });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_sync_now_async(
        m_engine->engineHandle().raw(), reqId, dbUtf8.constData(), cacheUtf8.constData(),
        nullptr, &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        dispatcher.cancelRequest(reqId);
        setSyncing(false);
        showToast(sub.message, QStringLiteral("error"));
    }
}

void SyncController::fetchOriginal(const QString& assetId) {
    if (m_engine == nullptr || !m_engine->ready() || assetId.isEmpty()) return;
    const QString dbPath = currentDbPath();
    if (dbPath.isEmpty()) return;

    BridgeDispatcher& dispatcher = m_engine->dispatcher();
    const QByteArray dbUtf8 = dbPath.toUtf8();
    const QByteArray aidUtf8 = assetId.toUtf8();

    const uint64_t reqId = dispatcher.registerRequest([this, assetId](const FfiCallResult& res) {
        if (!res.isOk()) {
            showToast(res.message, QStringLiteral("error"));
            emit originalFetched(assetId, false, false, QString());
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJson.toUtf8()).object();
        const bool downloaded = obj.value(QStringLiteral("downloaded")).toBool(false);
        const QString absPath = obj.value(QStringLiteral("absPath")).toString();
        if (downloaded) {
            showToast(QStringLiteral("已按需拉取原图并通过 BLAKE3 校验"), QStringLiteral("success"));
            if (m_library != nullptr) {
                m_library->refreshSnapshot();
            }
        }
        emit originalFetched(assetId, true, downloaded, absPath);
    });

    const FfiCallResult sub = FfiCallResult::takeRaw(miaopic_sync_fetch_original_async(
        m_engine->engineHandle().raw(), reqId, dbUtf8.constData(), aidUtf8.constData(),
        nullptr, &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!sub.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

}  // namespace miaopic
