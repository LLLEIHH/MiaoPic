#pragma once

#include <QColor>
#include <QSGMaterial>
#include <QSGTexture>

namespace miaopic {

/// 类 macOS 文本渲染材质：绑定全局 R8 字形图集纹理，在片段着色器执行线性光感知 Gamma 校正与
/// 光学笔画补偿，并在纯 2D 平移下每帧自动将项原点对齐至渲染目标整数物理像素，彻底消除滚动与
/// 分数缩放（125%/150%/175%）下的半像素发虚与字重不一致。
class SGCrispTextMaterial final : public QSGMaterial {
public:
    SGCrispTextMaterial();

    QSGMaterialType* type() const override;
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
