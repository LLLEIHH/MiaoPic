#pragma once

#include <QHash>
#include <QJsonArray>
#include <QJsonObject>
#include <QQmlEngine>
#include <QSet>
#include <QString>
#include <QTimer>
#include <QUrl>
#include <QVariantList>
#include <QVariantMap>

#include <atomic>
#include <memory>
#include <vector>

#include "bridge/SafeCallbackRegistry.h"
#include "controllers/ControllerCommon.h"
#include "layout/MasonrySourceBase.h"
#include "models/FolderTreeModel.h"

namespace miaopic {

class AppShellController;
class EngineController;
class MediaRegistry;

/// 单条素材卡片内存缓存（镜像 Rust `db::query::AssetCard`）。
struct AssetCardRecord {
    QString id;
    QString fileName;
    QString ext;
    QString fileHash;
    int naturalWidth = 0;
    int naturalHeight = 0;
    double aspectRatio = 1.0;
    int rating = 0;
    QString note;
    QString sourceUrl;
    QString absPath;
    bool isOffline = false;
    QString hdrType = QStringLiteral("none");
    QString mediaKind = QStringLiteral("image");
    qint64 durationMs = 0;
    QString colorMode = QStringLiteral("RGB");
    int bitDepth = 8;
    QString iccProfile;
    QString colorBadge;
    QStringList topColors;
    int thumbRevision = 1;
    QString stackId;
    int stackCount = 0;
    QString stackTitle;
    QString provenanceType;
};

struct NavHistoryEntry {
    QString section = QStringLiteral("all");
    QString folderId;
    QString smartFolderId;
    QString searchQuery;
    QStringList tagIds;
    QString tagMatchMode = QStringLiteral("or");
    int minRating = 0;
    QStringList filterExtensions;
    QString filterOrientation;
    int filterMinWidth = 0;
    bool filterOnlyHdr = false;
    QString filterColorMode;
    QString sortField = QStringLiteral("importedAt");
    QString sortOrder = QStringLiteral("desc");

