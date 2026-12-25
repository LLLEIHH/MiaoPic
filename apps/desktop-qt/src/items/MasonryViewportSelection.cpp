#include "items/MasonryViewportItem.h"

#include <QMouseEvent>

#include <algorithm>
#include <cmath>
#include <utility>

namespace miaopic {

int MasonryViewportItem::smallestIndexInSet(const QSet<int>& set) noexcept {
    return set.isEmpty() ? -1 : *std::min_element(set.constBegin(), set.constEnd());
}

void MasonryViewportItem::selectSingle(int itemIndex) {
    applySelectionSet(QSet<int>{itemIndex}, itemIndex);
}

void MasonryViewportItem::clearMarqueeState() {
    m_marqueeActive = false;
    m_marqueeSelectionPending = false;
    m_hasLastMarqueeScratch = false;
    m_lastMarqueeScratch.clear();
    m_marqueeRect = QRectF();
    emit marqueeChanged();
}

void MasonryViewportItem::flushPendingMarqueeSelection() {
    if (!m_marqueeSelectionPending) return;
    m_marqueeSelectionPending = false;
    if (!m_buffer || !m_index || m_dragMode != DragMode::Marquee) return;

    m_index->queryRect(m_buffer->cards(), m_pressPos.x(), m_pressLogicalY, m_marqueeCurPos.x(),
                       toLogicalY(m_marqueeCurPos.y()), m_marqueeScratch);
    if (m_hasLastMarqueeScratch && m_marqueeScratch == m_lastMarqueeScratch) return;
    m_lastMarqueeScratch = m_marqueeScratch;
    m_hasLastMarqueeScratch = true;

    QSet<int> next =
        m_pressModifiers.testFlag(Qt::ControlModifier) ? m_preDragSelection : QSet<int>{};
    int primary = m_selectedIndex;
    for (uint32_t idx : m_marqueeScratch) {
        primary = static_cast<int>(idx);
        next.insert(primary);
    }
    if (next.isEmpty()) {
        primary = -1;
    } else if (!next.contains(primary)) {
        primary = smallestIndexInSet(next);
    }
    applySelectionSet(next, primary);
}

void MasonryViewportItem::resetDragInteraction() {
    // 仅重置交互态
    const bool wasCardDragging = (m_dragMode == DragMode::CardDrag);
    m_pressing = false;
    m_rightPressing = false;
    m_pressHitIndex = -1;
    m_rightPressHitIndex = -1;
    m_dragMode = DragMode::None;
    m_preDragSelection.clear();
    m_marqueeSelectionPending = false;
    m_hasLastMarqueeScratch = false;
    m_lastMarqueeScratch.clear();
    if (m_marqueeActive) clearMarqueeState();
    if (wasCardDragging) emit cardDragCancelled();
}

void MasonryViewportItem::adoptNativeCardDrag() {
    // 原生 OS QDrag 会接管鼠标捕获并触发 mouseUngrabEvent()：
    // 提前退出内部 CardDrag 状态并清除悬停，避免误发 cardDragCancelled() 或残留卡片悬停态。
    m_pressing = false;
    m_pressHitIndex = -1;
    m_dragMode = DragMode::None;
    m_preDragSelection.clear();
    setHoverState(-1);
}

void MasonryViewportItem::setSelectedIndex(int idx) {
    if (idx < 0) {
        clearSelection();
    } else if (idx < totalCount()) {
        selectSingle(idx);
    }
}

QVariantList MasonryViewportItem::selectedIndices() const {
    QVector<int> sorted(m_selectedIndices.cbegin(), m_selectedIndices.cend());
    std::sort(sorted.begin(), sorted.end());
    QVariantList out;
    out.reserve(sorted.size());
    for (int idx : sorted) out.append(idx);
    return out;
}

void MasonryViewportItem::selectAll() {
    const int n = totalCount();
    if (n <= 0) {
        clearSelection();
        return;
    }
    QSet<int> next;
    next.reserve(n);
    for (int i = 0; i < n; ++i) next.insert(i);
    applySelectionSet(next, 0);
}

void MasonryViewportItem::selectIndices(const QVariantList& indices) {
    const int limit = totalCount();
    QSet<int> next;
    int primary = -1;
    for (const QVariant& v : indices) {
        if (const int idx = v.toInt(); idx >= 0 && idx < limit) {
            next.insert(idx);
            primary = idx;
        }
    }
    applySelectionSet(next, primary);
}

void MasonryViewportItem::toggleCardSelection(int itemIndex) {
    if (itemIndex < 0 || itemIndex >= totalCount()) return;
    QSet<int> next = m_selectedIndices;
    const bool removed = next.remove(itemIndex);
    if (!removed) next.insert(itemIndex);
    applySelectionSet(next, removed ? smallestIndexInSet(next) : itemIndex);
}

void MasonryViewportItem::applySelectionSet(const QSet<int>& next, int primaryIndex) {
    const bool setChanged = (next != m_selectedIndices);
    const bool primaryChanged = (primaryIndex != m_selectedIndex);
    if (!setChanged && !primaryChanged) return;

    // 仅遍历当前活跃卡片 O(visible)，避免全选 10 万项时 O(N) 哈希探测卡顿
    for (auto it = m_activeCards.cbegin(); it != m_activeCards.cend(); ++it) {
        QQuickItem* item = it.value().item;
        const int idx = static_cast<int>(it.key());
        if (item && m_selectedIndices.contains(idx) != next.contains(idx)) {
            ensureCardPropCache(item);
            writeCardProp(item, CardProp::IsSelected, next.contains(idx));
        }
    }

    m_selectedIndices = next;
    m_selectedIndex = primaryIndex;
    ++m_selectionVersion;
    if (primaryChanged) emit selectedIndexChanged();
    emit selectionChanged();
}

void MasonryViewportItem::mousePressEvent(QMouseEvent* event) {
    if (!m_buffer || !m_index) {
        QQuickItem::mousePressEvent(event);
        return;
    }
    if (event->button() == Qt::RightButton) {
        const QPointF pos = event->position();
        const int hit = hitTestAt(pos);
        if (hit >= 0) {
            if (m_selectedIndices.contains(hit)) {
                applySelectionSet(m_selectedIndices, hit);
            } else {
                selectSingle(hit);
            }
            m_rightPressing = true;
            m_rightPressHitIndex = hit;
            m_rightPressPos = pos;
            event->accept();
            return;
        }
        m_rightPressing = false;
        m_rightPressHitIndex = -1;
        QQuickItem::mousePressEvent(event);
        return;
    }
    if (event->button() != Qt::LeftButton) {
        QQuickItem::mousePressEvent(event);
        return;
    }
    m_pressing = true;
    m_dragMode = DragMode::None;
    m_pressPos = event->position();
    m_pressLogicalY = toLogicalY(m_pressPos.y());
    m_pressModifiers = event->modifiers();
    m_pressHitIndex = hitTestAt(m_pressPos);
    m_preDragSelection = m_selectedIndices;
    event->accept();
}

void MasonryViewportItem::mouseMoveEvent(QMouseEvent* event) {
    if (!m_pressing || !m_buffer || !m_index) {
        QQuickItem::mouseMoveEvent(event);
        return;
    }

    const QPointF cur = event->position();
    if (m_dragMode == DragMode::None) {
        const bool forceMarquee =
            m_pressHitIndex < 0 || m_pressModifiers.testFlag(Qt::ShiftModifier);
        const double threshold = forceMarquee ? 4.0 : 8.0;
        if (std::abs(cur.x() - m_pressPos.x()) < threshold &&
            std::abs(cur.y() - m_pressPos.y()) < threshold) {
            event->accept();
            return;
        }
        if (forceMarquee) {
            m_dragMode = DragMode::Marquee;
            m_marqueeActive = true;
            m_hasLastMarqueeScratch = false;
            m_lastMarqueeScratch.clear();
        } else {
            m_dragMode = DragMode::CardDrag;
            if (!m_selectedIndices.contains(m_pressHitIndex)) selectSingle(m_pressHitIndex);
            const QPointF s = mapToScene(cur);
            const QPointF g = event->globalPosition();
            QPointer<MasonryViewportItem> self(this);
            emit cardDragStarted(selectedIndices(), s.x(), s.y(), g.x(), g.y());
            if (!self) return;
            event->accept();
            return;
        }
    }

    if (m_dragMode == DragMode::Marquee) {
        const QPointF clamped(std::clamp(cur.x(), 0.0, width()),
                              std::clamp(cur.y(), 0.0, height()));
        const double pressVpY =
            std::clamp(m_pressLogicalY - m_scrollY + m_topPadding, 0.0, height());
        m_marqueeRect = QRectF(QPointF(m_pressPos.x(), pressVpY), clamped).normalized();
        emit marqueeChanged();

        // 将高频指针事件的矩形命中与 QSet 差量合帧至 polish() 渲染节拍；无窗口单测同步立即刷新
        m_marqueeCurPos = clamped;
        m_marqueeSelectionPending = true;
        if (window() != nullptr) {
            polish();
        } else {
            flushPendingMarqueeSelection();
        }
        event->accept();
        return;
    }

    if (m_dragMode == DragMode::CardDrag) {
        const QPointF s = mapToScene(cur);
        const QPointF g = event->globalPosition();
        emit cardDragMoved(s.x(), s.y(), g.x(), g.y());
        event->accept();
    }
}

void MasonryViewportItem::mouseReleaseEvent(QMouseEvent* event) {
    if (event->button() == Qt::RightButton && m_rightPressing) {
        const int pressedHit = std::exchange(m_rightPressHitIndex, -1);
        m_rightPressing = false;
        if (m_buffer && m_index && pressedHit >= 0) {
            const QPointF pos = event->position();
            int hit = hitTestAt(pos);
            if (hit < 0 && std::hypot(pos.x() - m_rightPressPos.x(),
                                      pos.y() - m_rightPressPos.y()) <= 12.0) {
                hit = pressedHit;
            }
            if (hit >= 0) {
                const QPointF s = mapToScene(pos);
                emit cardContextMenuRequested(hit, pos.x(), pos.y(), s.x(), s.y());
            }
        }
        event->accept();
        return;
    }
    if (!m_pressing || event->button() != Qt::LeftButton) {
        QQuickItem::mouseReleaseEvent(event);
        return;
    }

    if (m_dragMode == DragMode::Marquee) {
        // 松手瞬间同步刷出最终框选坐标，杜绝快速甩鼠标末帧漏选
        const QPointF cur = event->position();
        m_marqueeCurPos = QPointF(std::clamp(cur.x(), 0.0, width()),
                                  std::clamp(cur.y(), 0.0, height()));
        m_marqueeSelectionPending = true;
        flushPendingMarqueeSelection();
    }

    const DragMode finishedMode = std::exchange(m_dragMode, DragMode::None);
    m_pressing = false;

    if (finishedMode == DragMode::Marquee) {
        clearMarqueeState();
        event->accept();
        return;
    }
    if (finishedMode == DragMode::CardDrag) {
        const QPointF s = mapToScene(event->position());
        const QPointF g = event->globalPosition();
        emit cardDragFinished(s.x(), s.y(), g.x(), g.y());
        event->accept();
        return;
    }

    const int hit = m_pressHitIndex;
    if (hit < 0) {
        if (!m_pressModifiers.testFlag(Qt::ControlModifier)) clearSelection();
    } else if (m_pressModifiers.testFlag(Qt::ControlModifier)) {
        toggleCardSelection(hit);
    } else if (m_pressModifiers.testFlag(Qt::ShiftModifier) && m_selectedIndex >= 0) {
        QSet<int> next = m_selectedIndices;
        for (int i = std::min(m_selectedIndex, hit), hi = std::max(m_selectedIndex, hit); i <= hi;
             ++i) {
            next.insert(i);
        }
        applySelectionSet(next, hit);
    } else {
        selectSingle(hit);
    }
    event->accept();
}

void MasonryViewportItem::scrollToIndex(int itemIndex) {
    if (!m_buffer || itemIndex < 0 || static_cast<uint32_t>(itemIndex) >= m_buffer->totalCount()) {
        return;
    }
    const LayoutCard& card = m_buffer->cards()[static_cast<size_t>(itemIndex)];
    const double viewH = height() > 1.0 ? height() : 600.0;
    setScrollY(static_cast<double>(card.y) + m_topPadding + static_cast<double>(card.h) * 0.5 -
               viewH * 0.5);
    setSelectedIndex(itemIndex);
}

void MasonryViewportItem::mouseDoubleClickEvent(QMouseEvent* event) {
    if (event->button() != Qt::LeftButton || !m_buffer || !m_index) {
        QQuickItem::mouseDoubleClickEvent(event);
        return;
    }
    const QPointF pos = event->position();
    if (const int hit = hitTestAt(pos); hit >= 0) {
        setSelectedIndex(hit);
        emit cardDoubleClicked(hit);
        event->accept();
        return;
    }
    QQuickItem::mouseDoubleClickEvent(event);
}

void MasonryViewportItem::mouseUngrabEvent() {
    resetDragInteraction();
    QQuickItem::mouseUngrabEvent();
}

}  // namespace miaopic
