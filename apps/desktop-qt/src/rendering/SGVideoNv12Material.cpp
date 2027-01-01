#include "rendering/SGVideoNv12Material.h"

namespace miaopic {

namespace {

struct alignas(16) VideoNv12UniformBlock {
    float matrix[16];  // offset 0  (64B)
    float opacity;     // offset 64 (4B)
    float grayscale;   // offset 68 (4B)
    float colorMatrix; // offset 72 (4B)
    float fullRange;   // offset 76 (4B) -> total 80B
};

static_assert(sizeof(VideoNv12UniformBlock) == 80,
              "VideoNv12UniformBlock 必须严格对齐 80 字节 std140");

class SGVideoNv12Shader final : public sg::SGShaderBase {
public:
    SGVideoNv12Shader()
        : SGShaderBase(QStringLiteral(":/qt/qml/MiaoPic/shaders/video_nv12.vert.qsb"),
                       QStringLiteral(":/qt/qml/MiaoPic/shaders/video_nv12.frag.qsb")) {}

    bool updateUniformData(RenderState& state, QSGMaterial* newMaterial,
                           QSGMaterial* oldMaterial) override {
        auto* mat = static_cast<SGVideoNv12Material*>(newMaterial);
        auto* oldMat = static_cast<SGVideoNv12Material*>(oldMaterial);
        auto* ubo = sg::uniformBlock<VideoNv12UniformBlock>(state);
        if (ubo == nullptr) return false;

        const bool forceUpload = (oldMat == nullptr || oldMat == mat);
        bool changed = sg::syncMatrixAndOpacity(state, ubo, forceUpload);
        if (forceUpload || oldMat->grayscale() != mat->grayscale() ||
            oldMat->colorMatrix() != mat->colorMatrix() ||
            oldMat->fullRange() != mat->fullRange()) {
            ubo->grayscale = mat->grayscale() ? 1.0f : 0.0f;
            ubo->colorMatrix = static_cast<float>(mat->colorMatrix());
            ubo->fullRange = mat->fullRange() ? 1.0f : 0.0f;
            changed = true;
        }
        return changed;
    }

    void updateSampledImage(RenderState& state, int binding, QSGTexture** texture,
                            QSGMaterial* newMaterial, QSGMaterial* oldMaterial) override {
        Q_UNUSED(oldMaterial);
        auto* mat = static_cast<SGVideoNv12Material*>(newMaterial);
        if (binding == 1) {
            sg::commitBoundTexture(state, binding, texture, mat->texY(),
                                   /*requireRhiTexture=*/true);
        } else if (binding == 2) {
            sg::commitBoundTexture(state, binding, texture, mat->texUV(),
                                   /*requireRhiTexture=*/true);
        }
    }
};

}  // namespace

QSGMaterialShader* SGVideoNv12Material::createShader(
    QSGRendererInterface::RenderMode renderMode) const {
    Q_UNUSED(renderMode);
    return new SGVideoNv12Shader();
}

int SGVideoNv12Material::compare(const QSGMaterial* other) const {
    const auto* o = static_cast<const SGVideoNv12Material*>(other);
    return sg::compareChain(sg::compareTexture(m_texY, o->m_texY),
                            sg::compareTexture(m_texUV, o->m_texUV),
                            sg::compareKey(m_grayscale, o->m_grayscale),
                            sg::compareKey(m_colorMatrix, o->m_colorMatrix),
                            sg::compareKey(m_fullRange, o->m_fullRange));
}

}  // namespace miaopic