    bool operator==(const NavHistoryEntry& o) const = default;
};

/// Step 1.2 素材库生命周期、文件夹树、离线卷保护与多槽目录监听控制器（QML 单例）。
class LibraryController : public MasonrySourceBase {
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(bool libraryOpen READ libraryOpen NOTIFY libraryStateChanged)
    Q_PROPERTY(bool readOnly READ readOnly NOTIFY libraryStateChanged)
    Q_PROPERTY(bool busy READ busy NOTIFY busyChanged)
    Q_PROPERTY(QString currentDbPath READ currentDbPath NOTIFY libraryStateChanged)
    Q_PROPERTY(QString libraryName READ libraryName NOTIFY libraryStateChanged)
    Q_PROPERTY(QString libraryMode READ libraryMode NOTIFY libraryStateChanged)
    Q_PROPERTY(QString libraryKind READ libraryKind NOTIFY libraryStateChanged)
    Q_PROPERTY(QString activeSection READ activeSection NOTIFY filterChanged)
    Q_PROPERTY(QString activeFolderId READ activeFolderId NOTIFY filterChanged)
    Q_PROPERTY(QString activeSmartFolderId READ activeSmartFolderId NOTIFY filterChanged)
    Q_PROPERTY(QString activeSearchQuery READ activeSearchQuery NOTIFY filterChanged)
    Q_PROPERTY(bool searchActive READ searchActive NOTIFY filterChanged)
    Q_PROPERTY(bool similarActive READ similarActive NOTIFY filterChanged)
    Q_PROPERTY(QString similarLabel READ similarLabel NOTIFY filterChanged)
    Q_PROPERTY(QString similarMode READ similarMode NOTIFY filterChanged)
    Q_PROPERTY(int similarRemainingCount READ similarRemainingCount NOTIFY snapshotChanged)
    Q_PROPERTY(int countAll READ countAll NOTIFY snapshotChanged)
    Q_PROPERTY(int countOrphans READ countOrphans NOTIFY snapshotChanged)
    Q_PROPERTY(bool snapshotTruncated READ snapshotTruncated NOTIFY snapshotChanged)
    Q_PROPERTY(int snapshotMatchedTotal READ snapshotMatchedTotal NOTIFY snapshotChanged)
    Q_PROPERTY(bool hasMoreAssets READ hasMoreAssets NOTIFY snapshotChanged)
    Q_PROPERTY(bool loadingMoreAssets READ loadingMoreAssets NOTIFY loadingMoreChanged)
    Q_PROPERTY(int countUntagged READ countUntagged NOTIFY snapshotChanged)
    Q_PROPERTY(int countTrashed READ countTrashed NOTIFY snapshotChanged)
    Q_PROPERTY(int currentAssetCount READ currentAssetCount NOTIFY snapshotChanged)
    Q_PROPERTY(int currentSubfolderCount READ currentSubfolderCount NOTIFY subfoldersChanged)
    Q_PROPERTY(QVariantList currentSubfolders READ currentSubfolders NOTIFY subfoldersChanged)
    Q_PROPERTY(int displayThumbEdge READ displayThumbEdge WRITE setDisplayThumbEdge NOTIFY displayThumbEdgeChanged)
    Q_PROPERTY(int totalFolderCount READ totalFolderCount NOTIFY snapshotChanged)
    Q_PROPERTY(QObject* folderModel READ folderModel CONSTANT)
    Q_PROPERTY(bool inlineFolderCreateActive READ inlineFolderCreateActive NOTIFY inlineFolderCreateChanged)
    Q_PROPERTY(QString inlineFolderCreateAfterId READ inlineFolderCreateAfterId NOTIFY inlineFolderCreateChanged)
    Q_PROPERTY(bool inlineFolderCreatePrepend READ inlineFolderCreatePrepend NOTIFY inlineFolderCreateChanged)
    Q_PROPERTY(QVariantList tags READ tags NOTIFY tagsChanged)
    Q_PROPERTY(QVariantList smartFolders READ smartFolders NOTIFY snapshotChanged)
    Q_PROPERTY(QVariantList boards READ boards NOTIFY snapshotChanged)
    Q_PROPERTY(QVariantList flatFolders READ flatFolders NOTIFY snapshotChanged)
    Q_PROPERTY(QVariantList recentFolders READ recentFolders NOTIFY recentFoldersChanged)
    Q_PROPERTY(QStringList activeTagIds READ activeTagIds NOTIFY filterChanged)
    Q_PROPERTY(QString tagMatchMode READ tagMatchMode WRITE setTagMatchMode NOTIFY filterChanged)
    Q_PROPERTY(int minRating READ minRating WRITE setMinRating NOTIFY filterChanged)
    Q_PROPERTY(QString sortField READ sortField NOTIFY filterChanged)
    Q_PROPERTY(QString sortOrder READ sortOrder NOTIFY filterChanged)
    Q_PROPERTY(QStringList filterExtensions READ filterExtensions NOTIFY filterChanged)
    Q_PROPERTY(QString filterOrientation READ filterOrientation NOTIFY filterChanged)
    Q_PROPERTY(int filterMinWidth READ filterMinWidth NOTIFY filterChanged)
    Q_PROPERTY(bool filterOnlyHdr READ filterOnlyHdr NOTIFY filterChanged)
    Q_PROPERTY(QString filterColorMode READ filterColorMode NOTIFY filterChanged)
    Q_PROPERTY(bool collapseStacks READ collapseStacks WRITE setCollapseStacks NOTIFY filterChanged)
    Q_PROPERTY(QStringList expandedStackIds READ expandedStackIds NOTIFY stackExpansionChanged)
    Q_PROPERTY(QStringList collapsedStackIds READ collapsedStackIds NOTIFY stackExpansionChanged)
    Q_PROPERTY(int activeFacetCount READ activeFacetCount NOTIFY filterChanged)
    Q_PROPERTY(bool canGoBack READ canGoBack NOTIFY historyChanged)
    Q_PROPERTY(bool canGoForward READ canGoForward NOTIFY historyChanged)
    Q_PROPERTY(QString searchScopeLabel READ searchScopeLabel NOTIFY snapshotChanged)
    Q_PROPERTY(int searchTotal READ searchTotal NOTIFY snapshotChanged)
    Q_PROPERTY(QStringList searchIssues READ searchIssues NOTIFY snapshotChanged)
    Q_PROPERTY(QString searchError READ searchError NOTIFY snapshotChanged)

    Q_PROPERTY(bool lockConflictOpen READ lockConflictOpen NOTIFY lockConflictChanged)
    Q_PROPERTY(QString lockConflictPath READ lockConflictPath NOTIFY lockConflictChanged)
    Q_PROPERTY(QString lockConflictMessage READ lockConflictMessage NOTIFY lockConflictChanged)
    Q_PROPERTY(QVariantMap lockConflictOwner READ lockConflictOwner NOTIFY lockConflictChanged)

