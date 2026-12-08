#include "controllers/LibraryController.h"

#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJSEngine>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>

#include <algorithm>
#include <type_traits>

#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "miaopic_ffi.h"
#include "providers/MediaRegistry.h"

namespace miaopic {

static_assert(!std::is_default_constructible_v<LibraryController>,
              "QML_SINGLETON 必须不可默认构造，确保 Qt 6 调用 create() 工厂方法");

LibraryController* LibraryController::s_instance = nullptr;

LibraryController::LibraryController(QObject* parent)
    : MasonrySourceBase(parent), m_folderModel(this), m_idleCheckpointTimer(this),
      m_watchRefreshDebounce(this) {
    m_watchEventHandle.bind(this);
    connect(&m_folderModel, &FolderTreeModel::inlineCreateChanged, this,
            &LibraryController::inlineFolderCreateChanged);

    // 空闲 60s 自动执行 WAL checkpoint(TRUNCATE)（Step 1.2 / AGENTS.md）
    m_idleCheckpointTimer.setSingleShot(true);
    m_idleCheckpointTimer.setInterval(60'000);
    connect(&m_idleCheckpointTimer, &QTimer::timeout, this, &LibraryController::checkpointNow);

    // 外部目录变更防抖刷新 UI（避免短时间连续多批变更触发重排风暴）
    m_watchRefreshDebounce.setSingleShot(true);
    m_watchRefreshDebounce.setInterval(250);
    connect(&m_watchRefreshDebounce, &QTimer::timeout, this, [this]() {
        if (m_libraryOpen) {
            refreshSnapshot();
            refreshOffline();
        }
    });
}

LibraryController::~LibraryController() {
    shutdown();
}

void LibraryController::setSingletonInstance(LibraryController* instance) {
    s_instance = instance;
}

LibraryController* LibraryController::create(QQmlEngine* qmlEngine, QJSEngine* jsEngine) {
    Q_UNUSED(qmlEngine);
    Q_UNUSED(jsEngine);
    Q_ASSERT(s_instance != nullptr);
    QJSEngine::setObjectOwnership(s_instance, QJSEngine::CppOwnership);
    return s_instance;
}

void LibraryController::initialize(EngineController* engineCtrl, MediaRegistry* mediaRegistry,
                                   AppShellController* shellCtrl, const QString& customConfigDir,
                                   bool autoOpen) {
    m_engineCtrl = engineCtrl;
    m_mediaRegistry = mediaRegistry;
    m_shellCtrl = shellCtrl;
    m_stateFilePath = resolveStateFile(customConfigDir);
    loadRecentFoldersState();

    if (m_mediaRegistry != nullptr) {
        connect(m_mediaRegistry, &MediaRegistry::thumbUpgraded, this,
                &LibraryController::handleThumbUpgraded, Qt::UniqueConnection);
    }
    if (m_shellCtrl != nullptr) {
        connect(m_shellCtrl, &AppShellController::showSubfolderContentsChanged, this,
                &LibraryController::handleShowSubfolderContentsChanged, Qt::UniqueConnection);
    }

    if (!autoOpen) {
        return;
    }

    QString initialDb = qEnvironmentVariable("MIAOPIC_LIBRARY_DB");
    if (initialDb.isEmpty()) {
        initialDb = loadSavedDbPath();
    }
    if (initialDb.isEmpty()) {
        initialDb = defaultLibraryPath();
    }
    if (!initialDb.isEmpty()) {
        openLibrary(initialDb, false, false);
    }
}

void LibraryController::shutdown() {
    ++m_openSeq;
    ++m_snapshotSeq;
    m_idleCheckpointTimer.stop();
    m_watchRefreshDebounce.stop();
    m_watchEventHandle.invalidate();
    if (!m_libraryOpen && m_currentDbPath.isEmpty()) {
        return;
    }

    const QByteArray dbUtf8 = m_currentDbPath.toUtf8();
    const MiaoEngineHandle* rawHandle =
        (m_engineCtrl != nullptr && m_engineCtrl->engineHandle().isValid())
            ? m_engineCtrl->engineHandle().raw()
            : nullptr;
    (void)FfiCallResult::takeRaw(
        miaopic_library_close(rawHandle, dbUtf8.isEmpty() ? nullptr : dbUtf8.constData()));

    if (m_mediaRegistry != nullptr) {
        m_mediaRegistry->removeSourcesWithPrefix(QStringLiteral("asset/"));
        m_mediaRegistry->removeSourcesWithPrefix(QStringLiteral("folder-preview/"));
    }
    m_assets.clear();
    m_assetIndexById.clear();
    m_tags.clear();
    m_smartFolders.clear();
    m_boards.clear();
    const bool hadSubfolders = !m_currentSubfolders.isEmpty();
    m_currentSubfolders.clear();
    m_metaLoaded = false;
    m_layoutUpToDate = false;
    m_didStartupPrewarm = false;
    resetFilterState();
    m_buffer.reset();
    m_index.reset();
    m_folderModel.clear();
    m_offlineRoots.clear();
    m_watcherCount = 0;
    m_watcherSummary = QStringLiteral("未监听");
    m_libraryOpen = false;
    m_readOnly = false;
    m_currentDbPath.clear();
    emit libraryStateChanged();
    emit offlineStateChanged();
    emit watcherStateChanged();
    if (hadSubfolders) {
        emit subfoldersChanged();
    }
    emit recentFoldersChanged();
    emit snapshotChanged();
    emit layoutUpdated();
}

void LibraryController::openLibrary(const QString& dbPath, bool readOnly, bool forceTakeover) {
    if (m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid()) {
        m_lastError = QStringLiteral("引擎尚未就绪");
        emit libraryStateChanged();
        return;
    }

    const QString normalized = normalizeLocalPath(dbPath);
    if (normalized.isEmpty()) {
        return;
    }

    stopAllWatchers();
    m_idleCheckpointTimer.stop();
    const uint64_t seq = ++m_openSeq;
    m_busy = true;
    emit busyChanged();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(
        this, [this, normalized, seq](const FfiCallResult& res) {
            if (seq != m_openSeq) {
                return;
            }
            m_busy = false;
            emit busyChanged();

            if (res.code == MiaoFfiErrorCode_DbLocked) {
                m_lockConflictOpen = true;
                m_lockConflictPath = normalized;
                m_lockConflictMessage = res.message;
                m_lockConflictOwner.clear();
                const QJsonDocument doc = QJsonDocument::fromJson(res.payloadJsonUtf8);
                if (doc.isObject()) {
                    m_lockConflictOwner =
                        doc.object().value(QStringLiteral("lockOwner")).toObject().toVariantMap();
                }
                emit lockConflictChanged();
                return;
            }

            if (!res.isOk()) {
                m_lastError = res.message;
                emit libraryStateChanged();
                if (m_shellCtrl != nullptr) {
                    m_shellCtrl->showToast(QStringLiteral("打开素材库失败：") + res.message,
                                           QStringLiteral("error"));
                }
                return;
            }

            const QJsonDocument doc = QJsonDocument::fromJson(res.payloadJsonUtf8);
            const QJsonObject obj = doc.object();
            m_lockConflictOpen = false;
            m_lockConflictPath.clear();
            m_lockConflictMessage.clear();
            m_lockConflictOwner.clear();
            emit lockConflictChanged();

            m_currentDbPath = obj.value(QStringLiteral("dbPath")).toString(normalized);
            m_readOnly = obj.value(QStringLiteral("readOnly")).toBool(false);
            m_libraryOpen = true;
            m_metaLoaded = false;
            m_layoutUpToDate = false;
            m_didStartupPrewarm = false;
            m_lastError.clear();
            resetFilterState();
            m_history.clear();
            m_historyIndex = -1;
            recordNavHistory();
            saveLibraryState();
            emit filterChanged();
            emit libraryStateChanged();

            if (m_shellCtrl != nullptr) {
                const QString badge = m_readOnly ? QStringLiteral("（只读模式）") : QString();
                m_shellCtrl->showToast(
                    QStringLiteral("已打开素材库%1").arg(badge),
                    m_readOnly ? QStringLiteral("info") : QStringLiteral("ok"));
            }

            // 启动优先立刻拉取首屏快照并预热可见缩略图；外部目录根路径探测与文件监听延后 350ms 避开首屏冷启 I/O 争抢
            refreshSnapshot();
            QTimer::singleShot(350, this, [this, seq]() {
                if (seq == m_openSeq && m_libraryOpen) {
                    refreshOffline();
                }
            });
            if (!m_readOnly) {
                resetIdleCheckpointTimer();
            }
        });

    const QByteArray dbUtf8 = normalized.toUtf8();
    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_library_open_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), readOnly, forceTakeover,
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
        m_busy = false;
        m_lastError = submit.message;
        emit busyChanged();
        emit libraryStateChanged();
    }
}

