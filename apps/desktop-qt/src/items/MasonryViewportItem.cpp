#include "items/MasonryViewportItem.h"

#include <QCursor>
#include <QHoverEvent>
#include <QMouseEvent>
#include <QQmlContext>
#include <QWheelEvent>

#include <algorithm>
#include <cmath>
#include <utility>

namespace miaopic {

namespace {

constexpr std::array<const char*, 21> kCardPropNames = {
    "cardHydrating",     "cardIndex",         "cardFooterHeight", "isHovered",
    "isSelected",        "cardInViewport",    "cardLodSettled",
    "cardFastScrolling", "cardTitle",         "cardSubtitle",     "cardOffline",
    "cardAssetId",       "cardHdrType",       "cardColorBadge",   "cardRating",       "cardExt",
    "cardColors",        "cardThumbRevision", "cardNaturalWidth", "cardNaturalHeight",
    "cardImageUrl",
};

}  // namespace

MasonryViewportItem::MasonryViewportItem(QQuickItem* parent) : QQuickItem(parent) {
    static_assert(kCardPropNames.size() == kCardPropCount, "CardProp 名称表必须与枚举严格对齐");
    setClip(true);
    setAcceptedMouseButtons(Qt::LeftButton | Qt::RightButton);
    setAcceptHoverEvents(true);

    auto initSingleShot = [](QTimer& t, int ms) {
        t.setSingleShot(true);
        t.setInterval(ms);
    };
    initSingleShot(m_scrollIdleTimer, 180);
    connect(&m_scrollIdleTimer, &QTimer::timeout, this, [this]() {
        if (m_scrolling) {
            m_scrolling = false;
            emit scrollingChanged();
        }
        if (!m_lodSettled) {
            m_lodSettled = true;
            emit lodSettledChanged();
            broadcastActiveCardProp(CardProp::LodSettled, true);
        }
    });

    initSingleShot(m_fastScrollSettleTimer, 75);
    connect(&m_fastScrollSettleTimer, &QTimer::timeout, this, [this]() {
        if (!m_scrollbarDragging) setFastScrolling(false);
    });

    initSingleShot(m_poolTrimTimer, 2000);
    connect(&m_poolTrimTimer, &QTimer::timeout, this, [this]() { trimFreePool(4); });
}

void MasonryViewportItem::setCardDelegate(QQmlComponent* delegate) {
    if (m_cardDelegate == delegate) return;
    releaseAllCards();
    m_cardPropMeta = nullptr;
    m_cardProps = {};
    m_cardDelegate = delegate;
    emit cardDelegateChanged();
    syncVisibleCards(true);
}

void MasonryViewportItem::ensureCardPropCache(const QQuickItem* item) {
    if (!item) return;
    const QMetaObject* mo = item->metaObject();
    if (!mo || mo == m_cardPropMeta) return;
    m_cardPropMeta = mo;
    for (size_t i = 0; i < kCardPropCount; ++i) {
        const int idx = mo->indexOfProperty(kCardPropNames[i]);
        m_cardProps[i] = idx >= 0 ? mo->property(idx) : QMetaProperty{};
    }
}

void MasonryViewportItem::writeCardProp(QQuickItem* item, CardProp prop, const QVariant& value) {
    const size_t i = static_cast<size_t>(prop);
    if (m_cardProps[i].isValid()) {
        m_cardProps[i].write(item, value);
    } else {
        item->setProperty(kCardPropNames[i], value);
    }
}

QVariant MasonryViewportItem::readCardProp(const QQuickItem* item, CardProp prop) const {
    const size_t i = static_cast<size_t>(prop);
    return m_cardProps[i].isValid() ? m_cardProps[i].read(item) : item->property(kCardPropNames[i]);
}

void MasonryViewportItem::setController(MasonrySourceBase* controller) {
    if (m_controller == controller) return;
    if (m_controller) disconnect(m_controller, nullptr, this, nullptr);
    m_controller = controller;
    if (m_controller) {
        connect(m_controller, &MasonrySourceBase::layoutUpdated, this,
                &MasonryViewportItem::pullFromController);
        connect(m_controller, &MasonrySourceBase::cardDataChanged, this, [this]() {
            // 栈上固定 shared_ptr，防止 applyCardData 同步 QML 回调重入替换 m_buffer 造成 UAF
            const auto buf = m_buffer;
            if (!buf) return;
            const auto cards = buf->cards();
            QList<QPair<uint32_t, QQuickItem*>> snapshot;
            snapshot.reserve(m_activeCards.size());
            for (auto it = m_activeCards.cbegin(); it != m_activeCards.cend(); ++it) {
                snapshot.emplaceBack(it.key(), it.value().item);
            }
            for (const auto& [idx, item] : snapshot) {
                const auto curIt = m_activeCards.constFind(idx);
                if (item && idx < cards.size() && curIt != m_activeCards.cend() &&
                    curIt.value().item == item) {
                    applyCardData(item, cards[idx]);
                }
            }
        });
        connect(m_controller, &MasonrySourceBase::singleCardDataChanged, this,
                [this](uint32_t itemIndex) {
                    const auto buf = m_buffer;
                    if (!buf) return;
                    const auto cards = buf->cards();
                    const auto it = m_activeCards.constFind(itemIndex);
                    if (it != m_activeCards.cend() && it.value().item && itemIndex < cards.size()) {
                        applyCardData(it.value().item, cards[itemIndex]);
                    }
                });
        connect(m_controller, &MasonrySourceBase::singleCardRevisionChanged, this,
                [this](uint32_t itemIndex, int revision) {
                    if (const auto it = m_activeCards.constFind(itemIndex);
                        it != m_activeCards.cend() && it.value().item) {
                        ensureCardPropCache(it.value().item);
                        writeCardProp(it.value().item, CardProp::ThumbRevision, revision);
                    }
                });
    }
    emit controllerChanged();
    pullFromController();
}

bool MasonryViewportItem::clampScrollAndNotify() {
    const double clamped = std::clamp(m_scrollY, 0.0, maxScrollY());
    if (clamped == m_scrollY) return false;
    m_scrollY = clamped;
    emit scrollYChanged();
    return true;
}

int MasonryViewportItem::hitTestAt(const QPointF& pos) const {
    return (m_buffer && m_index) ? m_index->hitTest(m_buffer->cards(), pos.x(), toLogicalY(pos.y()))
                                 : -1;
}

void MasonryViewportItem::setScrollY(double y) {
    const double clamped = std::clamp(y, 0.0, maxScrollY());
    if (clamped == m_scrollY) return;
    const double delta = std::abs(clamped - m_scrollY);
    const double dtMs =
        m_lastScrollClock.isValid()
            ? std::max(1.0, static_cast<double>(m_lastScrollClock.nsecsElapsed()) / 1'000'000.0)
            : 16.0;
    m_lastScrollClock.restart();
    const double velocityPxPerSec = (delta * 1000.0) / dtMs;

    m_scrollY = clamped;
    if (m_layoutTransitionActive) {
        m_transitionScrollAnimating = false;
        emit scrollYChanged();
        applyTransitionGeometry(m_layoutTransitionProgress);
        return;
    }
    if (!m_scrolling) {
        m_scrolling = true;
        emit scrollingChanged();
    }
    if (m_lodSettled) {
        m_lodSettled = false;
        emit lodSettledChanged();
        broadcastActiveCardProp(CardProp::LodSettled, false);
    }
    if (m_scrollbarDragging || delta >= 520.0 || velocityPxPerSec >= 2600.0) {
        setFastScrolling(true);
        if (!m_scrollbarDragging) m_fastScrollSettleTimer.start(75);
    } else if (m_fastScrolling && !m_scrollbarDragging && !m_fastScrollSettleTimer.isActive()) {
        m_fastScrollSettleTimer.start(75);
    }
    m_scrollIdleTimer.start();
    emit scrollYChanged();
    scheduleSyncVisibleCards(false);
}

void MasonryViewportItem::setScrollbarDragging(bool dragging) {
    if (m_scrollbarDragging == dragging) return;
    m_scrollbarDragging = dragging;
    if (dragging) {
        m_fastScrollSettleTimer.stop();
        setFastScrolling(true);
    } else if (m_fastScrolling) {
        m_fastScrollSettleTimer.start(25);
    }
}

void MasonryViewportItem::setFastScrolling(bool fast) {
    if (m_fastScrolling == fast) return;
    m_fastScrolling = fast;
    emit fastScrollingChanged();
    broadcastActiveCardProp(CardProp::FastScrolling, m_fastScrolling);
    if (!fast) scheduleSyncVisibleCards(false);
}

void MasonryViewportItem::scheduleSyncVisibleCards(bool forceUpdateGeometry) {
    if (!window()) {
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
    if (!m_syncPending) return;
    const bool force = std::exchange(m_forceSyncPending, false);
    m_syncPending = false;
    syncVisibleCards(force);
}

void MasonryViewportItem::setOverscan(double px) {
    const double clamped = std::max(0.0, px);
    if (clamped == m_overscan) return;
    m_overscan = clamped;
    emit overscanChanged();
    syncVisibleCards(false);
}

void MasonryViewportItem::setPadding(double& field, double px) {
    const double clamped = std::max(0.0, px);
    if (qFuzzyCompare(clamped, field)) return;
    field = clamped;
    const double nextScroll = std::clamp(m_scrollY, 0.0, maxScrollY());
    const bool scrollChanged = (nextScroll != m_scrollY);
    m_scrollY = nextScroll;
    emit paddingChanged();
    if (scrollChanged) emit scrollYChanged();
    emit layoutMetricsChanged();
    scheduleSyncVisibleCards(false);
}

QVariantMap MasonryViewportItem::cardRect(int itemIndex) const {
    if (!m_buffer || itemIndex < 0) return {};
    const auto cards = m_buffer->cards();
    const auto idx = static_cast<size_t>(itemIndex);
    if (idx >= cards.size()) return {};
    const LayoutCard& c = cards[idx];
    return {{QStringLiteral("itemIndex"), static_cast<int>(c.itemIndex)},
            {QStringLiteral("x"), static_cast<double>(c.x)},
            {QStringLiteral("y"), static_cast<double>(c.y)},
            {QStringLiteral("w"), static_cast<double>(c.w)},
            {QStringLiteral("h"), static_cast<double>(c.h)}};
}

double MasonryViewportItem::runRoundTripDriftCheck(int anchorIndex) {
    const auto buf = m_buffer;
    if (!buf || buf->totalCount() == 0) return 0.0;
    const auto cards = buf->cards();
    const uint32_t safeIdx =
        static_cast<uint32_t>(std::clamp(anchorIndex, 0, static_cast<int>(cards.size()) - 1));
    // 按值拷贝 target，避免 setScrollY 发射信号触发重入替换 m_buffer 导致悬垂引用
    const LayoutCard target = cards[safeIdx];
    const double anchorScroll =
        std::clamp(static_cast<double>(target.y) + m_topPadding - 120.0, 0.0, maxScrollY());

    for (double y : {anchorScroll, maxScrollY(), maxScrollY() * 0.5, 0.0, anchorScroll}) {
        setScrollY(y);
    }
    syncVisibleCards(false);

    const auto it = m_activeCards.constFind(safeIdx);
    if (it == m_activeCards.cend() || !it.value().item) return -1.0;
    return std::abs(toLogicalY(it.value().item->y()) - static_cast<double>(target.y));
}

void MasonryViewportItem::itemChange(ItemChange change, const ItemChangeData& value) {
    QQuickItem::itemChange(change, value);
    if (change == ItemVisibleHasChanged && !value.boolValue) trimFreePool(0);
}

void MasonryViewportItem::geometryChange(const QRectF& newGeometry, const QRectF& oldGeometry) {
    QQuickItem::geometryChange(newGeometry, oldGeometry);
    if (newGeometry.height() != oldGeometry.height()) {
        clampScrollAndNotify();
        emit layoutMetricsChanged();
        syncVisibleCards(false);
    }
}

void MasonryViewportItem::wheelEvent(QWheelEvent* event) {
    if (event->modifiers().testFlag(Qt::ControlModifier)) {
        int delta = event->angleDelta().y();
        if (delta == 0) delta = event->pixelDelta().y() * 2;
        if (delta != 0) {
            if ((m_ctrlWheelAccum > 0 && delta < 0) || (m_ctrlWheelAccum < 0 && delta > 0)) {
                m_ctrlWheelAccum = 0;
            }
            m_ctrlWheelAccum += delta;
            if (const int steps = m_ctrlWheelAccum / 120; steps != 0) {
                m_ctrlWheelAccum -= steps * 120;
                emit zoomWheelRequested(steps);
            }
            event->accept();
            return;
        }
    }
    m_ctrlWheelAccum = 0;

    const QPoint px = event->pixelDelta();
    const QPoint ang = event->angleDelta();
    const double dy = !px.isNull() ? -static_cast<double>(px.y())
                                   : (!ang.isNull() ? -static_cast<double>(ang.y()) * 0.9 : 0.0);
    if (dy != 0.0) {
        scrollBy(dy);
        event->accept();
    } else {
        event->ignore();
    }
}

void MasonryViewportItem::setHoverState(int nextCard) {
    if (nextCard != m_hoveredIndex) {
        updateCardInteractionFlag(std::exchange(m_hoveredIndex, nextCard), CardProp::IsHovered, false);
        updateCardInteractionFlag(m_hoveredIndex, CardProp::IsHovered, true);
        emit hoveredIndexChanged();
    }
}

void MasonryViewportItem::hoverMoveEvent(QHoverEvent* event) {
    if (!m_buffer || !m_index) return;
    setHoverState(hitTestAt(event->position()));
}

void MasonryViewportItem::hoverLeaveEvent(QHoverEvent* event) {
    Q_UNUSED(event);
    setHoverState(-1);
}

void MasonryViewportItem::pullFromController() {
    resetDragInteraction();
    setHoverState(-1);

    m_buffer = m_controller ? m_controller->buffer() : nullptr;
    m_index = m_controller ? m_controller->index() : nullptr;

    const size_t n = m_buffer ? m_buffer->cards().size() : 0;
    m_seenScratch.assign(n, 0);

    if (!m_selectedIndices.isEmpty()) {
        QSet<int> valid;
        for (int idx : m_selectedIndices) {
            if (idx >= 0 && static_cast<size_t>(idx) < n) valid.insert(idx);
        }
        const int nextPrimary =
            (m_selectedIndex >= 0 && static_cast<size_t>(m_selectedIndex) < n &&
             valid.contains(m_selectedIndex))
                ? m_selectedIndex
                : smallestIndexInSet(valid);
        if (valid != m_selectedIndices || nextPrimary != m_selectedIndex) {
            applySelectionSet(valid, nextPrimary);
        }
    }

    if (m_layoutTransitionArmed) {
        startTransitionFromNewLayout();
        return;
    }
    cancelLayoutTransition();

    clampScrollAndNotify();
    emit layoutMetricsChanged();
    syncVisibleCards(true);
}

void MasonryViewportItem::setCardGeometry(QQuickItem* item, const LayoutCard& card) const {
    item->setX(static_cast<double>(card.x));
    item->setY(static_cast<double>(card.y) + m_topPadding - m_scrollY);
    item->setWidth(static_cast<double>(card.w));
    item->setHeight(static_cast<double>(card.h));
}

void MasonryViewportItem::syncVisibleCards(bool forceUpdateGeometry) {
    if (m_layoutTransitionActive) {
        applyTransitionGeometry(m_layoutTransitionProgress);
        return;
    }
    if (m_inSync) {
        // 阻止 acquireCardItem / applyCardData 触发 QML 信号重入破坏 m_visibleScratch 与 m_activeCards
        scheduleSyncVisibleCards(forceUpdateGeometry);
        return;
    }
    struct SyncGuard {
        bool& flag;
        explicit SyncGuard(bool& f) : flag(f) { flag = true; }
        ~SyncGuard() { flag = false; }
    } syncGuard{m_inSync};

    m_syncPending = false;
    m_forceSyncPending = false;

    // 栈上固定零拷贝 LayoutBuffer 与 LayoutIndex 生命周期，防止回调重入释放底层 Rust 缓冲导致 UAF
    const auto buf = m_buffer;
    const auto idxPtr = m_index;

    constexpr size_t kMaxFreePool = 12;
    auto recycleItem = [this](QQuickItem* item) {
        if (!item) return;
        ensureCardPropCache(item);
        writeCardProp(item, CardProp::Hydrating, true);
        writeCardProp(item, CardProp::InViewport, false);
        writeCardProp(item, CardProp::ImageUrl, QString());
        item->setVisible(false);
        if (m_freePool.size() < kMaxFreePool) {
            m_freePool.push_back(item);
        } else {
            delete item;
        }
    };

    auto emitPoolMetricsIfChanged = [this]() {
        const int active = static_cast<int>(m_activeCards.size());
        const int freeSz = static_cast<int>(m_freePool.size());
        if (active != m_lastReportedActiveCount || freeSz != m_lastReportedFreePoolSize) {
            m_lastReportedActiveCount = active;
            m_lastReportedFreePoolSize = freeSz;
            emit poolMetricsChanged();
        }
    };

    auto recycleAllActive = [&]() {
        for (auto it = m_activeCards.begin(); it != m_activeCards.end(); ++it) {
            recycleItem(it.value().item);
        }
        m_activeCards.clear();
        emitPoolMetricsIfChanged();
    };

    if (!buf || !idxPtr || !m_cardDelegate || height() <= 0.0) {
        recycleAllActive();
        return;
    }

    QElapsedTimer totalTimer;
    totalTimer.start();
    const auto cards = buf->cards();
    if (m_seenScratch.size() != cards.size()) m_seenScratch.assign(cards.size(), 0);

    const double effectiveOverscan = m_fastScrolling ? 0.0 : m_overscan;
    const double visTop = m_scrollY - m_topPadding;
    const double visBottom = visTop + height();
    const double yBottom = visBottom + effectiveOverscan;
    if (yBottom <= 0.0) {
        recycleAllActive();
        return;
    }

    QElapsedTimer queryTimer;
    queryTimer.start();
    idxPtr->queryVisible(cards, std::max(0.0, visTop - effectiveOverscan), yBottom, m_visibleScratch);
    m_lastQueryUs = static_cast<double>(queryTimer.nsecsElapsed()) / 1000.0;

    for (uint32_t idx : m_visibleScratch) m_seenScratch[idx] = 1;

    m_toRecycleScratch.clear();
    for (auto it = m_activeCards.cbegin(); it != m_activeCards.cend(); ++it) {
        if (it.key() >= m_seenScratch.size() || m_seenScratch[it.key()] == 0) {
            m_toRecycleScratch.push_back(it.key());
        }
    }
    for (uint32_t idx : m_toRecycleScratch) recycleItem(m_activeCards.take(idx).item);

    // 使用 ActiveCardSlot.inViewport 缓存避免热滚动循环内调用 QMetaProperty::read
    for (uint32_t idx : m_visibleScratch) {
        const LayoutCard& card = cards[idx];
        const bool inVp = (static_cast<double>(card.y + card.h) > visTop) &&
                          (static_cast<double>(card.y) < visBottom);
        if (auto it = m_activeCards.find(idx); it != m_activeCards.end()) {
            QQuickItem* item = it.value().item;
            if (forceUpdateGeometry) {
                setCardGeometry(item, card);
                applyCardData(item, card);
                it.value().inViewport = inVp;
            } else {
                item->setY(static_cast<double>(card.y) + m_topPadding - m_scrollY);
                if (it.value().inViewport != inVp) {
                    it.value().inViewport = inVp;
                    writeCardProp(item, CardProp::InViewport, inVp);
                }
            }
        } else if (QQuickItem* item = acquireCardItem(card); item) {
            if (auto oldIt = m_activeCards.find(idx); oldIt != m_activeCards.end()) {
                recycleItem(oldIt.value().item);
                oldIt.value() = ActiveCardSlot{item, inVp};
            } else {
                m_activeCards.insert(idx, ActiveCardSlot{item, inVp});
            }
        }
        m_seenScratch[idx] = 0;
    }

    m_lastSyncMs = static_cast<double>(totalTimer.nsecsElapsed()) / 1'000'000.0;
    if (m_freePool.size() > 4) m_poolTrimTimer.start();
    emitPoolMetricsIfChanged();
}

QQuickItem* MasonryViewportItem::acquireCardItem(const LayoutCard& card) {
    QQuickItem* item = nullptr;
    const bool fromPool = !m_freePool.empty();
    if (fromPool) {
        item = m_freePool.back();
        m_freePool.pop_back();
    } else {
        QObject* rawObj = m_cardDelegate->beginCreate(qmlContext(this));
        item = qobject_cast<QQuickItem*>(rawObj);
        if (!item) {
            delete rawObj;
            m_cardDelegate->completeCreate();
            return nullptr;
        }
        item->setParent(this);
        item->setParentItem(this);
    }
    setCardGeometry(item, card);
    applyCardData(item, card);
    if (!fromPool) m_cardDelegate->completeCreate();
    item->setVisible(true);
    return item;
}

void MasonryViewportItem::applyCardData(QQuickItem* item, const LayoutCard& card) {
    ensureCardPropCache(item);
    auto set = [&](CardProp p, const QVariant& v) { writeCardProp(item, p, v); };
    const int idx = static_cast<int>(card.itemIndex);
    const double visTop = m_scrollY - m_topPadding;
    const bool inVp = (static_cast<double>(card.y + card.h) > visTop) &&
                      (static_cast<double>(card.y) < visTop + height());
    const MasonrySourceBase* c = m_controller.data();
    const uint32_t ci = card.itemIndex;
    const QString nextUrl = c ? c->thumbnailUrlForIndex(ci) : QString();
    const bool urlChanged = (readCardProp(item, CardProp::ImageUrl).toString() != nextUrl) ||
                            readCardProp(item, CardProp::Hydrating).toBool();
    if (urlChanged) set(CardProp::Hydrating, true);

    set(CardProp::Index, idx);
    set(CardProp::FooterHeight, m_buffer ? m_buffer->footerHeight() : 44.0);
    set(CardProp::IsHovered, idx == m_hoveredIndex);
    set(CardProp::IsSelected, m_selectedIndices.contains(idx));
    set(CardProp::InViewport, inVp);
    set(CardProp::LodSettled, m_lodSettled);
    set(CardProp::FastScrolling, m_fastScrolling);
    set(CardProp::Title, c ? c->cardTitleForIndex(ci) : QString());
    set(CardProp::Subtitle, c ? c->cardSubtitleForIndex(ci) : QString());
    set(CardProp::Offline, c ? c->cardOfflineForIndex(ci) : false);
    set(CardProp::AssetId, c ? c->cardAssetIdForIndex(ci) : QString());
    set(CardProp::HdrType, c ? c->cardHdrTypeForIndex(ci) : QString());
    set(CardProp::ColorBadge, c ? c->cardColorBadgeForIndex(ci) : QString());
    set(CardProp::Rating, c ? c->cardRatingForIndex(ci) : 0);
    set(CardProp::Ext, c ? c->cardExtForIndex(ci) : QString());
    set(CardProp::Colors, c ? c->cardColorsForIndex(ci) : QStringList());
    set(CardProp::ThumbRevision, c ? c->cardThumbRevisionForIndex(ci) : 1);
    set(CardProp::NaturalWidth, c ? c->cardNaturalWidthForIndex(ci) : 0);
    set(CardProp::NaturalHeight, c ? c->cardNaturalHeightForIndex(ci) : 0);
    set(CardProp::ImageUrl, nextUrl);

    if (urlChanged) set(CardProp::Hydrating, false);
}

void MasonryViewportItem::broadcastActiveCardProp(CardProp prop, const QVariant& value) {
    for (auto it = m_activeCards.cbegin(); it != m_activeCards.cend(); ++it) {
        if (it.value().item) {
            ensureCardPropCache(it.value().item);
            writeCardProp(it.value().item, prop, value);
        }
    }
}

void MasonryViewportItem::updateCardInteractionFlag(int itemIndex, CardProp prop, bool value) {
    if (itemIndex < 0) return;
    if (const auto it = m_activeCards.constFind(static_cast<uint32_t>(itemIndex));
        it != m_activeCards.cend() && it.value().item) {
        ensureCardPropCache(it.value().item);
        writeCardProp(it.value().item, prop, value);
    }
}

void MasonryViewportItem::trimFreePool(size_t targetSize) {
    if (m_freePool.size() <= targetSize) return;
    while (m_freePool.size() > targetSize) {
        delete m_freePool.back();
        m_freePool.pop_back();
    }
    m_lastReportedActiveCount = static_cast<int>(m_activeCards.size());
    m_lastReportedFreePoolSize = static_cast<int>(m_freePool.size());
    emit poolMetricsChanged();
}

void MasonryViewportItem::releaseAllCards() {
    m_poolTrimTimer.stop();
    m_layoutTransitionArmed = false;
    m_layoutTransitionActive = false;
    m_transitionStartRects.clear();
    m_transitionFromBuffer.reset();
    for (auto it = m_activeCards.begin(); it != m_activeCards.end(); ++it) delete it.value().item;
    m_activeCards.clear();
    for (QQuickItem* item : m_freePool) delete item;
    m_freePool.clear();
    m_lastReportedActiveCount = 0;
    m_lastReportedFreePoolSize = 0;
}

}  // namespace miaopic
