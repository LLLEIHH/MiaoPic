#pragma once

#include <QObject>
#include <QString>
#include <QtQml/qqmlregistration.h>

#include <cstdint>
#include <memory>

#include "layout/LayoutIndex.h"

namespace miaopic {

/// 确定性虚拟瀑布流数据源基类（供 `MasonryViewportItem` 统一消费 Phase 0 压测源与真实素材库源）。
class MasonrySourceBase : public QObject {
    Q_OBJECT
    QML_ELEMENT
    QML_UNCREATABLE("MasonrySourceBase 为抽象数据源基类")

public:
    explicit MasonrySourceBase(QObject* parent = nullptr) : QObject(parent) {}
    ~MasonrySourceBase() override = default;

    [[nodiscard]] virtual std::shared_ptr<const LayoutBuffer> buffer() const = 0;
    [[nodiscard]] virtual std::shared_ptr<const LayoutIndex> index() const = 0;
    [[nodiscard]] virtual QString thumbnailUrlForIndex(uint32_t itemIndex) const = 0;

    [[nodiscard]] virtual QString cardTitleForIndex(uint32_t itemIndex) const {
        Q_UNUSED(itemIndex);
        return {};
    }
    [[nodiscard]] virtual QString cardSubtitleForIndex(uint32_t itemIndex) const {
        Q_UNUSED(itemIndex);
        return {};
    }
    [[nodiscard]] virtual bool cardOfflineForIndex(uint32_t itemIndex) const {
        Q_UNUSED(itemIndex);
        return false;
    }
    [[nodiscard]] virtual QString cardAssetIdForIndex(uint32_t itemIndex) const {
        Q_UNUSED(itemIndex);
        return {};
    }
    [[nodiscard]] virtual QString cardHdrTypeForIndex(uint32_t itemIndex) const {
        Q_UNUSED(itemIndex);
        return {};
    }
    [[nodiscard]] virtual int cardRatingForIndex(uint32_t itemIndex) const {
        Q_UNUSED(itemIndex);
        return 0;
    }
    [[nodiscard]] virtual QString cardExtForIndex(uint32_t itemIndex) const {
        Q_UNUSED(itemIndex);
        return {};
    }
    [[nodiscard]] virtual QStringList cardColorsForIndex(uint32_t itemIndex) const {
        Q_UNUSED(itemIndex);
        return {};
    }
    [[nodiscard]] virtual int cardThumbRevisionForIndex(uint32_t itemIndex) const {
        Q_UNUSED(itemIndex);
        return 1;
    }
    [[nodiscard]] virtual int cardNaturalWidthForIndex(uint32_t itemIndex) const {
        Q_UNUSED(itemIndex);
        return 0;
    }
    [[nodiscard]] virtual int cardNaturalHeightForIndex(uint32_t itemIndex) const {
        Q_UNUSED(itemIndex);
        return 0;
    }

signals:
    void layoutUpdated();
    void cardDataChanged();
    /// 单张卡片元数据原地补丁完成（精准刷新目标卡片，无需重刷全部可见卡片或重建全库快照）。
    void singleCardDataChanged(uint32_t itemIndex);
    /// 后台懒升级完成后精准递增单张卡片版本号（绝不触发整页模型或布局重建）。
    void singleCardRevisionChanged(uint32_t itemIndex, int revision);
};

}  // namespace miaopic
