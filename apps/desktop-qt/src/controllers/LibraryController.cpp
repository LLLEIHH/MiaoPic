#include "controllers/LibraryController.h"

#include <QDir>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonObject>

#include <algorithm>

#include "controllers/AppShellController.h"
#include "controllers/EngineController.h"
#include "miaopic_ffi.h"
#include "providers/MediaRegistry.h"

namespace miaopic {

LibraryController::LibraryController(QObject* parent)
    : MasonrySourceBase(parent),
      m_folderModel(this),
      m_idleCheckpointTimer(this),
      m_watchRefreshDebounce(this),
      m_watchEpoch(std::make_shared<std::atomic<uint64_t>>(0)) {
    connect(&m_folderModel, &FolderTreeModel::inlineCreateChanged, this,
            &LibraryController::inlineFolderCreateChanged);

    // 空闲 60s 自动执行 WAL checkpoint(TRUNCATE)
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

LibraryController::~LibraryController() { shutdown(); }

void LibraryController::initialize(EngineController* engineCtrl, MediaRegistry* mediaRegistry,
                                   AppShellController* shellCtrl, const QString& customConfigDir,
                                   bool autoOpen) {
    m_engineCtrl = engineCtrl;
    m_mediaRegistry = mediaRegistry;
    m_shellCtrl = shellCtrl;
    m_stateFilePath = AppPaths::resolveConfigFile(
        customConfigDir, QStringLiteral("library-state.json"),
        QStringLiteral("v3-library-state.json"));
    loadRecentFoldersState();

    if (m_mediaRegistry != nullptr) {
        connect(m_mediaRegistry, &MediaRegistry::thumbUpgraded, this,
                &LibraryController::handleThumbUpgraded, Qt::UniqueConnection);
    }
    if (m_shellCtrl != nullptr) {
        connect(m_shellCtrl, &AppShellController::showSubfolderContentsChanged, this,
                &LibraryController::handleShowSubfolderContentsChanged, Qt::UniqueConnection);
    }
    if (!autoOpen) return;

    QString initialDb = qEnvironmentVariable("MIAOPIC_LIBRARY_DB");
    if (initialDb.isEmpty()) initialDb = loadSavedDbPath();
    if (initialDb.isEmpty()) initialDb = defaultLibraryPath();
    if (!initialDb.isEmpty()) openLibrary(initialDb, false, false);
}

void LibraryController::shutdown(bool silent) {
    ++m_openSeq;
    ++m_snapshotSeq;
    ++m_locateSeq;
    m_pendingLocateAssetId.clear();
    m_idleCheckpointTimer.stop();
    m_watchRefreshDebounce.stop();
    m_watchEventHandle.invalidate();
    m_watchBoundEpoch = 0;
    if (m_watchEpoch) m_watchEpoch->store(0, std::memory_order_release);
    if (!m_libraryOpen && m_currentDbPath.isEmpty()) return;

    // 在关闭旧 DB 句柄之前通知下游控制器（如 BoardController 同步刷出脏节点至旧库、清空陈旧状态）
    emit libraryAboutToSwitch();
    ++m_libraryEpoch;

    const QByteArray dbUtf8 = m_currentDbPath.toUtf8();
    const MiaoEngineHandle* rawHandle =
        (m_engineCtrl != nullptr && m_engineCtrl->engineHandle().isValid())
            ? m_engineCtrl->engineHandle().raw()
            : nullptr;
    (void)FfiCallResult::takeRaw(
        miaopic_library_close(rawHandle, FfiAsync::cStrOrNull(dbUtf8)));

    if (m_mediaRegistry != nullptr) {
        m_mediaRegistry->removeSourcesWithPrefix(QStringLiteral("asset/"));
        m_mediaRegistry->removeSourcesWithPrefix(QStringLiteral("folder-preview/"));
    }
    m_assets.clear();
    m_assetIndexById.clear();
    ++m_dataEpoch;
    m_snapshotTruncated = false;
    m_snapshotMatchedTotal = 0;
    const bool wasLoadingMore = m_loadingMoreAssets;
    m_loadingMoreAssets = false;
    m_metaPending = false;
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
    if (silent) return;

    emit libraryStateChanged();
    emit offlineStateChanged();
    emit watcherStateChanged();
    if (hadSubfolders) emit subfoldersChanged();
    emit recentFoldersChanged();
    emit snapshotChanged();
    if (wasLoadingMore) emit loadingMoreChanged();
    emit layoutUpdated();
}

void LibraryController::openLibrary(const QString& dbPath, bool readOnly, bool forceTakeover) {
    if (m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid()) {
        m_lastError = QStringLiteral("引擎尚未就绪");
        emit libraryStateChanged();
        emit libraryOpenFailed(dbPath, false, m_lastError);
        return;
    }
    const QString normalized = AppPaths::toNativeLocalPath(dbPath);
    if (normalized.isEmpty()) return;

    // 在 Rust 切库释放旧库 .miaopic-lock 之前先停旧库监听与定时，并广播 libraryAboutToSwitch
    // 让 BoardController 等下游在旧库仍持锁时完成同步落盘
    if (m_libraryOpen || !m_currentDbPath.isEmpty()) {
        stopAllWatchers();
        m_idleCheckpointTimer.stop();
        m_pendingLocateAssetId.clear();
        ++m_locateSeq;
        emit libraryAboutToSwitch();
    }

    const uint64_t seq = ++m_openSeq;
    m_busy = true;
    emit busyChanged();

    FfiAsync::dispatchOrFail(
        m_engineCtrl->engineHandle(), m_engineCtrl->dispatcher(), this, miaopic_library_open_async,
        [this, normalized, seq](const FfiCallResult& res) {
            if (seq != m_openSeq) return;
            m_busy = false;
            emit busyChanged();

            if (res.code == MiaoFfiErrorCode_DbLocked) {
                m_lockConflictOpen = true;
                m_lockConflictPath = normalized;
                m_lockConflictMessage = res.message;
                m_lockConflictOwner = JsonUtil::parseObject(res.payloadJsonUtf8)
                                          .value(QStringLiteral("lockOwner"))
                                          .toObject()
                                          .toVariantMap();
                emit lockConflictChanged();
                emit libraryOpenFailed(normalized, true, res.message);
                return;
            }
            if (res.code == MiaoFfiErrorCode_Cancelled) {
                return;
            }
            if (!res.isOk()) {
                m_lastError = res.message;
                if (m_libraryOpen && !m_readOnly) {
                    resetIdleCheckpointTimer();
                    startIndexedWatchers();
                }
                emit libraryStateChanged();
                emit libraryOpenFailed(normalized, false, res.message);
                if (m_shellCtrl != nullptr) {
                    m_shellCtrl->showToast(QStringLiteral("打开素材库失败：") + res.message,
                                           QStringLiteral("error"));
                }
                return;
            }

            const QJsonObject obj = JsonUtil::parseObject(res.payloadJsonUtf8);
            m_lockConflictOpen = false;
            m_lockConflictPath.clear();
            m_lockConflictMessage.clear();
            m_lockConflictOwner.clear();
            emit lockConflictChanged();

            // 切库成功：清理残余监听/定位状态、按库域清空旧库媒体源映射并推进 libraryEpoch
            stopAllWatchers();
            m_idleCheckpointTimer.stop();
            m_pendingLocateAssetId.clear();
            ++m_locateSeq;
            ++m_libraryEpoch;
            if (m_watchEpoch) m_watchEpoch->store(m_libraryEpoch, std::memory_order_release);
            if (m_mediaRegistry != nullptr) {
                m_mediaRegistry->removeSourcesWithPrefix(QStringLiteral("asset/"));
                m_mediaRegistry->removeSourcesWithPrefix(QStringLiteral("folder-preview/"));
            }

            m_currentDbPath = obj.value(QStringLiteral("dbPath")).toString(normalized);
            m_readOnly = obj.value(QStringLiteral("readOnly")).toBool(false);
            m_libraryOpen = true;
            m_metaLoaded = false;
            m_metaPending = false;
            if (m_loadingMoreAssets) {
                m_loadingMoreAssets = false;
                emit loadingMoreChanged();
            }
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
                m_shellCtrl->showToast(QStringLiteral("已打开素材库%1").arg(badge),
                                       m_readOnly ? QStringLiteral("info") : QStringLiteral("ok"));
            }

            // 优先立刻拉取首屏快照；外部目录探测与监听延后 350ms 避开首屏冷启 I/O 争抢
            refreshSnapshot();
            QTimer::singleShot(350, this, [this, seq]() {
                if (seq == m_openSeq && m_libraryOpen) refreshOffline();
            });
            if (!m_readOnly) resetIdleCheckpointTimer();
        },
        [this, normalized, seq](const FfiCallResult& submit) {
            if (seq != m_openSeq) return;
            m_busy = false;
            m_lastError = submit.message;
            if (m_libraryOpen && !m_readOnly) {
                resetIdleCheckpointTimer();
                startIndexedWatchers();
            }
            emit busyChanged();
            emit libraryStateChanged();
            emit libraryOpenFailed(normalized, false, submit.message);
        },
        normalized.toUtf8().constData(), readOnly, forceTakeover);
}

void LibraryController::openLibraryDir(const QString& dirOrUrl) {
    const QString local = AppPaths::toNativeLocalPath(dirOrUrl);
    if (local.isEmpty()) return;
    const QFileInfo info(local);
    openLibrary((info.isFile() && local.endsWith(QStringLiteral(".db"), Qt::CaseInsensitive))
                    ? local
                    : QDir(local).filePath(QStringLiteral("library.db")),
                false, false);
}

void LibraryController::resolveLockConflict(bool readOnly, bool forceTakeover) {
    if (m_lockConflictPath.isEmpty()) return;
    const QString target = m_lockConflictPath;
    m_lockConflictOpen = false;
    emit lockConflictChanged();
    openLibrary(target, readOnly, forceTakeover);
}

void LibraryController::dismissLockConflict() {
    if (!m_lockConflictOpen) return;
    const QString conflictPath = m_lockConflictPath;
    m_lockConflictOpen = false;
    m_lockConflictPath.clear();
    m_lockConflictMessage.clear();
    m_lockConflictOwner.clear();
    emit lockConflictChanged();
    if (m_libraryOpen && !m_readOnly) {
        if (!m_idleCheckpointTimer.isActive()) resetIdleCheckpointTimer();
        if (m_watcherCount == 0) startIndexedWatchers();
    }
    emit libraryOpenFailed(conflictPath, false, QString());
}

void LibraryController::selectSection(const QString& section, const QString& folderId) {
    const QString normSec = section.isEmpty() ? QStringLiteral("all") : section;
    const QString normFolder = (normSec == QStringLiteral("folder")) ? folderId : QString();
    const bool clearingTrashSearch =
        (normSec == QStringLiteral("trash") && !m_nav.searchQuery.isEmpty());
    if (m_nav.section == normSec && m_nav.folderId == normFolder && m_nav.smartFolderId.isEmpty() &&
        m_similarAssetIds.isEmpty() && !clearingTrashSearch) {
        return;
    }
    m_nav.section = normSec;
    m_nav.folderId = normFolder;
    m_nav.smartFolderId.clear();
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    m_similarMode.clear();
    m_similarVisibleLimit = 0;
    if (normSec == QStringLiteral("trash")) m_nav.searchQuery.clear();
    if (normSec == QStringLiteral("folder") && !normFolder.isEmpty()) {
        recordRecentFolder(normFolder);
    }
    commitFilterChange(true);
}

void LibraryController::handleShowSubfolderContentsChanged() {
    if (m_libraryOpen && m_nav.section == QStringLiteral("folder") && !m_nav.folderId.isEmpty()) {
        refreshViewOnly();
    }
}

void LibraryController::openSubfolder(const QString& folderId) {
    const QString fid = folderId.trimmed();
    if (fid.isEmpty()) return;
    if (!m_nav.folderId.isEmpty()) m_folderModel.setExpanded(m_nav.folderId, true);
    selectSection(QStringLiteral("folder"), fid);
}

void LibraryController::beginInlineCreateFolder(const QString& parentId) {
    if (!m_libraryOpen || m_readOnly) {
        if (m_shellCtrl != nullptr) {
            m_shellCtrl->showToast(
                !m_libraryOpen ? QStringLiteral("请先打开或创建一个素材库")
                               : QStringLiteral("当前素材库处于只读模式，无法新建文件夹"),
                QStringLiteral("info"));
        }
        return;
    }
    m_folderModel.beginInlineCreate(parentId);
}

struct LibraryController::ParsedSnapshotData {
    QJsonObject rootObj;
    bool metaIncluded = true;
    QString libraryName;
    QString libraryMode;
    int countAll = 0;
    int countOrphans = 0;
    int countUntagged = 0;
    int countTrashed = 0;
    QJsonArray folderTreeArr;
    QVariantList tags;
    QVariantList subfolders;
    QVector<QPair<QString, MediaSourceEntry>> folderPreviewEntries;
    std::vector<AssetCardRecord> assets;
    QHash<QString, uint32_t> assetIndexById;
    QVector<QPair<QString, MediaSourceEntry>> assetMediaEntries;
    std::shared_ptr<LayoutBuffer> layoutBuffer;
    std::shared_ptr<LayoutIndex> layoutIndex;
    double layoutContainerWidth = 0.0;
    int layoutColumns = 0;
    QString layoutViewMode;
    double layoutFooterHeight = 0.0;
};

QHash<QString, int> LibraryController::collectPrevThumbRevs() const {
    QHash<QString, int> prev;
    prev.reserve(static_cast<qsizetype>(m_assets.size()));
    for (const AssetCardRecord& oldRec : m_assets) {
        if (oldRec.thumbRevision > m_mediaRevision) prev.insert(oldRec.id, oldRec.thumbRevision);
    }
    return prev;
}

bool LibraryController::computeLayoutPair(double containerWidth, int columns,
                                          const QString& viewMode, double footerHeight,
                                          size_t itemCount, const std::vector<double>& ratios,
                                          std::shared_ptr<LayoutBuffer>* outBuf,
                                          std::shared_ptr<LayoutIndex>* outIdx, QString* outErr) {
    const MiaoFfiLayoutConfig cfg{
        containerWidth,
        static_cast<uint32_t>(columns),
        (columns >= 7) ? 10.0 : 14.0,
        footerHeight,
        0.0,
    };
    std::shared_ptr<LayoutBuffer> buf;
    if (viewMode == QStringLiteral("grid")) {
        buf = LayoutBuffer::computeGrid(cfg, static_cast<uint32_t>(itemCount), outErr);
    } else {
        buf = (viewMode == QStringLiteral("adaptive"))
                  ? LayoutBuffer::computeAdaptive(cfg, ratios, outErr)
                  : LayoutBuffer::compute(cfg, ratios, outErr);
    }
    if (!buf) return false;
    auto idx = std::make_shared<LayoutIndex>();
    idx->build(buf->cards());
    *outBuf = std::move(buf);
    *outIdx = std::move(idx);
    return true;
}

std::shared_ptr<LibraryController::ParsedSnapshotData> LibraryController::parseSnapshotInWorker(
    const QByteArray& payloadUtf8, const QString& currentDbPath, int mediaRevision,
    const QHash<QString, int>& prevThumbRevs, double containerWidth, int columns,
    const QString& viewMode, double footerHeight) {
    const QJsonDocument doc = QJsonDocument::fromJson(payloadUtf8);
    if (!doc.isObject()) return nullptr;
    const QJsonObject obj = doc.object();
    auto out = std::make_shared<ParsedSnapshotData>();
    out->rootObj = obj;
    out->metaIncluded = obj.value(QStringLiteral("metaIncluded")).toBool(true);

    if (out->metaIncluded) {
        if (const QJsonValue infoVal = obj.value(QStringLiteral("libraryInfo"));
            infoVal.isObject()) {
            const QJsonObject infoObj = infoVal.toObject();
            out->libraryName =
                infoObj.value(QStringLiteral("name")).toString(QStringLiteral("MiaoPic 素材库"));
            out->libraryMode =
                infoObj.value(QStringLiteral("mode")).toString(QStringLiteral("managed"));
        } else {
            const QString dirName = QFileInfo(currentDbPath).dir().dirName();
            out->libraryName = dirName.isEmpty() ? QStringLiteral("新建素材库") : dirName;
            out->libraryMode = QStringLiteral("managed");
        }
        const QJsonObject countsObj = obj.value(QStringLiteral("counts")).toObject();
        out->countAll = countsObj.value(QStringLiteral("all")).toInt();
        out->countOrphans = countsObj.value(QStringLiteral("orphans")).toInt();
        out->countUntagged = countsObj.value(QStringLiteral("untagged")).toInt();
        out->countTrashed = countsObj.value(QStringLiteral("trashed")).toInt();
        out->folderTreeArr = obj.value(QStringLiteral("folderTree")).toArray();
        out->tags = JsonUtil::toVariantMapList(obj.value(QStringLiteral("tags")).toArray());
    }

    const QJsonArray subArr = obj.value(QStringLiteral("subfolders")).toArray();
    out->subfolders.reserve(subArr.size());
    for (const QJsonValue& sv : subArr) {
        if (!sv.isObject()) continue;
        const QJsonObject sf = sv.toObject();
        QVariantList sampleList;
        const QJsonArray samplesArr = sf.value(QStringLiteral("samples")).toArray();
        sampleList.reserve(samplesArr.size());
        for (const QJsonValue& itemVal : samplesArr) {
            if (!itemVal.isObject()) continue;
            const QJsonObject sm = itemVal.toObject();
            const QString sid = sm.value(QStringLiteral("id")).toString();
            const QString absPath = sm.value(QStringLiteral("absPath")).toString();
            const QString fileHash = sm.value(QStringLiteral("fileHash")).toString();
            const bool isOffline = sm.value(QStringLiteral("isOffline")).toBool();
            if (!sid.isEmpty() && !absPath.isEmpty()) {
                out->folderPreviewEntries.append(
                    {QStringLiteral("folder-preview/") + sid,
                     MediaSourceEntry{absPath, isOffline, fileHash}});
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
                           .arg(mediaRevision)},
            });
        }
        out->subfolders.append(QVariantMap{
            {QStringLiteral("id"), sf.value(QStringLiteral("id")).toString()},
            {QStringLiteral("name"), sf.value(QStringLiteral("name")).toString()},
            {QStringLiteral("color"), sf.value(QStringLiteral("color")).toString()},
            {QStringLiteral("assetCount"), sf.value(QStringLiteral("assetCount")).toInt()},
            {QStringLiteral("totalCount"), sf.value(QStringLiteral("totalCount")).toInt()},
            {QStringLiteral("childFolderCount"),
             sf.value(QStringLiteral("childFolderCount")).toInt()},
            {QStringLiteral("samples"), sampleList},
        });
    }

    const QJsonArray assetsArr = obj.value(QStringLiteral("assets")).toArray();
    out->assets.reserve(static_cast<size_t>(assetsArr.size()));
    out->assetIndexById.reserve(assetsArr.size());
    out->assetMediaEntries.reserve(assetsArr.size());
    std::vector<double> ratios;
    if (viewMode != QStringLiteral("grid")) ratios.reserve(static_cast<size_t>(assetsArr.size()));
    for (const QJsonValue& val : assetsArr) {
        if (!val.isObject()) continue;
        const QJsonObject a = val.toObject();
        auto s = [&a](const char* k) { return a.value(QLatin1String(k)).toString(); };
        auto iv = [&a](const char* k) { return a.value(QLatin1String(k)).toInt(); };
        AssetCardRecord rec;
        rec.id = s("id");
        rec.fileName = s("fileName");
        rec.ext = s("ext");
        rec.fileHash = s("fileHash");
        rec.naturalWidth = iv("naturalWidth");
        rec.naturalHeight = iv("naturalHeight");
        rec.aspectRatio = a.value(QStringLiteral("aspectRatio")).toDouble(1.0);
        if (rec.aspectRatio <= 0.0) rec.aspectRatio = 1.0;
        rec.rating = iv("rating");
        rec.note = s("note");
        rec.sourceUrl = s("sourceUrl");
        rec.absPath = s("absPath");
        rec.isOffline = a.value(QStringLiteral("isOffline")).toBool();
        rec.hdrType = a.value(QStringLiteral("hdrType")).toString(QStringLiteral("none"));
        rec.colorMode = a.value(QStringLiteral("colorMode")).toString(QStringLiteral("RGB"));
        rec.bitDepth = a.value(QStringLiteral("bitDepth")).toInt(8);
        rec.iccProfile = a.value(QStringLiteral("iccProfile")).toString();
        const bool isHdrCard = !rec.hdrType.isEmpty() && rec.hdrType != QStringLiteral("none");
        if (!isHdrCard) {
            const QString cmUpper = rec.colorMode.toUpper();
            const QString iccLow = rec.iccProfile.toLower();
            QString spaceTag;
            if (cmUpper == QStringLiteral("CMYK")) {
                spaceTag = QStringLiteral("CMYK");
            } else if (iccLow.contains(QStringLiteral("p3"))) {
                spaceTag = QStringLiteral("P3");
            } else if (iccLow.contains(QStringLiteral("adobe"))) {
                spaceTag = QStringLiteral("Adobe RGB");
            } else if (iccLow.contains(QStringLiteral("2020"))) {
                spaceTag = QStringLiteral("BT.2020");
            } else if (iccLow.contains(QStringLiteral("prophoto"))) {
                spaceTag = QStringLiteral("ProPhoto");
            }
            if (!spaceTag.isEmpty() && rec.bitDepth >= 16) {
                rec.colorBadge = spaceTag + QStringLiteral(" · 16b");
            } else if (!spaceTag.isEmpty()) {
                rec.colorBadge = spaceTag;
            } else if (rec.bitDepth >= 16) {
                rec.colorBadge = QStringLiteral("16-bit");
            }
        }
        rec.thumbRevision = prevThumbRevs.value(rec.id, mediaRevision);
        rec.topColors = JsonUtil::toStringList(a.value(QStringLiteral("topColors")).toArray());
        rec.stackId = s("stackId");
        rec.stackCount = iv("stackCount");
        rec.provenanceType = s("provenanceType");
        if (viewMode != QStringLiteral("grid")) ratios.push_back(rec.aspectRatio);
        out->assetMediaEntries.append(
            {QStringLiteral("asset/") + rec.id,
             MediaSourceEntry{rec.absPath, rec.isOffline, rec.fileHash}});
        out->assetIndexById.insert(rec.id, static_cast<uint32_t>(out->assets.size()));
        out->assets.push_back(std::move(rec));
    }

    // 预计算布局缓冲与 O(log N + k) 线段树索引
    out->layoutContainerWidth = containerWidth;
    out->layoutColumns = columns;
    out->layoutViewMode = viewMode;
    out->layoutFooterHeight = footerHeight;
    if (!out->assets.empty() && containerWidth > 0.0) {
        computeLayoutPair(containerWidth, columns, viewMode, footerHeight, out->assets.size(),
                          ratios, &out->layoutBuffer, &out->layoutIndex, nullptr);
    }
    return out;
}

