#include "rendering/SGGrayscaleTextureMaterial.h"

namespace miaopic {

namespace {

struct alignas(16) GrayscaleTexUniformBlock {
    float matrix[16];  // offset 0  (64B)
    float opacity;     // offset 64 (4B)
    float grayscale;   // offset 68 (4B)
    float pad[2];      // offset 72 (8B) -> total 80B
};

static_assert(sizeof(GrayscaleTexUniformBlock) == 80,
              "GrayscaleTexUniformBlock 必须严格对齐 80 字节 std140");

class SGGrayscaleTextureShader final : public sg::SGShaderBase {
public:
    SGGrayscaleTextureShader()
        : SGShaderBase(QStringLiteral(":/qt/qml/MiaoPic/shaders/tex_grayscale.vert.qsb"),
                       QStringLiteral(":/qt/qml/MiaoPic/shaders/tex_grayscale.frag.qsb")) {}

    bool updateUniformData(RenderState& state, QSGMaterial* newMaterial,
                           QSGMaterial* oldMaterial) override {
        auto* mat = static_cast<SGGrayscaleTextureMaterial*>(newMaterial);
        auto* oldMat = static_cast<SGGrayscaleTextureMaterial*>(oldMaterial);
        auto* ubo = sg::uniformBlock<GrayscaleTexUniformBlock>(state);
        if (ubo == nullptr) return false;

        const bool forceUpload = (oldMat == nullptr || oldMat == mat);
        bool changed = sg::syncMatrixAndOpacity(state, ubo, forceUpload);
        if (forceUpload || oldMat->grayscale() != mat->grayscale()) {
            ubo->grayscale = mat->grayscale() ? 1.0f : 0.0f;
            ubo->pad[0] = 0.0f;
            ubo->pad[1] = 0.0f;
            changed = true;
        }
        return changed;
    }

    void updateSampledImage(RenderState& state, int binding, QSGTexture** texture,
                            QSGMaterial* newMaterial, QSGMaterial* oldMaterial) override {
        Q_UNUSED(oldMaterial);
        auto* mat = static_cast<SGGrayscaleTextureMaterial*>(newMaterial);
        sg::commitBoundTexture(state, binding, texture, mat->texture(),
                               /*requireRhiTexture=*/true);
    }
};

}  // namespace

QSGMaterialShader* SGGrayscaleTextureMaterial::createShader(
    QSGRendererInterface::RenderMode renderMode) const {
    Q_UNUSED(renderMode);
    return new SGGrayscaleTextureShader();
}

int SGGrayscaleTextureMaterial::compare(const QSGMaterial* other) const {
    const auto* o = static_cast<const SGGrayscaleTextureMaterial*>(other);
    return sg::compareChain(sg::compareTexture(m_texture, o->m_texture),
                            sg::compareKey(m_grayscale, o->m_grayscale));
}

}  // namespace miaopic
