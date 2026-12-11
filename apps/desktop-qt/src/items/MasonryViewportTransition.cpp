#include "items/MasonryViewportItem.h"

#include <algorithm>
#include <cmath>
#include <limits>
#include <utility>

namespace miaopic {

void MasonryViewportItem::beginLayoutTransition() {
    if (!m_buffer || !m_index || height() <= 0.0) {
        cancelLayoutTransition();
        return;
    }

    QHash<uint32_t, QRectF> snapshot;
    snapshot.reserve(m_activeCards.size());
    int anchorIdx = -1;
    double anchorBestDist = std::numeric_limits<double>::infinity();
    double anchorY = 0.0;
    const double visTop = m_scrollY - m_topPadding;
    const double visBottom = visTop + height();

    for (auto it = m_activeCards.cbegin(); it != m_activeCards.cend(); ++it) {
        QQuickItem* item = it.value().item;
        if (!item || !item->isVisible()) continue;
        const double logicalY = item->y() + m_scrollY - m_topPadding;
        snapshot.insert(it.key(), QRectF(item->x(), logicalY, item->width(), item->height()));

        const int idx = static_cast<int>(it.key());
        const bool inVp = (logicalY + item->height() > visTop) && (logicalY < visBottom);
        if (!inVp) continue;
        if (idx == m_selectedIndex) {
            anchorIdx = idx;
            anchorY = logicalY;
            anchorBestDist = -1.0;
        } else if (anchorBestDist >= 0.0) {
            const double dist = std::abs(logicalY - visTop);
            if (dist < anchorBestDist) {
                anchorBestDist = dist;
                anchorIdx = idx;
                anchorY = logicalY;
            }
        }
    }

    m_transitionStartRects = std::move(snapshot);
    m_transitionFromBuffer = m_buffer;
    m_transitionStartScrollY = m_scrollY;
    m_transitionEndScrollY = m_scrollY;
    m_transitionScrollAnimating = false;
    if (m_scrollY > 0.5 && anchorIdx >= 0) {
        m_transitionAnchorIndex = anchorIdx;
        m_transitionAnchorOffset = m_scrollY - (anchorY + m_topPadding);
    } else {
        m_transitionAnchorIndex = -1;
        m_transitionAnchorOffset = 0.0;
    }
    m_layoutTransitionArmed = true;
}

void MasonryViewportItem::cancelLayoutTransition() {
    const bool wasActive = m_layoutTransitionActive;
    m_layoutTransitionArmed = false;
    m_layoutTransitionActive = false;
    m_layoutTransitionProgress = 1.0;
    m_transitionScrollAnimating = false;
    m_transitionAnchorIndex = -1;
    m_transitionAnchorOffset = 0.0;
    m_transitionStartRects.clear();
    m_transitionFromBuffer.reset();
    if (wasActive) {
        if (!m_scrolling && !m_lodSettled) {
            m_lodSettled = true;
            emit lodSettledChanged();
            broadcastActiveCardProp(CardProp::LodSettled, true);
        }
        emit layoutTransitionChanged();
    }
}

bool MasonryViewportItem::lookupTransitionStartRect(uint32_t itemIndex, QRectF* out) const noexcept {
    if (const auto it = m_transitionStartRects.constFind(itemIndex);
        it != m_transitionStartRects.cend()) {
        *out = it.value();
        return true;
    }
    if (m_transitionFromBuffer) {
        const auto oldCards = m_transitionFromBuffer->cards();
        if (itemIndex < oldCards.size()) {
            const LayoutCard& c = oldCards[itemIndex];
            *out = QRectF(static_cast<double>(c.x), static_cast<double>(c.y),
                          static_cast<double>(c.w), static_cast<double>(c.h));
            return true;
        }
    }
    return false;
}

void MasonryViewportItem::startTransitionFromNewLayout() {
    m_layoutTransitionArmed = false;
    if (!m_buffer || !m_index || !m_transitionFromBuffer || !m_cardDelegate || height() <= 0.0 ||
        m_buffer->totalCount() != m_transitionFromBuffer->totalCount()) {
        cancelLayoutTransition();
        clampScrollAndNotify();
        emit layoutMetricsChanged();
        syncVisibleCards(true);
        return;
    }

    const auto newCards = m_buffer->cards();
    const double newMaxScroll = maxScrollY();
    if (m_transitionAnchorIndex >= 0 &&
        static_cast<size_t>(m_transitionAnchorIndex) < newCards.size()) {
        const double newAnchorY =
            static_cast<double>(newCards[static_cast<size_t>(m_transitionAnchorIndex)].y);
        m_transitionEndScrollY =
            std::clamp(newAnchorY + m_topPadding + m_transitionAnchorOffset, 0.0, newMaxScroll);
    } else {
        m_transitionEndScrollY = std::clamp(m_transitionStartScrollY, 0.0, newMaxScroll);
    }
    m_transitionScrollAnimating =
        std::abs(m_transitionEndScrollY - m_transitionStartScrollY) > 0.5;

    m_layoutTransitionActive = true;
    m_layoutTransitionProgress = 0.0;
    if (m_lodSettled) {
        m_lodSettled = false;
        emit lodSettledChanged();
        broadcastActiveCardProp(CardProp::LodSettled, false);
    }

    // 预挂载目标视口内即将滑入的卡片，同时保留当前已在屏的卡片直至动画结束再回收，
    // 避免开合过程中底部卡片突然闪烁消失或卡顿。
    const double effectiveOverscan = m_fastScrolling ? 0.0 : m_overscan;
    const double endVisTop = m_transitionEndScrollY - m_topPadding;
    const double endVisBottom = endVisTop + height();
    if (endVisBottom + effectiveOverscan > 0.0) {
        m_index->queryVisible(newCards, std::max(0.0, endVisTop - effectiveOverscan),
                              endVisBottom + effectiveOverscan, m_visibleScratch);
        for (uint32_t idx : m_visibleScratch) {
            if (m_activeCards.contains(idx)) continue;
            const LayoutCard& card = newCards[idx];
            if (QQuickItem* item = acquireCardItem(card); item) {
                const bool inVp = (static_cast<double>(card.y + card.h) > endVisTop) &&
                                  (static_cast<double>(card.y) < endVisBottom);
                m_activeCards.insert(idx, ActiveCardSlot{item, inVp});
            }
        }
    }

    applyTransitionGeometry(0.0);
    emit layoutMetricsChanged();
    emit layoutTransitionChanged();
}

void MasonryViewportItem::setLayoutTransitionProgress(double progress) {
    const double clamped = std::clamp(progress, 0.0, 1.0);
    if (std::abs(clamped - m_layoutTransitionProgress) < 1e-6) return;
    m_layoutTransitionProgress = clamped;
    if (m_layoutTransitionActive) {
        applyTransitionGeometry(clamped);
    }
    emit layoutTransitionChanged();
}

void MasonryViewportItem::applyTransitionGeometry(double t) {
    if (!m_buffer) return;
    if (m_transitionScrollAnimating) {
        const double nextScroll =
            m_transitionStartScrollY + (m_transitionEndScrollY - m_transitionStartScrollY) * t;
        if (std::abs(nextScroll - m_scrollY) > 1e-4) {
            m_scrollY = nextScroll;
            emit scrollYChanged();
        }
    }

    const auto newCards = m_buffer->cards();
    const double invT = 1.0 - t;
    for (auto it = m_activeCards.cbegin(); it != m_activeCards.cend(); ++it) {
        QQuickItem* item = it.value().item;
        const uint32_t idx = it.key();
        if (!item || idx >= newCards.size()) continue;
        const LayoutCard& dst = newCards[idx];
        QRectF src;
        if (!lookupTransitionStartRect(idx, &src)) {
            src = QRectF(static_cast<double>(dst.x), static_cast<double>(dst.y),
                         static_cast<double>(dst.w), static_cast<double>(dst.h));
        }
        const double x = src.x() * invT + static_cast<double>(dst.x) * t;
        const double y = src.y() * invT + static_cast<double>(dst.y) * t;
        const double w = src.width() * invT + static_cast<double>(dst.w) * t;
        const double h = src.height() * invT + static_cast<double>(dst.h) * t;
        item->setX(x);
        item->setY(y + m_topPadding - m_scrollY);
        item->setWidth(w);
        item->setHeight(h);
    }
}

void MasonryViewportItem::finishLayoutTransition() {
    m_layoutTransitionArmed = false;
    if (!m_layoutTransitionActive) {
        m_transitionStartRects.clear();
        m_transitionFromBuffer.reset();
        return;
    }

    if (m_transitionScrollAnimating) {
        const double finalScroll = std::clamp(m_transitionEndScrollY, 0.0, maxScrollY());
        if (finalScroll != m_scrollY) {
            m_scrollY = finalScroll;
            emit scrollYChanged();
        }
    } else {
        clampScrollAndNotify();
    }

    m_layoutTransitionActive = false;
    m_layoutTransitionProgress = 1.0;
    m_transitionScrollAnimating = false;
    m_transitionAnchorIndex = -1;
    m_transitionAnchorOffset = 0.0;
    m_transitionStartRects.clear();
    m_transitionFromBuffer.reset();

    if (m_buffer) {
        const auto cards = m_buffer->cards();
        for (auto it = m_activeCards.cbegin(); it != m_activeCards.cend(); ++it) {
            if (it.value().item && it.key() < cards.size()) {
                setCardGeometry(it.value().item, cards[it.key()]);
            }
        }
    }

    syncVisibleCards(false);
    if (!m_scrolling && !m_lodSettled) {
        m_lodSettled = true;
        emit lodSettledChanged();
        broadcastActiveCardProp(CardProp::LodSettled, true);
    }
    emit layoutTransitionChanged();
}

}  // namespace miaopic