void LibraryController::requestSnapshot(bool includeMeta) {
    if (!m_libraryOpen || m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid()) {
        return;
    }
    // 粘性保留未完成的元数据刷新诉求，防止并发的纯视图请求覆盖掉先前的 includeMeta=true
    if (includeMeta) m_metaPending = true;
    const bool effectiveIncludeMeta = includeMeta || m_metaPending;
    const QJsonObject qObj = buildSnapshotQueryObject(effectiveIncludeMeta);
    const uint64_t snapSeq = ++m_snapshotSeq;
    const uint64_t expectedEpoch = m_libraryEpoch;
    if (m_loadingMoreAssets) {
        m_loadingMoreAssets = false;
        emit loadingMoreChanged();
    }

    FfiAsync::dispatch(
        m_engineCtrl->engineHandle(), m_engineCtrl->dispatcher(), this,
        miaopic_library_snapshot_async,
        [this, snapSeq, expectedEpoch](const FfiCallResult& res) {
            if (snapSeq != m_snapshotSeq || expectedEpoch != m_libraryEpoch || !m_libraryOpen) {
                return;
            }
            if (res.code == MiaoFfiErrorCode_Cancelled) {
                return;
            }
            if (!res.isOk()) {
                m_lastError = res.message;
                emit libraryStateChanged();
                return;
            }

            // 中小快照（< 32KB）直接同步解析；大快照移至后台线程池解析 JSON + 构建布局线段树，避免 50k+ 图掉帧
            constexpr qsizetype kAsyncParseThresholdBytes = 32 * 1024;
            if (res.payloadJsonUtf8.size() < kAsyncParseThresholdBytes) {
                if (auto parsed = parseSnapshotInWorker(
                        res.payloadJsonUtf8, m_currentDbPath, m_mediaRevision,
                        collectPrevThumbRevs(), m_lastContainerWidth, m_lastColumns, m_lastViewMode,
                        m_lastFooterHeight)) {
                    applyParsedSnapshot(std::move(parsed));
                }
                return;
            }

            UiAsync::runOnPool(
                nullptr, this,
                [payloadCopy = res.payloadJsonUtf8, dbPathCopy = m_currentDbPath,
                 mediaRevCopy = m_mediaRevision, prevThumbRevs = collectPrevThumbRevs(),
                 widthCopy = m_lastContainerWidth, colsCopy = m_lastColumns,
                 viewModeCopy = m_lastViewMode, footerCopy = m_lastFooterHeight]() {
                    return parseSnapshotInWorker(payloadCopy, dbPathCopy, mediaRevCopy,
                                                 prevThumbRevs, widthCopy, colsCopy, viewModeCopy,
                                                 footerCopy);
                },
                [this, snapSeq, expectedEpoch](std::shared_ptr<ParsedSnapshotData> parsed) {
                    if (snapSeq != m_snapshotSeq || expectedEpoch != m_libraryEpoch ||
                        !m_libraryOpen) {
                        return;
                    }
                    if (parsed) applyParsedSnapshot(std::move(parsed));
                });
        },
        m_currentDbPath.toUtf8().constData(), JsonUtil::toCompact(qObj).constData());
}

