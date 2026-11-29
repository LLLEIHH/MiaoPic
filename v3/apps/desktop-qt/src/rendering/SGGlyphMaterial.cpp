#include "rendering/SGGlyphMaterial.h"

#include <QByteArray>

#include <cmath>
#include <cstring>

namespace miaopic {

namespace {

struct alignas(16) GlyphUniformBlock {
    float matrix[16];     // offset 0  (64B)
    float textColor[4];   // offset 64 (16B)
    float opacity;        // offset 80 (4B)
    float gammaScale;     // offset 84 (4B)
    float pad[2];         // offset 88 (8B) -> total 96B
};

static_assert(sizeof(GlyphUniformBlock) == 96, "std140 uniform 块必须严格为 96 字节");

class SGGlyphMaterialShader final : public QSGMaterialShader {
public:
    SGGlyphMaterialShader() {
        setShaderFileName(VertexStage, QStringLiteral(":/qt/qml/MiaoPic/shaders/glyph.vert.qsb"));
        setShaderFileName(FragmentStage, QStringLiteral(":/qt/qml/MiaoPic/shaders/glyph.frag.qsb"));
    }

    bool updateUniformData(RenderState& state, QSGMaterial* newMaterial,
                           QSGMaterial* oldMaterial) override {
        auto* mat = static_cast<SGGlyphMaterial*>(newMaterial);
        auto* oldMat = static_cast<SGGlyphMaterial*>(oldMaterial);

        QByteArray* buf = state.uniformData();
        if (buf == nullptr || buf->size() < static_cast<qsizetype>(sizeof(GlyphUniformBlock))) {
            return false;
        }

        bool changed = false;
        auto* ubo = reinterpret_cast<GlyphUniformBlock*>(buf->data());

        if (state.isMatrixDirty() || oldMat == nullptr) {
            const QMatrix4x4 m = state.combinedMatrix();
            std::memcpy(ubo->matrix, m.constData(), sizeof(ubo->matrix));
            changed = true;
        }

        if (oldMat == nullptr || oldMat->textColor() != mat->textColor()) {
            const QColor c = mat->textColor();
            ubo->textColor[0] = static_cast<float>(c.redF());
            ubo->textColor[1] = static_cast<float>(c.greenF());
            ubo->textColor[2] = static_cast<float>(c.blueF());
            ubo->textColor[3] = static_cast<float>(c.alphaF());
            changed = true;
        }

        if (state.isOpacityDirty() || oldMat == nullptr) {
            ubo->opacity = state.opacity();
            changed = true;
        }

        if (oldMat == nullptr || std::abs(oldMat->gammaScale() - mat->gammaScale()) > 1e-4f) {
            ubo->gammaScale = mat->gammaScale();
            ubo->pad[0] = 0.0f;
            ubo->pad[1] = 0.0f;
            changed = true;
        }

        return changed;
    }

    void updateSampledImage(RenderState& state, int binding, QSGTexture** texture,
                            QSGMaterial* newMaterial, QSGMaterial* oldMaterial) override {
        Q_UNUSED(oldMaterial);
        if (binding != 1) {
            return;
        }
        auto* mat = static_cast<SGGlyphMaterial*>(newMaterial);
        QSGTexture* tex = mat->texture();
        if (tex != nullptr) {
            tex->commitTextureOperations(state.rhi(), state.resourceUpdateBatch());
        }
        *texture = tex;
    }
};

}  // namespace

SGGlyphMaterial::SGGlyphMaterial() {
    setFlag(Blending, true);
}

QSGMaterialType* SGGlyphMaterial::type() const {
    static QSGMaterialType s_type;
    return &s_type;
}

QSGMaterialShader* SGGlyphMaterial::createShader(
    QSGRendererInterface::RenderMode renderMode) const {
    Q_UNUSED(renderMode);
    return new SGGlyphMaterialShader();
}

int SGGlyphMaterial::compare(const QSGMaterial* other) const {
    const auto* o = static_cast<const SGGlyphMaterial*>(other);
    const qint64 k1 = m_texture != nullptr ? m_texture->comparisonKey() : 0;
    const qint64 k2 = o->m_texture != nullptr ? o->m_texture->comparisonKey() : 0;
    if (k1 != k2) {
        return k1 < k2 ? -1 : 1;
    }
    const QRgb c1 = m_color.rgba();
    const QRgb c2 = o->m_color.rgba();
    if (c1 != c2) {
        return c1 < c2 ? -1 : 1;
    }
    if (std::abs(m_gammaScale - o->m_gammaScale) > 1e-4f) {
        return m_gammaScale < o->m_gammaScale ? -1 : 1;
    }
    return 0;
}

}  // namespace miaopic