void LibraryController::openLibraryDir(const QString& dirOrUrl) {
    const QString local = normalizeLocalPath(dirOrUrl);
    if (local.isEmpty()) {
        return;
    }
    const QFileInfo info(local);
    if (info.isFile() && local.endsWith(QStringLiteral(".db"), Qt::CaseInsensitive)) {
        openLibrary(local, false, false);
        return;
    }
    openLibrary(QDir(local).filePath(QStringLiteral("library.db")), false, false);
}

void LibraryController::openReadOnlyAfterConflict() {
    if (!m_lockConflictPath.isEmpty()) {
        const QString target = m_lockConflictPath;
        m_lockConflictOpen = false;
        emit lockConflictChanged();
        openLibrary(target, true, false);
    }
}

void LibraryController::forceTakeoverAfterConflict() {
    if (!m_lockConflictPath.isEmpty()) {
        const QString target = m_lockConflictPath;
        m_lockConflictOpen = false;
        emit lockConflictChanged();
        openLibrary(target, false, true);
    }
}

void LibraryController::dismissLockConflict() {
    if (m_lockConflictOpen) {
        m_lockConflictOpen = false;
        emit lockConflictChanged();
    }
}

void LibraryController::closeLibrary() {
    shutdown();
}

void LibraryController::selectSection(const QString& section, const QString& folderId) {
    const QString normSec = section.isEmpty() ? QStringLiteral("all") : section;
    const QString normFolder = (normSec == QStringLiteral("folder")) ? folderId : QString();
    const bool clearingSmart = !m_activeSmartFolderId.isEmpty();
    const bool clearingSimilar = !m_similarAssetIds.isEmpty();
    const bool clearingTrashSearch = (normSec == QStringLiteral("trash") && !m_activeSearchQuery.isEmpty());
    if (m_activeSection == normSec && m_activeFolderId == normFolder && !clearingSmart &&
        !clearingSimilar && !clearingTrashSearch) {
        return;
    }
    m_activeSection = normSec;
    m_activeFolderId = normFolder;
    m_activeSmartFolderId.clear();
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    if (normSec == QStringLiteral("trash")) {
        m_activeSearchQuery.clear();
    }
    if (normSec == QStringLiteral("folder") && !normFolder.isEmpty()) {
        recordRecentFolder(normFolder);
    }
    commitFilterChange(true);
}

