#include "controllers/LibraryController.h"

#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMetaObject>

#include <algorithm>

#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "miaopic_ffi.h"
#include "providers/MediaRegistry.h"

namespace miaopic {

void LibraryController::recomputeLayout(double containerWidth, int columns,
                                        const QString& viewMode, double footerHeight) {
    m_lastContainerWidth = std::max(280.0, containerWidth);
    m_lastColumns = std::clamp(columns, 1, 16);
    m_lastFooterHeight = std::clamp(footerHeight, 0.0, 96.0);
    if (viewMode == QStringLiteral("grid") || viewMode == QStringLiteral("adaptive")) {
        m_lastViewMode = viewMode;
    } else {
        m_lastViewMode = QStringLiteral("masonry");
    }
    rebuildLayoutFromAssets();
}

void LibraryController::rebuildLayoutFromAssets() {
    if (m_assets.empty()) {
        m_buffer.reset();
        m_index.reset();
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
    emit layoutUpdated();
}

void LibraryController::registerAssetsToMediaRegistry() {
    if (m_mediaRegistry == nullptr) return;
    m_mediaRegistry->removeSourcesWithPrefix(QStringLiteral("asset/"));
    for (const AssetCardRecord& rec : m_assets) {
        m_mediaRegistry->registerSource(QStringLiteral("asset/") + rec.id, rec.absPath, rec.isOffline);
    }
}

void LibraryController::refreshOffline() {
    if (!m_libraryOpen || m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid()) return;
    const QByteArray dbUtf8 = m_currentDbPath.toUtf8();
    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest([this](const FfiCallResult& res) {
        if (!res.isOk()) return;
        const QJsonDocument doc = QJsonDocument::fromJson(res.payloadJson.toUtf8());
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
        if (obj.value(QStringLiteral("newlyOffline")).toInt() > 0 ||
            obj.value(QStringLiteral("recovered")).toInt() > 0) {
            refreshSnapshot();
        }
        startIndexedWatchers();
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_roots_refresh_offline_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) dispatcher.cancelRequest(reqId);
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

    const uint64_t reqId = dispatcher.registerRequest([this](const FfiCallResult& res) {
        if (!res.isOk()) {
            if (m_shellCtrl != nullptr) {
                m_shellCtrl->showToast(QStringLiteral("重定位失败：") + res.message,
                                       QStringLiteral("error"));
            }
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJson.toUtf8()).object();
        const bool reachable = obj.value(QStringLiteral("reachable")).toBool();
        const int affected = obj.value(QStringLiteral("affectedAssets")).toInt();
        if (m_shellCtrl != nullptr) {
            m_shellCtrl->showToast(
                reachable ? QStringLiteral("已重新定位根目录并恢复 %1 个素材").arg(affected)
                          : QStringLiteral("新路径当前仍不可达，请确认磁盘已连接"),
                reachable ? QStringLiteral("ok") : QStringLiteral("error"));
        }
        notifyDataMutated();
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
    const uint64_t reqId = dispatcher.registerRequest([this](const FfiCallResult& res) {
        if (!res.isOk()) {
            return;
        }
        const QJsonObject obj = QJsonDocument::fromJson(res.payloadJson.toUtf8()).object();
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
    const QByteArray dbUtf8 = m_currentDbPath.toUtf8();
    const FfiCallResult res = FfiCallResult::takeRaw(miaopic_watcher_start_all_indexed(
        m_engineCtrl->engineHandle().raw(), dbUtf8.constData(), 500,
        &LibraryController::onWatchEventStatic, this));
    if (!res.isOk()) {
        return;
    }
    const QJsonObject obj = QJsonDocument::fromJson(res.payloadJson.toUtf8()).object();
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
    refreshOffline();
    refreshSnapshot();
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
    const QString payload = QString::fromUtf8(payloadJson);
    auto* self = static_cast<LibraryController*>(userData);
    QMetaObject::invokeMethod(
        self, [self, payload]() { self->handleWatchEventOnGui(payload); }, Qt::QueuedConnection);
}

void LibraryController::handleWatchEventOnGui(const QString& payloadJson) {
    const QJsonObject obj = QJsonDocument::fromJson(payloadJson.toUtf8()).object();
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
                           .arg(m_mediaRevision)},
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
        if (QDir(probe.filePath(QStringLiteral("v3"))).exists() ||
            QDir(probe.filePath(QStringLiteral("v2-qt"))).exists()) {
            return QDir::toNativeSeparators(probe.filePath(QStringLiteral(".miaopic-lib/library.db")));
        }
        if (!probe.cdUp()) break;
    }
    return QDir::toNativeSeparators(QDir::temp().filePath(QStringLiteral("miaopic-v3-lib/library.db")));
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
    return QDir::temp().filePath(QStringLiteral("miaopic-v3-library-state.json"));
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
    QFile f(m_stateFilePath);
    if (f.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        f.write(QJsonDocument(obj).toJson(QJsonDocument::Indented));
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
