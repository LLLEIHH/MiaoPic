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

constexpr std::array<const char*, 28> kCardPropNames = {
    "cardHydrating",     "cardIndex",         "cardFooterHeight", "isHovered",
    "isSelected",        "cardInViewport",    "cardLodSettled",
    "cardFastScrolling", "cardTransitioning", "cardTitle",        "cardSubtitle",
    "cardOffline",       "cardAssetId",       "cardHdrType",      "cardMediaKind",
    "cardDurationMs",    "cardColorBadge",
    "cardRating",        "cardExt",           "cardColors",       "cardThumbRevision",
    "cardNaturalWidth",  "cardNaturalHeight", "cardStackId",      "cardStackCount",
    "cardStackTitle",    "cardProvenance",    "cardImageUrl",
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
    });

    // 质量档静止高清 LOD 延后至停滚 420ms 触发，避免连续浏览间隙短暂停顿即涌入大量原图解码与 D3D11 纹理上传
    initSingleShot(m_lodSettleTimer, 420);
    connect(&m_lodSettleTimer, &QTimer::timeout, this, [this]() {
        if (!m_lodSettled && !m_layoutTransitionActive) {
            m_lodSettled = true;
            broadcastActiveCardProp(CardProp::LodSettled, true);
        }
    });

    initSingleShot(m_fastScrollSettleTimer, 50);
    connect(&m_fastScrollSettleTimer, &QTimer::timeout, this, [this]() {
        m_scrollVelocityEma = 0.0;
        m_fastScrollFrames = 0;
        if (!m_scrollbarDragging) setFastScrolling(false);
    });

    initSingleShot(m_poolTrimTimer, 1500);
    connect(&m_poolTrimTimer, &QTimer::timeout, this, [this]() { trimFreePool(16); });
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
                const auto curIt = m_activeCards.find(idx);
                if (item && idx < cards.size() && curIt != m_activeCards.end() &&
                    curIt.value().item == item) {
                    applyCardData(item, cards[idx]);
                    curIt.value().dataEpoch = m_controller ? m_controller->dataEpoch() : 0;
                    curIt.value().footerHeight = buf->footerHeight();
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
    const double signedDelta = clamped - m_scrollY;
    const double delta = std::abs(signedDelta);
    if (signedDelta > 0.5) m_scrollDirection = 1;
    else if (signedDelta < -0.5) m_scrollDirection = -1;
    const double dtMs =
        m_lastScrollClock.isValid()
            ? std::max(1.0, static_cast<double>(m_lastScrollClock.nsecsElapsed()) / 1'000'000.0)
            : 16.0;
    m_lastScrollClock.restart();
    const double velocityPxPerSec = (delta * 1000.0) / dtMs;
    if (dtMs > 120.0) {
        m_scrollVelocityEma = velocityPxPerSec;
        m_fastScrollFrames = 0;
    } else {
        m_scrollVelocityEma = m_scrollVelocityEma * 0.65 + velocityPxPerSec * 0.35;
    }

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
        broadcastActiveCardProp(CardProp::LodSettled, false);
    }
    if (m_scrollVelocityEma >= 3200.0) {
        ++m_fastScrollFrames;
    } else {
        m_fastScrollFrames = 0;
    }
    if (m_scrollbarDragging || delta >= 640.0 || m_fastScrollFrames >= 2) {
        setFastScrolling(true);
        if (!m_scrollbarDragging) m_fastScrollSettleTimer.start(50);
    } else if (m_fastScrolling && !m_scrollbarDragging && !m_fastScrollSettleTimer.isActive()) {
        m_fastScrollSettleTimer.start(50);
    }
    m_scrollIdleTimer.start();
    m_lodSettleTimer.start();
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
        m_fastScrollSettleTimer.start(16);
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
    if (m_marqueeSelectionPending) {
        flushPendingMarqueeSelection();
    }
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

void MasonryViewportItem::setDisplayThumbEdge(int edge) {
    const int clamped = (edge <= 0) ? 0 : std::clamp(edge, 256, 768);
    if (clamped == m_displayThumbEdge) return;
    m_displayThumbEdge = clamped;
    emit displayThumbEdgeChanged();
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
        setScrollY(m_scrollY + dy);
        event->accept();
    } else {
        event->ignore();
    }
}