void LibraryController::handleShowSubfolderContentsChanged() {
    if (m_libraryOpen && m_activeSection == QStringLiteral("folder") &&
        !m_activeFolderId.isEmpty()) {
        refreshViewOnly();
    }
}

void LibraryController::openSubfolder(const QString& folderId) {
    const QString fid = folderId.trimmed();
    if (fid.isEmpty()) {
        return;
    }
    if (!m_activeFolderId.isEmpty()) {
        m_folderModel.setExpanded(m_activeFolderId, true);
    }
    selectSection(QStringLiteral("folder"), fid);
}

void LibraryController::toggleFolderExpanded(const QString& folderId) {
    m_folderModel.toggleExpanded(folderId);
}

void LibraryController::setFolderExpanded(const QString& folderId, bool expanded) {
    if (!folderId.isEmpty()) {
        m_folderModel.setExpanded(folderId, expanded);
    }
}

void LibraryController::beginInlineCreateFolder(const QString& parentId) {
    if (!m_libraryOpen) {
        if (m_shellCtrl != nullptr) {
            m_shellCtrl->showToast(QStringLiteral("请先打开或创建一个素材库"), QStringLiteral("info"));
        }
        return;
    }
    if (m_readOnly) {
        if (m_shellCtrl != nullptr) {
            m_shellCtrl->showToast(QStringLiteral("当前素材库处于只读模式，无法新建文件夹"), QStringLiteral("info"));
        }
        return;
    }
    m_folderModel.beginInlineCreate(parentId);
}