void LibraryController::loadMoreAssets() {
    if (!m_libraryOpen || !m_snapshotTruncated || m_loadingMoreAssets ||
        m_engineCtrl == nullptr || !m_engineCtrl->engineHandle().isValid()) {
        return;
    }
    const uint64_t expectedSnapSeq = m_snapshotSeq;
    const uint64_t expectedEpoch = m_libraryEpoch;

    if (!m_similarAssetIds.isEmpty()) {
        const qsizetype start = m_similarVisibleLimit;
        if (start >= m_similarAssetIds.size()) {
            m_snapshotTruncated = false;
            emit snapshotChanged();
            return;
        }
        const QStringList nextSlice = m_similarAssetIds.mid(start, kSimilarLoadMoreStep);
        const qsizetype nextLimit =
            std::min<qsizetype>(m_similarAssetIds.size(), start + nextSlice.size());
        QJsonObject qObj{
            {QStringLiteral("includeMeta"), false},
            {QStringLiteral("assetIds"), QJsonArray::fromStringList(nextSlice)},
        };
        m_loadingMoreAssets = true;
        emit loadingMoreChanged();

        FfiAsync::dispatchOrFail(
            m_engineCtrl->engineHandle(), m_engineCtrl->dispatcher(), this,
            miaopic_library_snapshot_async,
            [this, expectedSnapSeq, expectedEpoch, nextLimit](const FfiCallResult& res) {
                if (expectedSnapSeq != m_snapshotSeq || expectedEpoch != m_libraryEpoch ||
                    !m_libraryOpen || m_similarAssetIds.isEmpty()) {
                    return;
                }
                if (res.code == MiaoFfiErrorCode_Cancelled || !res.isOk()) {
                    m_loadingMoreAssets = false;
                    emit loadingMoreChanged();
                    if (res.code != MiaoFfiErrorCode_Cancelled) {
                        m_lastError = res.message;
                        emit libraryStateChanged();
                    }
                    return;
                }
                UiAsync::runOnPool(
                    nullptr, this,
                    [payloadCopy = res.payloadJsonUtf8, dbPathCopy = m_currentDbPath,
                     mediaRevCopy = m_mediaRevision, prevThumbRevs = collectPrevThumbRevs()]() {
                        return parseSnapshotInWorker(payloadCopy, dbPathCopy, mediaRevCopy,
                                                     prevThumbRevs, 0.0, 1,
                                                     QStringLiteral("masonry"), 0.0);
                    },
                    [this, expectedSnapSeq, expectedEpoch,
                     nextLimit](std::shared_ptr<ParsedSnapshotData> parsed) {
                        if (expectedSnapSeq != m_snapshotSeq || expectedEpoch != m_libraryEpoch ||
                            !m_libraryOpen || m_similarAssetIds.isEmpty()) {
                            return;
                        }
                        m_loadingMoreAssets = false;
                        m_similarVisibleLimit = nextLimit;
                        emit loadingMoreChanged();
                        if (parsed) applyAppendedPage(std::move(parsed));
                    });
            },
            [this, expectedSnapSeq, expectedEpoch](const FfiCallResult& submit) {
                if (expectedSnapSeq != m_snapshotSeq || expectedEpoch != m_libraryEpoch) return;
                m_loadingMoreAssets = false;
                m_lastError = submit.message;
                emit loadingMoreChanged();
                emit libraryStateChanged();
            },
            m_currentDbPath.toUtf8().constData(), JsonUtil::toCompact(qObj).constData());
        return;
    }

    m_loadingMoreAssets = true;
    emit loadingMoreChanged();

    QJsonObject qObj = buildSnapshotQueryObject(false);
    qObj.insert(QStringLiteral("offset"), static_cast<qint64>(m_assets.size()));
    qObj.insert(QStringLiteral("limit"), 10000);

    FfiAsync::dispatchOrFail(
        m_engineCtrl->engineHandle(), m_engineCtrl->dispatcher(), this,
        miaopic_library_snapshot_async,
        [this, expectedSnapSeq, expectedEpoch](const FfiCallResult& res) {
            if (expectedSnapSeq != m_snapshotSeq || expectedEpoch != m_libraryEpoch ||
                !m_libraryOpen) {
                return;
            }
            if (res.code == MiaoFfiErrorCode_Cancelled || !res.isOk()) {
                m_loadingMoreAssets = false;
                emit loadingMoreChanged();
                if (res.code != MiaoFfiErrorCode_Cancelled) {
                    m_lastError = res.message;
                    emit libraryStateChanged();
                }
                return;
            }
            UiAsync::runOnPool(
                nullptr, this,
                [payloadCopy = res.payloadJsonUtf8, dbPathCopy = m_currentDbPath,
                 mediaRevCopy = m_mediaRevision, prevThumbRevs = collectPrevThumbRevs()]() {
                    return parseSnapshotInWorker(payloadCopy, dbPathCopy, mediaRevCopy,
                                                 prevThumbRevs, 0.0, 1, QStringLiteral("masonry"),
                                                 0.0);
                },
                [this, expectedSnapSeq, expectedEpoch](std::shared_ptr<ParsedSnapshotData> parsed) {
                    if (expectedSnapSeq != m_snapshotSeq || expectedEpoch != m_libraryEpoch ||
                        !m_libraryOpen) {
                        return;
                    }
                    m_loadingMoreAssets = false;
                    emit loadingMoreChanged();
                    if (parsed) applyAppendedPage(std::move(parsed));
                });
        },
        [this, expectedSnapSeq, expectedEpoch](const FfiCallResult& submit) {
            if (expectedSnapSeq != m_snapshotSeq || expectedEpoch != m_libraryEpoch) return;
            m_loadingMoreAssets = false;
            m_lastError = submit.message;
            emit loadingMoreChanged();
            emit libraryStateChanged();
        },
        m_currentDbPath.toUtf8().constData(), JsonUtil::toCompact(qObj).constData());
}

