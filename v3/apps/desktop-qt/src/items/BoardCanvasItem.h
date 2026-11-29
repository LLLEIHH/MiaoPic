#pragma once

#include <QColor>
#include <QPointF>
#include <QQuickItem>
#include <QRectF>
#include <QString>

namespace miaopic {

/// Step 1.6 自由白板 Qt Scene Graph 硬件加速画布项：
/// - GLSL/RHI 着色器渲染自适应 LOD 点阵/网格背景（零 CPU 重绘，稳 60/120fps）
/// - 中键 / 空格+左键丝滑平移、滚轮 Zoom-to-Cursor 光标缩放
/// - 空白画布左键拖拽橡皮筋框选（发射世界坐标矩形）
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
    void setViewportX(double x);

    [[nodiscard]] double viewportY() const noexcept { return m_vpY; }
    void setViewportY(double y);

    [[nodiscard]] double viewportZoom() const noexcept { return m_vpZoom; }
    void setViewportZoom(double zoom);

    [[nodiscard]] QString bgStyle() const { return m_bgStyle; }
    void setBgStyle(const QString& style);

    [[nodiscard]] QColor bgColor() const noexcept { return m_bgColor; }
    void setBgColor(const QColor& c);

    [[nodiscard]] QColor dotColor() const noexcept { return m_dotColor; }
    void setDotColor(const QColor& c);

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

protected:
    QSGNode* updatePaintNode(QSGNode* oldNode, UpdatePaintNodeData* data) override;
    void wheelEvent(QWheelEvent* event) override;
    void mousePressEvent(QMouseEvent* event) override;
    void mouseMoveEvent(QMouseEvent* event) override;
    void mouseReleaseEvent(QMouseEvent* event) override;
    void mouseUngrabEvent() override;

private:
    int bgModeInt() const noexcept;

    double m_vpX = 0.0;
    double m_vpY = 0.0;
    double m_vpZoom = 1.0;
    QString m_bgStyle = QStringLiteral("dots");
    QColor m_bgColor = QColor(0x12, 0x12, 0x12);
    QColor m_dotColor = QColor(0x36, 0x36, 0x36);

    bool m_spaceHeld = false;
    bool m_panning = false;
    bool m_marqueePress = false;
    bool m_marqueeActive = false;
    bool m_marqueeAdditive = false;
    QPointF m_dragStartScreen;
    double m_panStartX = 0.0;
    double m_panStartY = 0.0;
    QRectF m_marqueeRect;
};

}  // namespace miaopic
