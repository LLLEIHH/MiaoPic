#pragma once

#include <QColor>
#include <QPointF>
#include <QQuickItem>
#include <QRectF>
#include <QString>
#include <QTimer>

#include <algorithm>

namespace miaopic {

/// 自由白板 Qt Scene Graph 硬件加速画布项（GLSL 点阵/网格背景 + 平移缩放 + 橡皮筋框选）。
class BoardCanvasItem : public QQuickItem {
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(double viewportX READ viewportX WRITE setViewportX NOTIFY viewportChanged)
    Q_PROPERTY(double viewportY READ viewportY WRITE setViewportY NOTIFY viewportChanged)
    Q_PROPERTY(double viewportZoom READ viewportZoom WRITE setViewportZoom NOTIFY viewportChanged)
    Q_PROPERTY(QString bgStyle READ bgStyle WRITE setBgStyle NOTIFY bgStyleChanged)
    Q_PROPERTY(QColor bgColor READ bgColor WRITE setBgColor NOTIFY bgStyleChanged)
    Q_PROPERTY(QColor dotColor READ dotColor WRITE setDotColor NOTIFY bgStyleChanged)
    Q_PROPERTY(bool spaceHeld READ spaceHeld WRITE setSpaceHeld NOTIFY interactionChanged)
    Q_PROPERTY(bool panning READ panning NOTIFY interactionChanged)
    Q_PROPERTY(bool marqueeActive READ marqueeActive NOTIFY marqueeChanged)
    Q_PROPERTY(QRectF marqueeRect READ marqueeRect NOTIFY marqueeChanged)

public:
    explicit BoardCanvasItem(QQuickItem* parent = nullptr);

    [[nodiscard]] double viewportX() const noexcept { return m_vpX; }
    void setViewportX(double x) { setViewportField(m_vpX, x); }
    [[nodiscard]] double viewportY() const noexcept { return m_vpY; }
    void setViewportY(double y) { setViewportField(m_vpY, y); }
    [[nodiscard]] double viewportZoom() const noexcept { return m_vpZoom; }
    void setViewportZoom(double zoom) { setViewportField(m_vpZoom, std::clamp(zoom, 0.1, 8.0)); }

    [[nodiscard]] QString bgStyle() const { return m_bgStyle; }
    void setBgStyle(const QString& style) { setBgProp(m_bgStyle, style); }
    [[nodiscard]] QColor bgColor() const noexcept { return m_bgColor; }
    void setBgColor(const QColor& c) { setBgProp(m_bgColor, c); }
    [[nodiscard]] QColor dotColor() const noexcept { return m_dotColor; }
    void setDotColor(const QColor& c) { setBgProp(m_dotColor, c); }

    [[nodiscard]] bool spaceHeld() const noexcept { return m_spaceHeld; }
    void setSpaceHeld(bool held);

    [[nodiscard]] bool panning() const noexcept { return m_panning; }
    [[nodiscard]] bool marqueeActive() const noexcept { return m_marqueeActive; }
    [[nodiscard]] QRectF marqueeRect() const noexcept { return m_marqueeRect; }

    Q_INVOKABLE void resetViewport();

signals:
    void viewportChanged();
    void viewportInteractionEnded(double vpX, double vpY, double zoom);
    void bgStyleChanged();
    void interactionChanged();
    void marqueeChanged();
    void marqueeFinished(double worldX, double worldY, double worldW, double worldH, bool additive);
    void canvasClicked();
    void contextMenuRequested(double screenX, double screenY, double worldX, double worldY);

protected:
    QSGNode* updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) override;
    void wheelEvent(QWheelEvent* event) override;
    void mousePressEvent(QMouseEvent* event) override;
    void mouseMoveEvent(QMouseEvent* event) override;
    void mouseReleaseEvent(QMouseEvent* event) override;
    void mouseUngrabEvent() override;

private:
    template <typename T>
    void setBgProp(T& field, const T& val) {
        if (field == val) return;
        field = val;
        emit bgStyleChanged();
        update();
    }
    void setViewportField(double& field, double val);
    void clearMarquee();
    [[nodiscard]] int bgModeInt() const noexcept;

    double m_vpX = 0.0;
    double m_vpY = 0.0;
    double m_vpZoom = 1.0;
    QString m_bgStyle = QStringLiteral("dots");
    QColor m_bgColor = QColor(0x12, 0x12, 0x12);
    QColor m_dotColor = QColor(0x36, 0x36, 0x36);

    bool m_spaceHeld = false;
    bool m_panning = false;
    Qt::MouseButton m_panButton = Qt::NoButton;
    bool m_marqueePress = false;
    bool m_marqueeActive = false;
    bool m_marqueeAdditive = false;
    bool m_rightPressing = false;
    QPointF m_dragStartScreen;
    double m_panStartX = 0.0;
    double m_panStartY = 0.0;
    QRectF m_marqueeRect;
    QTimer m_wheelEndTimer;
};

}  // namespace miaopic
