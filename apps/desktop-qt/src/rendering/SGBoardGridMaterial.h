#pragma once

#include <QColor>
#include <QSGMaterial>
#include <QSGMaterialShader>

namespace miaopic {

/// Step 1.6 自由白板 GPU 硬件加速点阵/网格背景材质（Qt 6 Scene Graph RHI 着色器）。
class SGBoardGridMaterial final : public QSGMaterial {
public:
    SGBoardGridMaterial();

    QSGMaterialType* type() const override;
    QSGMaterialShader* createShader(QSGRendererInterface::RenderMode renderMode) const override;
    int compare(const QSGMaterial* other) const override;

    void setBgColor(const QColor& c) noexcept { m_bgColor = c; }
    [[nodiscard]] QColor bgColor() const noexcept { return m_bgColor; }

    void setDotColor(const QColor& c) noexcept { m_dotColor = c; }
    [[nodiscard]] QColor dotColor() const noexcept { return m_dotColor; }

    void setViewport(float vpX, float vpY, float zoom) noexcept {
        m_vpX = vpX;
        m_vpY = vpY;
        m_zoom = zoom;
    }
    [[nodiscard]] float vpX() const noexcept { return m_vpX; }
    [[nodiscard]] float vpY() const noexcept { return m_vpY; }
    [[nodiscard]] float zoom() const noexcept { return m_zoom; }

    void setBgMode(int mode) noexcept { m_bgMode = mode; }
    [[nodiscard]] int bgMode() const noexcept { return m_bgMode; }

private:
    QColor m_bgColor = QColor(0x12, 0x12, 0x12);
    QColor m_dotColor = QColor(0x36, 0x36, 0x36);
    float m_vpX = 0.0f;
    float m_vpY = 0.0f;
    float m_zoom = 1.0f;
    int m_bgMode = 1;  // 0 plain, 1 dots, 2 grid
};

}  // namespace miaopic