void LibraryController::applyAppendedPage(std::shared_ptr<ParsedSnapshotData> parsed) {
    if (!parsed) return;
    size_t appended = 0;
    QVector<QPair<QString, MediaSourceEntry>> newEntries;
    newEntries.reserve(static_cast<qsizetype>(parsed->assets.size()));
    m_assets.reserve(m_assets.size() + parsed->assets.size());
    for (size_t i = 0; i < parsed->assets.size(); ++i) {
        AssetCardRecord& rec = parsed->assets[i];
        if (m_assetIndexById.contains(rec.id)) continue;
        const auto newIdx = static_cast<uint32_t>(m_assets.size());
        m_assetIndexById.insert(rec.id, newIdx);
        if (i < static_cast<size_t>(parsed->assetMediaEntries.size())) {
            newEntries.append(parsed->assetMediaEntries[static_cast<qsizetype>(i)]);
        }
        m_assets.push_back(std::move(rec));
        ++appended;
    }

    if (!m_similarAssetIds.isEmpty()) {
        m_snapshotMatchedTotal = static_cast<int>(m_similarAssetIds.size());
        m_snapshotTruncated = (m_similarVisibleLimit < m_similarAssetIds.size());
    } else {
        const int reportedTotal = parsed->rootObj.value(QStringLiteral("matchedTotal"))
                                      .toInt(static_cast<int>(m_assets.size()));
        m_snapshotMatchedTotal = std::max(reportedTotal, static_cast<int>(m_assets.size()));
        const bool serverTruncated = parsed->rootObj.value(QStringLiteral("truncated")).toBool(false);
        // 若服务端无新增有效项，强制停止继续翻页以防死循环
        m_snapshotTruncated = serverTruncated && appended > 0;
    }

    if (appended > 0) {
        ++m_dataEpoch;
        if (m_mediaRegistry != nullptr && !newEntries.isEmpty()) {
            m_mediaRegistry->upsertSources(newEntries);
        }
        m_layoutUpToDate = false;
        rebuildLayoutFromAssets();
    }
    emit snapshotChanged();

    if (!m_pendingLocateAssetId.isEmpty()) {
        const QString targetId = std::exchange(m_pendingLocateAssetId, QString());
        const auto it = m_assetIndexById.constFind(targetId);
        if (it != m_assetIndexById.constEnd() && it.value() < m_assets.size()) {
            emit assetLocateReady(static_cast<int>(it.value()), targetId);
        } else if (m_snapshotTruncated && m_assets.size() < 200000) {
            m_pendingLocateAssetId = targetId;
            loadMoreAssets();
        }
    }
}