    Q_PROPERTY(int offlineRootCount READ offlineRootCount NOTIFY offlineStateChanged)
    Q_PROPERTY(QVariantList offlineRoots READ offlineRoots NOTIFY offlineStateChanged)
    Q_PROPERTY(int watcherCount READ watcherCount NOTIFY watcherStateChanged)
    Q_PROPERTY(QString watcherSummary READ watcherSummary NOTIFY watcherStateChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY libraryStateChanged)
    Q_PROPERTY(QString lastCheckpointSummary READ lastCheckpointSummary NOTIFY checkpointChanged)

public:
    explicit LibraryController(QObject* parent);
    ~LibraryController() override;

    MIAOPIC_QML_SINGLETON(LibraryController);

    void initialize(EngineController* engineCtrl, MediaRegistry* mediaRegistry,
                    AppShellController* shellCtrl, const QString& customConfigDir = QString(),
                    bool autoOpen = true);
    void shutdown(bool silent = false);

    Q_INVOKABLE void openLibrary(const QString& dbPath, bool readOnly = false,
                                 bool forceTakeover = false);
    Q_INVOKABLE void openLibraryDir(const QString& dirOrUrl);
    Q_INVOKABLE void openReadOnlyAfterConflict() { resolveLockConflict(true, false); }
    Q_INVOKABLE void forceTakeoverAfterConflict() { resolveLockConflict(false, true); }
    Q_INVOKABLE void dismissLockConflict();
    Q_INVOKABLE void closeLibrary() { shutdown(); }

    Q_INVOKABLE void selectSection(const QString& section, const QString& folderId = QString());
    Q_INVOKABLE void openSubfolder(const QString& folderId);
    Q_INVOKABLE void recordRecentFolder(const QString& folderId);
    Q_INVOKABLE QVariantList searchFolders(const QString& keyword, int limit = 30) const;
    Q_INVOKABLE QVariantList moveTargetFolders(const QString& sourceFolderId,
                                               const QString& keyword = QString(),
                                               int limit = 10) const;
    Q_INVOKABLE void selectSmartFolder(const QString& smartFolderId);
    Q_INVOKABLE QString smartFolderQuery(const QString& smartFolderId) const;
    Q_INVOKABLE void setSearchQuery(const QString& queryText);
    Q_INVOKABLE void clearSearchQuery();
    void setSimilarFilter(const QStringList& assetIds, const QString& label,
                          const QString& mode = QStringLiteral("similar"));
    Q_INVOKABLE void clearSimilarFilter();
    void bumpMediaRevisionAndRefresh() { ++m_mediaRevision; notifyDataMutated(); }
    Q_INVOKABLE void toggleFolderExpanded(const QString& folderId) { m_folderModel.toggleExpanded(folderId); }
    void setFolderExpanded(const QString& folderId, bool expanded) {
        if (!folderId.isEmpty()) m_folderModel.setExpanded(folderId, expanded);
    }
    void expandFolderPath(const QString& folderId) {
        if (!folderId.isEmpty()) m_folderModel.expandPathToFolder(folderId);
    }
    bool optimisticReorderFolder(const QString& folderId, const QString& beforeFolderId) {
        return m_folderModel.reorderSibling(folderId, beforeFolderId);
    }
    Q_INVOKABLE void beginInlineCreateFolder(const QString& parentId = QString(),
                                             const QString& afterFolderId = QString(),
                                             bool prepend = false);
    Q_INVOKABLE void cancelInlineCreateFolder() { m_folderModel.cancelInlineCreate(); }
    Q_INVOKABLE void toggleTagFilter(const QString& tagId);
    Q_INVOKABLE void clearTagFilters();
    Q_INVOKABLE void setTagMatchMode(const QString& mode);
    Q_INVOKABLE void setMinRating(int rating);
    Q_INVOKABLE void setSort(const QString& field, const QString& order = QString());
    Q_INVOKABLE void toggleSortOrder();
    Q_INVOKABLE void shuffleGallery();
    Q_INVOKABLE void toggleExtensionFilter(const QString& ext);
    Q_INVOKABLE void setFilterOrientation(const QString& orientation);
    Q_INVOKABLE void setFilterMinWidth(int minWidth);
    Q_INVOKABLE void setFilterOnlyHdr(bool onlyHdr);
    Q_INVOKABLE void setFilterColorMode(const QString& colorMode);
    Q_INVOKABLE void setCollapseStacks(bool collapse);
    Q_INVOKABLE bool isStackCollapsed(const QString& stackId) const;
    Q_INVOKABLE void expandStackInline(const QString& stackId);
    Q_INVOKABLE void collapseStackInline(const QString& stackId);
    void clearStackInlineOverride(const QString& stackId);
    Q_INVOKABLE void clearVisualFacets();
    Q_INVOKABLE void beginFilterBatch() { ++m_filterBatchDepth; }
    Q_INVOKABLE void endFilterBatch();
    Q_INVOKABLE void resetAllFilters();
    Q_INVOKABLE void goBack() {
        if (canGoBack()) applyNavState(m_history[static_cast<size_t>(--m_historyIndex)]);
    }
    Q_INVOKABLE void goForward() {
        if (canGoForward()) applyNavState(m_history[static_cast<size_t>(++m_historyIndex)]);
    }
    Q_INVOKABLE QStringList assetIdsForIndices(const QVariantList& indices) const;
    Q_INVOKABLE QString folderIdAtVisibleRow(int row) const { return m_folderModel.folderIdAtVisibleRow(row); }
    Q_INVOKABLE QVariantMap folderInfoAtVisibleRow(int row) const { return m_folderModel.folderInfoAtVisibleRow(row); }
    Q_INVOKABLE QVariantList siblingRowBlocks(const QString& parentFolderId) const {
        return m_folderModel.siblingRowBlocks(parentFolderId);
    }
    Q_INVOKABLE int inlineDraftRowIndex() const { return m_folderModel.inlineDraftRowIndex(); }
    Q_INVOKABLE void refreshSnapshot() { requestSnapshot(true); }
    Q_INVOKABLE void loadMoreAssets();
    void reloadAllThumbnails();
    Q_INVOKABLE void recomputeLayout(double containerWidth, int columns,
                                     const QString& viewMode = QStringLiteral("masonry"),
                                     double footerHeight = 44.0);
    Q_INVOKABLE void refreshOffline(bool notifyUser = false);
    Q_INVOKABLE void relocateRoot(const QString& rootId, const QString& newPathOrUrl);
    void checkpointNow();
    void startIndexedWatchers();
    Q_INVOKABLE void stopAllWatchers();

