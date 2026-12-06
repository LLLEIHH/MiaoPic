#include "items/BoardCanvasItem.h"

#include <QCursor>
#include <QMouseEvent>
#include <QSGGeometry>
#include <QSGGeometryNode>
#include <QWheelEvent>

#include <algorithm>
#include <cmath>

#include "rendering/SGBoardGridMaterial.h"

namespace miaopic {

BoardCanvasItem::BoardCanvasItem(QQuickItem* parent) : QQuickItem(parent) {
    setFlag(ItemHasContents, true);
    setAcceptedMouseButtons(Qt::LeftButton | Qt::MiddleButton);
    setClip(true);
}

void BoardCanvasItem::setViewportX(double x) {
    if (std::abs(m_vpX - x) < 1e-6) return;
    m_vpX = x;
    emit viewportChanged();
    update();
}

void BoardCanvasItem::setViewportY(double y) {
    if (std::abs(m_vpY - y) < 1e-6) return;
    m_vpY = y;
    emit viewportChanged();
    update();
}

void BoardCanvasItem::setViewportZoom(double zoom) {
    const double clamped = std::clamp(zoom, 0.1, 8.0);
    if (std::abs(m_vpZoom - clamped) < 1e-6) return;
    m_vpZoom = clamped;
    emit viewportChanged();
    update();
}

void BoardCanvasItem::setBgStyle(const QString& style) {
    if (m_bgStyle == style) return;
    m_bgStyle = style;
    emit bgStyleChanged();
    update();
}

void BoardCanvasItem::setBgColor(const QColor& c) {
    if (m_bgColor == c) return;
    m_bgColor = c;
    emit bgStyleChanged();
    update();
}

void BoardCanvasItem::setDotColor(const QColor& c) {
    if (m_dotColor == c) return;
    m_dotColor = c;
    emit bgStyleChanged();
    update();
}

void BoardCanvasItem::setSpaceHeld(bool held) {
    if (m_spaceHeld == held) return;
    m_spaceHeld = held;
    setCursor(held ? Qt::OpenHandCursor : Qt::ArrowCursor);
    emit interactionChanged();
}

void BoardCanvasItem::resetViewport() {
    m_vpX = 0.0;
    m_vpY = 0.0;
    m_vpZoom = 1.0;
    emit viewportChanged();
    emit viewportInteractionEnded(m_vpX, m_vpY, m_vpZoom);
    update();
}

int BoardCanvasItem::bgModeInt() const noexcept {
    if (m_bgStyle == QStringLiteral("plain")) return 0;
    if (m_bgStyle == QStringLiteral("grid")) return 2;
    return 1;
}

QSGNode* BoardCanvasItem::updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) {
    Q_UNUSED(data);
    auto* node = static_cast<QSGGeometryNode*>(oldNode);
    if (node == nullptr) {
        node = new QSGGeometryNode();
        auto* geom = new QSGGeometry(QSGGeometry::defaultAttributes_Point2D(), 4);
        geom->setDrawingMode(QSGGeometry::DrawTriangleStrip);
        node->setGeometry(geom);
        node->setFlag(QSGNode::OwnsGeometry);

        auto* mat = new SGBoardGridMaterial();
        node->setMaterial(mat);
        node->setFlag(QSGNode::OwnsMaterial);
    }

    auto* geom = node->geometry();
    auto* verts = geom->vertexDataAsPoint2D();
    const float w = static_cast<float>(std::max(1.0, width()));
    const float h = static_cast<float>(std::max(1.0, height()));
    verts[0].set(0.0f, 0.0f);
    verts[1].set(w, 0.0f);
    verts[2].set(0.0f, h);
    verts[3].set(w, h);
    node->markDirty(QSGNode::DirtyGeometry);

    auto* mat = static_cast<SGBoardGridMaterial*>(node->material());
    mat->setBgColor(m_bgColor);
    mat->setDotColor(m_dotColor);
    mat->setViewport(static_cast<float>(m_vpX), static_cast<float>(m_vpY),
                     static_cast<float>(m_vpZoom));
    mat->setBgMode(bgModeInt());
    node->markDirty(QSGNode::DirtyMaterial);
    return node;
}

void BoardCanvasItem::wheelEvent(QWheelEvent* event) {
    const double delta = event->angleDelta().y();
    if (std::abs(delta) < 1e-4) {
        event->ignore();
        return;
    }
    const double factor = delta > 0.0 ? 1.12 : (1.0 / 1.12);
    const double nextZoom = std::clamp(m_vpZoom * factor, 0.1, 8.0);
    if (std::abs(nextZoom - m_vpZoom) < 1e-6) {
        event->accept();
        return;
    }
    // Zoom-to-Cursor：保持光标下的世界坐标严格不动
    const QPointF cursor = event->position();
    const double worldX = (cursor.x() - m_vpX) / m_vpZoom;
    const double worldY = (cursor.y() - m_vpY) / m_vpZoom;
    m_vpZoom = nextZoom;
    m_vpX = cursor.x() - worldX * m_vpZoom;
    m_vpY = cursor.y() - worldY * m_vpZoom;

    emit viewportChanged();
    emit viewportInteractionEnded(m_vpX, m_vpY, m_vpZoom);
    update();
    event->accept();
}

void BoardCanvasItem::mousePressEvent(QMouseEvent* event) {
    const bool isPan =
        event->button() == Qt::MiddleButton || (m_spaceHeld && event->button() == Qt::LeftButton);
    if (isPan) {
        m_panning = true;
        m_dragStartScreen = event->position();
        m_panStartX = m_vpX;
        m_panStartY = m_vpY;
        setCursor(Qt::ClosedHandCursor);
        emit interactionChanged();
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
        if (!m_marqueeActive &&
            (std::abs(cur.x() - m_dragStartScreen.x()) >= 4.0 ||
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
        m_panning = false;
        setCursor(m_spaceHeld ? Qt::OpenHandCursor : Qt::ArrowCursor);
        emit interactionChanged();
        emit viewportInteractionEnded(m_vpX, m_vpY, m_vpZoom);
        event->accept();
        return;
    }
    if (m_marqueePress && event->button() == Qt::LeftButton) {
        m_marqueePress = false;
        if (m_marqueeActive) {
            const QRectF r = m_marqueeRect;
            m_marqueeActive = false;
            m_marqueeRect = QRectF();
            emit marqueeChanged();
            const double wx = (r.left() - m_vpX) / m_vpZoom;
            const double wy = (r.top() - m_vpY) / m_vpZoom;
            const double ww = r.width() / m_vpZoom;
            const double wh = r.height() / m_vpZoom;
            emit marqueeFinished(wx, wy, ww, wh, m_marqueeAdditive);
        } else {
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
        setCursor(Qt::ArrowCursor);
        emit interactionChanged();
    }
    if (m_marqueePress || m_marqueeActive) {
        m_marqueePress = false;
        m_marqueeActive = false;
        m_marqueeRect = QRectF();
        emit marqueeChanged();
    }
    QQuickItem::mouseUngrabEvent();
}

}  // namespace miaopic
