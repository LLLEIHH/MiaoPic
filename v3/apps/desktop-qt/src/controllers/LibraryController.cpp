#include "controllers/LibraryController.h"

#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJSEngine>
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
    }
    m_assets.clear();
    m_tags.clear();
    m_smartFolders.clear();
    m_boards.clear();
    resetFilterState();
    m_buffer.reset();
    m_index.reset();
    m_folderModel.clear();
    m_offlineRoots.clear();
    m_watcherCount = 0;
    m_watcherSummary = QStringLiteral("未监听");
    m_libraryOpen = false;
    m_readOnly = false;
    emit libraryStateChanged();
    emit offlineStateChanged();
    emit watcherStateChanged();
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
        [this, normalized, seq](const FfiCallResult& res) {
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
                const QJsonDocument doc = QJsonDocument::fromJson(res.payloadJson.toUtf8());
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

            const QJsonDocument doc = QJsonDocument::fromJson(res.payloadJson.toUtf8());
            const QJsonObject obj = doc.object();
            m_lockConflictOpen = false;
            m_lockConflictPath.clear();
            m_lockConflictMessage.clear();
            m_lockConflictOwner.clear();
            emit lockConflictChanged();

            m_currentDbPath = obj.value(QStringLiteral("dbPath")).toString(normalized);
            m_readOnly = obj.value(QStringLiteral("readOnly")).toBool(false);
            m_libraryOpen = true;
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

            refreshOffline();
            refreshSnapshot();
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
    recordNavHistory();
    emit filterChanged();
    refreshSnapshot();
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
    if (!m_libraryOpen || m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid()) {
        return;
    }

    const QJsonObject qObj = buildSnapshotQueryObject();
    const QByteArray dbUtf8 = m_currentDbPath.toUtf8();
    const QByteArray qUtf8 = QJsonDocument(qObj).toJson(QJsonDocument::Compact);
    const uint64_t snapSeq = ++m_snapshotSeq;
    m_snapshotTimer.restart();

    auto& dispatcher = m_engineCtrl->dispatcher();
    const uint64_t reqId = dispatcher.registerRequest([this, snapSeq](const FfiCallResult& res) {
        if (snapSeq != m_snapshotSeq) {
            return;
        }
        m_lastQueryMs = static_cast<double>(m_snapshotTimer.nsecsElapsed()) / 1'000'000.0;
        if (!res.isOk()) {
            m_lastError = res.message;
            emit libraryStateChanged();
            return;
        }
        const QJsonDocument doc = QJsonDocument::fromJson(res.payloadJson.toUtf8());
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
    const QJsonValue infoVal = obj.value(QStringLiteral("libraryInfo"));
    if (infoVal.isObject()) {
        const QJsonObject infoObj = infoVal.toObject();
        m_libraryName = infoObj.value(QStringLiteral("name")).toString(QStringLiteral("MiaoPic 素材库"));
        m_libraryMode = infoObj.value(QStringLiteral("mode")).toString(QStringLiteral("managed"));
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
    applySnapshotSearchMeta(obj);

    const QJsonArray assetsArr = obj.value(QStringLiteral("assets")).toArray();
    m_assets.clear();
    m_assets.reserve(static_cast<size_t>(assetsArr.size()));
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
        const QJsonArray tcArr = a.value(QStringLiteral("topColors")).toArray();
        for (const QJsonValue& cv : tcArr) {
            if (cv.isString()) {
                rec.topColors.append(cv.toString());
            }
        }
        m_assets.push_back(std::move(rec));
    }

    ++m_mediaRevision;
    registerAssetsToMediaRegistry();
    rebuildLayoutFromAssets();
    emit libraryStateChanged();
    emit snapshotChanged();
}

}  // namespace miaopic
