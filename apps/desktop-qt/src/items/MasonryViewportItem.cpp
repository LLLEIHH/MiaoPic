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
#include <cstring>

namespace miaopic {

MasonryViewportItem::MasonryViewportItem(QQuickItem* parent) : QQuickItem(parent) {
    setClip(true);
    setAcceptedMouseButtons(Qt::LeftButton | Qt::RightButton);
    setAcceptHoverEvents(true);

    // 质量档静止 LOD 判定防抖定时器（180ms，对齐方案 §4.3）
    m_scrollIdleTimer.setSingleShot(true);
    m_scrollIdleTimer.setInterval(180);
    connect(&m_scrollIdleTimer, &QTimer::timeout, this, [this]() {
        if (m_scrolling) {
            m_scrolling = false;
            emit scrollingChanged();
        }
        if (!m_lodSettled) {
            m_lodSettled = true;
            emit lodSettledChanged();
            updateActiveCardsLodState();
        }
    });

    // 高速滚动/拖拽滑块停驻恢复定时器（停驻 75ms 或松开滚动条 25ms 后恢复磁盘解码与 overscan）
    m_fastScrollSettleTimer.setSingleShot(true);
    m_fastScrollSettleTimer.setInterval(75);
    connect(&m_fastScrollSettleTimer, &QTimer::timeout, this, [this]() {
        if (!m_scrollbarDragging) {
            setFastScrolling(false);
        }
    });

    // 空闲 2 秒后主动收缩卡片回收池至 4 个，避免离屏 QQuickItem 与纹理常驻堆内存
    m_poolTrimTimer.setSingleShot(true);
    m_poolTrimTimer.setInterval(2000);
    connect(&m_poolTrimTimer, &QTimer::timeout, this, [this]() { trimFreePool(4); });
}

MasonryViewportItem::~MasonryViewportItem() {
    releaseAllCards();
}

void MasonryViewportItem::setCardDelegate(QQmlComponent* delegate) {
    if (m_cardDelegate == delegate) {
        return;
    }
    releaseAllCards();
    m_cardProps = {};
    m_cardDelegate = delegate;
    emit cardDelegateChanged();
    syncVisibleCards(true);
}

void MasonryViewportItem::ensureCardPropCache(const QQuickItem* item) {
    if (item == nullptr) {
        return;
    }
    const QMetaObject* mo = item->metaObject();
    if (mo == nullptr || mo == m_cardProps.meta) {
        return;
    }
    auto resolve = [mo](const char* name) -> QMetaProperty {
        const int idx = mo->indexOfProperty(name);
        return idx >= 0 ? mo->property(idx) : QMetaProperty{};
    };
    m_cardProps.meta = mo;
    m_cardProps.cardHydrating = resolve("cardHydrating");
    m_cardProps.cardIndex = resolve("cardIndex");
    m_cardProps.cardFooterHeight = resolve("cardFooterHeight");
    m_cardProps.isHovered = resolve("isHovered");
    m_cardProps.isCheckboxHovered = resolve("isCheckboxHovered");
    m_cardProps.isSelected = resolve("isSelected");
    m_cardProps.cardInViewport = resolve("cardInViewport");
    m_cardProps.cardLodSettled = resolve("cardLodSettled");
    m_cardProps.cardFastScrolling = resolve("cardFastScrolling");
    m_cardProps.cardTitle = resolve("cardTitle");
    m_cardProps.cardSubtitle = resolve("cardSubtitle");
    m_cardProps.cardOffline = resolve("cardOffline");
    m_cardProps.cardAssetId = resolve("cardAssetId");
    m_cardProps.cardHdrType = resolve("cardHdrType");
    m_cardProps.cardRating = resolve("cardRating");
    m_cardProps.cardExt = resolve("cardExt");
    m_cardProps.cardColors = resolve("cardColors");
    m_cardProps.cardThumbRevision = resolve("cardThumbRevision");
    m_cardProps.cardNaturalWidth = resolve("cardNaturalWidth");
    m_cardProps.cardNaturalHeight = resolve("cardNaturalHeight");
    m_cardProps.cardImageUrl = resolve("cardImageUrl");
}

void MasonryViewportItem::writeCardProp(QQuickItem* item, const QMetaProperty& prop,
                                        const char* fallbackName, const QVariant& value) {
    if (prop.isValid()) {
        prop.write(item, value);
    } else {
        item->setProperty(fallbackName, value);
    }
}

QVariant MasonryViewportItem::readCardProp(const QQuickItem* item, const QMetaProperty& prop,
                                           const char* fallbackName) {
    return prop.isValid() ? prop.read(item) : item->property(fallbackName);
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
        connect(m_controller, &MasonrySourceBase::singleCardDataChanged, this,
                [this](uint32_t itemIndex) {
                    if (!m_buffer) {
                        return;
                    }
                    const auto cards = m_buffer->cards();
                    const auto it = m_activeCards.constFind(itemIndex);
                    if (it != m_activeCards.cend() && it.value() != nullptr &&
                        itemIndex < cards.size()) {
                        applyCardData(it.value(), cards[itemIndex]);
                    }
                });
        connect(m_controller, &MasonrySourceBase::singleCardRevisionChanged, this,
                [this](uint32_t itemIndex, int revision) {
                    const auto it = m_activeCards.constFind(itemIndex);
                    if (it != m_activeCards.cend() && it.value() != nullptr) {
                        ensureCardPropCache(it.value());
                        writeCardProp(it.value(), m_cardProps.cardThumbRevision,
                                      "cardThumbRevision", revision);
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
    const double delta = std::abs(clamped - m_scrollY);
    double dtMs = 16.0;
    if (m_lastScrollClock.isValid()) {
        dtMs = std::max(1.0, static_cast<double>(m_lastScrollClock.nsecsElapsed()) / 1'000'000.0);
    }
    m_lastScrollClock.restart();
    const double velocityPxPerSec = (delta * 1000.0) / dtMs;

    m_scrollY = clamped;
    if (!m_scrolling) {
        m_scrolling = true;
        emit scrollingChanged();
    }
    if (m_lodSettled) {
        m_lodSettled = false;
        emit lodSettledChanged();
        updateActiveCardsLodState();
    }
    if (m_scrollbarDragging || delta >= 520.0 || velocityPxPerSec >= 2600.0) {
        setFastScrolling(true);
        if (!m_scrollbarDragging) {
            m_fastScrollSettleTimer.start(75);
        }
    } else if (m_fastScrolling && !m_scrollbarDragging && !m_fastScrollSettleTimer.isActive()) {
        m_fastScrollSettleTimer.start(75);
    }
    m_scrollIdleTimer.start();
    emit scrollYChanged();
    scheduleSyncVisibleCards(false);
}

void MasonryViewportItem::setScrollbarDragging(bool dragging) {
    if (m_scrollbarDragging == dragging) {
        return;
    }
    m_scrollbarDragging = dragging;
    if (dragging) {
        m_fastScrollSettleTimer.stop();
        setFastScrolling(true);
    } else if (m_fastScrolling) {
        m_fastScrollSettleTimer.start(25);
    }
}

void MasonryViewportItem::setFastScrolling(bool fast) {
    if (m_fastScrolling == fast) {
        return;
    }
    m_fastScrolling = fast;
    emit fastScrollingChanged();
    updateActiveCardsFastScrollState();
    if (!fast) {
        scheduleSyncVisibleCards(false);
    }
}

void MasonryViewportItem::scheduleSyncVisibleCards(bool forceUpdateGeometry) {
    if (window() == nullptr) {
        m_syncPending = false;
        m_forceSyncPending = false;
        syncVisibleCards(forceUpdateGeometry);
        return;
    }
    m_syncPending = true;
    m_forceSyncPending = m_forceSyncPending || forceUpdateGeometry;
    polish();
}

void MasonryViewportItem::updatePolish() {
    if (!m_syncPending) {
        return;
    }
    const bool force = m_forceSyncPending;
    m_syncPending = false;
    m_forceSyncPending = false;
    syncVisibleCards(force);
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
    const double nextScroll = std::clamp(m_scrollY, 0.0, maxScrollY());
    const bool scrollChanged = (nextScroll != m_scrollY);
    m_scrollY = nextScroll;
    emit paddingChanged();
    if (scrollChanged) {
        emit scrollYChanged();
    }
    emit layoutMetricsChanged();
    scheduleSyncVisibleCards(false);
}

void MasonryViewportItem::setBottomPadding(double px) {
    const double clamped = std::max(0.0, px);
    if (qFuzzyCompare(clamped, m_bottomPadding)) return;
    m_bottomPadding = clamped;
    const double nextScroll = std::clamp(m_scrollY, 0.0, maxScrollY());
    const bool scrollChanged = (nextScroll != m_scrollY);
    m_scrollY = nextScroll;
    emit paddingChanged();
    if (scrollChanged) {
        emit scrollYChanged();
    }
    emit layoutMetricsChanged();
    scheduleSyncVisibleCards(false);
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
    const double anchorScroll =
        std::clamp(static_cast<double>(target.y) + m_topPadding - 120.0, 0.0, maxScrollY());

    // 极端往返：锚点 → 底部 → 中部 → 顶部 → 锚点
    setScrollY(anchorScroll);
    setScrollY(maxScrollY());
    setScrollY(maxScrollY() * 0.5);
    setScrollY(0.0);
    setScrollY(anchorScroll);
    syncVisibleCards(false);

    auto it = m_activeCards.constFind(safeIdx);
    if (it == m_activeCards.cend() || it.value() == nullptr) {
        return -1.0;
    }
    const double reconstructedLogicalY = it.value()->y() + m_scrollY - m_topPadding;
    return std::abs(reconstructedLogicalY - static_cast<double>(target.y));
}

void MasonryViewportItem::itemChange(ItemChange change, const ItemChangeData& value) {
    QQuickItem::itemChange(change, value);
    if (change == ItemVisibleHasChanged && !value.boolValue) {
        trimFreePool(0);
    }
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
    if (m_hoveredCheckboxIndex != -1) {
        m_hoveredCheckboxIndex = -1;
        unsetCursor();
    }
    if (m_hoveredIndex != -1) {
        m_hoveredIndex = -1;
        emit hoveredIndexChanged();
    }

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
                : smallestIndexInSet(valid);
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
    constexpr size_t kMaxFreePool = 12;
    auto recycleItem = [this](QQuickItem* item) {
        if (item == nullptr) {
            return;
        }
        ensureCardPropCache(item);
        // 回收时立即清空 cardImageUrl，取消离屏在途解码并释放 GPU 纹理
        writeCardProp(item, m_cardProps.cardHydrating, "cardHydrating", true);
        writeCardProp(item, m_cardProps.cardInViewport, "cardInViewport", false);
        writeCardProp(item, m_cardProps.cardImageUrl, "cardImageUrl", QString());
        item->setVisible(false);
        if (m_freePool.size() < kMaxFreePool) {
            m_freePool.push_back(item);
        } else {
            delete item;
        }
    };

    if (!m_buffer || !m_index || m_cardDelegate == nullptr || height() <= 0.0) {
        for (auto it = m_activeCards.begin(); it != m_activeCards.end(); ++it) {
            recycleItem(it.value());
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

    // 高速滚动/拖拽滑块期间动态收窄 overscan 为 0，仅保留严格在屏卡片，直接减半挂载与显存波动
    const double effectiveOverscan = m_fastScrolling ? 0.0 : m_overscan;
    const double yTop = std::max(0.0, m_scrollY - m_topPadding - effectiveOverscan);
    const double yBottom = std::max(0.0, m_scrollY - m_topPadding + height() + effectiveOverscan);

    QElapsedTimer queryTimer;
    queryTimer.start();
    m_index->queryVisible(cards, yTop, yBottom, m_visibleScratch);
    m_lastQueryUs = static_cast<double>(queryTimer.nsecsElapsed()) / 1000.0;

    for (uint32_t idx : m_visibleScratch) {
        m_seenScratch[idx] = 1;
    }

    const double visTop = m_scrollY - m_topPadding;
    const double visBottom = visTop + height();

    // 1) 回收已滚出视口 + overscan 的卡片到池中
    m_toRecycleScratch.clear();
    for (auto it = m_activeCards.cbegin(); it != m_activeCards.cend(); ++it) {
        const uint32_t idx = it.key();
        if (idx >= m_seenScratch.size() || m_seenScratch[idx] == 0) {
            m_toRecycleScratch.push_back(idx);
        }
    }
    for (uint32_t idx : m_toRecycleScratch) {
        recycleItem(m_activeCards.take(idx));
    }

    // 2) 更新可见卡片位置或从回收池挂载新进入卡片
    for (uint32_t idx : m_visibleScratch) {
        const LayoutCard& card = cards[idx];
        const bool inVp = (static_cast<double>(card.y + card.h) > visTop) &&
                          (static_cast<double>(card.y) < visBottom);
        auto it = m_activeCards.constFind(idx);
        if (it != m_activeCards.cend()) {
            QQuickItem* item = it.value();
            item->setY(static_cast<double>(card.y) + m_topPadding - m_scrollY);
            if (forceUpdateGeometry) {
                item->setX(static_cast<double>(card.x));
                item->setWidth(static_cast<double>(card.w));
                item->setHeight(static_cast<double>(card.h));
                applyCardData(item, card);
            } else if (readCardProp(item, m_cardProps.cardInViewport, "cardInViewport").toBool() != inVp) {
                writeCardProp(item, m_cardProps.cardInViewport, "cardInViewport", inVp);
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
    if (m_freePool.size() > 4) {
        m_poolTrimTimer.start();
    }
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
    ensureCardPropCache(item);
    const int idx = static_cast<int>(card.itemIndex);
    const double visTop = m_scrollY - m_topPadding;
    const double visBottom = visTop + height();
    const bool inVp = (static_cast<double>(card.y + card.h) > visTop) &&
                      (static_cast<double>(card.y) < visBottom);
    const QString nextUrl =
        m_controller != nullptr ? m_controller->thumbnailUrlForIndex(card.itemIndex) : QString();
    const bool urlChanged =
        (readCardProp(item, m_cardProps.cardImageUrl, "cardImageUrl").toString() != nextUrl) ||
        readCardProp(item, m_cardProps.cardHydrating, "cardHydrating").toBool();
    if (urlChanged) {
        writeCardProp(item, m_cardProps.cardHydrating, "cardHydrating", true);
    }
    writeCardProp(item, m_cardProps.cardIndex, "cardIndex", idx);
    writeCardProp(item, m_cardProps.cardFooterHeight, "cardFooterHeight",
                  m_buffer ? m_buffer->footerHeight() : 44.0);
    writeCardProp(item, m_cardProps.isHovered, "isHovered", idx == m_hoveredIndex);
    writeCardProp(item, m_cardProps.isCheckboxHovered, "isCheckboxHovered",
                  idx == m_hoveredCheckboxIndex);
    writeCardProp(item, m_cardProps.isSelected, "isSelected", m_selectedIndices.contains(idx));
    writeCardProp(item, m_cardProps.cardInViewport, "cardInViewport", inVp);
    writeCardProp(item, m_cardProps.cardLodSettled, "cardLodSettled", m_lodSettled);
    writeCardProp(item, m_cardProps.cardFastScrolling, "cardFastScrolling", m_fastScrolling);
    if (m_controller != nullptr) {
        writeCardProp(item, m_cardProps.cardTitle, "cardTitle",
                      m_controller->cardTitleForIndex(card.itemIndex));
        writeCardProp(item, m_cardProps.cardSubtitle, "cardSubtitle",
                      m_controller->cardSubtitleForIndex(card.itemIndex));
        writeCardProp(item, m_cardProps.cardOffline, "cardOffline",
                      m_controller->cardOfflineForIndex(card.itemIndex));
        writeCardProp(item, m_cardProps.cardAssetId, "cardAssetId",
                      m_controller->cardAssetIdForIndex(card.itemIndex));
        writeCardProp(item, m_cardProps.cardHdrType, "cardHdrType",
                      m_controller->cardHdrTypeForIndex(card.itemIndex));
        writeCardProp(item, m_cardProps.cardRating, "cardRating",
                      m_controller->cardRatingForIndex(card.itemIndex));
        writeCardProp(item, m_cardProps.cardExt, "cardExt",
                      m_controller->cardExtForIndex(card.itemIndex));
        writeCardProp(item, m_cardProps.cardColors, "cardColors",
                      m_controller->cardColorsForIndex(card.itemIndex));
        writeCardProp(item, m_cardProps.cardThumbRevision, "cardThumbRevision",
                      m_controller->cardThumbRevisionForIndex(card.itemIndex));
        writeCardProp(item, m_cardProps.cardNaturalWidth, "cardNaturalWidth",
                      m_controller->cardNaturalWidthForIndex(card.itemIndex));
        writeCardProp(item, m_cardProps.cardNaturalHeight, "cardNaturalHeight",
                      m_controller->cardNaturalHeightForIndex(card.itemIndex));
        writeCardProp(item, m_cardProps.cardImageUrl, "cardImageUrl", nextUrl);
    } else {
        writeCardProp(item, m_cardProps.cardTitle, "cardTitle", QString());
        writeCardProp(item, m_cardProps.cardSubtitle, "cardSubtitle", QString());
        writeCardProp(item, m_cardProps.cardOffline, "cardOffline", false);
        writeCardProp(item, m_cardProps.cardAssetId, "cardAssetId", QString());
        writeCardProp(item, m_cardProps.cardHdrType, "cardHdrType", QString());
        writeCardProp(item, m_cardProps.cardRating, "cardRating", 0);
        writeCardProp(item, m_cardProps.cardExt, "cardExt", QString());
        writeCardProp(item, m_cardProps.cardColors, "cardColors", QStringList());
        writeCardProp(item, m_cardProps.cardThumbRevision, "cardThumbRevision", 1);
        writeCardProp(item, m_cardProps.cardNaturalWidth, "cardNaturalWidth", 0);
        writeCardProp(item, m_cardProps.cardNaturalHeight, "cardNaturalHeight", 0);
        writeCardProp(item, m_cardProps.cardImageUrl, "cardImageUrl", QString());
    }
    if (urlChanged) {
        writeCardProp(item, m_cardProps.cardHydrating, "cardHydrating", false);
    }
}

void MasonryViewportItem::updateActiveCardsLodState() {
    for (auto it = m_activeCards.cbegin(); it != m_activeCards.cend(); ++it) {
        if (it.value() != nullptr) {
            ensureCardPropCache(it.value());
            writeCardProp(it.value(), m_cardProps.cardLodSettled, "cardLodSettled", m_lodSettled);
        }
    }
}

void MasonryViewportItem::updateActiveCardsFastScrollState() {
    for (auto it = m_activeCards.cbegin(); it != m_activeCards.cend(); ++it) {
        if (it.value() != nullptr) {
            ensureCardPropCache(it.value());
            writeCardProp(it.value(), m_cardProps.cardFastScrolling, "cardFastScrolling",
                          m_fastScrolling);
        }
    }
}

void MasonryViewportItem::updateCardInteractionFlag(int itemIndex, const char* propName,
                                                    bool value) {
    if (itemIndex < 0) {
        return;
    }
    auto it = m_activeCards.constFind(static_cast<uint32_t>(itemIndex));
    if (it != m_activeCards.cend() && it.value() != nullptr) {
        ensureCardPropCache(it.value());
        if (std::strcmp(propName, "isHovered") == 0) {
            writeCardProp(it.value(), m_cardProps.isHovered, propName, value);
        } else if (std::strcmp(propName, "isCheckboxHovered") == 0) {
            writeCardProp(it.value(), m_cardProps.isCheckboxHovered, propName, value);
        } else {
            it.value()->setProperty(propName, value);
        }
    }
}

void MasonryViewportItem::trimFreePool(size_t targetSize) {
    if (m_freePool.size() <= targetSize) {
        return;
    }
    while (m_freePool.size() > targetSize) {
        delete m_freePool.back();
        m_freePool.pop_back();
    }
    emit poolMetricsChanged();
}

void MasonryViewportItem::releaseAllCards() {
    m_poolTrimTimer.stop();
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
