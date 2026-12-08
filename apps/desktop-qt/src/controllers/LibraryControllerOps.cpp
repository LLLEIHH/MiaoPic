#include "controllers/LibraryController.h"

#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QHash>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMetaObject>
#include <QSaveFile>
#include <QStandardPaths>

#include <algorithm>

#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "miaopic_ffi.h"
#include "providers/MediaRegistry.h"

namespace miaopic {

void LibraryController::recomputeLayout(double containerWidth, int columns,
                                        const QString& viewMode, double footerHeight) {
    const double nextWidth = std::max(280.0, containerWidth);
    const int nextCols = std::clamp(columns, 1, 16);
    const double nextFooter = std::clamp(footerHeight, 0.0, 96.0);
    const QString nextMode = (viewMode == QStringLiteral("grid") || viewMode == QStringLiteral("adaptive"))
                                 ? viewMode
                                 : QStringLiteral("masonry");
    if (m_layoutUpToDate && qFuzzyCompare(nextWidth, m_lastContainerWidth) &&
        nextCols == m_lastColumns && nextMode == m_lastViewMode &&
        qFuzzyCompare(nextFooter, m_lastFooterHeight)) {
        return;
    }
    m_lastContainerWidth = nextWidth;
    m_lastColumns = nextCols;
    m_lastFooterHeight = nextFooter;
    m_lastViewMode = nextMode;
    rebuildLayoutFromAssets();
}

void LibraryController::rebuildLayoutFromAssets() {
    if (m_assets.empty()) {
        m_buffer.reset();
        m_index.reset();
        m_layoutUpToDate = true;
        emit layoutUpdated();
        return;
    }

    const double gap = (m_lastColumns >= 7) ? 10.0 : 14.0;
    const MiaoFfiLayoutConfig cfg{
        m_lastContainerWidth,
        static_cast<uint32_t>(m_lastColumns),
        gap,
        m_lastFooterHeight,
        0.0,
    };

    QString err;
    std::shared_ptr<LayoutBuffer> buf;
    if (m_lastViewMode == QStringLiteral("grid")) {
        buf = LayoutBuffer::computeGrid(cfg, static_cast<uint32_t>(m_assets.size()), &err);
    } else {
        std::vector<double> ratios;
        ratios.reserve(m_assets.size());
        for (const AssetCardRecord& rec : m_assets) {
            ratios.push_back(rec.aspectRatio > 0.0 ? rec.aspectRatio : 1.0);
        }
        buf = (m_lastViewMode == QStringLiteral("adaptive"))
                  ? LayoutBuffer::computeAdaptive(cfg, ratios, &err)
                  : LayoutBuffer::compute(cfg, ratios, &err);
    }

    if (!buf) {
        m_lastError = err;
        emit libraryStateChanged();
        return;
    }

    auto idx = std::make_shared<LayoutIndex>();
    idx->build(buf->cards());
    m_buffer = std::move(buf);
    m_index = std::move(idx);
    m_layoutUpToDate = true;
    emit layoutUpdated();
}

void LibraryController::registerAssetsToMediaRegistry() {
    if (m_mediaRegistry == nullptr) return;
    QHash<QString, MediaSourceEntry> nextEntries;
    nextEntries.reserve(static_cast<qsizetype>(m_assets.size()));
    for (const AssetCardRecord& rec : m_assets) {
        nextEntries.insert(QStringLiteral("asset/") + rec.id,
                           MediaSourceEntry{rec.absPath, rec.isOffline, rec.fileHash});
    }
    m_mediaRegistry->replaceSourcesWithPrefix(QStringLiteral("asset/"), nextEntries);
}

void LibraryController::refreshOffline(bool notifyUser) {
    if (!m_libraryOpen || m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid()) {
        if (notifyUser && m_shellCtrl != nullptr) {
            m_shellCtrl->showToast(QStringLiteral("请先打开素材库"), QStringLiteral("warn"));
        }
        return;
    }
    const uint64_t expectedOpenSeq = m_openSeq;
    const QByteArray dbUtf8 = m_currentDbPath.toUtf8();
    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(
        this, [this, expectedOpenSeq, notifyUser](const FfiCallResult& res) {
            if (expectedOpenSeq != m_openSeq || !m_libraryOpen) return;
            if (!res.isOk()) {
                if (notifyUser && m_shellCtrl != nullptr) {
                    m_shellCtrl->showToast(QStringLiteral("刷新与离线检测失败：") + res.message,
                                           QStringLiteral("error"));
                }
                return;
            }
            const QJsonDocument doc = QJsonDocument::fromJson(res.payloadJsonUtf8);
            if (!doc.isObject()) return;
            const QJsonObject obj = doc.object();
            const QJsonArray arr = obj.value(QStringLiteral("offlineRoots")).toArray();
            QVariantList next;
            next.reserve(arr.size());
            for (const QJsonValue& v : arr) {
                if (v.isObject()) next.append(v.toObject().toVariantMap());
            }
            m_offlineRoots = std::move(next);
            emit offlineStateChanged();
            const int online = obj.value(QStringLiteral("online")).toInt();
            const int offline = obj.value(QStringLiteral("offline")).toInt();
            const int newlyOffline = obj.value(QStringLiteral("newlyOffline")).toInt();
            const int recovered = obj.value(QStringLiteral("recovered")).toInt();
            if (newlyOffline > 0 || recovered > 0) {
                refreshSnapshot();
            }
            startIndexedWatchers();
            if (notifyUser && m_shellCtrl != nullptr) {
                if (offline > 0) {
                    m_shellCtrl->showToast(
                        QStringLiteral("刷新完成：检测到 %1 个离线存储目录，%2 个在线")
                            .arg(offline)
                            .arg(online),
                        QStringLiteral("warn"));
                } else if (recovered > 0) {
                    m_shellCtrl->showToast(
                        QStringLiteral("刷新完成：已恢复 %1 个存储目录，全部 %2 个目录在线")
                            .arg(recovered)
                            .arg(online),
                        QStringLiteral("ok"));
                } else if (online > 0) {
                    m_shellCtrl->showToast(
                        QStringLiteral("刷新完成：全部 %1 个存储目录均在线").arg(online),
                        QStringLiteral("ok"));
                } else {
                    m_shellCtrl->showToast(
                        QStringLiteral("刷新完成：当前素材库无外部存储目录，素材状态正常"),
                        QStringLiteral("ok"));
                }
            }
        });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_roots_refresh_offline_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
        if (notifyUser && m_shellCtrl != nullptr) {
            m_shellCtrl->showToast(QStringLiteral("刷新与离线检测失败：") + submit.message,
                                   QStringLiteral("error"));
        }
    }
}