void LibraryController::applyParsedSnapshot(std::shared_ptr<ParsedSnapshotData> parsed) {
    if (!parsed) return;
    const bool metaIncluded = parsed->metaIncluded;
    const QString prevName = m_libraryName;
    const QString prevMode = m_libraryMode;

    if (metaIncluded) {
        m_metaLoaded = true;
        m_metaPending = false;
        m_libraryName = std::move(parsed->libraryName);
        m_libraryMode = std::move(parsed->libraryMode);
        m_countAll = parsed->countAll;
        m_countOrphans = parsed->countOrphans;
        m_countUntagged = parsed->countUntagged;
        m_countTrashed = parsed->countTrashed;
        m_folderModel.setTreeFromJson(parsed->folderTreeArr);
        m_tags = std::move(parsed->tags);
    }

    const bool subsChanged = (parsed->subfolders != m_currentSubfolders);
    if (m_mediaRegistry != nullptr) {
        m_mediaRegistry->upsertSources(parsed->folderPreviewEntries);
    }
    if (subsChanged) m_currentSubfolders = std::move(parsed->subfolders);

    applySnapshotSearchMeta(parsed->rootObj, metaIncluded);

    m_assets = std::move(parsed->assets);
    m_assetIndexById = std::move(parsed->assetIndexById);
    ++m_dataEpoch;
    if (!m_similarAssetIds.isEmpty()) {
        m_snapshotMatchedTotal = static_cast<int>(m_similarAssetIds.size());
        m_snapshotTruncated = (m_similarVisibleLimit < m_similarAssetIds.size());
    } else {
        m_snapshotTruncated = parsed->rootObj.value(QStringLiteral("truncated")).toBool(false);
        m_snapshotMatchedTotal =
            parsed->rootObj.value(QStringLiteral("matchedTotal")).toInt(static_cast<int>(m_assets.size()));
    }
    if (m_mediaRegistry != nullptr) {
        m_mediaRegistry->upsertSources(parsed->assetMediaEntries);
    }
    triggerStartupThumbPrewarm();

    const bool layoutMatches = qFuzzyCompare(parsed->layoutContainerWidth, m_lastContainerWidth) &&
                               parsed->layoutColumns == m_lastColumns &&
                               parsed->layoutViewMode == m_lastViewMode &&
                               qFuzzyCompare(parsed->layoutFooterHeight, m_lastFooterHeight);
    if (m_assets.empty()) {
        m_buffer.reset();
        m_index.reset();
        m_layoutUpToDate = true;
        emit layoutUpdated();
    } else if (layoutMatches && parsed->layoutBuffer && parsed->layoutIndex) {
        m_buffer = std::move(parsed->layoutBuffer);
        m_index = std::move(parsed->layoutIndex);
        m_layoutUpToDate = true;
        emit layoutUpdated();
    } else {
        m_layoutUpToDate = false;
        rebuildLayoutFromAssets();
    }

    if (m_libraryName != prevName || m_libraryMode != prevMode) emit libraryStateChanged();
    if (subsChanged) emit subfoldersChanged();
    if (metaIncluded) emit recentFoldersChanged();
    emit snapshotChanged();

    if (!m_pendingLocateAssetId.isEmpty()) {
        const QString targetId = std::exchange(m_pendingLocateAssetId, QString());
        const auto it = m_assetIndexById.constFind(targetId);
        if (it != m_assetIndexById.constEnd() && it.value() < m_assets.size()) {
            emit assetLocateReady(static_cast<int>(it.value()), targetId);
        } else if (m_snapshotTruncated && m_assets.size() < 200000) {
            m_pendingLocateAssetId = targetId;
            loadMoreAssets();
        } else if (m_nav.section != QStringLiteral("all")) {
            m_pendingLocateAssetId = targetId;
            resetAllFilters();
        }
    }
}

