#pragma once

#include <QRectF>
#include <QSGGeometry>
#include <QSGGeometryNode>
#include <QSGTexture>

#include <cstdint>

#include "rendering/SGMaterialBase.h"

namespace miaopic {

/// Qt 6 RHI 双平面 NV12 视频着色材质（`R8` 亮度 + `RG8` 色度，零 CPU YUV->RGB 转换，内置 GPU 灰阶与 BT.709/601/2020 矩阵）。
class SGVideoNv12Material final : public sg::SGBlendedMaterialBase<SGVideoNv12Material> {
public:
    SGVideoNv12Material() = default;

    [[nodiscard]] QSGMaterialShader* createShader(
        QSGRendererInterface::RenderMode renderMode) const override;
    [[nodiscard]] int compare(const QSGMaterial* other) const override;

    void setTextures(QSGTexture* texY, QSGTexture* texUV) noexcept {
        m_texY = texY;
        m_texUV = texUV;
    }
    [[nodiscard]] QSGTexture* texY() const noexcept { return m_texY; }
    [[nodiscard]] QSGTexture* texUV() const noexcept { return m_texUV; }

    void setGrayscale(bool grayscale) noexcept { m_grayscale = grayscale; }
    [[nodiscard]] bool grayscale() const noexcept { return m_grayscale; }

    void setColorMatrix(uint8_t matrix) noexcept { m_colorMatrix = matrix; }
    [[nodiscard]] uint8_t colorMatrix() const noexcept { return m_colorMatrix; }

    void setFullRange(bool fullRange) noexcept { m_fullRange = fullRange; }
    [[nodiscard]] bool fullRange() const noexcept { return m_fullRange; }

    void setHdrTransfer(uint8_t transfer) noexcept { m_hdrTransfer = transfer; }
    [[nodiscard]] uint8_t hdrTransfer() const noexcept { return m_hdrTransfer; }

    void setColorPrimaries(uint8_t primaries) noexcept { m_colorPrimaries = primaries; }
    [[nodiscard]] uint8_t colorPrimaries() const noexcept { return m_colorPrimaries; }

    void setIsP010(bool isP010) noexcept { m_isP010 = isP010; }
    [[nodiscard]] bool isP010() const noexcept { return m_isP010; }

    void setExposureEv(float exposureEv) noexcept { m_exposureEv = exposureEv; }
    [[nodiscard]] float exposureEv() const noexcept { return m_exposureEv; }

    void setToneMapMode(int toneMapMode) noexcept { m_toneMapMode = toneMapMode; }
    [[nodiscard]] int toneMapMode() const noexcept { return m_toneMapMode; }

    void setMaxNits(float maxNits) noexcept { m_maxNits = maxNits; }
    [[nodiscard]] float maxNits() const noexcept { return m_maxNits; }

private:
    QSGTexture* m_texY = nullptr;
    QSGTexture* m_texUV = nullptr;
    bool m_grayscale = false;
    uint8_t m_colorMatrix = 0;
    bool m_fullRange = false;
    uint8_t m_hdrTransfer = 0;
    uint8_t m_colorPrimaries = 0;
    bool m_isP010 = false;
    float m_exposureEv = 0.0f;
    int m_toneMapMode = 0;
    float m_maxNits = 1000.0f;
};

/// 支持容器 0°/90°/180°/270° 零拷贝 UV 旋正的 NV12 视频四边形节点。
class SGVideoNv12QuadNode : public QSGGeometryNode {
public:
    SGVideoNv12QuadNode()
        : m_geometry(QSGGeometry::defaultAttributes_TexturedPoint2D(), 4) {
        m_geometry.setDrawingMode(QSGGeometry::DrawTriangleStrip);
        setGeometry(&m_geometry);
        setMaterial(&m_material);
    }

    void setQuadRect(const QRectF& rect, int rotationDeg) {
        const int rot = ((rotationDeg % 360) + 360) % 360;
        if (m_hasRect && m_rect == rect && m_rot == rot) return;
        m_rect = rect;
        m_rot = rot;
        m_hasRect = true;

        auto* v = m_geometry.vertexDataAsTexturedPoint2D();
        const float x0 = static_cast<float>(rect.left());
        const float y0 = static_cast<float>(rect.top());
        const float x1 = static_cast<float>(rect.right());
        const float y1 = static_cast<float>(rect.bottom());

        // 顶点顺序：TL, BL, TR, BR（TriangleStrip）
        float uTL = 0.0f, vTL = 0.0f;
        float uBL = 0.0f, vBL = 1.0f;
        float uTR = 1.0f, vTR = 0.0f;
        float uBR = 1.0f, vBR = 1.0f;
        if (rot == 90) {
            // 顺时针 90°：源左下->左上，源右下->左下，源左上->右上，源右上->右下
            uTL = 0.0f; vTL = 1.0f;
            uBL = 1.0f; vBL = 1.0f;
            uTR = 0.0f; vTR = 0.0f;
            uBR = 1.0f; vBR = 0.0f;
        } else if (rot == 180) {
            uTL = 1.0f; vTL = 1.0f;
            uBL = 1.0f; vBL = 0.0f;
            uTR = 0.0f; vTR = 1.0f;
            uBR = 0.0f; vBR = 0.0f;
        } else if (rot == 270) {
            uTL = 1.0f; vTL = 0.0f;
            uBL = 0.0f; vBL = 0.0f;
            uTR = 1.0f; vTR = 1.0f;
            uBR = 0.0f; vBR = 1.0f;
        }

        v[0].set(x0, y0, uTL, vTL);
        v[1].set(x0, y1, uBL, vBL);
        v[2].set(x1, y0, uTR, vTR);
        v[3].set(x1, y1, uBR, vBR);
        markDirty(QSGNode::DirtyGeometry);
    }

    void syncMaterial(QSGTexture* texY, QSGTexture* texUV, bool grayscale, uint8_t colorMatrix,
                      bool fullRange, uint8_t hdrTransfer = 0, uint8_t colorPrimaries = 0,
                      bool forceDirty = false, bool isP010 = false, float exposureEv = 0.0f,
                      int toneMapMode = 0, float maxNits = 1000.0f) {
        const bool changed = forceDirty || m_material.texY() != texY ||
                             m_material.texUV() != texUV || m_material.grayscale() != grayscale ||
                             m_material.colorMatrix() != colorMatrix ||
                             m_material.fullRange() != fullRange ||
                             m_material.hdrTransfer() != hdrTransfer ||
                             m_material.colorPrimaries() != colorPrimaries ||
                             m_material.isP010() != isP010 ||
                             m_material.exposureEv() != exposureEv ||
                             m_material.toneMapMode() != toneMapMode ||
                             m_material.maxNits() != maxNits;
        m_material.setTextures(texY, texUV);
        m_material.setGrayscale(grayscale);
        m_material.setColorMatrix(colorMatrix);
        m_material.setFullRange(fullRange);
        m_material.setHdrTransfer(hdrTransfer);
        m_material.setColorPrimaries(colorPrimaries);
        m_material.setIsP010(isP010);
        m_material.setExposureEv(exposureEv);
        m_material.setToneMapMode(toneMapMode);
        m_material.setMaxNits(maxNits);
        if (changed) markDirty(QSGNode::DirtyMaterial);
    }

private:
    QSGGeometry m_geometry;
    SGVideoNv12Material m_material;
    QRectF m_rect;
    int m_rot = 0;
    bool m_hasRect = false;
};

}  // namespace miaopic
