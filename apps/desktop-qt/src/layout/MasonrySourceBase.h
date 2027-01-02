#pragma once

#include <QObject>
#include <QString>
#include <QStringList>
#include <QtQml/qqmlregistration.h>

#include <cstdint>
#include <memory>
#include <vector>

#include "layout/LayoutIndex.h"

namespace miaopic {

/// 单张卡片批量数据快照（单次虚调用替代 16 次离散虚表分发，降低瀑布流高频滚屏与水合开销）。
struct MasonryCardSnapshot {
    QString thumbnailUrl;
    QString title;
    QString subtitle;
    bool offline = false;
    QString assetId;
    QString hdrType;
    QString mediaKind;
    qint64 durationMs = 0;
    QString colorBadge;
    int rating = 0;
    QString ext;
    QStringList colors;
    int thumbRevision = 1;
    int naturalWidth = 0;
    int naturalHeight = 0;
    QString stackId;
    int stackCount = 0;
    QString stackTitle;
    QString provenance;
};

/// 确定性虚拟瀑布流数据源基类（供 `MasonryViewportItem` 统一消费压测源与真实素材库源）。
class MasonrySourceBase : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_UNCREATABLE("MasonrySourceBase 为抽象数据源基类")

public:
    explicit MasonrySourceBase(QObject* parent = nullptr) : QObject(parent) {}
    ~MasonrySourceBase() override = default;

    [[nodiscard]] virtual std::shared_ptr<const LayoutBuffer> buffer() const = 0;
    [[nodiscard]] virtual std::shared_ptr<const LayoutIndex> index() const = 0;
    /// 数据集代次：仅当快照替换、素材全量刷新或媒体版本变化时递增，纯几何重排（列宽/栏数/侧栏缩放）保持不变。
    [[nodiscard]] virtual uint64_t dataEpoch() const noexcept { return 0; }
    [[nodiscard]] virtual QString thumbnailUrlForIndex(uint32_t itemIndex) const = 0;

    [[nodiscard]] virtual QString cardTitleForIndex(uint32_t) const { return {}; }
    [[nodiscard]] virtual QString cardSubtitleForIndex(uint32_t) const { return {}; }
    [[nodiscard]] virtual bool cardOfflineForIndex(uint32_t) const { return false; }
    [[nodiscard]] virtual QString cardAssetIdForIndex(uint32_t) const { return {}; }
    [[nodiscard]] virtual QString cardHdrTypeForIndex(uint32_t) const { return {}; }
    [[nodiscard]] virtual QString cardMediaKindForIndex(uint32_t) const { return QStringLiteral("image"); }
    [[nodiscard]] virtual qint64 cardDurationMsForIndex(uint32_t) const { return 0; }
    [[nodiscard]] virtual QString cardColorBadgeForIndex(uint32_t) const { return {}; }
    [[nodiscard]] virtual int cardRatingForIndex(uint32_t) const { return 0; }
    [[nodiscard]] virtual QString cardExtForIndex(uint32_t) const { return {}; }
    [[nodiscard]] virtual QStringList cardColorsForIndex(uint32_t) const { return {}; }
    [[nodiscard]] virtual int cardThumbRevisionForIndex(uint32_t) const { return 1; }
    [[nodiscard]] virtual int cardNaturalWidthForIndex(uint32_t) const { return 0; }
    [[nodiscard]] virtual int cardNaturalHeightForIndex(uint32_t) const { return 0; }
    [[nodiscard]] virtual QString cardStackIdForIndex(uint32_t) const { return {}; }
    [[nodiscard]] virtual int cardStackCountForIndex(uint32_t) const { return 0; }
    [[nodiscard]] virtual QString cardStackTitleForIndex(uint32_t) const { return {}; }
    [[nodiscard]] virtual QString cardProvenanceForIndex(uint32_t) const { return {}; }

    /// 一次性填充卡片全量属性快照；子类可覆写为单次数组下标直读。
    virtual void fillCardSnapshot(uint32_t itemIndex, MasonryCardSnapshot& out) const {
        out.thumbnailUrl = thumbnailUrlForIndex(itemIndex);
        out.title = cardTitleForIndex(itemIndex);
        out.subtitle = cardSubtitleForIndex(itemIndex);
        out.offline = cardOfflineForIndex(itemIndex);
        out.assetId = cardAssetIdForIndex(itemIndex);
        out.hdrType = cardHdrTypeForIndex(itemIndex);
        out.mediaKind = cardMediaKindForIndex(itemIndex);
        out.durationMs = cardDurationMsForIndex(itemIndex);
        out.colorBadge = cardColorBadgeForIndex(itemIndex);
        out.rating = cardRatingForIndex(itemIndex);
        out.ext = cardExtForIndex(itemIndex);
        out.colors = cardColorsForIndex(itemIndex);
        out.thumbRevision = cardThumbRevisionForIndex(itemIndex);
        out.naturalWidth = cardNaturalWidthForIndex(itemIndex);
        out.naturalHeight = cardNaturalHeightForIndex(itemIndex);
        out.stackId = cardStackIdForIndex(itemIndex);
        out.stackCount = cardStackCountForIndex(itemIndex);
        out.stackTitle = cardStackTitleForIndex(itemIndex);
        out.provenance = cardProvenanceForIndex(itemIndex);
    }

    /// 方向性滚动前瞻 / 视口切换批量预热本机 SSD 已缓存缩略图进入 Rust 内存 LRU（非阻塞、绝不触发原图解码）。
    virtual void prewarmThumbnailIndices(const std::vector<uint32_t>& /*indices*/,
                                         int /*requestedEdge*/, bool /*highPriority*/) {}

signals:
    void layoutUpdated();
    void cardDataChanged();
    /// 单张卡片元数据原地补丁完成（精准刷新目标卡片，无需重刷全部可见卡片或重建全库快照）。
    void singleCardDataChanged(uint32_t itemIndex);
    /// 后台懒升级完成后精准递增单张卡片版本号（绝不触发整页模型或布局重建）。
    void singleCardRevisionChanged(uint32_t itemIndex, int revision);
};

}  // namespace miaopic
