#include "items/MasonryViewportItem.h"

#include <QCursor>
#include <QElapsedTimer>
#include <QHoverEvent>
#include <QMouseEvent>
#include <QQmlContext>
#include <QQmlEngine>
#include <QWheelEvent>

#include <algorithm>
#include <cmath>

namespace miaopic {

MasonryViewportItem::MasonryViewportItem(QQuickItem* parent) : QQuickItem(parent) {
    setClip(true);
    setAcceptedMouseButtons(Qt::LeftButton | Qt::RightButton);
    setAcceptHoverEvents(true);
}

MasonryViewportItem::~MasonryViewportItem() {
    releaseAllCards();
}

void MasonryViewportItem::setCardDelegate(QQmlComponent* delegate) {
    if (m_cardDelegate == delegate) {
        return;
    }
    releaseAllCards();
    m_cardDelegate = delegate;
    emit cardDelegateChanged();
    syncVisibleCards(true);
}

void MasonryViewportItem::setController(MasonrySourceBase* controller) {
    if (m_controller == controller) {
        return;
    }
    if (m_controller != nullptr) {
        disconnect(m_controller, nullptr, this, nullptr);
    }
    m_controller = controller;
    if (m_controller != nullptr) {
        connect(m_controller, &MasonrySourceBase::layoutUpdated, this,
                &MasonryViewportItem::pullFromController);
        connect(m_controller, &MasonrySourceBase::cardDataChanged, this, [this]() {
            if (!m_buffer) {
                return;
            }
            const auto cards = m_buffer->cards();
            for (auto it = m_activeCards.cbegin(); it != m_activeCards.cend(); ++it) {
                if (it.key() < cards.size()) {
                    applyCardData(it.value(), cards[it.key()]);
                }
            }
        });
    }
    emit controllerChanged();
    pullFromController();
}

double MasonryViewportItem::maxScrollY() const noexcept {
    return std::max(0.0, logicalHeight() + m_topPadding + m_bottomPadding - height());
}

void MasonryViewportItem::setScrollY(double y) {
    const double clamped = std::clamp(y, 0.0, maxScrollY());
    if (clamped == m_scrollY) {
        return;
    }
    m_scrollY = clamped;
    emit scrollYChanged();
    syncVisibleCards(false);
}

void MasonryViewportItem::setOverscan(double px) {
    const double clamped = std::max(0.0, px);
    if (clamped == m_overscan) {
        return;
    }
    m_overscan = clamped;
    emit overscanChanged();
    syncVisibleCards(false);
}

void MasonryViewportItem::setTopPadding(double px) {
    const double clamped = std::max(0.0, px);
    if (qFuzzyCompare(clamped, m_topPadding)) return;
    m_topPadding = clamped;
    m_scrollY = std::clamp(m_scrollY, 0.0, maxScrollY());
    emit paddingChanged();
    emit layoutMetricsChanged();
    syncVisibleCards(false);
}

void MasonryViewportItem::setBottomPadding(double px) {
    const double clamped = std::max(0.0, px);
    if (qFuzzyCompare(clamped, m_bottomPadding)) return;
    m_bottomPadding = clamped;
    m_scrollY = std::clamp(m_scrollY, 0.0, maxScrollY());
    emit paddingChanged();
    emit layoutMetricsChanged();
    syncVisibleCards(false);
}

void MasonryViewportItem::scrollBy(double deltaY) {
    setScrollY(m_scrollY + deltaY);
}

void MasonryViewportItem::scrollToRatio(double ratio) {
    const double clamped = std::clamp(ratio, 0.0, 1.0);
    setScrollY(clamped * maxScrollY());
}

QVariantMap MasonryViewportItem::cardRect(int itemIndex) const {
    if (!m_buffer || itemIndex < 0) {
        return {};
    }
    const auto cards = m_buffer->cards();
    const auto idx = static_cast<size_t>(itemIndex);
    if (idx >= cards.size()) {
        return {};
    }
    const LayoutCard& c = cards[idx];
    return QVariantMap{
        {QStringLiteral("itemIndex"), static_cast<int>(c.itemIndex)},
        {QStringLiteral("x"), static_cast<double>(c.x)},
        {QStringLiteral("y"), static_cast<double>(c.y)},
        {QStringLiteral("w"), static_cast<double>(c.w)},
        {QStringLiteral("h"), static_cast<double>(c.h)},
    };
}

double MasonryViewportItem::runRoundTripDriftCheck(int anchorIndex) {
    if (!m_buffer || m_buffer->totalCount() == 0) {
        return 0.0;
    }
    const auto cards = m_buffer->cards();
    const uint32_t safeIdx =
        static_cast<uint32_t>(std::clamp(anchorIndex, 0, static_cast<int>(cards.size()) - 1));
    const LayoutCard& target = cards[safeIdx];
    const double anchorScroll = std::clamp(static_cast<double>(target.y) - 120.0, 0.0, maxScrollY());

    // 极端往返：锚点 → 底部 → 中部 → 顶部 → 锚点
    setScrollY(anchorScroll);
    setScrollY(maxScrollY());
    setScrollY(maxScrollY() * 0.5);
    setScrollY(0.0);
    setScrollY(anchorScroll);

    auto it = m_activeCards.constFind(safeIdx);
    if (it == m_activeCards.cend() || it.value() == nullptr) {
        return -1.0;
    }
    const double reconstructedLogicalY = it.value()->y() + m_scrollY;
    return std::abs(reconstructedLogicalY - static_cast<double>(target.y));
}

void MasonryViewportItem::geometryChange(const QRectF& newGeometry, const QRectF& oldGeometry) {
    QQuickItem::geometryChange(newGeometry, oldGeometry);
    if (newGeometry.height() != oldGeometry.height()) {
        const double clamped = std::clamp(m_scrollY, 0.0, maxScrollY());
        if (clamped != m_scrollY) {
            m_scrollY = clamped;
            emit scrollYChanged();
        }
        emit layoutMetricsChanged();
        syncVisibleCards(false);
    }
}

void MasonryViewportItem::wheelEvent(QWheelEvent* event) {
    if (event->modifiers().testFlag(Qt::ControlModifier)) {
        int delta = event->angleDelta().y();
        if (delta == 0) {
            delta = event->pixelDelta().y() * 2;
        }
        if (delta != 0) {
            if ((m_ctrlWheelAccum > 0 && delta < 0) || (m_ctrlWheelAccum < 0 && delta > 0)) {
                m_ctrlWheelAccum = 0;
            }
            m_ctrlWheelAccum += delta;
            constexpr int kStepUnits = 120;
            const int steps = m_ctrlWheelAccum / kStepUnits;
            if (steps != 0) {
                m_ctrlWheelAccum -= steps * kStepUnits;
                emit zoomWheelRequested(steps);
            }
            event->accept();
            return;
        }
    }
    m_ctrlWheelAccum = 0;

    const QPoint pixelDelta = event->pixelDelta();
    const QPoint angleDelta = event->angleDelta();
    double dy = 0.0;
    if (!pixelDelta.isNull()) {
        dy = -static_cast<double>(pixelDelta.y());
    } else if (!angleDelta.isNull()) {
        dy = -static_cast<double>(angleDelta.y()) * 0.9;
    }
    if (dy != 0.0) {
        scrollBy(dy);
        event->accept();
    } else {
        event->ignore();
    }
}

void MasonryViewportItem::hoverMoveEvent(QHoverEvent* event) {
    if (!m_buffer || !m_index) {
        return;
    }
    const QPointF pos = event->position();
    const int32_t hit = m_index->hitTest(m_buffer->cards(), pos.x(), pos.y() + m_scrollY - m_topPadding);
    if (hit != m_hoveredIndex) {
        const int prev = m_hoveredIndex;
        m_hoveredIndex = hit;
        updateCardInteractionFlag(prev, "isHovered", false);
        updateCardInteractionFlag(m_hoveredIndex, "isHovered", true);
        emit hoveredIndexChanged();
    }
    const int nextCbHover =
        (hit >= 0 && isPointInCardCheckbox(hit, pos.x(), pos.y())) ? hit : -1;
    if (nextCbHover != m_hoveredCheckboxIndex) {
        const int prevCb = m_hoveredCheckboxIndex;
        m_hoveredCheckboxIndex = nextCbHover;
        updateCardInteractionFlag(prevCb, "isCheckboxHovered", false);
        updateCardInteractionFlag(m_hoveredCheckboxIndex, "isCheckboxHovered", true);
        if (m_hoveredCheckboxIndex >= 0) {
            setCursor(Qt::PointingHandCursor);
        } else {
            unsetCursor();
        }
    }
}

void MasonryViewportItem::hoverLeaveEvent(QHoverEvent* event) {
    Q_UNUSED(event);
    if (m_hoveredCheckboxIndex != -1) {
        const int prevCb = m_hoveredCheckboxIndex;
        m_hoveredCheckboxIndex = -1;
        updateCardInteractionFlag(prevCb, "isCheckboxHovered", false);
        unsetCursor();
    }
    if (m_hoveredIndex != -1) {
        const int prev = m_hoveredIndex;
        m_hoveredIndex = -1;
        updateCardInteractionFlag(prev, "isHovered", false);
        emit hoveredIndexChanged();
    }
}

void MasonryViewportItem::pullFromController() {
    if (m_controller == nullptr) {
        m_buffer.reset();
        m_index.reset();
    } else {
        m_buffer = m_controller->buffer();
        m_index = m_controller->index();
    }

    const size_t n = m_buffer ? m_buffer->cards().size() : 0;
    m_seenScratch.assign(n, 0);

    // 清理越界选中下标，防止切筛选或删除后残留无效槽位
    if (!m_selectedIndices.isEmpty()) {
        QSet<int> valid;
        for (int idx : m_selectedIndices) {
            if (idx >= 0 && static_cast<size_t>(idx) < n) {
                valid.insert(idx);
            }
        }
        int nextPrimary =
            (m_selectedIndex >= 0 && static_cast<size_t>(m_selectedIndex) < n &&
             valid.contains(m_selectedIndex))
                ? m_selectedIndex
                : (valid.isEmpty() ? -1 : *valid.constBegin());
        if (valid != m_selectedIndices || nextPrimary != m_selectedIndex) {
            applySelectionSet(valid, nextPrimary);
        }
    }

    const double clamped = std::clamp(m_scrollY, 0.0, maxScrollY());
    if (clamped != m_scrollY) {
        m_scrollY = clamped;
        emit scrollYChanged();
    }
    emit layoutMetricsChanged();
    syncVisibleCards(true);
}

void MasonryViewportItem::syncVisibleCards(bool forceUpdateGeometry) {
    if (!m_buffer || !m_index || m_cardDelegate == nullptr || height() <= 0.0) {
        for (auto it = m_activeCards.begin(); it != m_activeCards.end(); ++it) {
            it.value()->setVisible(false);
            m_freePool.push_back(it.value());
        }
        m_activeCards.clear();
        emit poolMetricsChanged();
        return;
    }

    QElapsedTimer totalTimer;
    totalTimer.start();

    const auto cards = m_buffer->cards();
    if (m_seenScratch.size() != cards.size()) {
        m_seenScratch.assign(cards.size(), 0);
    }

    const double yTop = std::max(0.0, m_scrollY - m_topPadding - m_overscan);
    const double yBottom = std::max(0.0, m_scrollY - m_topPadding + height() + m_overscan);

    QElapsedTimer queryTimer;
    queryTimer.start();
    m_index->queryVisible(cards, yTop, yBottom, m_visibleScratch);
    m_lastQueryUs = static_cast<double>(queryTimer.nsecsElapsed()) / 1000.0;

    for (uint32_t idx : m_visibleScratch) {
        m_seenScratch[idx] = 1;
    }

    // 1) 回收已滚出视口 + overscan 的卡片到池中
    m_toRecycleScratch.clear();
    for (auto it = m_activeCards.cbegin(); it != m_activeCards.cend(); ++it) {
        const uint32_t idx = it.key();
        if (idx >= m_seenScratch.size() || m_seenScratch[idx] == 0) {
            m_toRecycleScratch.push_back(idx);
        }
    }
    for (uint32_t idx : m_toRecycleScratch) {
        QQuickItem* item = m_activeCards.take(idx);
        if (item != nullptr) {
            item->setVisible(false);
            m_freePool.push_back(item);
        }
    }

    // 2) 更新可见卡片位置或从回收池挂载新进入卡片
    for (uint32_t idx : m_visibleScratch) {
        const LayoutCard& card = cards[idx];
        auto it = m_activeCards.constFind(idx);
        if (it != m_activeCards.cend()) {
            QQuickItem* item = it.value();
            item->setY(static_cast<double>(card.y) + m_topPadding - m_scrollY);
            if (forceUpdateGeometry) {
                item->setX(static_cast<double>(card.x));
                item->setWidth(static_cast<double>(card.w));
                item->setHeight(static_cast<double>(card.h));
                applyCardData(item, card);
            }
        } else {
            QQuickItem* item = acquireCardItem(card);
            if (item != nullptr) {
                m_activeCards.insert(idx, item);
            }
        }
        m_seenScratch[idx] = 0;
    }

    m_lastSyncMs = static_cast<double>(totalTimer.nsecsElapsed()) / 1'000'000.0;
    emit poolMetricsChanged();
}

QQuickItem* MasonryViewportItem::acquireCardItem(const LayoutCard& card) {
    if (!m_freePool.empty()) {
        QQuickItem* item = m_freePool.back();
        m_freePool.pop_back();
        item->setX(static_cast<double>(card.x));
        item->setY(static_cast<double>(card.y) + m_topPadding - m_scrollY);
        item->setWidth(static_cast<double>(card.w));
        item->setHeight(static_cast<double>(card.h));
        applyCardData(item, card);
        item->setVisible(true);
        return item;
    }

    QQmlContext* ctx = qmlContext(this);
    QObject* rawObj = m_cardDelegate->beginCreate(ctx);
    auto* item = qobject_cast<QQuickItem*>(rawObj);
    if (item == nullptr) {
        delete rawObj;
        m_cardDelegate->completeCreate();
        return nullptr;
    }

    item->setParent(this);
    item->setParentItem(this);
    item->setX(static_cast<double>(card.x));
    item->setY(static_cast<double>(card.y) + m_topPadding - m_scrollY);
    item->setWidth(static_cast<double>(card.w));
    item->setHeight(static_cast<double>(card.h));
    applyCardData(item, card);
    m_cardDelegate->completeCreate();
    item->setVisible(true);
    return item;
}

void MasonryViewportItem::applyCardData(QQuickItem* item, const LayoutCard& card) {
    const int idx = static_cast<int>(card.itemIndex);
    item->setProperty("cardIndex", idx);
    item->setProperty("cardFooterHeight", m_buffer ? m_buffer->footerHeight() : 44.0);
    item->setProperty("isHovered", idx == m_hoveredIndex);
    item->setProperty("isCheckboxHovered", idx == m_hoveredCheckboxIndex);
    item->setProperty("isSelected", m_selectedIndices.contains(idx));
    if (m_controller != nullptr) {
        item->setProperty("cardImageUrl", m_controller->thumbnailUrlForIndex(card.itemIndex));
        item->setProperty("cardTitle", m_controller->cardTitleForIndex(card.itemIndex));
        item->setProperty("cardSubtitle", m_controller->cardSubtitleForIndex(card.itemIndex));
        item->setProperty("cardOffline", m_controller->cardOfflineForIndex(card.itemIndex));
        item->setProperty("cardAssetId", m_controller->cardAssetIdForIndex(card.itemIndex));
        item->setProperty("cardHdrType", m_controller->cardHdrTypeForIndex(card.itemIndex));
        item->setProperty("cardRating", m_controller->cardRatingForIndex(card.itemIndex));
        item->setProperty("cardExt", m_controller->cardExtForIndex(card.itemIndex));
        item->setProperty("cardColors", m_controller->cardColorsForIndex(card.itemIndex));
    } else {
        item->setProperty("cardImageUrl", QString());
        item->setProperty("cardTitle", QString());
        item->setProperty("cardSubtitle", QString());
        item->setProperty("cardOffline", false);
        item->setProperty("cardAssetId", QString());
        item->setProperty("cardHdrType", QString());
        item->setProperty("cardRating", 0);
        item->setProperty("cardExt", QString());
        item->setProperty("cardColors", QStringList());
    }
}

void MasonryViewportItem::updateCardInteractionFlag(int itemIndex, const char* propName,
                                                    bool value) {
    if (itemIndex < 0) {
        return;
    }
    auto it = m_activeCards.constFind(static_cast<uint32_t>(itemIndex));
    if (it != m_activeCards.cend() && it.value() != nullptr) {
        it.value()->setProperty(propName, value);
    }
}

void MasonryViewportItem::releaseAllCards() {
    for (auto it = m_activeCards.begin(); it != m_activeCards.end(); ++it) {
        delete it.value();
    }
    m_activeCards.clear();
    for (QQuickItem* item : m_freePool) {
        delete item;
    }
    m_freePool.clear();
}

}  // namespace miaopic
