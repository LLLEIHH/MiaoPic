#pragma once

#include <QColor>
#include <QSGTexture>

#include "rendering/SGMaterialBase.h"

namespace miaopic {

/// 类 macOS 文本渲染材质：绑定全局 R8 图集并在顶点着色器执行批处理兼容物理像素对齐。
class SGCrispTextMaterial final : public sg::SGBlendedMaterialBase<SGCrispTextMaterial> {
public:
    SGCrispTextMaterial() = default;
    QSGMaterialShader* createShader(QSGRendererInterface::RenderMode renderMode) const override;
    int compare(const QSGMaterial* other) const override;

    void setTexture(QSGTexture* texture) noexcept { m_texture = texture; }
    [[nodiscard]] QSGTexture* texture() const noexcept { return m_texture; }
    void setTextColor(const QColor& color) noexcept { m_color = color; }
    [[nodiscard]] QColor textColor() const noexcept { return m_color; }
    void setGamma(float gamma) noexcept { m_gamma = gamma; }
    [[nodiscard]] float gamma() const noexcept { return m_gamma; }
    void setStemBoost(float stemBoost) noexcept { m_stemBoost = stemBoost; }
    [[nodiscard]] float stemBoost() const noexcept { return m_stemBoost; }
    void setSnapToPixels(bool snap) noexcept { m_snapToPixels = snap; }
    [[nodiscard]] bool snapToPixels() const noexcept { return m_snapToPixels; }

private:
    QSGTexture* m_texture = nullptr;
    QColor m_color = QColor(0x14, 0x14, 0x19);
    float m_gamma = 1.45f;
    float m_stemBoost = 0.18f;
    bool m_snapToPixels = true;
};

}  // namespace miaopic
