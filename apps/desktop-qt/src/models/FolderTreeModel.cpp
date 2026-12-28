#include "models/FolderTreeModel.h"

#include <QJsonObject>

#include <algorithm>

namespace miaopic {

FolderTreeModel::FolderTreeModel(QObject* parent) : QAbstractListModel(parent) {}

int FolderTreeModel::rowCount(const QModelIndex& parent) const {
    return parent.isValid() ? 0 : static_cast<int>(m_rows.size());
}

QVariant FolderTreeModel::data(const QModelIndex& index, int role) const {
    if (!index.isValid() || index.row() < 0 || index.row() >= m_rows.size()) return {};
    const VisibleFolderRow& r = m_rows.at(index.row());
    switch (role) {
        case FolderIdRole: return r.id;
        case ParentFolderIdRole: return r.parentId;
        case NameRole: return r.name;
        case DepthRole: return r.depth;
        case AssetCountRole: return r.assetCount;
        case TotalCountRole: return r.totalCount;
        case ColorRole: return r.color;
        case HasChildrenRole: return r.hasChildren;
        case ExpandedRole: return r.expanded;
        case IsLastSiblingRole: return r.isLastSibling;
        case AncestorGuideMaskRole: return r.ancestorGuideMask;
        case IsInlineDraftRole: return r.isInlineDraft;
        default: return {};
    }
}

QHash<int, QByteArray> FolderTreeModel::roleNames() const {
    return {
        {FolderIdRole, "folderId"},
        {ParentFolderIdRole, "parentFolderId"},
        {NameRole, "name"},
        {DepthRole, "depth"},
        {AssetCountRole, "assetCount"},
        {TotalCountRole, "totalCount"},
        {ColorRole, "folderColor"},
        {HasChildrenRole, "hasChildren"},
        {ExpandedRole, "expanded"},
        {IsLastSiblingRole, "isLastSibling"},
        {AncestorGuideMaskRole, "ancestorGuideMask"},
        {IsInlineDraftRole, "isInlineDraft"},
    };
}

void FolderTreeModel::setTreeFromJson(const QJsonArray& array) {
    int count = 0;
    QSet<QString> liveIds;
    QVector<FolderTreeNode> parsed;
    parsed.reserve(array.size());
    for (const QJsonValue& val : array) {
        if (val.isObject()) parsed.append(parseNode(val.toObject(), &count, &liveIds));
    }
    m_roots = std::move(parsed);
    m_totalFolders = count;
    if (!m_expandedIds.isEmpty()) m_expandedIds.intersect(liveIds);
    m_flatFoldersDirty = true;
    m_cachedFlatFolders.clear();
    rebuildVisibleRows();
    emit treeChanged();
}

void FolderTreeModel::clear() {
    const bool hadDraft = m_inlineCreateActive;
    beginResetModel();
    m_roots.clear();
    m_rows.clear();
    m_expandedIds.clear();
    m_cachedFlatFolders.clear();
    m_flatFoldersDirty = true;
    m_totalFolders = 0;
    m_inlineCreateActive = false;
    m_inlineCreateParentId.clear();
    m_inlineCreateAfterId.clear();
    m_inlineCreatePrepend = false;
    endResetModel();
    if (hadDraft) emit inlineCreateChanged();
    emit treeChanged();
}

void FolderTreeModel::toggleExpanded(const QString& folderId) {
    if (!folderId.isEmpty()) setExpanded(folderId, !m_expandedIds.contains(folderId));
}

void FolderTreeModel::setExpanded(const QString& folderId, bool expanded) {
    if (folderId.isEmpty() || m_expandedIds.contains(folderId) == expanded) return;
    if (expanded) {
        m_expandedIds.insert(folderId);
    } else {
        m_expandedIds.remove(folderId);
    }
    rebuildVisibleRows();
}

void FolderTreeModel::expandPathToFolder(const QString& folderId) {
    const QString target = folderId.trimmed();
    if (target.isEmpty()) return;
    const qsizetype beforeCount = m_expandedIds.size();
    expandPathTo(m_roots, target);
    m_expandedIds.insert(target);
    if (m_expandedIds.size() != beforeCount) {
        rebuildVisibleRows();
    }
}

void FolderTreeModel::beginInlineCreate(const QString& parentId, const QString& afterFolderId,
                                        bool prepend) {
    m_inlineCreateActive = true;
    m_inlineCreateParentId = parentId.trimmed();
    m_inlineCreateAfterId = prepend ? QString() : afterFolderId.trimmed();
    m_inlineCreatePrepend = prepend;
    if (!m_inlineCreateParentId.isEmpty()) {
        expandPathTo(m_roots, m_inlineCreateParentId);
        m_expandedIds.insert(m_inlineCreateParentId);
    }
    rebuildVisibleRows();
    emit inlineCreateChanged();
}

void FolderTreeModel::cancelInlineCreate() {
    if (!m_inlineCreateActive) return;
    m_inlineCreateActive = false;
    m_inlineCreateParentId.clear();
    m_inlineCreateAfterId.clear();
    m_inlineCreatePrepend = false;
    rebuildVisibleRows();
    emit inlineCreateChanged();
}

QVariantList FolderTreeModel::allFoldersFlat() const {
    if (m_flatFoldersDirty) {
        m_cachedFlatFolders.clear();
        m_cachedFlatFolders.reserve(m_totalFolders);
        appendFlat(m_roots, QString(), 0, m_cachedFlatFolders);
        m_flatFoldersDirty = false;
    }
    return m_cachedFlatFolders;
}

void FolderTreeModel::collectSubtree(const FolderTreeNode& node, QSet<QString>& out) {
    if (!node.id.isEmpty()) out.insert(node.id);
    for (const FolderTreeNode& child : node.children) collectSubtree(child, out);
}

const FolderTreeNode* FolderTreeModel::findNode(const QVector<FolderTreeNode>& nodes,
                                                const QString& targetId) {
    for (const FolderTreeNode& n : nodes) {
        if (n.id == targetId) return &n;
        if (const FolderTreeNode* hit = findNode(n.children, targetId); hit != nullptr) return hit;
    }
    return nullptr;
}

bool FolderTreeModel::findParentId(const QVector<FolderTreeNode>& nodes,
                                   const QString& currentParentId, const QString& targetId,
                                   QString* outParentId) {
    for (const FolderTreeNode& n : nodes) {
        if (n.id == targetId) {
            if (outParentId != nullptr) *outParentId = currentParentId;
            return true;
        }
        if (findParentId(n.children, n.id, targetId, outParentId)) return true;
    }
    return false;
}

bool FolderTreeModel::reorderInList(QVector<FolderTreeNode>& nodes, const QString& folderId,
                                    const QString& beforeFolderId) {
    qsizetype srcIdx = -1;
    for (qsizetype i = 0; i < nodes.size(); ++i) {
        if (nodes.at(i).id == folderId) {
            srcIdx = i;
            break;
        }
    }
    if (srcIdx >= 0) {
        if (beforeFolderId.isEmpty()) {
            if (srcIdx == nodes.size() - 1) return false;
            FolderTreeNode moved = std::move(nodes[srcIdx]);
            nodes.removeAt(srcIdx);
            nodes.append(std::move(moved));
            return true;
        }
        qsizetype dstIdx = -1;
        for (qsizetype i = 0; i < nodes.size(); ++i) {
            if (nodes.at(i).id == beforeFolderId) {
                dstIdx = i;
                break;
            }
        }
        if (dstIdx < 0 || dstIdx == srcIdx || dstIdx == srcIdx + 1) return false;
        FolderTreeNode moved = std::move(nodes[srcIdx]);
        nodes.removeAt(srcIdx);
        const qsizetype insertIdx = (srcIdx < dstIdx) ? (dstIdx - 1) : dstIdx;
        nodes.insert(insertIdx, std::move(moved));
        return true;
    }
    for (FolderTreeNode& n : nodes) {
        if (reorderInList(n.children, folderId, beforeFolderId)) return true;
    }
    return false;
}

QSet<QString> FolderTreeModel::subtreeIds(const QString& rootFolderId) const {
    QSet<QString> ids;
    if (rootFolderId.isEmpty()) return ids;
    ids.insert(rootFolderId);
    if (const FolderTreeNode* root = findNode(m_roots, rootFolderId); root != nullptr) {
        collectSubtree(*root, ids);
    }
    return ids;
}

QString FolderTreeModel::parentFolderIdOf(const QString& folderId) const {
    if (folderId.isEmpty()) return {};
    QString parentId;
    if (findParentId(m_roots, QString(), folderId, &parentId)) return parentId;
    return {};
}

QVariantList FolderTreeModel::siblingRowBlocks(const QString& parentFolderId) const {
    QVariantList out;
    const qsizetype n = m_rows.size();
    for (qsizetype i = 0; i < n; ++i) {
        const VisibleFolderRow& r = m_rows.at(i);
        if (r.isInlineDraft || r.parentId != parentFolderId) continue;
        qsizetype end = i;
        while (end + 1 < n && m_rows.at(end + 1).depth > r.depth) {
            ++end;
        }
        out.append(QVariantMap{
            {QStringLiteral("folderId"), r.id},
            {QStringLiteral("startRow"), static_cast<int>(i)},
            {QStringLiteral("endRow"), static_cast<int>(end)},
        });
    }
    return out;
}

bool FolderTreeModel::reorderSibling(const QString& folderId, const QString& beforeFolderId) {
    const QString fid = folderId.trimmed();
    const QString bid = beforeFolderId.trimmed();
    if (fid.isEmpty() || fid == bid) return false;
    if (!reorderInList(m_roots, fid, bid)) return false;
    m_flatFoldersDirty = true;
    m_cachedFlatFolders.clear();
    rebuildVisibleRows();
    emit treeChanged();
    return true;
}

QString FolderTreeModel::folderIdAtVisibleRow(int row) const {
    if (row < 0 || row >= m_rows.size()) return {};
    const VisibleFolderRow& r = m_rows.at(row);
    return r.isInlineDraft ? QString() : r.id;
}

QVariantMap FolderTreeModel::folderInfoAtVisibleRow(int row) const {
    if (row < 0 || row >= m_rows.size() || m_rows.at(row).isInlineDraft) return {};
    const VisibleFolderRow& r = m_rows.at(row);
    return {
        {QStringLiteral("valid"), true},
        {QStringLiteral("folderId"), r.id},
        {QStringLiteral("parentFolderId"), r.parentId},
        {QStringLiteral("name"), r.name},
        {QStringLiteral("color"), r.color},
        {QStringLiteral("depth"), r.depth},
        {QStringLiteral("hasChildren"), r.hasChildren},
        {QStringLiteral("expanded"), r.expanded},
    };
}

int FolderTreeModel::inlineDraftRowIndex() const noexcept {
    for (int i = 0; i < m_rows.size(); ++i) {
        if (m_rows.at(i).isInlineDraft) return i;
    }
    return -1;
}

void FolderTreeModel::appendFlat(const QVector<FolderTreeNode>& nodes, const QString& parentId,
                                 int depth, QVariantList& out) {
    for (const FolderTreeNode& n : nodes) {
        out.append(QVariantMap{
            {QStringLiteral("id"), n.id},
            {QStringLiteral("parentId"), parentId},
            {QStringLiteral("name"), n.name},
            {QStringLiteral("color"), n.color},
            {QStringLiteral("depth"), depth},
            {QStringLiteral("totalCount"), n.totalCount},
            {QStringLiteral("hasChildren"), !n.children.isEmpty()},
        });
        appendFlat(n.children, n.id, depth + 1, out);
    }
}

bool FolderTreeModel::expandPathTo(const QVector<FolderTreeNode>& nodes, const QString& targetId) {
    for (const FolderTreeNode& n : nodes) {
        if (n.id == targetId || expandPathTo(n.children, targetId)) {
            m_expandedIds.insert(n.id);
            return true;
        }
    }
    return false;
}

FolderTreeNode FolderTreeModel::parseNode(const QJsonObject& obj, int* counter,
                                          QSet<QString>* liveIds) {
    ++(*counter);
    FolderTreeNode node;
    node.id = obj.value(QStringLiteral("id")).toString();
    if (liveIds != nullptr && !node.id.isEmpty()) liveIds->insert(node.id);
    node.name = obj.value(QStringLiteral("name")).toString();
    node.color = obj.value(QStringLiteral("color")).toString();
    node.assetCount = obj.value(QStringLiteral("assetCount")).toInt();
    node.totalCount = obj.value(QStringLiteral("totalCount")).toInt();

    const QJsonArray children = obj.value(QStringLiteral("children")).toArray();
    node.children.reserve(children.size());
    for (const QJsonValue& childVal : children) {
        if (childVal.isObject()) {
            node.children.append(parseNode(childVal.toObject(), counter, liveIds));
        }
    }
    return node;
}

void FolderTreeModel::rebuildVisibleRows() {
    QVector<VisibleFolderRow> nextRows;
    nextRows.reserve(std::max<qsizetype>(m_rows.size(), m_roots.size()));
    appendVisible(m_roots, {}, 0, 0, m_inlineCreateActive && m_inlineCreateParentId.isEmpty(),
                  nextRows);
    if (nextRows == m_rows) return;

    auto sameIdentity = [](const VisibleFolderRow& a, const VisibleFolderRow& b) noexcept {
        return a.id == b.id && a.isInlineDraft == b.isInlineDraft;
    };

    const qsizetype oldN = m_rows.size();
    const qsizetype newN = nextRows.size();
    const qsizetype minN = std::min(oldN, newN);
    qsizetype prefix = 0;
    while (prefix < minN && sameIdentity(m_rows.at(prefix), nextRows.at(prefix))) ++prefix;
    qsizetype suffix = 0;
    while (suffix < minN - prefix &&
           sameIdentity(m_rows.at(oldN - 1 - suffix), nextRows.at(newN - 1 - suffix))) {
        ++suffix;
    }

    if (prefix == 0 && suffix == 0 && oldN > 0 && newN > 0) {
        beginResetModel();
        m_rows = std::move(nextRows);
        endResetModel();
        return;
    }

    const qsizetype oldMid = oldN - prefix - suffix;
    const qsizetype newMid = newN - prefix - suffix;
    if (oldMid > 0) {
        beginRemoveRows(QModelIndex(), static_cast<int>(prefix),
                        static_cast<int>(prefix + oldMid - 1));
        m_rows.erase(m_rows.begin() + prefix, m_rows.begin() + prefix + oldMid);
        endRemoveRows();
    }
    if (newMid > 0) {
        beginInsertRows(QModelIndex(), static_cast<int>(prefix),
                        static_cast<int>(prefix + newMid - 1));
        QVector<VisibleFolderRow> updated;
        updated.reserve(newN);
        for (qsizetype i = 0; i < prefix; ++i) updated.append(std::move(m_rows[i]));
        for (qsizetype i = 0; i < newMid; ++i) updated.append(nextRows.at(prefix + i));
        for (qsizetype i = prefix; i < m_rows.size(); ++i) updated.append(std::move(m_rows[i]));
        m_rows = std::move(updated);
        endInsertRows();
    }

    auto patchRange = [this, &nextRows](qsizetype start, qsizetype end) {
        qsizetype runStart = -1;
        for (qsizetype i = start; i < end; ++i) {
            if (!(m_rows.at(i) == nextRows.at(i))) {
                m_rows[i] = nextRows.at(i);
                if (runStart < 0) runStart = i;
            } else if (runStart >= 0) {
                emit dataChanged(index(static_cast<int>(runStart)), index(static_cast<int>(i - 1)));
                runStart = -1;
            }
        }
        if (runStart >= 0) {
            emit dataChanged(index(static_cast<int>(runStart)), index(static_cast<int>(end - 1)));
        }
    };
    patchRange(0, prefix);
    patchRange(newN - suffix, newN);
}

void FolderTreeModel::appendVisible(const QVector<FolderTreeNode>& nodes, const QString& parentId,
                                    int depth, int ancestorMask, bool hasDraftAtLevel,
                                    QVector<VisibleFolderRow>& out) {
    int draftSlot = -1;
    if (hasDraftAtLevel) {
        if (m_inlineCreatePrepend) {
            draftSlot = 0;
        } else if (!m_inlineCreateAfterId.isEmpty()) {
            int found = -1;
            for (int i = 0; i < nodes.size(); ++i) {
                if (nodes.at(i).id == m_inlineCreateAfterId) {
                    found = i;
                    break;
                }
            }
            draftSlot = (found >= 0) ? (found + 1) : static_cast<int>(nodes.size());
        } else {
            draftSlot = static_cast<int>(nodes.size());
        }
    }

    auto emitDraft = [&](bool draftIsLast) {
        out.append(VisibleFolderRow{QStringLiteral("__inline_new__"), parentId, {}, {}, depth, 0, 0,
                                    false, false, draftIsLast, ancestorMask, true});
    };

    if (draftSlot == 0) {
        emitDraft(nodes.isEmpty());
    }
    for (int i = 0; i < nodes.size(); ++i) {
        const FolderTreeNode& n = nodes.at(i);
        const bool childHasDraft = m_inlineCreateActive && m_inlineCreateParentId == n.id;
        const bool hasKids = !n.children.isEmpty() || childHasDraft;
        const bool isExpanded = hasKids && (m_expandedIds.contains(n.id) || childHasDraft);
        const bool isLast = (draftSlot > i) ? false : (i == nodes.size() - 1);

        out.append(VisibleFolderRow{n.id, parentId, n.name, n.color, depth, n.assetCount,
                                    n.totalCount, hasKids, isExpanded, isLast, ancestorMask, false});
        if (isExpanded) {
            const int nextMask =
                (!isLast && depth < 30) ? (ancestorMask | (1 << depth)) : ancestorMask;
            appendVisible(n.children, n.id, depth + 1, nextMask, childHasDraft, out);
        }
        if (draftSlot == i + 1) {
            emitDraft(i == nodes.size() - 1);
        }
    }
}

}  // namespace miaopic