void LibraryController::cancelInlineCreateFolder() {
    m_folderModel.cancelInlineCreate();
}

void LibraryController::refreshSnapshot() {
    requestSnapshot(true);
}

void LibraryController::refreshViewOnly() {
    requestSnapshot(!m_metaLoaded);
}

void LibraryController::requestSnapshot(bool includeMeta) {
    if (!m_libraryOpen || m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid()) {
        return;
    }

    const QJsonObject qObj = buildSnapshotQueryObject(includeMeta);
    const QByteArray dbUtf8 = m_currentDbPath.toUtf8();
    const QByteArray qUtf8 = QJsonDocument(qObj).toJson(QJsonDocument::Compact);
    const uint64_t snapSeq = ++m_snapshotSeq;
    m_snapshotTimer.restart();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest(this, [this, snapSeq](const FfiCallResult& res) {
        if (snapSeq != m_snapshotSeq) {
            return;
        }
        m_lastQueryMs = static_cast<double>(m_snapshotTimer.nsecsElapsed()) / 1'000'000.0;
        if (!res.isOk()) {
            m_lastError = res.message;
            emit libraryStateChanged();
            return;
        }
        const QJsonDocument doc = QJsonDocument::fromJson(res.payloadJsonUtf8);
        if (doc.isObject()) {
            handleSnapshotPayload(doc.object());
        }
    });

    const FfiCallResult submit = FfiCallResult::takeRaw(miaopic_library_snapshot_async(
        m_engineCtrl->engineHandle().raw(), reqId, dbUtf8.constData(), qUtf8.constData(),
        &BridgeDispatcher::onAsyncResult, &dispatcher));
    if (!submit.isOk()) {
        dispatcher.cancelRequest(reqId);
    }
}

