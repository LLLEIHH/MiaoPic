#pragma once

#include <QAbstractListModel>
#include <QHash>
#include <QSet>
#include <QString>
#include <QVariantList>
#include <QVariantMap>
#include <QVector>

namespace miaopic {

/// 内存中单个白板节点（含局部坐标与预解析 propsJson 缓存）。
struct BoardNodeItemData {
    QString id;
    QString parentId;
    QString nodeType;  // "frame" | "image" | "text"
    QString assetId;
    double x = 0.0;
    double y = 0.0;
    double width = 200.0;
    double height = 200.0;
    double rotation = 0.0;
    QString zIndex;
    QString propsJson = QStringLiteral("{}");

    // 预解析后的 propsJson 缓存（仅在 propsJson 变更时刷新，60fps 拖拽/缩放与属性读取零 JSON 解析）
    QString cachedTitle;
    QString cachedText;
    double cachedFontSize = 14.0;
    bool cachedBold = false;
    bool cachedItalic = false;
    bool cachedUnderline = false;
    int cachedFontWeight = 0;
    QString cachedTextColor;
    QString cachedBgColor;
    double cachedBgOpacity = 1.0;
    double cachedBgRadius = 8.0;
    QString cachedTextVariant = QStringLiteral("sticky");
    QString cachedTextAlign = QStringLiteral("left");
    QString cachedBorderColor;
    bool cachedLocked = false;
    bool cachedFlipH = false;
    bool cachedFlipV = false;
    bool cachedGrayscale = false;
    double cachedCropX = 0.0;
    double cachedCropY = 0.0;
    double cachedCropW = 1.0;
    double cachedCropH = 1.0;
    bool cachedHasCrop = false;

    void syncPropsCache();

    // 关联素材摘要（若 nodeType == "image" 且 assetId 存在）
    QString assetFileName;
    QString assetExt;
    QString assetAbsPath;
    QString assetFileHash;
    double naturalWidth = 0.0;
    double naturalHeight = 0.0;
    bool assetOffline = false;
    bool assetTrashed = false;
};

/// 白板节点模型单行强类型快照（用于 60fps 细粒度 role 更新，零每帧 QVariantMap 堆分配）。
struct BoardNodeModelRow {
    QString id;
    QString parentId;
    QString nodeType;
    QString assetId;
    double x = 0.0;
    double y = 0.0;
    double wx = 0.0;
    double wy = 0.0;
    double width = 200.0;
    double height = 200.0;
    double rotation = 0.0;
    QString zIndex;
    QString title;
    QString text;
    double fontSize = 14.0;
    bool bold = false;
    bool italic = false;
    bool underline = false;
    int fontWeight = 0;
    QString textColor;
    QString bgColor;
    double bgOpacity = 1.0;
    double bgRadius = 8.0;
    QString textVariant = QStringLiteral("sticky");
    QString textAlign = QStringLiteral("left");
    QString borderColor;
    bool locked = false;
    bool flipH = false;
    bool flipV = false;
    bool grayscale = false;
    double cropX = 0.0;
    double cropY = 0.0;
    double cropW = 1.0;
    double cropH = 1.0;
    bool hasCrop = false;
    QString thumbUrl;
    QString previewUrl;
    QString fileUrl;
    QString ext;
    double naturalWidth = 0.0;
    double naturalHeight = 0.0;
    QString fileName;
    bool isOffline = false;
    bool missingAsset = false;
    bool isSelected = false;

    [[nodiscard]] QVariantMap toVariantMap() const;
    bool operator==(const BoardNodeModelRow& o) const = default;
};

/// 稳定的白板节点列表模型：
/// 暴露细粒度独立 Role，拖拽移动、调整大小、调节文字样式时仅原地更新目标节点与变更字段，
/// 彻底避免全节点排序、QVariantMap 全量重建与非相关 QML 绑定级联重算。
class BoardNodesModel final : public QAbstractListModel {
    Q_OBJECT

public:
    enum Roles {
        NodeIdRole = Qt::UserRole + 1,
        ParentIdRole,
        NodeTypeRole,
        AssetIdRole,
        WxRole,
        WyRole,
        WidthRole,
        HeightRole,
        RotationRole,
        ZIndexRole,
        TitleRole,
        TextRole,
        FontSizeRole,
        BoldRole,
        ItalicRole,
        UnderlineRole,
        FontWeightRole,
        TextColorRole,
        BgColorRole,
        BgOpacityRole,
        BgRadiusRole,
        TextVariantRole,
        TextAlignRole,
        BorderColorRole,
        LockedRole,
        FlipHRole,
        FlipVRole,
        GrayscaleRole,
        CropXRole,
        CropYRole,
        CropWRole,
        CropHRole,
        HasCropRole,
        ThumbUrlRole,
        PreviewUrlRole,
        FileUrlRole,
        ExtRole,
        NaturalWidthRole,
        NaturalHeightRole,
        FileNameRole,
        IsOfflineRole,
        MissingAssetRole,
        IsSelectedRole,
    };

    explicit BoardNodesModel(QObject* parent = nullptr);

    [[nodiscard]] int rowCount(const QModelIndex& parent = QModelIndex()) const override;
    [[nodiscard]] QVariant data(const QModelIndex& index, int role = Qt::DisplayRole) const override;
    [[nodiscard]] QHash<int, QByteArray> roleNames() const override;

    void syncFrom(QVector<BoardNodeModelRow> nextRows);
    void setSelectedNodeIds(const QSet<QString>& selectedIds);
    void updateRowGeometry(int row, double x, double y, double wx, double wy, double w, double h);
    void updateRowStyle(int row, const BoardNodeItemData& n);
    void updateRowVisualProps(int row, const BoardNodeItemData& n, bool effectiveLocked);
    void updateRowText(int row, const QString& title, const QString& text);
    [[nodiscard]] QVariantList toVariantList() const;
    [[nodiscard]] QVariantMap rowVariantMap(int row) const;

private:
    template <typename Fn>
    void editRowRoles(int row, int reserveCap, Fn&& fn);
    QVector<BoardNodeModelRow> m_rows;
    QSet<QString> m_selectedIds;
};

}  // namespace miaopic
