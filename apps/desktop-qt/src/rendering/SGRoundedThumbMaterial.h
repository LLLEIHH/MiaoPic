#pragma once

#include <QMetaObject>
#include <QPointer>
#include <QRectF>
#include <QSGGeometry>
#include <QSGGeometryNode>
#include <QSGTexture>
#include <QSGTextureProvider>

#include "rendering/SGMaterialBase.h"

namespace miaopic {

/// 画廊缩略图卡片单 Pass 圆角裁切 + 3D LUT 色彩校准材质（与 `rounded_clip.vert/frag` 配套）。
///
/// 替代每张卡片上 `2×QQuickImage + 2×ShaderEffect` 的重型管线，供 `MasonryThumbItem`
/// 以单槽位 GPU 纹理直出圆角图像，并在上传后立即释放 CPU 像素缓冲。
class SGRoundedThumbMaterial final
    : public sg::SGBlendedMaterialBase<SGRoundedThumbMaterial> {
public:
    SGRoundedThumbMaterial() = default;

    [[nodiscard]] QSGMaterialShader* createShader(
        QSGRendererInterface::RenderMode renderMode) const override;
    [[nodiscard]] int compare(const QSGMaterial* other) const override;

    void setTexture(QSGTexture* texture) noexcept { m_texture = texture; }
    [[nodiscard]] QSGTexture* texture() const noexcept { return m_texture; }

    void setLutTexture(QSGTexture* texture) noexcept { m_lutTexture = texture; }
    [[nodiscard]] QSGTexture* lutTexture() const noexcept { return m_lutTexture; }

    void setItemSize(float w, float h) noexcept {
        m_itemWidth = w;
        m_itemHeight = h;
    }
    [[nodiscard]] float itemWidth() const noexcept { return m_itemWidth; }
    [[nodiscard]] float itemHeight() const noexcept { return m_itemHeight; }

    void setImageSize(float w, float h) noexcept {
        m_imgWidth = w;
        m_imgHeight = h;
    }
    [[nodiscard]] float imgWidth() const noexcept { return m_imgWidth; }
    [[nodiscard]] float imgHeight() const noexcept { return m_imgHeight; }

    void setFitMode(float fitMode) noexcept { m_fitMode = fitMode; }
    [[nodiscard]] float fitMode() const noexcept { return m_fitMode; }

    void setRadii(float topRadius, float bottomRadius) noexcept {
        m_topRadius = topRadius;
        m_bottomRadius = bottomRadius;
    }
    [[nodiscard]] float topRadius() const noexcept { return m_topRadius; }
    [[nodiscard]] float bottomRadius() const noexcept { return m_bottomRadius; }

    void setLutEnabled(bool enabled) noexcept { m_lutEnabled = enabled; }
    [[nodiscard]] bool lutEnabled() const noexcept { return m_lutEnabled; }

private:
    QSGTexture* m_texture = nullptr;
    QSGTexture* m_lutTexture = nullptr;
    float m_itemWidth = 1.0f;
    float m_itemHeight = 1.0f;
    float m_imgWidth = 1.0f;
    float m_imgHeight = 1.0f;
    float m_fitMode = 0.0f;
    float m_topRadius = 8.0f;
    float m_bottomRadius = 0.0f;
    bool m_lutEnabled = false;
};

/// 带几何与材质脏检测的画廊缩略图圆角四边形节点。
class SGRoundedThumbQuadNode final : public QSGGeometryNode {
public:
    SGRoundedThumbQuadNode()
        : m_geometry(QSGGeometry::defaultAttributes_TexturedPoint2D(), 4) {
        m_geometry.setDrawingMode(QSGGeometry::DrawTriangleStrip);
        setGeometry(&m_geometry);
        setMaterial(&m_material);
    }

    ~SGRoundedThumbQuadNode() override { bindLutProvider(nullptr, false); }

    void bindLutProvider(QSGTextureProvider* tp, bool lutEnabled) {
        m_wantLut = lutEnabled;
        if (m_lutProvider.data() == tp) return;
        QObject::disconnect(m_lutChangedConn);
        QObject::disconnect(m_lutDestroyedConn);
        m_lutProvider = tp;
        if (tp != nullptr) {
            m_lutChangedConn = QObject::connect(
                tp, &QSGTextureProvider::textureChanged, tp,
                [this]() {
                    QSGTexture* next = m_lutProvider ? m_lutProvider->texture() : nullptr;
                    if (m_material.lutTexture() != next ||
                        m_material.lutEnabled() != (m_wantLut && next != nullptr)) {
                        m_material.setLutTexture(next);
                        m_material.setLutEnabled(m_wantLut && next != nullptr);
                        markDirty(QSGNode::DirtyMaterial);
                    }
                },
                Qt::DirectConnection);
            m_lutDestroyedConn = QObject::connect(
                tp, &QObject::destroyed, tp,
                [this]() {
                    m_lutProvider.clear();
                    if (m_material.lutTexture() != nullptr || m_material.lutEnabled()) {
                        m_material.setLutTexture(nullptr);
                        m_material.setLutEnabled(false);
                        markDirty(QSGNode::DirtyMaterial);
                    }
                },
                Qt::DirectConnection);
        }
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

    void syncMaterial(QSGTexture* texture, QSGTexture* lutTexture, float itemW, float itemH,
                      float imgW, float imgH, float fitMode, float topRadius, float bottomRadius,
                      bool lutEnabled, bool forceDirty = false) {
        const bool changed = forceDirty || m_material.texture() != texture ||
                             m_material.lutTexture() != lutTexture ||
                             m_material.itemWidth() != itemW ||
                             m_material.itemHeight() != itemH ||
                             m_material.imgWidth() != imgW || m_material.imgHeight() != imgH ||
                             m_material.fitMode() != fitMode ||
                             m_material.topRadius() != topRadius ||
                             m_material.bottomRadius() != bottomRadius ||
                             m_material.lutEnabled() != lutEnabled;
        m_material.setTexture(texture);
        m_material.setLutTexture(lutTexture);
        m_material.setItemSize(itemW, itemH);
        m_material.setImageSize(imgW, imgH);
        m_material.setFitMode(fitMode);
        m_material.setRadii(topRadius, bottomRadius);
        m_material.setLutEnabled(lutEnabled);
        if (changed) markDirty(QSGNode::DirtyMaterial);
    }

private:
    QSGGeometry m_geometry;
    SGRoundedThumbMaterial m_material;
    QPointer<QSGTextureProvider> m_lutProvider;
    QMetaObject::Connection m_lutChangedConn;
    QMetaObject::Connection m_lutDestroyedConn;
    QRectF m_rect;
    bool m_hasRect = false;
    bool m_wantLut = false;
};

}  // namespace miaopic