void LibraryController::handleSnapshotPayload(const QJsonObject& obj) {
    const bool metaIncluded = obj.value(QStringLiteral("metaIncluded")).toBool(true);
    const QString prevName = m_libraryName;
    const QString prevMode = m_libraryMode;

    if (metaIncluded) {
        m_metaLoaded = true;
        const QJsonValue infoVal = obj.value(QStringLiteral("libraryInfo"));
        if (infoVal.isObject()) {
            const QJsonObject infoObj = infoVal.toObject();
            m_libraryName =
                infoObj.value(QStringLiteral("name")).toString(QStringLiteral("MiaoPic 素材库"));
            m_libraryMode =
                infoObj.value(QStringLiteral("mode")).toString(QStringLiteral("managed"));
        } else {
            const QString dirName = QFileInfo(m_currentDbPath).dir().dirName();
            m_libraryName = dirName.isEmpty() ? QStringLiteral("新建素材库") : dirName;
            m_libraryMode = QStringLiteral("managed");
        }

        const QJsonObject countsObj = obj.value(QStringLiteral("counts")).toObject();
        m_countAll = countsObj.value(QStringLiteral("all")).toInt();
        m_countOrphans = countsObj.value(QStringLiteral("orphans")).toInt();
        m_countUntagged = countsObj.value(QStringLiteral("untagged")).toInt();
        m_countTrashed = countsObj.value(QStringLiteral("trashed")).toInt();
        m_folderModel.setTreeFromJson(obj.value(QStringLiteral("folderTree")).toArray());

        const QJsonArray tagsArr = obj.value(QStringLiteral("tags")).toArray();
        QVariantList parsedTags;
        parsedTags.reserve(tagsArr.size());
        for (const QJsonValue& tv : tagsArr) {
            if (tv.isObject()) {
                parsedTags.append(tv.toObject().toVariantMap());
            }
        }
        m_tags = std::move(parsedTags);
    }

    // 解析当前文件夹的直接子文件夹卡片，并将其样例图注册到独立前缀 `folder-preview/`
    const QJsonArray subArr = obj.value(QStringLiteral("subfolders")).toArray();
    QVariantList parsedSubs;
    parsedSubs.reserve(subArr.size());
    QHash<QString, MediaSourceEntry> folderPreviewEntries;
    for (const QJsonValue& sv : subArr) {
        if (!sv.isObject()) {
            continue;
        }
        const QJsonObject sf = sv.toObject();
        QVariantList sampleList;
        const QJsonArray samplesArr = sf.value(QStringLiteral("samples")).toArray();
        sampleList.reserve(samplesArr.size());
        for (const QJsonValue& itemVal : samplesArr) {
            if (!itemVal.isObject()) {
                continue;
            }
            const QJsonObject sm = itemVal.toObject();
            const QString sid = sm.value(QStringLiteral("id")).toString();
            const QString absPath = sm.value(QStringLiteral("absPath")).toString();
            const QString fileHash = sm.value(QStringLiteral("fileHash")).toString();
            const bool isOffline = sm.value(QStringLiteral("isOffline")).toBool();
            if (!sid.isEmpty() && !absPath.isEmpty()) {
                folderPreviewEntries.insert(QStringLiteral("folder-preview/") + sid,
                                            MediaSourceEntry{absPath, isOffline, fileHash});
            }
            sampleList.append(QVariantMap{
                {QStringLiteral("id"), sid},
                {QStringLiteral("fileName"), sm.value(QStringLiteral("fileName")).toString()},
                {QStringLiteral("ext"), sm.value(QStringLiteral("ext")).toString().toUpper()},
                {QStringLiteral("isOffline"), isOffline},
                {QStringLiteral("thumbUrl"),
                 (isOffline || sid.isEmpty())
                     ? QString()
                     : QStringLiteral("image://miaopic-thumb/folder-preview/%1?rev=%2")
                           .arg(sid)
                           .arg(m_mediaRevision)},
            });
        }
        parsedSubs.append(QVariantMap{
            {QStringLiteral("id"), sf.value(QStringLiteral("id")).toString()},
            {QStringLiteral("name"), sf.value(QStringLiteral("name")).toString()},
            {QStringLiteral("color"), sf.value(QStringLiteral("color")).toString()},
            {QStringLiteral("assetCount"), sf.value(QStringLiteral("assetCount")).toInt()},
            {QStringLiteral("totalCount"), sf.value(QStringLiteral("totalCount")).toInt()},
            {QStringLiteral("childFolderCount"), sf.value(QStringLiteral("childFolderCount")).toInt()},
            {QStringLiteral("samples"), sampleList},
        });
    }
    const bool subsChanged = (parsedSubs != m_currentSubfolders);
    if (m_mediaRegistry != nullptr) {
        m_mediaRegistry->replaceSourcesWithPrefix(QStringLiteral("folder-preview/"),
                                                  folderPreviewEntries);
    }
    if (subsChanged) {
        m_currentSubfolders = std::move(parsedSubs);
    }

    applySnapshotSearchMeta(obj, metaIncluded);

    // 保留每张资产已升级的局部版本号，避免每次切文件夹/筛选无谓刷新 URL 触发二次解码
    QHash<QString, int> prevThumbRevs;
    prevThumbRevs.reserve(static_cast<qsizetype>(m_assets.size()));
    for (const AssetCardRecord& oldRec : m_assets) {
        if (oldRec.thumbRevision > m_mediaRevision) {
            prevThumbRevs.insert(oldRec.id, oldRec.thumbRevision);
        }
    }

    const QJsonArray assetsArr = obj.value(QStringLiteral("assets")).toArray();
    m_assets.clear();
    m_assetIndexById.clear();
    m_assets.reserve(static_cast<size_t>(assetsArr.size()));
    m_assetIndexById.reserve(assetsArr.size());
    for (const QJsonValue& val : assetsArr) {
        if (!val.isObject()) {
            continue;
        }
        const QJsonObject a = val.toObject();
        AssetCardRecord rec;
        rec.id = a.value(QStringLiteral("id")).toString();
        rec.fileName = a.value(QStringLiteral("fileName")).toString();
        rec.ext = a.value(QStringLiteral("ext")).toString();
        rec.fileHash = a.value(QStringLiteral("fileHash")).toString();
        rec.naturalWidth = a.value(QStringLiteral("naturalWidth")).toInt();
        rec.naturalHeight = a.value(QStringLiteral("naturalHeight")).toInt();
        rec.aspectRatio = a.value(QStringLiteral("aspectRatio")).toDouble(1.0);
        if (rec.aspectRatio <= 0.0) {
            rec.aspectRatio = 1.0;
        }
        rec.rating = a.value(QStringLiteral("rating")).toInt();
        rec.note = a.value(QStringLiteral("note")).toString();
        rec.sourceUrl = a.value(QStringLiteral("sourceUrl")).toString();
        rec.absPath = a.value(QStringLiteral("absPath")).toString();
        rec.isOffline = a.value(QStringLiteral("isOffline")).toBool();
        rec.hdrType = a.value(QStringLiteral("hdrType")).toString(QStringLiteral("none"));
        rec.thumbRevision = prevThumbRevs.value(rec.id, m_mediaRevision);
        const QJsonArray tcArr = a.value(QStringLiteral("topColors")).toArray();
        for (const QJsonValue& cv : tcArr) {
            if (cv.isString()) {
                rec.topColors.append(cv.toString());
            }
        }
        m_assetIndexById.insert(rec.id, static_cast<uint32_t>(m_assets.size()));
        m_assets.push_back(std::move(rec));
    }

    registerAssetsToMediaRegistry();
    triggerStartupThumbPrewarm();
    m_layoutUpToDate = false;
    rebuildLayoutFromAssets();
    // 仅当库名或库模式发生真实变更时才发射 libraryStateChanged，彻底斩断每次筛选/切文件夹的级联风暴
    if (m_libraryName != prevName || m_libraryMode != prevMode) {
        emit libraryStateChanged();
    }
    if (subsChanged) {
        emit subfoldersChanged();
    }
    if (metaIncluded) {
        emit recentFoldersChanged();
    }
    emit snapshotChanged();
}

