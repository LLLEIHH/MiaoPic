#include "items/BoardCanvasItem.h"

#include <QCursor>
#include <QMouseEvent>
#include <QSGGeometry>
#include <QSGGeometryNode>
#include <QWheelEvent>

#include <cmath>

#include "rendering/SGBoardGridMaterial.h"

namespace miaopic {

BoardCanvasItem::BoardCanvasItem(QQuickItem* parent) : QQuickItem(parent) {
    setFlag(ItemHasContents, true);
    setAcceptedMouseButtons(Qt::LeftButton | Qt::MiddleButton | Qt::RightButton);
    setClip(true);
    m_wheelEndTimer.setSingleShot(true);
    m_wheelEndTimer.setInterval(250);
    connect(&m_wheelEndTimer, &QTimer::timeout, this,
            [this]() { emit viewportInteractionEnded(m_vpX, m_vpY, m_vpZoom); });
}

void BoardCanvasItem::setViewportField(double& field, double val) {
    if (std::abs(field - val) < 1e-6) return;
    m_wheelEndTimer.stop();
    field = val;
    emit viewportChanged();
    update();
}

void BoardCanvasItem::setSpaceHeld(bool held) {
    if (m_spaceHeld == held) return;
    m_spaceHeld = held;
    if (!m_panning) {
        setCursor(held ? Qt::OpenHandCursor : Qt::ArrowCursor);
    }
    emit interactionChanged();
}

void BoardCanvasItem::resetViewport() {
    m_wheelEndTimer.stop();
    m_vpX = 0.0;
    m_vpY = 0.0;
    m_vpZoom = 1.0;
    emit viewportChanged();
    emit viewportInteractionEnded(m_vpX, m_vpY, m_vpZoom);
    update();
}

void BoardCanvasItem::clearMarquee() {
    m_marqueePress = false;
    m_marqueeActive = false;
    m_marqueeRect = QRectF();
    emit marqueeChanged();
}

int BoardCanvasItem::bgModeInt() const noexcept {
    if (m_bgStyle == QStringLiteral("plain")) return 0;
    if (m_bgStyle == QStringLiteral("grid")) return 2;
    return 1;
}

namespace {

class BoardGridNode final : public QSGGeometryNode {
public:
    BoardGridNode() {
        auto* geom = new QSGGeometry(QSGGeometry::defaultAttributes_Point2D(), 4);
        geom->setDrawingMode(QSGGeometry::DrawTriangleStrip);
        setGeometry(geom);
        setFlag(QSGNode::OwnsGeometry);
        setMaterial(new SGBoardGridMaterial());
        setFlag(QSGNode::OwnsMaterial);
    }

    float lastW = -1.0f;
    float lastH = -1.0f;
    bool materialInitialized = false;
};

}  // namespace

QSGNode* BoardCanvasItem::updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) {
    Q_UNUSED(data);
    auto* node = static_cast<BoardGridNode*>(oldNode);
    if (!node) {
        node = new BoardGridNode();
    }

    const float w = static_cast<float>(std::max(1.0, width()));
    const float h = static_cast<float>(std::max(1.0, height()));
    if (node->lastW != w || node->lastH != h) {
        auto* verts = node->geometry()->vertexDataAsPoint2D();
        verts[0].set(0.0f, 0.0f);
        verts[1].set(w, 0.0f);
        verts[2].set(0.0f, h);
        verts[3].set(w, h);
        node->lastW = w;
        node->lastH = h;
        node->markDirty(QSGNode::DirtyGeometry);
    }

    auto* mat = static_cast<SGBoardGridMaterial*>(node->material());
    const float vpX = static_cast<float>(m_vpX);
    const float vpY = static_cast<float>(m_vpY);
    const float zoom = static_cast<float>(m_vpZoom);
    const int mode = bgModeInt();
    if (!node->materialInitialized || mat->bgColor() != m_bgColor ||
        mat->dotColor() != m_dotColor || mat->vpX() != vpX || mat->vpY() != vpY ||
        mat->zoom() != zoom || mat->bgMode() != mode) {
        mat->setBgColor(m_bgColor);
        mat->setDotColor(m_dotColor);
        mat->setViewport(vpX, vpY, zoom);
        mat->setBgMode(mode);
        node->materialInitialized = true;
        node->markDirty(QSGNode::DirtyMaterial);
    }
    return node;
}