void LibraryController::relocateRoot(const QString& rootId, const QString& newPathOrUrl) {
    if (!m_libraryOpen || m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid()) {
        return;
    }
    const QString local = normalizeLocalPath(newPathOrUrl);
    if (rootId.isEmpty() || local.isEmpty()) {
        return;
    }

    const QByteArray dbUtf8 = m_currentDbPath.toUtf8();
    const QByteArray ridUtf8 = rootId.toUtf8();
    const QByteArray pathUtf8 = local.toUtf8();
    auto& dispatcher = m_engineCtrl->dispatcher();

    const uint64_t expectedOpenSeq = m_openSeq;
    const uint64_t reqId =
        dispatcher.registerRequest(this, [this, expectedOpenSeq](const FfiCallResult& res) {
            if (expectedOpenSeq != m_openSeq || !m_libraryOpen) {
                return;
            }
            if (!res.isOk()) {
                if (m_shellCtrl != nullptr) {
                    m_shellCtrl->showToast(QStringLiteral("重定位失败：") + res.message,
                                           QStringLiteral("error"));
                }
                return;
            }
            const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
            const bool reachable = obj.value(QStringLiteral("reachable")).toBool();
            const int affected = obj.value(QStringLiteral("affectedAssets")).toInt();
            if (m_shellCtrl != nullptr) {
                m_shellCtrl->showToast(
                    reachable ? QStringLiteral("已重新定位根目录并恢复 %1 个素材").arg(affected)
                              : QStringLiteral("新路径当前仍不可达，请确认磁盘已连接"),
                    reachable ? QStringLiteral("ok") : QStringLiteral("error"));
            }
            notifyDataMutated();
            refreshOffline();
        });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_roots_relocate_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), ridUtf8.constData(),
        pathUtf8.constData(), &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void LibraryController::checkpointNow() {
    if (!m_libraryOpen || m_readOnly || m_engineCtrl == nullptr ||
        !m_engineCtrl->engineHandle().isValid()) {
        return;
    }
    const QByteArray dbUtf8 = m_currentDbPath.toUtf8();
    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t expectedOpenSeq = m_openSeq;
    const uint64_t reqId =
        dispatcher.registerRequest(this, [this, expectedOpenSeq](const FfiCallResult& res) {
            if (expectedOpenSeq != m_openSeq || !m_libraryOpen) {
                return;
            }
            if (!res.isOk()) {
                return;
            }
            const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
            const qint64 walBytes = obj.value(QStringLiteral("walSizeBytes")).toInteger();
            m_lastCheckpointSummary =
                QStringLiteral("WAL 已刷盘（剩余 %1 B）").arg(walBytes);
            emit checkpointChanged();
        });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_library_checkpoint_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void LibraryController::startIndexedWatchers() {
    if (!m_libraryOpen || m_readOnly || m_engineCtrl == nullptr ||
        !m_engineCtrl->engineHandle().isValid()) {
        return;
    }
    if (!m_watchEventHandle.isBound()) {
        m_watchEventHandle.bind(this);
    }
    const QByteArray dbUtf8 = m_currentDbPath.toUtf8();
    const FfiCallResult res = FfiCallResult::takeRaw(miaopic_watcher_start_all_indexed(
        m_engineCtrl->engineHandle().raw(), dbUtf8.constData(), 500,
        &LibraryController::onWatchEventStatic, m_watchEventHandle.asUserData()));
    if (!res.isOk()) {
        return;
    }
    const QJsonObject obj = QJsonDocument::fromJson(res.payloadJsonUtf8).object();
    const QJsonArray started = obj.value(QStringLiteral("started")).toArray();
    m_watcherCount = static_cast<int>(started.size());
    m_watcherSummary = m_watcherCount > 0
                           ? QStringLiteral("监听中（%1 槽）").arg(m_watcherCount)
                           : QStringLiteral("无索引监听");
    emit watcherStateChanged();
}

void LibraryController::stopAllWatchers() {
    if (m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid()) {
        return;
    }
    (void)FfiCallResult::takeRaw(miaopic_watcher_stop_all(m_engineCtrl->engineHandle().raw()));
    m_watcherCount = 0;
    m_watcherSummary = QStringLiteral("未监听");
    emit watcherStateChanged();
}

void LibraryController::notifyDataMutated() {
    if (!m_libraryOpen) {
        return;
    }
    resetIdleCheckpointTimer();
    refreshSnapshot();
    emit dataMutated();
}

bool LibraryController::patchAssetsRating(const QStringList& assetIds, int rating) {
    if (!m_libraryOpen || assetIds.isEmpty()) {
        return false;
    }
    // 评分可能影响筛选结果集或排序位置时，交回调用方走完整快照刷新
    if (m_minRating > 0 || searchActive() || m_sortField == QStringLiteral("rating")) {
        return false;
    }
    const int clamped = std::clamp(rating, 0, 5);
    bool anyFound = false;
    for (const QString& aid : assetIds) {
        const auto it = m_assetIndexById.constFind(aid);
        if (it == m_assetIndexById.constEnd()) {
            continue;
        }
        const uint32_t idx = it.value();
        if (idx < m_assets.size()) {
            anyFound = true;
            if (m_assets[idx].rating != clamped) {
                m_assets[idx].rating = clamped;
                emit singleCardDataChanged(idx);
            }
        }
    }
    if (!anyFound) {
        return false;
    }
    resetIdleCheckpointTimer();
    emit dataMutated();
    return true;
}

bool LibraryController::patchAssetNote(const QString& assetId, const QString& note) {
    if (!m_libraryOpen || assetId.isEmpty() || searchActive()) {
        return false;
    }
    const auto it = m_assetIndexById.constFind(assetId);
    if (it == m_assetIndexById.constEnd() || it.value() >= m_assets.size()) {
        return false;
    }
    m_assets[it.value()].note = note;
    resetIdleCheckpointTimer();
    emit dataMutated();
    return true;
}

bool LibraryController::patchAssetSourceUrl(const QString& assetId, const QString& sourceUrl) {
    if (!m_libraryOpen || assetId.isEmpty() || searchActive()) {
        return false;
    }
    const auto it = m_assetIndexById.constFind(assetId);
    if (it == m_assetIndexById.constEnd() || it.value() >= m_assets.size()) {
        return false;
    }
    m_assets[it.value()].sourceUrl = sourceUrl;
    resetIdleCheckpointTimer();
    emit dataMutated();
    return true;
}

bool LibraryController::patchAssetsRenamed(const QJsonArray& renamedItems) {
    if (!m_libraryOpen || renamedItems.isEmpty()) {
        return false;
    }
    if (searchActive() || m_sortField == QStringLiteral("name") || !m_filterExtensions.isEmpty()) {
        return false;
    }
    bool anyPatched = false;
    for (const QJsonValue& val : renamedItems) {
        if (!val.isObject()) {
            continue;
        }
        const QJsonObject item = val.toObject();
        const QString aid = item.value(QStringLiteral("id")).toString();
        const auto it = m_assetIndexById.constFind(aid);
        if (it == m_assetIndexById.constEnd() || it.value() >= m_assets.size()) {
            continue;
        }
        const uint32_t idx = it.value();
        AssetCardRecord& rec = m_assets[idx];
        const QString nextName = item.value(QStringLiteral("fileName")).toString();
        const QString nextExt = item.value(QStringLiteral("ext")).toString();
        const QString nextAbs = item.value(QStringLiteral("absPath")).toString();
        if (!nextName.isEmpty()) {
            rec.fileName = nextName;
        }
        if (!nextExt.isEmpty()) {
            rec.ext = nextExt;
        }
        if (!nextAbs.isEmpty()) {
            rec.absPath = nextAbs;
            if (m_mediaRegistry != nullptr) {
                m_mediaRegistry->registerSource(QStringLiteral("asset/") + rec.id, rec.absPath,
                                                rec.isOffline, rec.fileHash);
            }
        }
        emit singleCardDataChanged(idx);
        anyPatched = true;
    }
    if (!anyPatched) {
        return false;
    }
    resetIdleCheckpointTimer();
    emit dataMutated();
    return true;
}

void LibraryController::onWatchEventStatic(const char* eventType, const char* payloadJson,
                                           void* userData) {
    if (eventType == nullptr || payloadJson == nullptr || userData == nullptr) {
        return;
    }
    const QString kind = QString::fromUtf8(eventType);
    if (kind != QStringLiteral("watch:changed")) {
        return;
    }
    const QByteArray payload(payloadJson);
    SafeEventHandle::postToGui<LibraryController>(
        userData, [payload](LibraryController* self) { self->handleWatchEventOnGui(payload); });
}

void LibraryController::handleWatchEventOnGui(const QByteArray& payloadJsonUtf8) {
    const QJsonObject obj = QJsonDocument::fromJson(payloadJsonUtf8).object();
    const QString rootId = obj.value(QStringLiteral("rootId")).toString();
    const int created = obj.value(QStringLiteral("created")).toInt();
    const int restored = obj.value(QStringLiteral("restored")).toInt();
    const int markedOffline = obj.value(QStringLiteral("markedOffline")).toInt();
    const bool applied = obj.value(QStringLiteral("applied")).toBool();

    emit watchBatchReceived(rootId, created, restored, markedOffline);
    if (applied) {
        resetIdleCheckpointTimer();
        m_watchRefreshDebounce.start();
        if (m_shellCtrl != nullptr) {
            m_shellCtrl->showToast(
                QStringLiteral("外部目录同步：+%1 / 恢复 %2 / 离线 %3")
                    .arg(created)
                    .arg(restored)
                    .arg(markedOffline),
                QStringLiteral("info"));
        }
    }
}

QString LibraryController::thumbnailUrlForIndex(uint32_t itemIndex) const {
    if (itemIndex >= m_assets.size()) {
        return {};
    }
    const AssetCardRecord& rec = m_assets[itemIndex];
    if (rec.isOffline) {
        return {};
    }
    return QStringLiteral("image://miaopic-thumb/asset/%1?rev=%2")
        .arg(rec.id)
        .arg(m_mediaRevision);
}

QString LibraryController::cardTitleForIndex(uint32_t itemIndex) const {
    return itemIndex < m_assets.size() ? m_assets[itemIndex].fileName : QString();
}

QString LibraryController::cardSubtitleForIndex(uint32_t itemIndex) const {
    if (itemIndex >= m_assets.size()) {
        return {};
    }
    const AssetCardRecord& rec = m_assets[itemIndex];
    if (rec.isOffline) {
        return QStringLiteral("离线卷 · %1").arg(rec.ext.toUpper());
    }
    if (rec.naturalWidth > 0 && rec.naturalHeight > 0) {
        return QStringLiteral("%1×%2 · %3")
            .arg(rec.naturalWidth)
            .arg(rec.naturalHeight)
            .arg(rec.ext.toUpper());
    }
    return rec.ext.toUpper();
}

bool LibraryController::cardOfflineForIndex(uint32_t itemIndex) const {
    return itemIndex < m_assets.size() && m_assets[itemIndex].isOffline;
}

QString LibraryController::cardAssetIdForIndex(uint32_t itemIndex) const {
    return itemIndex < m_assets.size() ? m_assets[itemIndex].id : QString();
}

QString LibraryController::cardHdrTypeForIndex(uint32_t itemIndex) const {
    return itemIndex < m_assets.size() ? m_assets[itemIndex].hdrType : QString();
}

int LibraryController::cardRatingForIndex(uint32_t itemIndex) const {
    return itemIndex < m_assets.size() ? m_assets[itemIndex].rating : 0;
}

QString LibraryController::cardExtForIndex(uint32_t itemIndex) const {
    return itemIndex < m_assets.size() ? m_assets[itemIndex].ext.toUpper() : QString();
}

QStringList LibraryController::cardColorsForIndex(uint32_t itemIndex) const {
    return itemIndex < m_assets.size() ? m_assets[itemIndex].topColors : QStringList();
}

int LibraryController::cardThumbRevisionForIndex(uint32_t itemIndex) const {
    return itemIndex < m_assets.size() ? m_assets[itemIndex].thumbRevision : 1;
}

int LibraryController::cardNaturalWidthForIndex(uint32_t itemIndex) const {
    return itemIndex < m_assets.size() ? m_assets[itemIndex].naturalWidth : 0;
}

int LibraryController::cardNaturalHeightForIndex(uint32_t itemIndex) const {
    return itemIndex < m_assets.size() ? m_assets[itemIndex].naturalHeight : 0;
}

void LibraryController::handleThumbUpgraded(const QString& assetKey, int /*bucket*/,
                                            const QString& /*tier*/) {
    QString id = assetKey;
    static const QString kPrefix = QStringLiteral("asset/");
    if (id.startsWith(kPrefix)) {
        id = id.mid(kPrefix.size());
    }
    const auto it = m_assetIndexById.constFind(id);
    if (it == m_assetIndexById.constEnd()) {
        return;
    }
    const uint32_t idx = it.value();
    if (idx >= m_assets.size()) {
        return;
    }
    ++m_assets[idx].thumbRevision;
    emit singleCardRevisionChanged(idx, m_assets[idx].thumbRevision);
}

QVariantMap LibraryController::assetAt(int index) const {
    if (index < 0 || static_cast<size_t>(index) >= m_assets.size()) {
        return {};
    }
    const AssetCardRecord& r = m_assets[static_cast<size_t>(index)];
    return QVariantMap{
        {QStringLiteral("id"), r.id},
        {QStringLiteral("fileName"), r.fileName},
        {QStringLiteral("ext"), r.ext.toUpper()},
        {QStringLiteral("fileHash"), r.fileHash},
        {QStringLiteral("naturalWidth"), r.naturalWidth},
        {QStringLiteral("naturalHeight"), r.naturalHeight},
        {QStringLiteral("dimensions"),
         (r.naturalWidth > 0 && r.naturalHeight > 0)
             ? QStringLiteral("%1×%2 px").arg(r.naturalWidth).arg(r.naturalHeight)
             : QStringLiteral("—")},
        {QStringLiteral("rating"), r.rating},
        {QStringLiteral("note"), r.note},
        {QStringLiteral("sourceUrl"), r.sourceUrl},
        {QStringLiteral("absPath"), r.absPath},
        {QStringLiteral("isOffline"), r.isOffline},
        {QStringLiteral("hdrType"), r.hdrType},
        {QStringLiteral("isHdr"), !r.hdrType.isEmpty() && r.hdrType != QStringLiteral("none")},
        {QStringLiteral("topColors"), r.topColors},
        {QStringLiteral("thumbUrl"),
         r.isOffline ? QString()
                     : QStringLiteral("image://miaopic-thumb/asset/%1?rev=%2")
                           .arg(r.id)
                           .arg(r.thumbRevision)},
        {QStringLiteral("previewUrl"),
         r.isOffline ? QString()
                     : QStringLiteral("image://miaopic-preview/asset/%1?rev=%2")
                           .arg(r.id)
                           .arg(m_mediaRevision)},
    };
}

QString LibraryController::urlToLocalPath(const QUrl& url) const {
    return url.isLocalFile() ? QDir::toNativeSeparators(url.toLocalFile()) : url.toString();
}

QString LibraryController::defaultLibraryPath() const {
    QDir probe(QCoreApplication::applicationDirPath());
    for (int depth = 0; depth < 7; ++depth) {
        if (QDir(probe.filePath(QStringLiteral("v3"))).exists()) {
            return QDir::toNativeSeparators(probe.filePath(QStringLiteral(".miaopic-lib/library.db")));
        }
        if (!probe.cdUp()) break;
    }
    const QString appData = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    if (!appData.isEmpty()) {
        return QDir::toNativeSeparators(QDir(appData).filePath(QStringLiteral("default-library/library.db")));
    }
    return QDir::toNativeSeparators(QDir::home().filePath(QStringLiteral(".miaopic/library.db")));
}

void LibraryController::resetIdleCheckpointTimer() {
    if (m_libraryOpen && !m_readOnly) m_idleCheckpointTimer.start(60'000);
}

QString LibraryController::resolveStateFile(const QString& customConfigDir) const {
    if (!customConfigDir.isEmpty()) return QDir(customConfigDir).filePath(QStringLiteral("library-state.json"));
    const QString envDir = qEnvironmentVariable("MIAOPIC_CONFIG_DIR");
    if (!envDir.isEmpty()) return QDir(envDir).filePath(QStringLiteral("library-state.json"));
    QDir probe(QCoreApplication::applicationDirPath());
    for (int depth = 0; depth < 7; ++depth) {
        if (QDir(probe.filePath(QStringLiteral("v3"))).exists()) {
            return probe.filePath(QStringLiteral(".app-config/v3-library-state.json"));
        }
        if (!probe.cdUp()) break;
    }
    const QString appData = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    if (!appData.isEmpty()) {
        return QDir(appData).filePath(QStringLiteral("v3-library-state.json"));
    }
    return QDir::home().filePath(QStringLiteral(".miaopic/v3-library-state.json"));
}

QString LibraryController::dbStateKey(const QString& dbPath) {
    return QDir::cleanPath(QDir::fromNativeSeparators(dbPath)).toLower();
}

void LibraryController::recordRecentFolder(const QString& folderId) {
    const QString fid = folderId.trimmed();
    if (fid.isEmpty() || m_currentDbPath.isEmpty()) {
        return;
    }
    const QString key = dbStateKey(m_currentDbPath);
    QStringList& list = m_recentFolderIdsByDb[key];
    if (!list.isEmpty() && list.first() == fid) {
        return;
    }
    list.removeAll(fid);
    list.prepend(fid);
    constexpr int kMaxStoredRecentFolders = 20;
    while (list.size() > kMaxStoredRecentFolders) {
        list.removeLast();
    }
    saveLibraryState();
    emit recentFoldersChanged();
}

QVariantList LibraryController::recentFolders() const {
    if (m_currentDbPath.isEmpty()) {
        return {};
    }
    const QStringList ids = m_recentFolderIdsByDb.value(dbStateKey(m_currentDbPath));
    if (ids.isEmpty()) {
        return {};
    }
    const QVariantList all = m_folderModel.allFoldersFlat();
    if (all.isEmpty()) {
        return {};
    }
    QHash<QString, QVariantMap> byId;
    byId.reserve(all.size());
    for (const QVariant& v : all) {
        const QVariantMap m = v.toMap();
        const QString id = m.value(QStringLiteral("id")).toString();
        if (!id.isEmpty()) {
            byId.insert(id, m);
        }
    }
    QVariantList out;
    out.reserve(10);
    for (const QString& fid : ids) {
        const auto it = byId.constFind(fid);
        if (it != byId.constEnd()) {
            out.append(it.value());
            if (out.size() >= 10) {
                break;
            }
        }
    }
    return out;
}

QVariantList LibraryController::searchFolders(const QString& keyword, int limit) const {
    const QString q = keyword.trimmed();
    if (q.isEmpty()) {
        return recentFolders();
    }
    const int cap = std::clamp(limit, 1, 100);
    const QVariantList all = m_folderModel.allFoldersFlat();
    QVariantList prefixHits;
    QVariantList substrHits;
    for (const QVariant& v : all) {
        const QVariantMap m = v.toMap();
        const QString name = m.value(QStringLiteral("name")).toString();
        if (name.startsWith(q, Qt::CaseInsensitive)) {
            prefixHits.append(m);
        } else if (name.contains(q, Qt::CaseInsensitive)) {
            substrHits.append(m);
        }
    }
    QVariantList out;
    out.reserve(std::min<qsizetype>(cap, prefixHits.size() + substrHits.size()));
    for (const QVariant& v : prefixHits) {
        if (out.size() >= cap) break;
        out.append(v);
    }
    for (const QVariant& v : substrHits) {
        if (out.size() >= cap) break;
        out.append(v);
    }
    return out;
}

void LibraryController::loadRecentFoldersState() {
    m_recentFolderIdsByDb.clear();
    if (m_stateFilePath.isEmpty()) return;
    QFile f(m_stateFilePath);
    if (!f.open(QIODevice::ReadOnly)) return;
    const QJsonDocument doc = QJsonDocument::fromJson(f.readAll());
    if (!doc.isObject()) return;
    const QJsonObject byDb = doc.object().value(QStringLiteral("recentFoldersByDb")).toObject();
    for (auto it = byDb.constBegin(); it != byDb.constEnd(); ++it) {
        if (!it.value().isArray()) continue;
        QStringList ids;
        for (const QJsonValue& v : it.value().toArray()) {
            const QString id = v.toString().trimmed();
            if (!id.isEmpty() && !ids.contains(id)) {
                ids.append(id);
            }
        }
        if (!ids.isEmpty()) {
            m_recentFolderIdsByDb.insert(dbStateKey(it.key()), ids);
        }
    }
}

QString LibraryController::loadSavedDbPath() const {
    if (m_stateFilePath.isEmpty()) return {};
    QFile f(m_stateFilePath);
    if (!f.open(QIODevice::ReadOnly)) return {};
    const QJsonDocument doc = QJsonDocument::fromJson(f.readAll());
    return doc.isObject() ? doc.object().value(QStringLiteral("lastDbPath")).toString() : QString();
}

void LibraryController::saveLibraryState() const {
    if (m_stateFilePath.isEmpty() || m_currentDbPath.isEmpty()) return;
    QDir().mkpath(QFileInfo(m_stateFilePath).absolutePath());
    QJsonObject obj{{QStringLiteral("lastDbPath"), m_currentDbPath}};
    QJsonObject recentObj;
    for (auto it = m_recentFolderIdsByDb.cbegin(); it != m_recentFolderIdsByDb.cend(); ++it) {
        if (it.value().isEmpty()) continue;
        recentObj.insert(it.key(), QJsonArray::fromStringList(it.value()));
    }
    if (!recentObj.isEmpty()) {
        obj.insert(QStringLiteral("recentFoldersByDb"), recentObj);
    }
    QSaveFile f(m_stateFilePath);
    if (f.open(QIODevice::WriteOnly)) {
        f.write(QJsonDocument(obj).toJson(QJsonDocument::Indented));
        f.commit();
    }
}

QString LibraryController::normalizeLocalPath(const QString& input) {
    const QString trimmed = input.trimmed();
    if (trimmed.isEmpty()) return {};
    if (trimmed.startsWith(QStringLiteral("file:"), Qt::CaseInsensitive)) {
        const QUrl url(trimmed);
        if (url.isLocalFile()) return QDir::toNativeSeparators(url.toLocalFile());
    }
    return QDir::toNativeSeparators(trimmed);
}

}  // namespace miaopic