void LibraryController::triggerStartupThumbPrewarm() {
    if (m_didStartupPrewarm || m_mediaRegistry == nullptr || m_assets.empty()) return;
    const QString cacheRoot = m_mediaRegistry->cacheRoot();
    if (cacheRoot.isEmpty()) return;
    m_didStartupPrewarm = true;

    QJsonArray items;
    for (const AssetCardRecord& rec : m_assets) {
        if (items.size() >= 24) break;
        if (rec.isOffline || rec.id.isEmpty()) continue;
        QJsonObject item{{QStringLiteral("assetId"), QStringLiteral("asset/") + rec.id}};
        if (!rec.fileHash.isEmpty()) item.insert(QStringLiteral("fileHash"), rec.fileHash);
        items.append(item);
    }
    if (items.isEmpty()) return;

    const QJsonObject req{
        {QStringLiteral("bucket"), static_cast<int>(m_mediaRegistry->recommendedBucket())},
        {QStringLiteral("tier"), static_cast<int>(m_mediaRegistry->thumbTier())},
        {QStringLiteral("displayTier"), static_cast<int>(m_mediaRegistry->displayTier())},
        {QStringLiteral("items"), items},
    };
    (void)FfiCallResult::takeRaw(miaopic_thumb_prewarm_cached_batch(
        cacheRoot.toUtf8().constData(), JsonUtil::toCompact(req).constData()));
}

void LibraryController::reloadAllThumbnails() {
    ++m_mediaRevision;
    ++m_dataEpoch;
    for (AssetCardRecord& rec : m_assets) rec.thumbRevision = m_mediaRevision;
    emit cardDataChanged();
}

}  // namespace miaopic