void MasonryViewportItem::setHoverState(int nextCard) {
    if (nextCard != m_hoveredIndex) {
        updateCardInteractionFlag(std::exchange(m_hoveredIndex, nextCard), CardProp::IsHovered, false);
        updateCardInteractionFlag(m_hoveredIndex, CardProp::IsHovered, true);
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

void MasonryViewportItem::resetScrollOnNextLayout() {
    m_pendingResetScroll = true;
}

void MasonryViewportItem::pullFromController() {
    resetDragInteraction();
    setHoverState(-1);

    if (std::exchange(m_pendingResetScroll, false)) {
        m_fastScrollSettleTimer.stop();
        m_scrollVelocityEma = 0.0;
        m_fastScrollFrames = 0;
        m_scrollDirection = 1;
        m_lastPrefetchScrollY = -1e9;
        if (m_fastScrolling) setFastScrolling(false);
        if (m_scrollY != 0.0) {
            m_scrollY = 0.0;
            emit scrollYChanged();
        }
    }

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
    item->setPosition(QPointF(static_cast<double>(card.x),
                              static_cast<double>(card.y) + m_topPadding - m_scrollY));
    item->setSize(QSizeF(static_cast<double>(card.w), static_cast<double>(card.h)));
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

    constexpr size_t kMaxFreePool = 28;
    auto recycleItem = [this](QQuickItem* item) {
        if (!item) return;
        ensureCardPropCache(item);
        writeCardProp(item, CardProp::Hydrating, true);
        writeCardProp(item, CardProp::InViewport, false);
        writeCardProp(item, CardProp::AssetId, QString());
        writeCardProp(item, CardProp::ImageUrl, QString());
        item->setVisible(false);
        if (m_freePool.size() < kMaxFreePool) {
            m_freePool.push_back(item);
        } else {
            delete item;
        }
    };

    auto recycleAllActive = [&]() {
        for (auto it = m_activeCards.begin(); it != m_activeCards.end(); ++it) {
            recycleItem(it.value().item);
        }
        m_activeCards.clear();
    };

    if (!buf || !idxPtr || !m_cardDelegate || height() <= 0.0) {
        recycleAllActive();
        return;
    }

    const auto cards = buf->cards();
    if (m_seenScratch.size() != cards.size()) m_seenScratch.assign(cards.size(), 0);

    // 快滚期间保留 200px 缓冲区配合方向性 Rust 内存 LRU 预取，减少反复销毁重建与露白
    const double effectiveOverscan = m_fastScrolling ? std::min(m_overscan, 200.0) : m_overscan;
    const double visTop = m_scrollY - m_topPadding;
    const double visBottom = visTop + height();
    const double yBottom = visBottom + effectiveOverscan;
    if (yBottom <= 0.0) {
        recycleAllActive();
        return;
    }

    idxPtr->queryVisible(cards, std::max(0.0, visTop - effectiveOverscan), yBottom, m_visibleScratch);

    const uint64_t curDataEpoch = m_controller ? m_controller->dataEpoch() : 0;
    const double curFooterH = buf->footerHeight();
    const bool datasetChanged = forceUpdateGeometry && curDataEpoch != 0 &&
                                curDataEpoch != m_syncedDataEpoch && !m_activeCards.isEmpty() &&
                                m_controller != nullptr;

    if (datasetChanged) {
        // 切文件夹/筛选/排序时按 assetId 复用在屏卡片及已上传 GPU 纹理，共同素材零重载零闪烁
        QHash<QString, ActiveCardSlot> prevByAsset;
        prevByAsset.reserve(m_activeCards.size());
        for (auto it = m_activeCards.begin(); it != m_activeCards.end(); ++it) {
            ActiveCardSlot slot = it.value();
            if (slot.item && !slot.assetId.isEmpty() && !prevByAsset.contains(slot.assetId)) {
                prevByAsset.insert(slot.assetId, std::move(slot));
            } else {
                recycleItem(slot.item);
            }
        }
        m_activeCards.clear();

        QHash<uint32_t, ActiveCardSlot> matched;
        matched.reserve(static_cast<qsizetype>(m_visibleScratch.size()));
        for (uint32_t idx : m_visibleScratch) {
            const QString aid = m_controller->cardAssetIdForIndex(idx);
            if (!aid.isEmpty()) {
                if (auto prevIt = prevByAsset.find(aid); prevIt != prevByAsset.end()) {
                    matched.insert(idx, std::move(prevIt.value()));
                    prevByAsset.erase(prevIt);
                }
            }
        }
        for (auto it = prevByAsset.begin(); it != prevByAsset.end(); ++it) {
            recycleItem(it.value().item);
        }

        for (uint32_t idx : m_visibleScratch) {
            const LayoutCard& card = cards[idx];
            const bool inVp = (static_cast<double>(card.y + card.h) > visTop) &&
                              (static_cast<double>(card.y) < visBottom);
            if (auto mIt = matched.find(idx); mIt != matched.end()) {
                ActiveCardSlot slot = std::move(mIt.value());
                setCardGeometry(slot.item, card);
                applyCardData(slot.item, card);
                slot.inViewport = inVp;
                slot.dataEpoch = curDataEpoch;
                slot.footerHeight = curFooterH;
                m_activeCards.insert(idx, std::move(slot));
            } else if (QQuickItem* item = acquireCardItem(card); item) {
                const QString aid = m_controller->cardAssetIdForIndex(idx);
                m_activeCards.insert(idx, ActiveCardSlot{item, inVp, curDataEpoch, curFooterH, aid});
            }
        }
    } else {
        for (uint32_t idx : m_visibleScratch) m_seenScratch[idx] = 1;

        m_toRecycleScratch.clear();
        for (auto it = m_activeCards.cbegin(); it != m_activeCards.cend(); ++it) {
            if (it.key() >= m_seenScratch.size() || m_seenScratch[it.key()] == 0) {
                m_toRecycleScratch.push_back(it.key());
            }
        }
        for (uint32_t idx : m_toRecycleScratch) recycleItem(m_activeCards.take(idx).item);

        // 使用 ActiveCardSlot.dataEpoch + inViewport 缓存解耦纯几何重排与全量 25 属性重写（B#8）
        for (uint32_t idx : m_visibleScratch) {
            const LayoutCard& card = cards[idx];
            const bool inVp = (static_cast<double>(card.y + card.h) > visTop) &&
                              (static_cast<double>(card.y) < visBottom);
            if (auto it = m_activeCards.find(idx); it != m_activeCards.end()) {
                QQuickItem* item = it.value().item;
                if (forceUpdateGeometry) {
                    setCardGeometry(item, card);
                    if (curDataEpoch == 0 || it.value().dataEpoch != curDataEpoch) {
                        applyCardData(item, card);
                        it.value().dataEpoch = curDataEpoch;
                        it.value().footerHeight = curFooterH;
                        it.value().inViewport = inVp;
                        it.value().assetId =
                            m_controller ? m_controller->cardAssetIdForIndex(idx) : QString();
                    } else {
                        if (it.value().inViewport != inVp) {
                            it.value().inViewport = inVp;
                            ensureCardPropCache(item);
                            writeCardProp(item, CardProp::InViewport, inVp);
                        }
                        if (!qFuzzyCompare(it.value().footerHeight, curFooterH)) {
                            it.value().footerHeight = curFooterH;
                            ensureCardPropCache(item);
                            writeCardProp(item, CardProp::FooterHeight, curFooterH);
                        }
                    }
                } else {
                    item->setY(static_cast<double>(card.y) + m_topPadding - m_scrollY);
                    if (it.value().inViewport != inVp) {
                        it.value().inViewport = inVp;
                        writeCardProp(item, CardProp::InViewport, inVp);
                    }
                }
            } else if (QQuickItem* item = acquireCardItem(card); item) {
                const QString aid = m_controller ? m_controller->cardAssetIdForIndex(idx) : QString();
                const ActiveCardSlot slot{item, inVp, curDataEpoch, curFooterH, aid};
                if (auto oldIt = m_activeCards.find(idx); oldIt != m_activeCards.end()) {
                    recycleItem(oldIt.value().item);
                    oldIt.value() = slot;
                } else {
                    m_activeCards.insert(idx, slot);
                }
            }
            m_seenScratch[idx] = 0;
        }
    }

    if (curDataEpoch != 0) m_syncedDataEpoch = curDataEpoch;
    maybeTriggerThumbPrefetch(forceUpdateGeometry || datasetChanged);

    if (m_freePool.size() > 16) m_poolTrimTimer.start();
}

void MasonryViewportItem::maybeTriggerThumbPrefetch(bool force) {
    if (!m_controller || !m_buffer || !m_index || height() <= 0.0 || m_layoutTransitionActive) {
        return;
    }
    const auto cards = m_buffer->cards();
    if (cards.empty()) return;

    const uint64_t curEpoch = m_controller->dataEpoch();
    const double stepThreshold = std::max(260.0, height() * 0.45);
    const bool movedEnough = std::abs(m_scrollY - m_lastPrefetchScrollY) >= stepThreshold;
    const bool dirFlipped = (m_scrollDirection != m_lastPrefetchDir);
    const bool epochChanged = (curEpoch != m_lastPrefetchEpoch);
    if (!force && !movedEnough && !dirFlipped && !epochChanged) return;

    m_lastPrefetchScrollY = m_scrollY;
    m_lastPrefetchDir = m_scrollDirection;
    m_lastPrefetchEpoch = curEpoch;

    const double visTop = m_scrollY - m_topPadding;
    const double visBottom = visTop + height();
    const double lookahead =
        m_fastScrolling ? std::max(1400.0, height() * 2.5) : std::max(900.0, height() * 1.6);

    double qTop = 0.0;
    double qBottom = 0.0;
    bool reverseOrder = false;
    if (m_scrollDirection >= 0 || force) {
        qTop = std::max(0.0, visBottom - 80.0);
        qBottom = visBottom + lookahead;
    } else {
        qTop = std::max(0.0, visTop - lookahead);
        qBottom = std::max(0.0, visTop + 80.0);
        reverseOrder = true;
    }
    if (qBottom <= qTop) return;

    m_index->queryVisible(cards, qTop, qBottom, m_prefetchScratch);
    if (m_prefetchScratch.empty()) return;
    if (reverseOrder) {
        std::reverse(m_prefetchScratch.begin(), m_prefetchScratch.end());
    }
    m_controller->prewarmThumbnailIndices(m_prefetchScratch, m_displayThumbEdge, false);
}

QQuickItem* MasonryViewportItem::acquireCardItem(const LayoutCard& card) {
    QQuickItem* item = nullptr;
    const bool fromPool = !m_freePool.empty();
    if (fromPool) {
        item = m_freePool.back();
        m_freePool.pop_back();
    } else {
        QQmlContext* ctx = qmlContext(this);
        if (!ctx) ctx = m_cardDelegate->creationContext();
        QObject* rawObj = m_cardDelegate->beginCreate(ctx);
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
    MasonryCardSnapshot snap;
    if (c) c->fillCardSnapshot(card.itemIndex, snap);
    const bool urlChanged = (readCardProp(item, CardProp::ImageUrl).toString() != snap.thumbnailUrl) ||
                            readCardProp(item, CardProp::Hydrating).toBool();
    if (urlChanged) set(CardProp::Hydrating, true);

    set(CardProp::Index, idx);
    set(CardProp::FooterHeight, m_buffer ? m_buffer->footerHeight() : 44.0);
    set(CardProp::IsHovered, idx == m_hoveredIndex);
    set(CardProp::IsSelected, m_selectedIndices.contains(idx));
    set(CardProp::InViewport, inVp);
    set(CardProp::LodSettled, m_lodSettled);
    set(CardProp::FastScrolling, m_fastScrolling);
    set(CardProp::Transitioning, m_layoutTransitionActive);
    set(CardProp::Title, snap.title);
    set(CardProp::Subtitle, snap.subtitle);
    set(CardProp::Offline, snap.offline);
    set(CardProp::AssetId, snap.assetId);
    set(CardProp::HdrType, snap.hdrType);
    set(CardProp::MediaKind, snap.mediaKind);
    set(CardProp::DurationMs, snap.durationMs);
    set(CardProp::ColorBadge, snap.colorBadge);
    set(CardProp::Rating, snap.rating);
    set(CardProp::Ext, snap.ext);
    set(CardProp::Colors, snap.colors);
    set(CardProp::ThumbRevision, snap.thumbRevision);
    set(CardProp::NaturalWidth, snap.naturalWidth);
    set(CardProp::NaturalHeight, snap.naturalHeight);
    set(CardProp::StackId, snap.stackId);
    set(CardProp::StackCount, snap.stackCount);
    set(CardProp::StackTitle, snap.stackTitle);
    set(CardProp::Provenance, snap.provenance);
    set(CardProp::ImageUrl, snap.thumbnailUrl);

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
}

void MasonryViewportItem::releaseAllCards() {
    m_poolTrimTimer.stop();
    m_layoutTransitionArmed = false;
    m_layoutTransitionActive = false;
    m_transitionInterruptedActive = false;
    m_transitionDataEpoch = 0;
    m_transitionStartRects.clear();
    m_transitionEntries.clear();
    m_transitionFromBuffer.reset();
    for (auto it = m_activeCards.begin(); it != m_activeCards.end(); ++it) delete it.value().item;
    m_activeCards.clear();
    for (QQuickItem* item : m_freePool) delete item;
    m_freePool.clear();
}

}  // namespace miaopic