    Q_INVOKABLE QVariantMap assetAt(int index) const;
    Q_INVOKABLE QVariantMap assetById(const QString& assetId) const;
    Q_INVOKABLE QString folderNameById(const QString& folderId) const;
    Q_INVOKABLE int indexForAssetId(const QString& assetId) const;
    Q_INVOKABLE void locateAssetInLibrary(const QString& assetId);
    Q_INVOKABLE QString urlToLocalPath(const QUrl& url) const { return AppPaths::urlToNativePath(url); }
    [[nodiscard]] QString defaultLibraryPath() const;

    void notifyDataMutated();
    void syncKnownLibraryKind(const QString& kind, const QString& libraryNameHint = QString());
    bool patchAssetsRating(const QStringList& assetIds, int rating);
    bool patchAssetNote(const QString& assetId, const QString& note);
    bool patchAssetSourceUrl(const QString& assetId, const QString& sourceUrl);
    bool patchAssetsRenamed(const QJsonArray& renamedItems);

    // MasonrySourceBase 接口
    [[nodiscard]] std::shared_ptr<const LayoutBuffer> buffer() const override { return m_buffer; }
    [[nodiscard]] std::shared_ptr<const LayoutIndex> index() const override { return m_index; }
    [[nodiscard]] uint64_t dataEpoch() const noexcept override { return m_dataEpoch; }
    [[nodiscard]] QString thumbnailUrlForIndex(uint32_t itemIndex) const override;
    [[nodiscard]] QString cardTitleForIndex(uint32_t i) const override { return i < m_assets.size() ? m_assets[i].fileName : QString(); }
    [[nodiscard]] QString cardSubtitleForIndex(uint32_t itemIndex) const override;
    [[nodiscard]] bool cardOfflineForIndex(uint32_t i) const override { return i < m_assets.size() && m_assets[i].isOffline; }
    [[nodiscard]] QString cardAssetIdForIndex(uint32_t i) const override { return i < m_assets.size() ? m_assets[i].id : QString(); }
    [[nodiscard]] QString cardHdrTypeForIndex(uint32_t i) const override { return i < m_assets.size() ? m_assets[i].hdrType : QString(); }
    [[nodiscard]] QString cardColorBadgeForIndex(uint32_t i) const override { return i < m_assets.size() ? m_assets[i].colorBadge : QString(); }
    [[nodiscard]] int cardRatingForIndex(uint32_t i) const override { return i < m_assets.size() ? m_assets[i].rating : 0; }
    [[nodiscard]] QString cardExtForIndex(uint32_t i) const override { return i < m_assets.size() ? m_assets[i].ext.toUpper() : QString(); }
    [[nodiscard]] QStringList cardColorsForIndex(uint32_t i) const override { return i < m_assets.size() ? m_assets[i].topColors : QStringList(); }
    [[nodiscard]] int cardThumbRevisionForIndex(uint32_t i) const override { return i < m_assets.size() ? m_assets[i].thumbRevision : 1; }
    [[nodiscard]] int cardNaturalWidthForIndex(uint32_t i) const override { return i < m_assets.size() ? m_assets[i].naturalWidth : 0; }
    [[nodiscard]] int cardNaturalHeightForIndex(uint32_t i) const override { return i < m_assets.size() ? m_assets[i].naturalHeight : 0; }
    [[nodiscard]] QString cardStackIdForIndex(uint32_t i) const override { return i < m_assets.size() ? m_assets[i].stackId : QString(); }
    [[nodiscard]] int cardStackCountForIndex(uint32_t i) const override { return i < m_assets.size() ? m_assets[i].stackCount : 0; }
    [[nodiscard]] QString cardStackTitleForIndex(uint32_t i) const override { return i < m_assets.size() ? m_assets[i].stackTitle : QString(); }
    [[nodiscard]] QString cardProvenanceForIndex(uint32_t i) const override { return i < m_assets.size() ? m_assets[i].provenanceType : QString(); }
    void fillCardSnapshot(uint32_t itemIndex, MasonryCardSnapshot& out) const override;
    void prewarmThumbnailIndices(const std::vector<uint32_t>& indices, int requestedEdge,
                                 bool highPriority) override;