void BoardCanvasItem::wheelEvent(QWheelEvent* event) {
    const double delta = event->angleDelta().y() != 0
                             ? static_cast<double>(event->angleDelta().y())
                             : static_cast<double>(event->pixelDelta().y()) * 2.0;
    if (std::abs(delta) < 1e-4) {
        event->ignore();
        return;
    }
    // 兼容高精触控板与普通刻度滚轮：按 delta/120 指数比例缩放，消除触控板小步幅瞬缩极值
    const double factor = std::pow(1.12, std::clamp(delta / 120.0, -4.0, 4.0));
    const double nextZoom = std::clamp(m_vpZoom * factor, 0.1, 8.0);
    if (std::abs(nextZoom - m_vpZoom) >= 1e-6) {
        const QPointF cur = event->position();
        const double wx = (cur.x() - m_vpX) / m_vpZoom;
        const double wy = (cur.y() - m_vpY) / m_vpZoom;
        m_vpZoom = nextZoom;
        m_vpX = cur.x() - wx * m_vpZoom;
        m_vpY = cur.y() - wy * m_vpZoom;
        emit viewportChanged();
        // 防抖合并连续滚轮缩放落盘信号，避免每格滚轮均触发 scheduleDirtyFlush
        m_wheelEndTimer.start();
        update();
    }
    event->accept();
}

void BoardCanvasItem::mousePressEvent(QMouseEvent* event) {
    if (m_panning) {
        event->accept();
        return;
    }
    if (event->button() == Qt::MiddleButton || (m_spaceHeld && event->button() == Qt::LeftButton)) {
        m_wheelEndTimer.stop();
        if (m_marqueePress || m_marqueeActive) {
            clearMarquee();
        }
        m_rightPressing = false;
        m_panning = true;
        m_panButton = event->button();
        m_dragStartScreen = event->position();
        m_panStartX = m_vpX;
        m_panStartY = m_vpY;
        setCursor(Qt::ClosedHandCursor);
        emit interactionChanged();
        event->accept();
        return;
    }
    if (event->button() == Qt::RightButton) {
        m_rightPressing = true;
        event->accept();
        return;
    }
    if (event->button() == Qt::LeftButton) {
        m_marqueePress = true;
        m_marqueeActive = false;
        m_marqueeAdditive = event->modifiers().testFlag(Qt::ControlModifier) ||
                            event->modifiers().testFlag(Qt::ShiftModifier);
        m_dragStartScreen = event->position();
        event->accept();
        return;
    }
    QQuickItem::mousePressEvent(event);
}

void BoardCanvasItem::mouseMoveEvent(QMouseEvent* event) {
    if (m_panning) {
        const QPointF delta = event->position() - m_dragStartScreen;
        m_vpX = m_panStartX + delta.x();
        m_vpY = m_panStartY + delta.y();
        emit viewportChanged();
        update();
        event->accept();
        return;
    }
    if (m_marqueePress) {
        const QPointF cur = event->position();
        if (!m_marqueeActive && (std::abs(cur.x() - m_dragStartScreen.x()) >= 4.0 ||
                                 std::abs(cur.y() - m_dragStartScreen.y()) >= 4.0)) {
            m_marqueeActive = true;
        }
        if (m_marqueeActive) {
            m_marqueeRect = QRectF(m_dragStartScreen, cur).normalized();
            emit marqueeChanged();
        }
        event->accept();
        return;
    }
    QQuickItem::mouseMoveEvent(event);
}

void BoardCanvasItem::mouseReleaseEvent(QMouseEvent* event) {
    if (m_panning) {
        if (m_panButton != Qt::NoButton && event->button() != m_panButton) {
            if (event->button() == Qt::RightButton) m_rightPressing = false;
            event->accept();
            return;
        }
        m_panning = false;
        m_panButton = Qt::NoButton;
        m_wheelEndTimer.stop();
        setCursor(m_spaceHeld ? Qt::OpenHandCursor : Qt::ArrowCursor);
        emit interactionChanged();
        emit viewportInteractionEnded(m_vpX, m_vpY, m_vpZoom);
        event->accept();
        return;
    }
    if (m_rightPressing && event->button() == Qt::RightButton) {
        m_rightPressing = false;
        const QPointF p = event->position();
        emit contextMenuRequested(p.x(), p.y(), (p.x() - m_vpX) / m_vpZoom,
                                  (p.y() - m_vpY) / m_vpZoom);
        event->accept();
        return;
    }
    if (m_marqueePress && event->button() == Qt::LeftButton) {
        if (m_marqueeActive) {
            const QRectF r = m_marqueeRect;
            clearMarquee();
            emit marqueeFinished((r.left() - m_vpX) / m_vpZoom, (r.top() - m_vpY) / m_vpZoom,
                                 r.width() / m_vpZoom, r.height() / m_vpZoom, m_marqueeAdditive);
        } else {
            m_marqueePress = false;
            emit canvasClicked();
        }
        event->accept();
        return;
    }
    QQuickItem::mouseReleaseEvent(event);
}

void BoardCanvasItem::mouseUngrabEvent() {
    if (m_panning) {
        m_panning = false;
        m_panButton = Qt::NoButton;
        setCursor(m_spaceHeld ? Qt::OpenHandCursor : Qt::ArrowCursor);
        emit interactionChanged();
    }
    m_rightPressing = false;
    if (m_marqueePress || m_marqueeActive) clearMarquee();
    QQuickItem::mouseUngrabEvent();
}

}  // namespace miaopic
