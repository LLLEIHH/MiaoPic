#pragma once

#include <QColor>
#include <QSGMaterial>
#include <QSGMaterialShader>
#include <QSGTexture>

namespace miaopic {

/// 自定义 Qt 6 Scene Graph R8 字形材质（轻度 Gamma 校正 + 预乘 Alpha 混合）。
class SGGlyphMaterial final : public QSGMaterial {
public:
    SGGlyphMaterial();

    QSGMaterialType* type() const override;
    QSGMaterialShader* createShader(QSGRendererInterface::RenderMode renderMode) const override;
    int compare(const QSGMaterial* other) const override;

    void setTexture(QSGTexture* texture) noexcept { m_texture = texture; }
    [[nodiscard]] QSGTexture* texture() const noexcept { return m_texture; }

    void setTextColor(const QColor& color) noexcept { m_color = color; }
    [[nodiscard]] QColor textColor() const noexcept { return m_color; }

    void setGammaScale(float scale) noexcept { m_gammaScale = scale; }
    [[nodiscard]] float gammaScale() const noexcept { return m_gammaScale; }

private:
    QSGTexture* m_texture = nullptr;
    QColor m_color = QColor(229, 229, 229);
    float m_gammaScale = 1.0f;
};

}  // namespace miaopic