    [[nodiscard]] int displayThumbEdge() const noexcept { return m_displayThumbEdge; }
    void setDisplayThumbEdge(int edge) {
        const int clamped = (edge <= 0) ? 0 : std::clamp(edge, 256, 768);
        PropUtil::setAndEmit(m_displayThumbEdge, clamped, this,
                             &LibraryController::displayThumbEdgeChanged);
    }

    [[nodiscard]] bool libraryOpen() const noexcept { return m_libraryOpen; }
    [[nodiscard]] bool readOnly() const noexcept { return m_readOnly; }
    [[nodiscard]] bool busy() const noexcept { return m_busy; }
    [[nodiscard]] uint64_t libraryEpoch() const noexcept { return m_libraryEpoch; }
    [[nodiscard]] QString currentDbPath() const { return m_currentDbPath; }
    [[nodiscard]] QString libraryName() const { return m_libraryName; }
    [[nodiscard]] QString libraryMode() const { return m_libraryMode; }
    [[nodiscard]] QString libraryKind() const { return m_libraryKind; }
    [[nodiscard]] QString activeSection() const { return m_nav.section; }
    [[nodiscard]] QString activeFolderId() const { return m_nav.folderId; }
    [[nodiscard]] QString activeSmartFolderId() const { return m_nav.smartFolderId; }
    [[nodiscard]] QString activeSearchQuery() const { return m_nav.searchQuery; }
    [[nodiscard]] bool searchActive() const noexcept {
        return !m_nav.searchQuery.isEmpty() ||
               (m_nav.section == QStringLiteral("smart") && !m_nav.smartFolderId.isEmpty());
    }
    static constexpr qsizetype kSimilarInitialPageSize = 200;
    static constexpr qsizetype kSimilarLoadMoreStep = 500;

