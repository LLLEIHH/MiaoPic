#pragma once

#include <QAbstractListModel>
#include <QJsonArray>
#include <QSet>
#include <QString>
#include <QVariantMap>
#include <QVector>

namespace miaopic {

/// 文件夹树节点（镜像 Rust `db::query::FolderNode`）。
struct FolderTreeNode {
    QString id;
    QString name;
    QString color;
    int assetCount = 0;
    int totalCount = 0;
    QVector<FolderTreeNode> children;
};

/// 扁平化后的可见树行，供 QML `ListView` 高性能虚拟渲染多级文件夹树（含层级连线与就地新建槽位）。
struct VisibleFolderRow {
    QString id;
    QString parentId;
    QString name;
    QString color;
    int depth = 0;
    int assetCount = 0;
    int totalCount = 0;
    bool hasChildren = false;
    bool expanded = false;
    bool isLastSibling = true;
    int ancestorGuideMask = 0;
    bool isInlineDraft = false;

    bool operator==(const VisibleFolderRow& other) const = default;
};

/// 多级可展开文件夹树模型（Step 1.2 + 层级连线 + 就地新建子文件夹）。
class FolderTreeModel final : public QAbstractListModel {
    Q_OBJECT

    Q_PROPERTY(int totalFolders READ totalFolders NOTIFY treeChanged)

public:
    enum Roles {
        FolderIdRole = Qt::UserRole + 1,
        ParentFolderIdRole,
        NameRole,
        DepthRole,
        AssetCountRole,
        TotalCountRole,
        ColorRole,
        HasChildrenRole,
        ExpandedRole,
        IsLastSiblingRole,
        AncestorGuideMaskRole,
        IsInlineDraftRole,
    };

    explicit FolderTreeModel(QObject* parent = nullptr);

    [[nodiscard]] int rowCount(const QModelIndex& parent = QModelIndex()) const override;
    [[nodiscard]] QVariant data(const QModelIndex& index, int role = Qt::DisplayRole) const override;
    [[nodiscard]] QHash<int, QByteArray> roleNames() const override;

    void setTreeFromJson(const QJsonArray& array);
    void clear();

    Q_INVOKABLE void toggleExpanded(const QString& folderId);
    Q_INVOKABLE void setExpanded(const QString& folderId, bool expanded);
    Q_INVOKABLE void expandPathToFolder(const QString& folderId);
    Q_INVOKABLE void beginInlineCreate(const QString& parentId,
                                       const QString& afterFolderId = QString(),
                                       bool prepend = false);
    Q_INVOKABLE void cancelInlineCreate();

    [[nodiscard]] QVariantList allFoldersFlat() const;
    [[nodiscard]] QSet<QString> subtreeIds(const QString& rootFolderId) const;
    [[nodiscard]] QString parentFolderIdOf(const QString& folderId) const;
    [[nodiscard]] QVariantList siblingRowBlocks(const QString& parentFolderId) const;
    bool reorderSibling(const QString& folderId, const QString& beforeFolderId);
    [[nodiscard]] QString folderIdAtVisibleRow(int row) const;
    [[nodiscard]] QVariantMap folderInfoAtVisibleRow(int row) const;
    [[nodiscard]] int inlineDraftRowIndex() const noexcept;
    [[nodiscard]] int totalFolders() const noexcept { return m_totalFolders; }
    [[nodiscard]] bool inlineCreateActive() const noexcept { return m_inlineCreateActive; }
    [[nodiscard]] QString inlineCreateAfterFolderId() const { return m_inlineCreateAfterId; }
    [[nodiscard]] bool inlineCreatePrepend() const noexcept { return m_inlineCreatePrepend; }

signals:
    void treeChanged();
    void inlineCreateChanged();

private:
    static FolderTreeNode parseNode(const QJsonObject& obj, int* counter, QSet<QString>* liveIds);
    static void appendFlat(const QVector<FolderTreeNode>& nodes, const QString& parentId,
                           int depth, QVariantList& out);
    static void collectSubtree(const FolderTreeNode& node, QSet<QString>& out);
    static const FolderTreeNode* findNode(const QVector<FolderTreeNode>& nodes,
                                          const QString& targetId);
    static bool findParentId(const QVector<FolderTreeNode>& nodes, const QString& currentParentId,
                             const QString& targetId, QString* outParentId);
    static bool reorderInList(QVector<FolderTreeNode>& nodes, const QString& folderId,
                              const QString& beforeFolderId);
    bool expandPathTo(const QVector<FolderTreeNode>& nodes, const QString& targetId);
    void rebuildVisibleRows();
    void appendVisible(const QVector<FolderTreeNode>& nodes, const QString& parentId, int depth,
                       int ancestorMask, bool hasDraftAtLevel, QVector<VisibleFolderRow>& out);

    QVector<FolderTreeNode> m_roots;
    QVector<VisibleFolderRow> m_rows;
    QSet<QString> m_expandedIds;
    mutable QVariantList m_cachedFlatFolders;
    mutable bool m_flatFoldersDirty = true;
    int m_totalFolders = 0;
    bool m_inlineCreateActive = false;
    QString m_inlineCreateParentId;
    QString m_inlineCreateAfterId;
    bool m_inlineCreatePrepend = false;
};

}  // namespace miaopic
