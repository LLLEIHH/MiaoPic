#include "controllers/LibraryController.h"

#include <QDateTime>
#include <QJsonArray>
#include <QJsonObject>

#include <algorithm>

#include "controllers/AppShellController.h"

namespace miaopic {

void LibraryController::leaveNonFilterableSection(bool includeUntagged) {
    if (m_nav.section == QStringLiteral("smart") || m_nav.section == QStringLiteral("trash") ||
        (includeUntagged && m_nav.section == QStringLiteral("untagged"))) {
        m_nav.section = QStringLiteral("all");
        m_nav.folderId.clear();
        m_nav.smartFolderId.clear();
    }
}

void LibraryController::clearSearchMeta() {
    m_searchScopeLabel.clear();
    m_searchTotal = 0;
    m_searchIssues.clear();
    m_searchError.clear();
}

void LibraryController::resetFilterState() {
    NavHistoryEntry next;
    next.tagMatchMode = m_nav.tagMatchMode;
    next.sortField = m_nav.sortField;
    next.sortOrder = m_nav.sortOrder;
    m_nav = std::move(next);
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    m_similarMode.clear();
    m_similarVisibleLimit = 0;
    clearSearchMeta();
}

void LibraryController::commitFilterChange(bool recordHistory) {
    if (m_filterBatchDepth > 0) {
        m_filterBatchDirty = true;
        m_filterBatchRecordHistory = m_filterBatchRecordHistory || recordHistory;
        return;
    }
    if (recordHistory) recordNavHistory();
    emit filterChanged();
    refreshViewOnly();
}

void LibraryController::endFilterBatch() {
    if (m_filterBatchDepth <= 0) return;
    if (--m_filterBatchDepth == 0 && m_filterBatchDirty) {
        const bool shouldRecord = m_filterBatchRecordHistory;
        m_filterBatchDirty = false;
        m_filterBatchRecordHistory = false;
        commitFilterChange(shouldRecord);
    }
}

void LibraryController::resetAllFilters() {
    if (m_nav.section == QStringLiteral("all") && m_nav.folderId.isEmpty() &&
        m_nav.smartFolderId.isEmpty() && m_nav.searchQuery.isEmpty() &&
        m_similarAssetIds.isEmpty() && m_nav.tagIds.isEmpty() && activeFacetCount() == 0) {
        return;
    }
    resetFilterState();
    commitFilterChange(true);
}

int LibraryController::activeFacetCount() const noexcept {
    return static_cast<int>(m_nav.filterExtensions.size()) +
           (!m_nav.filterOrientation.isEmpty() ? 1 : 0) + (m_nav.filterMinWidth > 0 ? 1 : 0) +
           (m_nav.filterOnlyHdr ? 1 : 0) + (!m_nav.filterColorMode.isEmpty() ? 1 : 0) +
           (m_nav.minRating > 0 ? 1 : 0);
}

void LibraryController::recordNavHistory() {
    if (m_restoringHistory) return;
    if (m_historyIndex >= 0 && m_historyIndex < static_cast<int>(m_history.size()) &&
        m_history[static_cast<size_t>(m_historyIndex)] == m_nav) {
        return;
    }
    if (m_historyIndex + 1 < static_cast<int>(m_history.size())) {
        m_history.resize(static_cast<size_t>(m_historyIndex + 1));
    }
    m_history.push_back(m_nav);
    if (m_history.size() > 64) m_history.erase(m_history.begin());
    m_historyIndex = static_cast<int>(m_history.size()) - 1;
    emit historyChanged();
}

void LibraryController::applyNavState(const NavHistoryEntry& st) {
    m_restoringHistory = true;
    m_nav = st;
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    m_similarMode.clear();
    m_similarVisibleLimit = 0;
    m_restoringHistory = false;
    if (st.section == QStringLiteral("folder") && !st.folderId.isEmpty()) {
        recordRecentFolder(st.folderId);
    }
    emit filterChanged();
    emit historyChanged();
    refreshViewOnly();
}

void LibraryController::selectSmartFolder(const QString& smartFolderId) {
    const QString id = smartFolderId.trimmed();
    if (id.isEmpty()) return;
    m_nav.section = QStringLiteral("smart");
    m_nav.folderId.clear();
    m_nav.smartFolderId = id;
    m_nav.searchQuery.clear();
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    m_similarMode.clear();
    m_similarVisibleLimit = 0;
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
    if (m_nav.searchQuery == trimmed && m_nav.section != QStringLiteral("smart")) return;
    leaveNonFilterableSection();
    m_nav.searchQuery = trimmed;
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    m_similarMode.clear();
    m_similarVisibleLimit = 0;
    commitFilterChange(true);
}

void LibraryController::setSimilarFilter(const QStringList& assetIds, const QString& label,
                                         const QString& mode) {
    m_similarAssetIds = assetIds;
    m_similarLabel = label;
    m_similarMode = mode.trimmed().isEmpty() ? QStringLiteral("similar") : mode.trimmed();
    m_similarVisibleLimit = std::min<qsizetype>(m_similarAssetIds.size(), kSimilarInitialPageSize);
    m_nav.searchQuery.clear();
    m_nav.smartFolderId.clear();
    leaveNonFilterableSection();
    commitFilterChange(false);
}

void LibraryController::clearSimilarFilter() {
    if (m_similarAssetIds.isEmpty()) return;
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    m_similarMode.clear();
    m_similarVisibleLimit = 0;
    commitFilterChange(false);
}

void LibraryController::clearSearchQuery() {
    const bool wasSmart =
        (m_nav.section == QStringLiteral("smart") || !m_nav.smartFolderId.isEmpty());
    if (m_nav.searchQuery.isEmpty() && !wasSmart) return;
    m_nav.searchQuery.clear();
    if (wasSmart) {
        m_nav.section = QStringLiteral("all");
        m_nav.smartFolderId.clear();
    }
    clearSearchMeta();
    commitFilterChange(true);
}

void LibraryController::setSort(const QString& field, const QString& order) {
    const QString normField =
        field.trimmed().isEmpty() ? QStringLiteral("importedAt") : field.trimmed();
    QString normOrder = order.trimmed().toLower();
    if (normOrder != QStringLiteral("asc") && normOrder != QStringLiteral("desc")) {
        normOrder =
            (normField == QStringLiteral("name")) ? QStringLiteral("asc") : QStringLiteral("desc");
    }
    if (normField == QStringLiteral("random")) {
        m_randomSeed = static_cast<uint64_t>(QDateTime::currentMSecsSinceEpoch()) ^
                       (m_randomSeed * 6364136223846793005ULL + 1ULL);
    }
    if (m_nav.sortField == normField && m_nav.sortOrder == normOrder &&
        normField != QStringLiteral("random")) {
        return;
    }
    m_nav.sortField = normField;
    m_nav.sortOrder = normOrder;
    commitFilterChange(true);
}

void LibraryController::toggleSortOrder() {
    if (m_nav.sortField == QStringLiteral("random")) {
        shuffleGallery();
        return;
    }
    m_nav.sortOrder =
        (m_nav.sortOrder == QStringLiteral("asc")) ? QStringLiteral("desc") : QStringLiteral("asc");
    commitFilterChange(true);
}

void LibraryController::shuffleGallery() {
    m_nav.sortField = QStringLiteral("random");
    m_nav.sortOrder = QStringLiteral("desc");
    m_randomSeed = static_cast<uint64_t>(QDateTime::currentMSecsSinceEpoch()) ^
                   (m_randomSeed * 2862933555777941757ULL + 3037000493ULL);
    commitFilterChange(true);
}

void LibraryController::toggleExtensionFilter(const QString& ext) {
    const QString norm = ext.trimmed().toLower();
    if (norm.isEmpty()) return;
    if (m_nav.filterExtensions.contains(norm)) {
        m_nav.filterExtensions.removeAll(norm);
    } else {
        m_nav.filterExtensions.append(norm);
    }
    m_nav.searchQuery.clear();
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    m_similarMode.clear();
    m_similarVisibleLimit = 0;
    leaveNonFilterableSection();
    commitFilterChange(true);
}

void LibraryController::setFilterOrientation(const QString& orientation) {
    const QString norm = orientation.trimmed().toLower();
    m_nav.filterOrientation = (m_nav.filterOrientation == norm) ? QString() : norm;
    m_nav.searchQuery.clear();
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    m_similarMode.clear();
    m_similarVisibleLimit = 0;
    leaveNonFilterableSection();
    commitFilterChange(true);
}

void LibraryController::setFilterMinWidth(int minWidth) {
    const int clamped = std::max(0, minWidth);
    m_nav.filterMinWidth = (m_nav.filterMinWidth == clamped) ? 0 : clamped;
    m_nav.searchQuery.clear();
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    m_similarMode.clear();
    m_similarVisibleLimit = 0;
    leaveNonFilterableSection();
    commitFilterChange(true);
}

void LibraryController::setFilterOnlyHdr(bool onlyHdr) {
    if (m_nav.filterOnlyHdr == onlyHdr) return;
    m_nav.filterOnlyHdr = onlyHdr;
    m_nav.searchQuery.clear();
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    m_similarMode.clear();
    m_similarVisibleLimit = 0;
    leaveNonFilterableSection();
    commitFilterChange(true);
}

void LibraryController::setFilterColorMode(const QString& colorMode) {
    const QString norm = colorMode.trimmed().toUpper();
    m_nav.filterColorMode = (m_nav.filterColorMode == norm) ? QString() : norm;
    m_nav.searchQuery.clear();
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    m_similarMode.clear();
    m_similarVisibleLimit = 0;
    leaveNonFilterableSection();
    commitFilterChange(true);
}

bool LibraryController::collapseStacks() const noexcept {
    return m_shellCtrl != nullptr ? m_shellCtrl->collapseStacks() : m_collapseStacks;
}

void LibraryController::setCollapseStacks(bool collapse) {
    if (m_shellCtrl != nullptr) {
        if (m_shellCtrl->collapseStacks() == collapse) {
            if (!m_expandedStackIds.isEmpty() || !m_collapsedStackIds.isEmpty()) {
                m_expandedStackIds.clear();
                m_collapsedStackIds.clear();
                emit stackExpansionChanged();
                if (m_libraryOpen && m_nav.section != QStringLiteral("trash") &&
                    m_similarAssetIds.isEmpty()) {
                    refreshViewOnly();
                }
            }
            return;
        }
        m_shellCtrl->setCollapseStacks(collapse);
        return;
    }
    const bool hadOverrides = !m_expandedStackIds.isEmpty() || !m_collapsedStackIds.isEmpty();
    if (m_collapseStacks == collapse && !hadOverrides) return;
    m_collapseStacks = collapse;
    m_expandedStackIds.clear();
    m_collapsedStackIds.clear();
    if (hadOverrides) emit stackExpansionChanged();
    commitFilterChange(false);
}

bool LibraryController::isStackCollapsed(const QString& stackId) const {
    const QString sid = stackId.trimmed();
    if (sid.isEmpty() || !m_similarAssetIds.isEmpty() ||
        m_nav.section == QStringLiteral("trash")) {
        return false;
    }
    return collapseStacks() ? !m_expandedStackIds.contains(sid)
                            : m_collapsedStackIds.contains(sid);
}

void LibraryController::expandStackInline(const QString& stackId) {
    const QString sid = stackId.trimmed();
    if (sid.isEmpty()) return;
    bool changed = false;
    if (collapseStacks()) {
        if (!m_expandedStackIds.contains(sid)) {
            m_expandedStackIds.append(sid);
            changed = true;
        }
        if (m_collapsedStackIds.removeAll(sid) > 0) changed = true;
    } else {
        if (m_collapsedStackIds.removeAll(sid) > 0) changed = true;
    }
    if (!changed) return;
    emit stackExpansionChanged();
    if (m_libraryOpen && m_nav.section != QStringLiteral("trash") && m_similarAssetIds.isEmpty()) {
        refreshViewOnly();
    }
}

void LibraryController::collapseStackInline(const QString& stackId) {
    const QString sid = stackId.trimmed();
    if (sid.isEmpty()) return;
    bool changed = false;
    if (collapseStacks()) {
        if (m_expandedStackIds.removeAll(sid) > 0) changed = true;
    } else {
        if (!m_collapsedStackIds.contains(sid)) {
            m_collapsedStackIds.append(sid);
            changed = true;
        }
        if (m_expandedStackIds.removeAll(sid) > 0) changed = true;
    }
    if (!changed) return;
    emit stackExpansionChanged();
    if (m_libraryOpen && m_nav.section != QStringLiteral("trash") && m_similarAssetIds.isEmpty()) {
        refreshViewOnly();
    }
}

void LibraryController::clearStackInlineOverride(const QString& stackId) {
    const QString sid = stackId.trimmed();
    if (sid.isEmpty()) return;
    const bool removedExp = m_expandedStackIds.removeAll(sid) > 0;
    const bool removedCol = m_collapsedStackIds.removeAll(sid) > 0;
    if (removedExp || removedCol) emit stackExpansionChanged();
}

void LibraryController::clearVisualFacets() {
    if (activeFacetCount() == 0) return;
    m_nav.filterExtensions.clear();
    m_nav.filterOrientation.clear();
    m_nav.filterMinWidth = 0;
    m_nav.filterOnlyHdr = false;
    m_nav.filterColorMode.clear();
    m_nav.minRating = 0;
    commitFilterChange(true);
}

QJsonObject LibraryController::buildSnapshotQueryObject(bool includeMeta) const {
    auto applyStackParams = [this](QJsonObject& obj) {
        if (collapseStacks()) {
            obj.insert(QStringLiteral("collapseStacks"), true);
            if (!m_expandedStackIds.isEmpty()) {
                obj.insert(QStringLiteral("expandedStackIds"),
                           QJsonArray::fromStringList(m_expandedStackIds));
            }
        } else if (!m_collapsedStackIds.isEmpty()) {
            obj.insert(QStringLiteral("collapsedStackIds"),
                       QJsonArray::fromStringList(m_collapsedStackIds));
        }
    };
    QJsonObject qObj{{QStringLiteral("includeMeta"), includeMeta}};
    if (!m_similarAssetIds.isEmpty()) {
        const qsizetype sliceLen = std::max<qsizetype>(
            1, std::min<qsizetype>(m_similarAssetIds.size(), m_similarVisibleLimit));
        qObj.insert(QStringLiteral("assetIds"),
                    QJsonArray::fromStringList(m_similarAssetIds.mid(0, sliceLen)));
        return qObj;
    }
    if (m_nav.section == QStringLiteral("smart") && !m_nav.smartFolderId.isEmpty()) {
        qObj.insert(QStringLiteral("smartFolderId"), m_nav.smartFolderId);
        applyStackParams(qObj);
        return qObj;
    }
    if (m_nav.section == QStringLiteral("folder") && !m_nav.folderId.isEmpty()) {
        qObj.insert(QStringLiteral("folderId"), m_nav.folderId);
        qObj.insert(QStringLiteral("includeSubfolders"),
                    m_shellCtrl != nullptr ? m_shellCtrl->showSubfolderContents() : true);
    } else if (m_nav.section == QStringLiteral("orphans")) {
        qObj.insert(QStringLiteral("onlyOrphans"), true);
    } else if (m_nav.section == QStringLiteral("untagged")) {
        qObj.insert(QStringLiteral("untagged"), true);
    } else if (m_nav.section == QStringLiteral("trash")) {
        qObj.insert(QStringLiteral("onlyTrashed"), true);
    }
    if (m_nav.section != QStringLiteral("trash")) {
        if (!m_nav.searchQuery.isEmpty()) {
            qObj.insert(QStringLiteral("searchQuery"), m_nav.searchQuery);
            applyStackParams(qObj);
            return qObj;
        }
        if (!m_nav.tagIds.isEmpty()) {
            qObj.insert(QStringLiteral("tagIds"), QJsonArray::fromStringList(m_nav.tagIds));
            qObj.insert(QStringLiteral("tagMode"), m_nav.tagMatchMode);
        }
        if (m_nav.minRating > 0) qObj.insert(QStringLiteral("minRating"), m_nav.minRating);
        if (!m_nav.filterExtensions.isEmpty()) {
            qObj.insert(QStringLiteral("extensions"), QJsonArray::fromStringList(m_nav.filterExtensions));
        }
        if (!m_nav.filterOrientation.isEmpty()) {
            qObj.insert(QStringLiteral("orientation"), m_nav.filterOrientation);
        }
        if (m_nav.filterMinWidth > 0) qObj.insert(QStringLiteral("minWidth"), m_nav.filterMinWidth);
        if (m_nav.filterOnlyHdr) qObj.insert(QStringLiteral("onlyHdr"), true);
        if (!m_nav.filterColorMode.isEmpty()) {
            qObj.insert(QStringLiteral("colorMode"), m_nav.filterColorMode);
        }
        applyStackParams(qObj);
    }
    qObj.insert(QStringLiteral("sortField"), m_nav.sortField);
    qObj.insert(QStringLiteral("sortOrder"), m_nav.sortOrder);
    if (m_nav.sortField == QStringLiteral("random")) {
        qObj.insert(QStringLiteral("randomSeed"),
                    static_cast<qint64>(m_randomSeed & 0x7FFF'FFFF'FFFF'FFFFULL));
    }
    return qObj;
}

void LibraryController::applySnapshotSearchMeta(const QJsonObject& obj, bool metaIncluded) {
    if (metaIncluded) {
        m_smartFolders =
            JsonUtil::toVariantMapList(obj.value(QStringLiteral("smartFolders")).toArray());
        m_boards = JsonUtil::toVariantMapList(obj.value(QStringLiteral("boards")).toArray());
    }
    const QJsonValue totalVal = obj.value(QStringLiteral("searchTotal"));
    m_searchTotal = totalVal.isDouble() ? totalVal.toInt() : 0;
    m_searchScopeLabel = obj.value(QStringLiteral("searchScopeLabel")).toString();
    m_searchError = obj.value(QStringLiteral("searchError")).toString();
    m_searchIssues = JsonUtil::toStringList(obj.value(QStringLiteral("searchIssues")).toArray());
}

void LibraryController::toggleTagFilter(const QString& tagId) {
    if (tagId.isEmpty()) return;
    if (m_nav.tagIds.contains(tagId)) {
        m_nav.tagIds.removeAll(tagId);
    } else {
        m_nav.tagIds.append(tagId);
    }
    leaveNonFilterableSection(true);
    m_nav.searchQuery.clear();
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    m_similarMode.clear();
    m_similarVisibleLimit = 0;
    commitFilterChange(true);
}

void LibraryController::clearTagFilters() {
    if (m_nav.tagIds.isEmpty()) return;
    m_nav.tagIds.clear();
    commitFilterChange(true);
}

void LibraryController::setTagMatchMode(const QString& mode) {
    const QString norm =
        (mode == QStringLiteral("and")) ? QStringLiteral("and") : QStringLiteral("or");
    if (m_nav.tagMatchMode == norm) return;
    m_nav.tagMatchMode = norm;
    if (!m_nav.tagIds.isEmpty()) {
        commitFilterChange(false);
    } else if (m_filterBatchDepth == 0) {
        emit filterChanged();
    } else {
        m_filterBatchDirty = true;
    }
}

void LibraryController::setMinRating(int rating) {
    const int clamped = std::clamp(rating, 0, 5);
    if (m_nav.minRating == clamped) return;
    m_nav.minRating = clamped;
    m_nav.searchQuery.clear();
    m_similarAssetIds.clear();
    m_similarLabel.clear();
    m_similarMode.clear();
    m_similarVisibleLimit = 0;
    leaveNonFilterableSection();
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

QVariantMap LibraryController::assetById(const QString& assetId) const {
    const auto it = m_assetIndexById.constFind(assetId);
    return it != m_assetIndexById.constEnd() ? assetAt(static_cast<int>(it.value())) : QVariantMap{};
}

}  // namespace miaopic