    [[nodiscard]] bool similarActive() const noexcept { return !m_similarAssetIds.isEmpty(); }
    [[nodiscard]] QString similarLabel() const { return m_similarLabel; }
    [[nodiscard]] QString similarMode() const { return m_similarMode; }
    [[nodiscard]] int similarRemainingCount() const noexcept {
        return m_similarAssetIds.isEmpty()
                   ? 0
                   : std::max<int>(0, static_cast<int>(m_similarAssetIds.size()) -
                                          static_cast<int>(m_similarVisibleLimit));
    }
    [[nodiscard]] int countAll() const noexcept { return m_countAll; }
    [[nodiscard]] int countOrphans() const noexcept { return m_countOrphans; }
    [[nodiscard]] int countUntagged() const noexcept { return m_countUntagged; }
    [[nodiscard]] int countTrashed() const noexcept { return m_countTrashed; }
    [[nodiscard]] int currentAssetCount() const noexcept { return static_cast<int>(m_assets.size()); }
    [[nodiscard]] bool snapshotTruncated() const noexcept { return m_snapshotTruncated; }
    [[nodiscard]] int snapshotMatchedTotal() const noexcept { return m_snapshotMatchedTotal; }
    [[nodiscard]] bool hasMoreAssets() const noexcept { return m_snapshotTruncated; }
    [[nodiscard]] bool loadingMoreAssets() const noexcept { return m_loadingMoreAssets; }
    [[nodiscard]] int currentSubfolderCount() const noexcept {
        return static_cast<int>(m_currentSubfolders.size());
    }
    [[nodiscard]] QVariantList currentSubfolders() const { return m_currentSubfolders; }
    [[nodiscard]] int totalFolderCount() const noexcept { return m_folderModel.totalFolders(); }
    [[nodiscard]] QObject* folderModel() noexcept { return &m_folderModel; }
    [[nodiscard]] bool inlineFolderCreateActive() const noexcept {
        return m_folderModel.inlineCreateActive();
    }
    [[nodiscard]] QString inlineFolderCreateAfterId() const {
        return m_folderModel.inlineCreateAfterFolderId();
    }
    [[nodiscard]] bool inlineFolderCreatePrepend() const noexcept {
        return m_folderModel.inlineCreatePrepend();
    }
    [[nodiscard]] QVariantList tags() const { return m_tags; }
    [[nodiscard]] QVariantList smartFolders() const { return m_smartFolders; }
    [[nodiscard]] QVariantList boards() const { return m_boards; }
    [[nodiscard]] QVariantList flatFolders() const { return m_folderModel.allFoldersFlat(); }
    [[nodiscard]] QSet<QString> folderSubtreeIds(const QString& folderId) const {
        return m_folderModel.subtreeIds(folderId);
    }
    [[nodiscard]] QVariantList recentFolders() const;
    [[nodiscard]] QStringList activeTagIds() const { return m_nav.tagIds; }
    [[nodiscard]] QString tagMatchMode() const { return m_nav.tagMatchMode; }
    [[nodiscard]] int minRating() const noexcept { return m_nav.minRating; }
    [[nodiscard]] QString sortField() const { return m_nav.sortField; }
    [[nodiscard]] QString sortOrder() const { return m_nav.sortOrder; }
    [[nodiscard]] QStringList filterExtensions() const { return m_nav.filterExtensions; }
    [[nodiscard]] QString filterOrientation() const { return m_nav.filterOrientation; }
    [[nodiscard]] int filterMinWidth() const noexcept { return m_nav.filterMinWidth; }
    [[nodiscard]] bool filterOnlyHdr() const noexcept { return m_nav.filterOnlyHdr; }
    [[nodiscard]] QString filterColorMode() const { return m_nav.filterColorMode; }
    [[nodiscard]] bool collapseStacks() const noexcept;
    [[nodiscard]] QStringList expandedStackIds() const { return m_expandedStackIds; }
    [[nodiscard]] QStringList collapsedStackIds() const { return m_collapsedStackIds; }
    [[nodiscard]] int activeFacetCount() const noexcept;
    [[nodiscard]] bool canGoBack() const noexcept { return m_historyIndex > 0; }
    [[nodiscard]] bool canGoForward() const noexcept {
        return m_historyIndex >= 0 && m_historyIndex + 1 < static_cast<int>(m_history.size());
    }
    [[nodiscard]] QString searchScopeLabel() const { return m_searchScopeLabel; }
    [[nodiscard]] int searchTotal() const noexcept { return m_searchTotal; }
    [[nodiscard]] QStringList searchIssues() const { return m_searchIssues; }
    [[nodiscard]] QString searchError() const { return m_searchError; }

    [[nodiscard]] bool lockConflictOpen() const noexcept { return m_lockConflictOpen; }
    [[nodiscard]] QString lockConflictPath() const { return m_lockConflictPath; }
    [[nodiscard]] QString lockConflictMessage() const { return m_lockConflictMessage; }
    [[nodiscard]] QVariantMap lockConflictOwner() const { return m_lockConflictOwner; }