void LibraryController::triggerStartupThumbPrewarm() {
    if (m_didStartupPrewarm || m_mediaRegistry == nullptr || m_assets.empty()) {
        return;
    }
    const QString cacheRoot = m_mediaRegistry->cacheRoot();
    if (cacheRoot.isEmpty()) {
        return;
    }
    m_didStartupPrewarm = true;

    QJsonArray items;
    constexpr size_t kMaxPrewarmCount = 24;
    for (const AssetCardRecord& rec : m_assets) {
        if (static_cast<size_t>(items.size()) >= kMaxPrewarmCount) {
            break;
        }
        if (rec.isOffline || rec.id.isEmpty()) {
            continue;
        }
        QJsonObject item;
        item.insert(QStringLiteral("assetId"), QStringLiteral("asset/") + rec.id);
        if (!rec.fileHash.isEmpty()) {
            item.insert(QStringLiteral("fileHash"), rec.fileHash);
        }
        items.append(item);
    }
    if (items.isEmpty()) {
        return;
    }

    QJsonObject req;
    req.insert(QStringLiteral("bucket"), static_cast<int>(m_mediaRegistry->recommendedBucket()));
    req.insert(QStringLiteral("tier"), static_cast<int>(m_mediaRegistry->thumbTier()));
    req.insert(QStringLiteral("displayTier"), static_cast<int>(m_mediaRegistry->displayTier()));
    req.insert(QStringLiteral("items"), items);

    const QByteArray cacheUtf8 = cacheRoot.toUtf8();
    const QByteArray reqUtf8 = QJsonDocument(req).toJson(QJsonDocument::Compact);
    (void)FfiCallResult::takeRaw(
        miaopic_thumb_prewarm_cached_batch(cacheUtf8.constData(), reqUtf8.constData()));
}

void LibraryController::reloadAllThumbnails() {
    ++m_mediaRevision;
    for (AssetCardRecord& rec : m_assets) {
        rec.thumbRevision = m_mediaRevision;
    }
    emit cardDataChanged();
}

}  // namespace miaopic
