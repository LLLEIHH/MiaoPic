#include "models/FolderTreeModel.h"

#include <QJsonObject>

namespace miaopic {

FolderTreeModel::FolderTreeModel(QObject* parent) : QAbstractListModel(parent) {}

int FolderTreeModel::rowCount(const QModelIndex& parent) const {
    if (parent.isValid()) {
        return 0;
    }
    return static_cast<int>(m_rows.size());
}

QVariant FolderTreeModel::data(const QModelIndex& index, int role) const {
    if (!index.isValid() || index.row() < 0 || index.row() >= m_rows.size()) {
        return {};
    }
    const VisibleFolderRow& row = m_rows.at(index.row());
    switch (role) {
        case FolderIdRole:
            return row.id;
        case ParentFolderIdRole:
            return row.parentId;
        case NameRole:
            return row.name;
        case DepthRole:
            return row.depth;
        case AssetCountRole:
            return row.assetCount;
        case TotalCountRole:
            return row.totalCount;
        case ColorRole:
            return row.color;
        case HasChildrenRole:
            return row.hasChildren;
        case ExpandedRole:
            return row.expanded;
        case IsLastSiblingRole:
            return row.isLastSibling;
        case AncestorGuideMaskRole:
            return row.ancestorGuideMask;
        case IsInlineDraftRole:
            return row.isInlineDraft;
        default:
            return {};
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
    QVector<FolderTreeNode> parsed;
    parsed.reserve(array.size());
    for (const QJsonValue& val : array) {
        if (val.isObject()) {
            parsed.append(parseNode(val.toObject(), &count));
        }
    }

    m_roots = std::move(parsed);
    m_totalFolders = count;
    rebuildVisibleRows();
    emit treeChanged();
}

void FolderTreeModel::clear() {
    const bool hadDraft = m_inlineCreateActive;
    beginResetModel();
    m_roots.clear();
    m_rows.clear();
    m_expandedIds.clear();
    m_totalFolders = 0;
    m_inlineCreateActive = false;
    m_inlineCreateParentId.clear();
    endResetModel();
    if (hadDraft) {
        emit inlineCreateChanged();
    }
    emit treeChanged();
}

void FolderTreeModel::toggleExpanded(const QString& folderId) {
    if (folderId.isEmpty()) {
        return;
    }
    if (m_expandedIds.contains(folderId)) {
        m_expandedIds.remove(folderId);
    } else {
        m_expandedIds.insert(folderId);
    }
    rebuildVisibleRows();
}

void FolderTreeModel::setExpanded(const QString& folderId, bool expanded) {
    if (folderId.isEmpty()) {
        return;
    }
    const bool currently = m_expandedIds.contains(folderId);
    if (currently == expanded) {
        return;
    }
    if (expanded) {
        m_expandedIds.insert(folderId);
    } else {
        m_expandedIds.remove(folderId);
    }
    rebuildVisibleRows();
}

void FolderTreeModel::expandAll() {
    m_expandedIds.clear();
    collectExpandableIds(m_roots);
    rebuildVisibleRows();
}

void FolderTreeModel::collapseAll() {
    m_expandedIds.clear();
    rebuildVisibleRows();
}

void FolderTreeModel::beginInlineCreate(const QString& parentId) {
    m_inlineCreateActive = true;
    m_inlineCreateParentId = parentId.trimmed();
    if (!m_inlineCreateParentId.isEmpty()) {
        expandPathTo(m_roots, m_inlineCreateParentId);
        m_expandedIds.insert(m_inlineCreateParentId);
    }
    rebuildVisibleRows();
    emit inlineCreateChanged();
}

void FolderTreeModel::cancelInlineCreate() {
    if (!m_inlineCreateActive) {
        return;
    }
    m_inlineCreateActive = false;
    m_inlineCreateParentId.clear();
    rebuildVisibleRows();
    emit inlineCreateChanged();
}

QVariantList FolderTreeModel::allFoldersFlat() const {
    QVariantList out;
    appendFlat(m_roots, 0, out);
    return out;
}

QString FolderTreeModel::folderIdAtVisibleRow(int row) const {
    if (row < 0 || row >= m_rows.size()) {
        return {};
    }
    const VisibleFolderRow& r = m_rows.at(row);
    return r.isInlineDraft ? QString() : r.id;
}

QVariantMap FolderTreeModel::folderInfoAtVisibleRow(int row) const {
    if (row < 0 || row >= m_rows.size()) {
        return {};
    }
    const VisibleFolderRow& r = m_rows.at(row);
    if (r.isInlineDraft) {
        return {};
    }
    return {
        {QStringLiteral("valid"), true},
        {QStringLiteral("folderId"), r.id},
        {QStringLiteral("parentFolderId"), r.parentId},
        {QStringLiteral("name"), r.name},
        {QStringLiteral("color"), r.color},
        {QStringLiteral("hasChildren"), r.hasChildren},
        {QStringLiteral("expanded"), r.expanded},
    };
}

int FolderTreeModel::inlineDraftRowIndex() const noexcept {
    for (int i = 0; i < m_rows.size(); ++i) {
        if (m_rows.at(i).isInlineDraft) {
            return i;
        }
    }
    return -1;
}

void FolderTreeModel::appendFlat(const QVector<FolderTreeNode>& nodes, int depth,
                                 QVariantList& out) {
    for (const FolderTreeNode& n : nodes) {
        out.append(QVariantMap{
            {QStringLiteral("id"), n.id},
            {QStringLiteral("name"), n.name},
            {QStringLiteral("color"), n.color},
            {QStringLiteral("depth"), depth},
            {QStringLiteral("totalCount"), n.totalCount},
        });
        appendFlat(n.children, depth + 1, out);
    }
}

bool FolderTreeModel::expandPathTo(const QVector<FolderTreeNode>& nodes, const QString& targetId) {
    for (const FolderTreeNode& n : nodes) {
        if (n.id == targetId) {
            m_expandedIds.insert(n.id);
            return true;
        }
        if (expandPathTo(n.children, targetId)) {
            m_expandedIds.insert(n.id);
            return true;
        }
    }
    return false;
}

FolderTreeNode FolderTreeModel::parseNode(const QJsonObject& obj, int* counter) {
    ++(*counter);
    FolderTreeNode node;
    node.id = obj.value(QStringLiteral("id")).toString();
    node.name = obj.value(QStringLiteral("name")).toString();
    node.color = obj.value(QStringLiteral("color")).toString();
    node.icon = obj.value(QStringLiteral("icon")).toString();
    node.assetCount = obj.value(QStringLiteral("assetCount")).toInt();
    node.totalCount = obj.value(QStringLiteral("totalCount")).toInt();

    const QJsonArray children = obj.value(QStringLiteral("children")).toArray();
    node.children.reserve(children.size());
    for (const QJsonValue& childVal : children) {
        if (childVal.isObject()) {
            node.children.append(parseNode(childVal.toObject(), counter));
        }
    }
    return node;
}

void FolderTreeModel::rebuildVisibleRows() {
    QVector<VisibleFolderRow> nextRows;
    nextRows.reserve(std::max<qsizetype>(m_rows.size(), m_roots.size()));
    const bool rootDraft = m_inlineCreateActive && m_inlineCreateParentId.isEmpty();
    appendVisible(m_roots, QString(), 0, 0, rootDraft, nextRows);

    if (nextRows == m_rows) {
        return;
    }

    if (nextRows.size() == m_rows.size()) {
        bool sameIdentityOrder = true;
        for (qsizetype i = 0; i < nextRows.size(); ++i) {
            if (nextRows.at(i).id != m_rows.at(i).id ||
                nextRows.at(i).isInlineDraft != m_rows.at(i).isInlineDraft) {
                sameIdentityOrder = false;
                break;
            }
        }
        if (sameIdentityOrder) {
            int firstChanged = -1;
            int lastChanged = -1;
            for (qsizetype i = 0; i < nextRows.size(); ++i) {
                if (!(nextRows.at(i) == m_rows.at(i))) {
                    if (firstChanged < 0) {
                        firstChanged = static_cast<int>(i);
                    }
                    lastChanged = static_cast<int>(i);
                }
            }
            m_rows = std::move(nextRows);
            if (firstChanged >= 0) {
                emit dataChanged(index(firstChanged), index(lastChanged));
            }
            return;
        }
    }

    beginResetModel();
    m_rows = std::move(nextRows);
    endResetModel();
}

void FolderTreeModel::appendVisible(const QVector<FolderTreeNode>& nodes, const QString& parentId,
                                    int depth, int ancestorMask, bool appendDraftAtEnd,
                                    QVector<VisibleFolderRow>& out) {
    const int totalSiblings = static_cast<int>(nodes.size()) + (appendDraftAtEnd ? 1 : 0);
    for (int i = 0; i < nodes.size(); ++i) {
        const FolderTreeNode& n = nodes.at(i);
        const bool childHasDraft = m_inlineCreateActive && m_inlineCreateParentId == n.id;
        const bool hasKids = !n.children.isEmpty() || childHasDraft;
        const bool isExpanded = hasKids && (m_expandedIds.contains(n.id) || childHasDraft);
        const bool isLast = (i == totalSiblings - 1);

        out.append(VisibleFolderRow{
            n.id,
            parentId,
            n.name,
            n.color,
            depth,
            n.assetCount,
            n.totalCount,
            hasKids,
            isExpanded,
            isLast,
            ancestorMask,
            false,
        });

        if (isExpanded) {
            int nextMask = ancestorMask;
            if (!isLast && depth < 30) {
                nextMask |= (1 << depth);
            }
            appendVisible(n.children, n.id, depth + 1, nextMask, childHasDraft, out);
        }
    }

    if (appendDraftAtEnd) {
        out.append(VisibleFolderRow{
            QStringLiteral("__inline_new__"),
            parentId,
            QString(),
            QString(),
            depth,
            0,
            0,
            false,
            false,
            true,
            ancestorMask,
            true,
        });
    }
}

void FolderTreeModel::collectExpandableIds(const QVector<FolderTreeNode>& nodes) {
    for (const FolderTreeNode& n : nodes) {
        if (!n.children.isEmpty()) {
            m_expandedIds.insert(n.id);
            collectExpandableIds(n.children);
        }
    }
}

}  // namespace miaopic