    [[nodiscard]] int offlineRootCount() const noexcept { return static_cast<int>(m_offlineRoots.size()); }
    [[nodiscard]] QVariantList offlineRoots() const { return m_offlineRoots; }
    [[nodiscard]] int watcherCount() const noexcept { return m_watcherCount; }
    [[nodiscard]] QString watcherSummary() const { return m_watcherSummary; }
    [[nodiscard]] QString lastError() const { return m_lastError; }
    [[nodiscard]] QString lastCheckpointSummary() const { return m_lastCheckpointSummary; }

signals:
    void libraryFlushBeforeSwitchRequested();
    void libraryAboutToSwitch();
    void libraryOpenFailed(const QString& dbPath, bool isLockConflict, const QString& message);
    void libraryStateChanged();
    void rootRelocated(const QString& rootId, const QString& newPath, bool reachable);
    void busyChanged();
    void filterChanged();
    void stackExpansionChanged();
    void historyChanged();
    void snapshotChanged();
    void tagsChanged();
    void loadingMoreChanged();
    void subfoldersChanged();
    void displayThumbEdgeChanged();
    void recentFoldersChanged();
    void lockConflictChanged();
    void offlineStateChanged();
    void watcherStateChanged();
    void checkpointChanged();
    void inlineFolderCreateChanged();
    void dataMutated();
    void assetLocateReady(int index, const QString& assetId);
    void watchBatchReceived(const QString& rootId, int created, int restored, int markedOffline);

private:
    static void onWatchEventStatic(const char* eventType, const char* payloadJson,
                                   void* userData) noexcept;
    void handleWatchEventOnGui(const QByteArray& payloadJsonUtf8, uint64_t handleId);
    void handleThumbUpgraded(const QString& assetKey, int bucket, const QString& tier);
    void handleAssetMetaEnriched(const QString& assetKey, int naturalWidth, int naturalHeight,
                                 const QString& fileHash, bool dimsUpdated);
    void handleShowSubfolderContentsChanged();
    void handleCollapseStacksChanged();
    void resolveLockConflict(bool readOnly, bool forceTakeover);
    void closeLocalSessionAfterLostLock();
    void requestSnapshot(bool includeMeta);
    void refreshViewOnly() { requestSnapshot(!m_metaLoaded); }
    struct ParsedSnapshotData;
    struct ScopePrewarmItem {
        QString assetId;
        QString fileHash;
    };
    struct PrewarmPolicySnapshot {
        QString cacheRoot;
        uint32_t bucket = 768;
        uint8_t tier = 1;
        uint8_t displayTier = 2;
        int displayEdge = 0;
    };
    [[nodiscard]] PrewarmPolicySnapshot capturePrewarmPolicy() const;
    [[nodiscard]] QString currentScopeCacheKey() const;
    static void dispatchThumbPrewarm(const QString& cacheRoot, uint32_t bucket, uint8_t tier,
                                     uint8_t displayTier, int requestedEdge, int priority,
                                     int replaceGroup, const QVector<ScopePrewarmItem>& items,
                                     int maxItems);
    void rememberScopePrewarmHints(const QString& scopeKey);
    [[nodiscard]] QHash<QString, int> collectPrevThumbRevs() const;
    static bool computeLayoutPair(double containerWidth, int columns, const QString& viewMode,
                                  double footerHeight, size_t itemCount,
                                  const std::vector<double>& ratios,
                                  std::shared_ptr<LayoutBuffer>* outBuf,
                                  std::shared_ptr<LayoutIndex>* outIdx, QString* outErr);
    static std::shared_ptr<ParsedSnapshotData> parseSnapshotInWorker(
        const QByteArray& payloadUtf8, const QString& currentDbPath, int mediaRevision,
        const QHash<QString, int>& prevThumbRevs, double containerWidth, int columns,
        const QString& viewMode, double footerHeight, const PrewarmPolicySnapshot& prewarmPolicy);
    void applyParsedSnapshot(std::shared_ptr<ParsedSnapshotData> parsed);
    void applyAppendedPage(std::shared_ptr<ParsedSnapshotData> parsed);
    QJsonObject buildSnapshotQueryObject(bool includeMeta = true) const;
    void applySnapshotSearchMeta(const QJsonObject& obj, bool metaIncluded);
    void leaveNonFilterableSection(bool includeUntagged = false);
    void clearSearchMeta();
    void resetFilterState();
    void commitFilterChange(bool recordHistory = true);
    void recordNavHistory();
    void applyNavState(const NavHistoryEntry& st);
    bool patchAssetStringField(const QString& assetId, QString AssetCardRecord::* field,
                               const QString& value);
    void rebuildLayoutFromAssets();
    void triggerStartupThumbPrewarm();
    void resetIdleCheckpointTimer();
    void saveLibraryState() const;
    void loadRecentFoldersState();
    QString loadSavedDbPath() const;

