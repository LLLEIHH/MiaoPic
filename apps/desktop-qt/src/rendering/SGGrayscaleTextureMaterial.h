#pragma once

#include <QRectF>
#include <QSGGeometry>
#include <QSGGeometryNode>
#include <QSGTexture>

#include "rendering/SGMaterialBase.h"

namespace miaopic {

/// 轻量级 Qt 6 RHI 纹理灰度切换材质（供 `AnimatedImageItem` 与 `TiledImageItem` 共享）。
///
/// 在片元着色器中以 0ms 完成 Rec.709 灰度切换，彻底消除场景图同步线程上的 CPU 像素拷贝与瓦片清空重建。
class SGGrayscaleTextureMaterial final
    : public sg::SGBlendedMaterialBase<SGGrayscaleTextureMaterial> {
public:
    SGGrayscaleTextureMaterial() = default;

    [[nodiscard]] QSGMaterialShader* createShader(
        QSGRendererInterface::RenderMode renderMode) const override;
    [[nodiscard]] int compare(const QSGMaterial* other) const override;

    void setTexture(QSGTexture* texture) noexcept { m_texture = texture; }
    [[nodiscard]] QSGTexture* texture() const noexcept { return m_texture; }

    void setGrayscale(bool grayscale) noexcept { m_grayscale = grayscale; }
    [[nodiscard]] bool grayscale() const noexcept { return m_grayscale; }

private:
    QSGTexture* m_texture = nullptr;
    bool m_grayscale = false;
};

/// 带矩形与材质脏状态缓存的 RHI 纹理四边形节点（避免重复标脏 `DirtyGeometry`/`DirtyMaterial`）。
class SGGrayscaleQuadNode : public QSGGeometryNode {
public:
    SGGrayscaleQuadNode()
        : m_geometry(QSGGeometry::defaultAttributes_TexturedPoint2D(), 4) {
        m_geometry.setDrawingMode(QSGGeometry::DrawTriangleStrip);
        setGeometry(&m_geometry);
        setMaterial(&m_material);
    }

    void setQuadRect(const QRectF& rect) {
        if (m_hasRect && m_rect == rect) return;
        m_rect = rect;
        m_hasRect = true;
        auto* v = m_geometry.vertexDataAsTexturedPoint2D();
        const float x0 = static_cast<float>(rect.left());
        const float y0 = static_cast<float>(rect.top());
        const float x1 = static_cast<float>(rect.right());
        const float y1 = static_cast<float>(rect.bottom());
        v[0].set(x0, y0, 0.0f, 0.0f);
        v[1].set(x0, y1, 0.0f, 1.0f);
        v[2].set(x1, y0, 1.0f, 0.0f);
        v[3].set(x1, y1, 1.0f, 1.0f);
        markDirty(QSGNode::DirtyGeometry);
    }

    void syncMaterial(QSGTexture* texture, bool grayscale, bool forceDirty = false) {
        const bool changed = forceDirty || m_material.texture() != texture ||
                             m_material.grayscale() != grayscale;
        m_material.setTexture(texture);
        m_material.setGrayscale(grayscale);
        if (changed) markDirty(QSGNode::DirtyMaterial);
    }

private:
    QSGGeometry m_geometry;
    SGGrayscaleTextureMaterial m_material;
    QRectF m_rect;
    bool m_hasRect = false;
};

}  // namespace miaopic
