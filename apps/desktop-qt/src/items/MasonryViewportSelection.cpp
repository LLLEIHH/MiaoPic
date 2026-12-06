#include "items/MasonryViewportItem.h"

#include <QMouseEvent>

#include <algorithm>
#include <cmath>

namespace miaopic {

namespace {
constexpr double kMarqueeDragThresholdPx = 4.0;
constexpr double kCardDragThresholdPx = 8.0;
}  // namespace

int MasonryViewportItem::smallestIndexInSet(const QSet<int>& set) noexcept {
    if (set.isEmpty()) {
        return -1;
    }
    int best = *set.constBegin();
    for (int idx : set) {
        if (idx < best) {
            best = idx;
        }
    }
    return best;
}

void MasonryViewportItem::setSelectedIndex(int idx) {
    if (idx < 0) {
        clearSelection();
        return;
    }
    if (idx >= totalCount()) {
        return;
    }
    QSet<int> next;
    next.insert(idx);
    applySelectionSet(next, idx);
}

QVariantList MasonryViewportItem::selectedIndices() const {
    QVector<int> sorted;
    sorted.reserve(m_selectedIndices.size());
    for (int idx : m_selectedIndices) {
        sorted.append(idx);
    }
    std::sort(sorted.begin(), sorted.end());
    QVariantList out;
    out.reserve(sorted.size());
    for (int idx : sorted) {
        out.append(idx);
    }
    return out;
}

void MasonryViewportItem::clearSelection() {
    applySelectionSet({}, -1);
}

void MasonryViewportItem::selectAll() {
    if (!m_buffer || m_buffer->totalCount() == 0) {
        clearSelection();
        return;
    }
    const int n = static_cast<int>(m_buffer->totalCount());
    QSet<int> next;
    next.reserve(n);
    for (int i = 0; i < n; ++i) {
        next.insert(i);
    }
    applySelectionSet(next, 0);
}

void MasonryViewportItem::selectIndices(const QVariantList& indices) {
    const int limit = totalCount();
    QSet<int> next;
    int primary = -1;
    for (const QVariant& v : indices) {
        const int idx = v.toInt();
        if (idx >= 0 && idx < limit) {
            next.insert(idx);
            primary = idx;
        }
    }
    applySelectionSet(next, primary);
}

void MasonryViewportItem::toggleCardSelection(int itemIndex) {
    if (itemIndex < 0 || itemIndex >= totalCount()) {
        return;
    }
    QSet<int> next = m_selectedIndices;
    int primary = m_selectedIndex;
    if (next.contains(itemIndex)) {
        next.remove(itemIndex);
        primary = smallestIndexInSet(next);
    } else {
        next.insert(itemIndex);
        primary = itemIndex;
    }
    applySelectionSet(next, primary);
}

bool MasonryViewportItem::isPointInCardCheckbox(int itemIndex, double localX,
                                                double localY) const noexcept {
    if (!m_buffer || itemIndex < 0) {
        return false;
    }
    const auto cards = m_buffer->cards();
    const auto idx = static_cast<size_t>(itemIndex);
    if (idx >= cards.size()) {
        return false;
    }
    const LayoutCard& c = cards[idx];
    if (c.w < 44.0f || c.h < 44.0f) {
        return false;
    }
    const double cx = localX - static_cast<double>(c.x);
    const double cy = (localY + m_scrollY - m_topPadding) - static_cast<double>(c.y);
    // 左上角 22×22 勾选框位于 [8..30, 8..30]，命中区扩至 [0..34, 0..34] 便于连续多选勾选
    return cx >= 0.0 && cx <= 34.0 && cy >= 0.0 && cy <= 34.0;
}

void MasonryViewportItem::applySelectionSet(const QSet<int>& next, int primaryIndex) {
    const bool setChanged = (next != m_selectedIndices);
    const bool primaryChanged = (primaryIndex != m_selectedIndex);
    if (!setChanged && !primaryChanged) {
        return;
    }

    // 仅遍历当前活跃卡片 O(visible)，避免全选 10 万项时 O(N) 哈希探测卡顿
    for (auto it = m_activeCards.cbegin(); it != m_activeCards.cend(); ++it) {
        if (it.value() == nullptr) {
            continue;
        }
        const int idx = static_cast<int>(it.key());
        const bool wasSel = m_selectedIndices.contains(idx);
        const bool nowSel = next.contains(idx);
        if (wasSel != nowSel) {
            ensureCardPropCache(it.value());
            writeCardProp(it.value(), m_cardProps.isSelected, "isSelected", nowSel);
        }
    }

    m_selectedIndices = next;
    m_selectedIndex = primaryIndex;
    if (primaryChanged) {
        emit selectedIndexChanged();
    }
    if (setChanged || primaryChanged) {
        emit selectionChanged();
    }
}

void MasonryViewportItem::mousePressEvent(QMouseEvent* event) {
    if (!m_buffer || !m_index) {
        QQuickItem::mousePressEvent(event);
        return;
    }
    if (event->button() == Qt::RightButton) {
        const QPointF pos = event->position();
        const int hit = m_index->hitTest(m_buffer->cards(), pos.x(), pos.y() + m_scrollY - m_topPadding);
        if (hit >= 0) {
            if (m_selectedIndices.contains(hit)) {
                applySelectionSet(m_selectedIndices, hit);
            } else {
                QSet<int> single;
                single.insert(hit);
                applySelectionSet(single, hit);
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
    m_pressLogicalY = m_pressPos.y() + m_scrollY - m_topPadding;
    m_pressModifiers = event->modifiers();
    m_pressHitIndex = m_index->hitTest(m_buffer->cards(), m_pressPos.x(), m_pressLogicalY);
    m_pressOnCheckbox =
        (m_pressHitIndex >= 0) && isPointInCardCheckbox(m_pressHitIndex, m_pressPos.x(), m_pressPos.y());
    m_preDragSelection = m_selectedIndices;
    event->accept();
}

void MasonryViewportItem::mouseMoveEvent(QMouseEvent* event) {
    if (!m_pressing || !m_buffer || !m_index) {
        QQuickItem::mouseMoveEvent(event);
        return;
    }
    if (m_pressOnCheckbox) {
        event->accept();
        return;
    }

    const QPointF cur = event->position();
    const double dx = std::abs(cur.x() - m_pressPos.x());
    const double dy = std::abs(cur.y() - m_pressPos.y());

    if (m_dragMode == DragMode::None) {
        const bool forceMarquee =
            m_pressHitIndex < 0 || m_pressModifiers.testFlag(Qt::ShiftModifier);
        if (forceMarquee) {
            if (dx < kMarqueeDragThresholdPx && dy < kMarqueeDragThresholdPx) {
                event->accept();
                return;
            }
            m_dragMode = DragMode::Marquee;
            m_marqueeActive = true;
        } else {
            if (dx < kCardDragThresholdPx && dy < kCardDragThresholdPx) {
                event->accept();
                return;
            }
            m_dragMode = DragMode::CardDrag;
            if (!m_selectedIndices.contains(m_pressHitIndex)) {
                QSet<int> single;
                single.insert(m_pressHitIndex);
                applySelectionSet(single, m_pressHitIndex);
            }
            const QPointF scenePos = mapToScene(cur);
            emit cardDragStarted(selectedIndices(), scenePos.x(), scenePos.y());
            event->accept();
            return;
        }
    }

    if (m_dragMode == DragMode::Marquee) {
        const QPointF clamped(std::clamp(cur.x(), 0.0, width()),
                              std::clamp(cur.y(), 0.0, height()));
        const double pressViewportY =
            std::clamp(m_pressLogicalY - m_scrollY + m_topPadding, 0.0, height());
        m_marqueeRect =
            QRectF(QPointF(m_pressPos.x(), pressViewportY), clamped).normalized();
        emit marqueeChanged();

        const double curLogicalY = clamped.y() + m_scrollY - m_topPadding;
        m_index->queryRect(m_buffer->cards(), m_pressPos.x(), m_pressLogicalY, clamped.x(),
                           curLogicalY, m_marqueeScratch);

        QSet<int> next =
            m_pressModifiers.testFlag(Qt::ControlModifier) ? m_preDragSelection : QSet<int>{};
        int primary = m_selectedIndex;
        for (uint32_t idx : m_marqueeScratch) {
            next.insert(static_cast<int>(idx));
            primary = static_cast<int>(idx);
        }
        if (next.isEmpty()) {
            primary = -1;
        } else if (!next.contains(primary)) {
            primary = smallestIndexInSet(next);
        }
        applySelectionSet(next, primary);
        event->accept();
        return;
    }

    if (m_dragMode == DragMode::CardDrag) {
        const QPointF scenePos = mapToScene(cur);
        emit cardDragMoved(scenePos.x(), scenePos.y());
        event->accept();
    }
}

void MasonryViewportItem::mouseReleaseEvent(QMouseEvent* event) {
    if (event->button() == Qt::RightButton && m_rightPressing) {
        const int pressedHit = m_rightPressHitIndex;
        const QPointF pressPos = m_rightPressPos;
        m_rightPressing = false;
        m_rightPressHitIndex = -1;
        if (m_buffer && m_index && pressedHit >= 0) {
            const QPointF pos = event->position();
            int hit = m_index->hitTest(m_buffer->cards(), pos.x(), pos.y() + m_scrollY - m_topPadding);
            if (hit < 0 && std::hypot(pos.x() - pressPos.x(), pos.y() - pressPos.y()) <= 12.0) {
                hit = pressedHit;
            }
            if (hit >= 0) {
                const QPointF scenePos = mapToScene(pos);
                emit cardContextMenuRequested(hit, pos.x(), pos.y(), scenePos.x(), scenePos.y());
            }
        }
        event->accept();
        return;
    }
    if (!m_pressing || event->button() != Qt::LeftButton) {
        QQuickItem::mouseReleaseEvent(event);
        return;
    }

    const DragMode finishedMode = m_dragMode;
    const bool pressedCheckbox = m_pressOnCheckbox;
    m_pressing = false;
    m_pressOnCheckbox = false;
    m_dragMode = DragMode::None;

    if (pressedCheckbox && m_pressHitIndex >= 0) {
        const QPointF relPos = event->position();
        const double dist = std::hypot(relPos.x() - m_pressPos.x(), relPos.y() - m_pressPos.y());
        if (dist <= 28.0 || isPointInCardCheckbox(m_pressHitIndex, relPos.x(), relPos.y())) {
            toggleCardSelection(m_pressHitIndex);
        }
        event->accept();
        return;
    }

    if (finishedMode == DragMode::Marquee) {
        m_marqueeActive = false;
        m_marqueeRect = QRectF();
        emit marqueeChanged();
        event->accept();
        return;
    }

    if (finishedMode == DragMode::CardDrag) {
        const QPointF scenePos = mapToScene(event->position());
        emit cardDragFinished(scenePos.x(), scenePos.y());
        event->accept();
        return;
    }

    // 普通点击（未达到拖拽阈值）：单击 / Ctrl 增减 / Shift 连选
    const int hit = m_pressHitIndex;
    if (hit < 0) {
        if (!m_pressModifiers.testFlag(Qt::ControlModifier)) {
            clearSelection();
        }
    } else if (m_pressModifiers.testFlag(Qt::ControlModifier)) {
        QSet<int> next = m_selectedIndices;
        int primary = m_selectedIndex;
        if (next.contains(hit)) {
            next.remove(hit);
            primary = smallestIndexInSet(next);
        } else {
            next.insert(hit);
            primary = hit;
        }
        applySelectionSet(next, primary);
    } else if (m_pressModifiers.testFlag(Qt::ShiftModifier) && m_selectedIndex >= 0) {
        const int lo = std::min(m_selectedIndex, hit);
        const int hi = std::max(m_selectedIndex, hit);
        QSet<int> next = m_selectedIndices;
        for (int i = lo; i <= hi; ++i) {
            next.insert(i);
        }
        applySelectionSet(next, hit);
    } else {
        QSet<int> single;
        single.insert(hit);
        applySelectionSet(single, hit);
    }

    event->accept();
}

void MasonryViewportItem::scrollToIndex(int itemIndex) {
    if (!m_buffer || itemIndex < 0 || static_cast<uint32_t>(itemIndex) >= m_buffer->totalCount()) {
        return;
    }
    const LayoutCard& card = m_buffer->cards()[static_cast<size_t>(itemIndex)];
    const double viewH = height() > 1.0 ? height() : 600.0;
    const double targetY = static_cast<double>(card.y) + m_topPadding + static_cast<double>(card.h) * 0.5 - viewH * 0.5;
    setScrollY(targetY);
    setSelectedIndex(itemIndex);
}

void MasonryViewportItem::mouseDoubleClickEvent(QMouseEvent* event) {
    if (event->button() != Qt::LeftButton || !m_buffer || !m_index) {
        QQuickItem::mouseDoubleClickEvent(event);
        return;
    }
    const QPointF pos = event->position();
    const int hit = m_index->hitTest(m_buffer->cards(), pos.x(), pos.y() + m_scrollY - m_topPadding);
    if (hit >= 0) {
        if (isPointInCardCheckbox(hit, pos.x(), pos.y())) {
            toggleCardSelection(hit);
            event->accept();
            return;
        }
        setSelectedIndex(hit);
        emit cardDoubleClicked(hit);
        event->accept();
        return;
    }
    QQuickItem::mouseDoubleClickEvent(event);
}

void MasonryViewportItem::mouseUngrabEvent() {
    m_rightPressing = false;
    m_rightPressHitIndex = -1;
    m_pressOnCheckbox = false;
    if (m_pressing) {
        const DragMode prev = m_dragMode;
        m_pressing = false;
        m_dragMode = DragMode::None;
        if (prev == DragMode::Marquee) {
            m_marqueeActive = false;
            m_marqueeRect = QRectF();
            emit marqueeChanged();
        } else if (prev == DragMode::CardDrag) {
            emit cardDragCancelled();
        }
    }
    QQuickItem::mouseUngrabEvent();
}

}  // namespace miaopic