    EngineController* m_engineCtrl = nullptr;
    MediaRegistry* m_mediaRegistry = nullptr;
    AppShellController* m_shellCtrl = nullptr;
    QString m_stateFilePath;

    FolderTreeModel m_folderModel;
    QTimer m_idleCheckpointTimer;
    QTimer m_watchRefreshDebounce;
    QTimer m_enrichRelayoutTimer;
    SafeEventHandle m_watchEventHandle;
    std::shared_ptr<std::atomic<uint64_t>> m_watchEpoch;
    uint64_t m_watchBoundEpoch = 0;

    std::vector<AssetCardRecord> m_assets;
    QHash<QString, uint32_t> m_assetIndexById;
    std::shared_ptr<LayoutBuffer> m_buffer;
    std::shared_ptr<LayoutIndex> m_index;

    double m_lastContainerWidth = 1040.0;
    int m_lastColumns = 5;
    QString m_lastViewMode = QStringLiteral("masonry");
    double m_lastFooterHeight = 44.0;
    int m_mediaRevision = 1;
    uint64_t m_dataEpoch = 1;
    uint64_t m_libraryEpoch = 1;
    uint64_t m_openSeq = 0;
    uint64_t m_snapshotSeq = 0;
    bool m_metaLoaded = false;
    bool m_metaPending = false;
    bool m_loadingMoreAssets = false;
    bool m_layoutUpToDate = false;
    bool m_didStartupPrewarm = false;
    int m_displayThumbEdge = 0;
    QHash<QString, QVector<ScopePrewarmItem>> m_scopePrewarmHints;
    QStringList m_scopePrewarmOrder;

    bool m_libraryOpen = false;
    bool m_readOnly = false;
    bool m_busy = false;
    QString m_currentDbPath;
    QString m_libraryName = QStringLiteral("未打开素材库");
    QString m_libraryMode = QStringLiteral("managed");
    QString m_libraryKind = QStringLiteral("managed");
    NavHistoryEntry m_nav;
    bool m_collapseStacks = true;
    QStringList m_expandedStackIds;
    QStringList m_collapsedStackIds;
    QStringList m_similarAssetIds;
    QString m_similarLabel;
    QString m_similarMode;
    qsizetype m_similarVisibleLimit = 0;
    uint64_t m_randomSeed = 42;
    std::vector<NavHistoryEntry> m_history;
    int m_historyIndex = -1;
    bool m_restoringHistory = false;
    int m_filterBatchDepth = 0;
    bool m_filterBatchDirty = false;
    bool m_filterBatchRecordHistory = false;
    QVariantList m_tags;
    QVariantList m_smartFolders;
    QVariantList m_boards;
    QVariantList m_currentSubfolders;
    QHash<QString, QStringList> m_recentFolderIdsByDb;
    QString m_searchScopeLabel;
    int m_searchTotal = 0;
    QStringList m_searchIssues;
    QString m_searchError;

    int m_countAll = 0;
    int m_countOrphans = 0;
    int m_countUntagged = 0;
    int m_countTrashed = 0;
    bool m_snapshotTruncated = false;
    int m_snapshotMatchedTotal = 0;

    bool m_lockConflictOpen = false;
    QString m_lockConflictPath;
    QString m_lockConflictMessage;
    QVariantMap m_lockConflictOwner;

    QVariantList m_offlineRoots;
    int m_lastOnlineRootCount = -1;
    int m_lastOfflineRootCount = -1;
    QHash<QString, QString> m_folderNameById;
    int m_watcherCount = 0;
    QString m_watcherSummary = QStringLiteral("未监听");
    QString m_lastError;
    QString m_lastCheckpointSummary;
    QString m_pendingLocateAssetId;
    QString m_pendingLocateFallbackAssetId;
    uint64_t m_locateSeq = 0;
};

}  // namespace miaopic
