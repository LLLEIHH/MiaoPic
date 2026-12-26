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

    const bool wasActive = m_layoutTransitionActive || m_transitionInterruptedActive;
    m_transitionStartRects = std::move(snapshot);
    m_transitionFromBuffer = m_buffer;
    m_transitionDataEpoch = m_controller ? m_controller->dataEpoch() : 0;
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
    // 动画中途重入时先清空活跃标记并记录中断态，使后续若发生 no-op 重排，调用方能够立即进入
    // finishLayoutTransition() 收尾还原几何与 cardTransitioning，杜绝 m_layoutTransitionArmed 残留卡死
    m_transitionEntries.clear();
    m_layoutTransitionActive = false;
    m_transitionInterruptedActive = wasActive;
    m_layoutTransitionArmed = true;
}

void MasonryViewportItem::cancelLayoutTransition() {
    const bool wasActive = m_layoutTransitionActive || m_transitionInterruptedActive;
    m_layoutTransitionArmed = false;
    m_layoutTransitionActive = false;
    m_transitionInterruptedActive = false;
    m_layoutTransitionProgress = 1.0;
    m_transitionDataEpoch = 0;
    m_transitionScrollAnimating = false;
    m_transitionAnchorIndex = -1;
    m_transitionAnchorOffset = 0.0;
    m_transitionStartRects.clear();
    m_transitionEntries.clear();
    m_transitionFromBuffer.reset();
    if (wasActive) {
        broadcastActiveCardProp(CardProp::Transitioning, false);
        if (!m_scrolling && !m_lodSettled) {
            m_lodSettled = true;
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
    const uint64_t curDataEpoch = m_controller ? m_controller->dataEpoch() : 0;
    if (!m_buffer || !m_index || !m_transitionFromBuffer || !m_cardDelegate || height() <= 0.0 ||
        m_buffer->totalCount() != m_transitionFromBuffer->totalCount() ||
        curDataEpoch != m_transitionDataEpoch) {
        cancelLayoutTransition();
        clampScrollAndNotify();
        emit layoutMetricsChanged();
        syncVisibleCards(true);
        return;
    }

    m_transitionInterruptedActive = false;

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
    m_lodSettleTimer.stop();
    if (m_lodSettled) {
        m_lodSettled = false;
        broadcastActiveCardProp(CardProp::LodSettled, false);
    }

    // 仅预挂载目标严格可见视口内即将滑入的卡片（屏幕外 overscan 延迟到动画结束后由 syncVisibleCards 补齐），
    // 消除首帧在自由池为空时同步实例化十几张屏幕外 QML 卡片引发的明显卡顿。
    const double startVisTop = m_transitionStartScrollY - m_topPadding;
    const double startVisBottom = startVisTop + height();
    const double endVisTop = m_transitionEndScrollY - m_topPadding;
    const double endVisBottom = endVisTop + height();
    const double curFooterH = m_buffer->footerHeight();
    if (endVisBottom > 0.0) {
        m_index->queryVisible(newCards, std::max(0.0, endVisTop), endVisBottom, m_visibleScratch);
        for (uint32_t idx : m_visibleScratch) {
            if (m_activeCards.contains(idx)) continue;
            const LayoutCard& card = newCards[idx];
            if (QQuickItem* item = acquireCardItem(card); item) {
                const bool inVp = (static_cast<double>(card.y + card.h) > endVisTop) &&
                                  (static_cast<double>(card.y) < endVisBottom);
                const QString aid = m_controller ? m_controller->cardAssetIdForIndex(idx) : QString();
                m_activeCards.insert(idx, ActiveCardSlot{item, inVp, curDataEpoch, curFooterH, aid});
            }
        }
    }

    // 预构建连续扁平过渡条目并跳过起止全程处于屏幕外的缓冲区卡片：
    // 动画每帧零 QHash 查找、零离屏卡片重排，同时合并 setPosition + setSize 减少 geometryChange 次数。
    constexpr double kVisMargin = 48.0;
    m_transitionEntries.clear();
    m_transitionEntries.reserve(static_cast<size_t>(m_activeCards.size()));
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
        const bool startVisible = (src.y() + src.height() > startVisTop - kVisMargin) &&
                                  (src.y() < startVisBottom + kVisMargin);
        const bool endVisible =
            (static_cast<double>(dst.y + dst.h) > endVisTop - kVisMargin) &&
            (static_cast<double>(dst.y) < endVisBottom + kVisMargin);
        if (!startVisible && !endVisible) continue;

        TransitionEntry entry;
        entry.item = item;
        entry.x0 = src.x();
        entry.y0 = src.y();
        entry.w0 = src.width();
        entry.h0 = src.height();
        entry.dx = static_cast<double>(dst.x) - entry.x0;
        entry.dy = static_cast<double>(dst.y) - entry.y0;
        entry.dw = static_cast<double>(dst.w) - entry.w0;
        entry.dh = static_cast<double>(dst.h) - entry.h0;
        entry.sizeChanged = (std::abs(entry.dw) > 0.01) || (std::abs(entry.dh) > 0.01);
        m_transitionEntries.push_back(entry);
    }

    broadcastActiveCardProp(CardProp::Transitioning, true);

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

    const double yOffset = m_topPadding - m_scrollY;
    for (const TransitionEntry& e : m_transitionEntries) {
        if (!e.item) continue;
        e.item->setPosition(QPointF(e.x0 + e.dx * t, e.y0 + e.dy * t + yOffset));
        if (e.sizeChanged) {
            e.item->setSize(QSizeF(e.w0 + e.dw * t, e.h0 + e.dh * t));
        }
    }
}

void MasonryViewportItem::finishLayoutTransition() {
    const bool hadTransition = m_layoutTransitionActive || m_transitionInterruptedActive;
    m_layoutTransitionArmed = false;
    m_transitionInterruptedActive = false;
    if (!hadTransition) {
        m_transitionDataEpoch = 0;
        m_transitionStartRects.clear();
        m_transitionEntries.clear();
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
    m_transitionDataEpoch = 0;
    m_transitionScrollAnimating = false;
    m_transitionAnchorIndex = -1;
    m_transitionAnchorOffset = 0.0;
    m_transitionStartRects.clear();
    m_transitionEntries.clear();
    m_transitionFromBuffer.reset();

    if (m_buffer) {
        const auto cards = m_buffer->cards();
        for (auto it = m_activeCards.cbegin(); it != m_activeCards.cend(); ++it) {
            if (it.value().item && it.key() < cards.size()) {
                setCardGeometry(it.value().item, cards[it.key()]);
            }
        }
    }

    const uint64_t curDataEpoch = m_controller ? m_controller->dataEpoch() : 0;
    const bool needDataRefresh = (curDataEpoch != 0 && curDataEpoch != m_syncedDataEpoch);
    syncVisibleCards(needDataRefresh);
    broadcastActiveCardProp(CardProp::Transitioning, false);
    if (!m_scrolling && !m_lodSettled) {
        m_lodSettled = true;
        broadcastActiveCardProp(CardProp::LodSettled, true);
    }
    emit layoutTransitionChanged();
}

}  // namespace miaopic
