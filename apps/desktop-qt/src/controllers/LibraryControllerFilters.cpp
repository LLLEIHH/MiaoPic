#include "controllers/LibraryController.h"

#include "controllers/AppShellController.h"

#include <QDateTime>
#include <QJsonArray>
#include <QJsonObject>

#include <algorithm>

namespace miaopic {

void LibraryController::resetFilterState() {
    m_activeSection = QStringLiteral("all");
    m_activeFolderId.clear();
    m_activeSmartFolderId.clear();
    m_activeSearchQuery.clear();
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    m_activeTagIds.clear();
    m_minRating = 0;
    m_filterExtensions.clear();
    m_filterOrientation.clear();
    m_filterMinWidth = 0;
    m_filterOnlyHdr = false;
    m_filterColorMode.clear();
    m_searchScope.clear();
    m_searchScopeLabel.clear();
    m_searchTotal = 0;
    m_searchIssues.clear();
    m_searchError.clear();
}

void LibraryController::commitFilterChange(bool recordHistory) {
    if (m_filterBatchDepth > 0) {
        m_filterBatchDirty = true;
        m_filterBatchRecordHistory = m_filterBatchRecordHistory || recordHistory;
        return;
    }
    if (recordHistory) {
        recordNavHistory();
    }
    emit filterChanged();
    refreshViewOnly();
}

void LibraryController::beginFilterBatch() {
    ++m_filterBatchDepth;
}

void LibraryController::endFilterBatch() {
    if (m_filterBatchDepth <= 0) {
        return;
    }
    --m_filterBatchDepth;
    if (m_filterBatchDepth == 0 && m_filterBatchDirty) {
        const bool shouldRecord = m_filterBatchRecordHistory;
        m_filterBatchDirty = false;
        m_filterBatchRecordHistory = false;
        commitFilterChange(shouldRecord);
    }
}

void LibraryController::resetAllFilters() {
    const bool alreadyClean = (m_activeSection == QStringLiteral("all") &&
                               m_activeFolderId.isEmpty() &&
                               m_activeSmartFolderId.isEmpty() &&
                               m_activeSearchQuery.isEmpty() &&
                               m_similarAssetIds.isEmpty() &&
                               m_activeTagIds.isEmpty() &&
                               m_minRating == 0 &&
                               activeFacetCount() == 0);
    if (alreadyClean) {
        return;
    }
    resetFilterState();
    commitFilterChange(true);
}

int LibraryController::activeFacetCount() const noexcept {
    int n = static_cast<int>(m_filterExtensions.size());
    if (!m_filterOrientation.isEmpty()) ++n;
    if (m_filterMinWidth > 0) ++n;
    if (m_filterOnlyHdr) ++n;
    if (!m_filterColorMode.isEmpty()) ++n;
    if (m_minRating > 0) ++n;
    return n;
}

NavHistoryEntry LibraryController::captureNavState() const {
    return NavHistoryEntry{
        m_activeSection,     m_activeFolderId,   m_activeSmartFolderId,
        m_activeSearchQuery, m_activeTagIds,     m_tagMatchMode,
        m_minRating,         m_filterExtensions, m_filterOrientation,
        m_filterMinWidth,    m_filterOnlyHdr,    m_filterColorMode,
        m_sortField,         m_sortOrder,
    };
}

void LibraryController::recordNavHistory() {
    if (m_restoringHistory) {
        return;
    }
    const NavHistoryEntry cur = captureNavState();
    if (m_historyIndex >= 0 && m_historyIndex < static_cast<int>(m_history.size()) &&
        m_history[static_cast<size_t>(m_historyIndex)] == cur) {
        return;
    }
    if (m_historyIndex + 1 < static_cast<int>(m_history.size())) {
        m_history.resize(static_cast<size_t>(m_historyIndex + 1));
    }
    m_history.push_back(cur);
    if (m_history.size() > 64) {
        m_history.erase(m_history.begin());
    }
    m_historyIndex = static_cast<int>(m_history.size()) - 1;
    emit historyChanged();
}

void LibraryController::applyNavState(const NavHistoryEntry& st) {
    m_restoringHistory = true;
    m_activeSection = st.section;
    m_activeFolderId = st.folderId;
    m_activeSmartFolderId = st.smartFolderId;
    m_activeSearchQuery = st.searchQuery;
    m_activeTagIds = st.tagIds;
    m_tagMatchMode = st.tagMatchMode;
    m_minRating = st.minRating;
    m_filterExtensions = st.filterExtensions;
    m_filterOrientation = st.filterOrientation;
    m_filterMinWidth = st.filterMinWidth;
    m_filterOnlyHdr = st.filterOnlyHdr;
    m_filterColorMode = st.filterColorMode;
    m_sortField = st.sortField;
    m_sortOrder = st.sortOrder;
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    m_restoringHistory = false;
    if (st.section == QStringLiteral("folder") && !st.folderId.isEmpty()) {
        recordRecentFolder(st.folderId);
    }
    emit filterChanged();
    emit historyChanged();
    refreshViewOnly();
}

void LibraryController::goBack() {
    if (!canGoBack()) {
        return;
    }
    --m_historyIndex;
    applyNavState(m_history[static_cast<size_t>(m_historyIndex)]);
}

void LibraryController::goForward() {
    if (!canGoForward()) {
        return;
    }
    ++m_historyIndex;
    applyNavState(m_history[static_cast<size_t>(m_historyIndex)]);
}

void LibraryController::selectSmartFolder(const QString& smartFolderId) {
    const QString id = smartFolderId.trimmed();
    if (id.isEmpty()) {
        return;
    }
    m_activeSection = QStringLiteral("smart");
    m_activeFolderId.clear();
    m_activeSmartFolderId = id;
    m_activeSearchQuery.clear();
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    commitFilterChange(true);
}

QString LibraryController::smartFolderQuery(const QString& smartFolderId) const {
    for (const QVariant& v : m_smartFolders) {
        const QVariantMap m = v.toMap();
        if (m.value(QStringLiteral("id")).toString() == smartFolderId) {
            return m.value(QStringLiteral("queryText")).toString();
        }
    }
    return {};
}

void LibraryController::setSearchQuery(const QString& queryText) {
    const QString trimmed = queryText.trimmed();
    if (trimmed.isEmpty()) {
        clearSearchQuery();
        return;
    }
    if (m_activeSearchQuery == trimmed && m_activeSection != QStringLiteral("smart")) {
        return;
    }
    if (m_activeSection == QStringLiteral("smart") || m_activeSection == QStringLiteral("trash")) {
        m_activeSection = QStringLiteral("all");
        m_activeFolderId.clear();
        m_activeSmartFolderId.clear();
    }
    m_activeSearchQuery = trimmed;
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    commitFilterChange(true);
}

void LibraryController::setSimilarFilter(const QStringList& assetIds, const QString& label) {
    m_similarAssetIds = assetIds;
    m_similarLabel = label;
    m_activeSearchQuery.clear();
    m_activeSmartFolderId.clear();
    if (m_activeSection == QStringLiteral("trash") || m_activeSection == QStringLiteral("smart")) {
        m_activeSection = QStringLiteral("all");
        m_activeFolderId.clear();
    }
    commitFilterChange(false);
}

void LibraryController::clearSimilarFilter() {
    if (m_similarAssetIds.isEmpty()) {
        return;
    }
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    commitFilterChange(false);
}

void LibraryController::bumpMediaRevisionAndRefresh() {
    ++m_mediaRevision;
    notifyDataMutated();
}

void LibraryController::clearSearchQuery() {
    const bool wasSmart =
        (m_activeSection == QStringLiteral("smart") || !m_activeSmartFolderId.isEmpty());
    if (m_activeSearchQuery.isEmpty() && !wasSmart) {
        return;
    }
    m_activeSearchQuery.clear();
    if (wasSmart) {
        m_activeSection = QStringLiteral("all");
        m_activeSmartFolderId.clear();
    }
    m_searchScope.clear();
    m_searchScopeLabel.clear();
    m_searchTotal = 0;
    m_searchIssues.clear();
    m_searchError.clear();
    commitFilterChange(true);
}

void LibraryController::setSort(const QString& field, const QString& order) {
    const QString normField = field.trimmed().isEmpty() ? QStringLiteral("importedAt") : field.trimmed();
    QString normOrder = order.trimmed().toLower();
    if (normOrder != QStringLiteral("asc") && normOrder != QStringLiteral("desc")) {
        normOrder = (normField == QStringLiteral("name")) ? QStringLiteral("asc") : QStringLiteral("desc");
    }
    if (normField == QStringLiteral("random")) {
        m_randomSeed = static_cast<uint64_t>(QDateTime::currentMSecsSinceEpoch()) ^
                       (m_randomSeed * 6364136223846793005ULL + 1ULL);
    }
    if (m_sortField == normField && m_sortOrder == normOrder && normField != QStringLiteral("random")) {
        return;
    }
    m_sortField = normField;
    m_sortOrder = normOrder;
    commitFilterChange(true);
}

void LibraryController::toggleSortOrder() {
    if (m_sortField == QStringLiteral("random")) {
        shuffleGallery();
        return;
    }
    m_sortOrder =
        (m_sortOrder == QStringLiteral("asc")) ? QStringLiteral("desc") : QStringLiteral("asc");
    commitFilterChange(true);
}

void LibraryController::shuffleGallery() {
    m_sortField = QStringLiteral("random");
    m_sortOrder = QStringLiteral("desc");
    m_randomSeed = static_cast<uint64_t>(QDateTime::currentMSecsSinceEpoch()) ^
                   (m_randomSeed * 2862933555777941757ULL + 3037000493ULL);
    commitFilterChange(true);
}

void LibraryController::toggleExtensionFilter(const QString& ext) {
    const QString norm = ext.trimmed().toLower();
    if (norm.isEmpty()) return;
    if (m_filterExtensions.contains(norm)) {
        m_filterExtensions.removeAll(norm);
    } else {
        m_filterExtensions.append(norm);
    }
    m_activeSearchQuery.clear();
    if (m_activeSection == QStringLiteral("smart") || m_activeSection == QStringLiteral("trash")) {
        m_activeSection = QStringLiteral("all");
        m_activeFolderId.clear();
        m_activeSmartFolderId.clear();
    }
    commitFilterChange(true);
}

void LibraryController::setFilterOrientation(const QString& orientation) {
    const QString norm = orientation.trimmed().toLower();
    const QString next = (m_filterOrientation == norm) ? QString() : norm;
    m_filterOrientation = next;
    m_activeSearchQuery.clear();
    commitFilterChange(true);
}

void LibraryController::setFilterMinWidth(int minWidth) {
    const int clamped = std::max(0, minWidth);
    const int next = (m_filterMinWidth == clamped) ? 0 : clamped;
    m_filterMinWidth = next;
    m_activeSearchQuery.clear();
    commitFilterChange(true);
}

void LibraryController::setFilterOnlyHdr(bool onlyHdr) {
    if (m_filterOnlyHdr == onlyHdr) return;
    m_filterOnlyHdr = onlyHdr;
    m_activeSearchQuery.clear();
    commitFilterChange(true);
}

void LibraryController::setFilterColorMode(const QString& colorMode) {
    const QString norm = colorMode.trimmed().toUpper();
    const QString next = (m_filterColorMode == norm) ? QString() : norm;
    m_filterColorMode = next;
    m_activeSearchQuery.clear();
    commitFilterChange(true);
}

void LibraryController::clearVisualFacets() {
    if (activeFacetCount() == 0) return;
    m_filterExtensions.clear();
    m_filterOrientation.clear();
    m_filterMinWidth = 0;
    m_filterOnlyHdr = false;
    m_filterColorMode.clear();
    m_minRating = 0;
    commitFilterChange(true);
}

QJsonObject LibraryController::buildSnapshotQueryObject(bool includeMeta) const {
    QJsonObject qObj;
    qObj.insert(QStringLiteral("includeMeta"), includeMeta);
    if (!m_similarAssetIds.isEmpty()) {
        qObj.insert(QStringLiteral("assetIds"), QJsonArray::fromStringList(m_similarAssetIds));
        return qObj;
    }
    if (m_activeSection == QStringLiteral("smart") && !m_activeSmartFolderId.isEmpty()) {
        qObj.insert(QStringLiteral("smartFolderId"), m_activeSmartFolderId);
        return qObj;
    }
    if (m_activeSection == QStringLiteral("folder") && !m_activeFolderId.isEmpty()) {
        qObj.insert(QStringLiteral("folderId"), m_activeFolderId);
        qObj.insert(QStringLiteral("includeSubfolders"),
                    m_shellCtrl != nullptr ? m_shellCtrl->showSubfolderContents() : true);
    } else if (m_activeSection == QStringLiteral("orphans")) {
        qObj.insert(QStringLiteral("onlyOrphans"), true);
    } else if (m_activeSection == QStringLiteral("untagged")) {
        qObj.insert(QStringLiteral("untagged"), true);
    } else if (m_activeSection == QStringLiteral("trash")) {
        qObj.insert(QStringLiteral("onlyTrashed"), true);
    }
    if (!m_activeSearchQuery.isEmpty() && m_activeSection != QStringLiteral("trash")) {
        qObj.insert(QStringLiteral("searchQuery"), m_activeSearchQuery);
        return qObj;
    }
    if (!m_activeTagIds.isEmpty() && m_activeSection != QStringLiteral("trash")) {
        qObj.insert(QStringLiteral("tagIds"), QJsonArray::fromStringList(m_activeTagIds));
        qObj.insert(QStringLiteral("tagMode"), m_tagMatchMode);
    }
    if (m_minRating > 0 && m_activeSection != QStringLiteral("trash")) {
        qObj.insert(QStringLiteral("minRating"), m_minRating);
    }
    if (m_activeSection != QStringLiteral("trash")) {
        if (!m_filterExtensions.isEmpty()) {
            qObj.insert(QStringLiteral("extensions"), QJsonArray::fromStringList(m_filterExtensions));
        }
        if (!m_filterOrientation.isEmpty()) {
            qObj.insert(QStringLiteral("orientation"), m_filterOrientation);
        }
        if (m_filterMinWidth > 0) {
            qObj.insert(QStringLiteral("minWidth"), m_filterMinWidth);
        }
        if (m_filterOnlyHdr) {
            qObj.insert(QStringLiteral("onlyHdr"), true);
        }
        if (!m_filterColorMode.isEmpty()) {
            qObj.insert(QStringLiteral("colorMode"), m_filterColorMode);
        }
    }
    qObj.insert(QStringLiteral("sortField"), m_sortField);
    qObj.insert(QStringLiteral("sortOrder"), m_sortOrder);
    if (m_sortField == QStringLiteral("random")) {
        qObj.insert(QStringLiteral("randomSeed"), static_cast<qint64>(m_randomSeed & 0x7FFF'FFFF'FFFF'FFFFULL));
    }
    return qObj;
}

void LibraryController::applySnapshotSearchMeta(const QJsonObject& obj, bool metaIncluded) {
    if (metaIncluded) {
        const QJsonArray sfArr = obj.value(QStringLiteral("smartFolders")).toArray();
        QVariantList parsedSf;
        parsedSf.reserve(sfArr.size());
        for (const QJsonValue& sv : sfArr) {
            if (sv.isObject()) {
                parsedSf.append(sv.toObject().toVariantMap());
            }
        }
        m_smartFolders = std::move(parsedSf);

        const QJsonArray bArr = obj.value(QStringLiteral("boards")).toArray();
        QVariantList parsedBoards;
        parsedBoards.reserve(bArr.size());
        for (const QJsonValue& bv : bArr) {
            if (bv.isObject()) {
                parsedBoards.append(bv.toObject().toVariantMap());
            }
        }
        m_boards = std::move(parsedBoards);
    }

    const QJsonValue totalVal = obj.value(QStringLiteral("searchTotal"));
    m_searchTotal = totalVal.isDouble() ? totalVal.toInt() : 0;
    m_searchScope = obj.value(QStringLiteral("searchScope")).toString();
    m_searchScopeLabel = obj.value(QStringLiteral("searchScopeLabel")).toString();
    m_searchError = obj.value(QStringLiteral("searchError")).toString();

    QStringList issues;
    const QJsonArray issArr = obj.value(QStringLiteral("searchIssues")).toArray();
    issues.reserve(issArr.size());
    for (const QJsonValue& iv : issArr) {
        if (iv.isString()) {
            issues.append(iv.toString());
        }
    }
    m_searchIssues = std::move(issues);
}

void LibraryController::toggleTagFilter(const QString& tagId) {
    if (tagId.isEmpty()) {
        return;
    }
    if (m_activeTagIds.contains(tagId)) {
        m_activeTagIds.removeAll(tagId);
    } else {
        m_activeTagIds.append(tagId);
    }
    if (m_activeSection == QStringLiteral("trash") ||
        m_activeSection == QStringLiteral("untagged") ||
        m_activeSection == QStringLiteral("smart")) {
        m_activeSection = QStringLiteral("all");
        m_activeFolderId.clear();
        m_activeSmartFolderId.clear();
    }
    m_activeSearchQuery.clear();
    commitFilterChange(true);
}

void LibraryController::clearTagFilters() {
    if (m_activeTagIds.isEmpty()) {
        return;
    }
    m_activeTagIds.clear();
    commitFilterChange(true);
}

void LibraryController::setTagMatchMode(const QString& mode) {
    const QString norm =
        (mode == QStringLiteral("and")) ? QStringLiteral("and") : QStringLiteral("or");
    if (m_tagMatchMode == norm) {
        return;
    }
    m_tagMatchMode = norm;
    if (!m_activeTagIds.isEmpty()) {
        commitFilterChange(false);
    } else if (m_filterBatchDepth == 0) {
        emit filterChanged();
    } else {
        m_filterBatchDirty = true;
    }
}

void LibraryController::setMinRating(int rating) {
    const int clamped = std::clamp(rating, 0, 5);
    if (m_minRating == clamped) {
        return;
    }
    m_minRating = clamped;
    m_activeSearchQuery.clear();
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    if (m_activeSection == QStringLiteral("smart") || m_activeSection == QStringLiteral("trash")) {
        m_activeSection = QStringLiteral("all");
        m_activeFolderId.clear();
        m_activeSmartFolderId.clear();
    }
    commitFilterChange(true);
}

QStringList LibraryController::assetIdsForIndices(const QVariantList& indices) const {
    QStringList out;
    out.reserve(indices.size());
    for (const QVariant& v : indices) {
        const int idx = v.toInt();
        if (idx >= 0 && static_cast<size_t>(idx) < m_assets.size()) {
            out.append(m_assets[static_cast<size_t>(idx)].id);
        }
    }
    return out;
}

QString LibraryController::folderIdAtVisibleRow(int row) const {
    return m_folderModel.folderIdAtVisibleRow(row);
}

QVariantMap LibraryController::folderInfoAtVisibleRow(int row) const {
    return m_folderModel.folderInfoAtVisibleRow(row);
}

int LibraryController::inlineDraftRowIndex() const {
    return m_folderModel.inlineDraftRowIndex();
}

QVariantMap LibraryController::assetById(const QString& assetId) const {
    const auto it = m_assetIndexById.constFind(assetId);
    if (it != m_assetIndexById.constEnd()) {
        return assetAt(static_cast<int>(it.value()));
    }
    return {};
}

}  // namespace miaopic
