#include "rendering/SGRoundedThumbMaterial.h"

#include <cmath>

namespace miaopic {

namespace {

struct alignas(16) RoundedThumbUniformBlock {
    float matrix[16];     // offset 0  (64B)
    float opacity;        // offset 64 (4B)
    float itemWidth;      // offset 68 (4B)
    float itemHeight;     // offset 72 (4B)
    float imgWidth;       // offset 76 (4B)
    float imgHeight;      // offset 80 (4B)
    float fitMode;        // offset 84 (4B)
    float topRadius;      // offset 88 (4B)
    float bottomRadius;   // offset 92 (4B)
    float lutEnabled;     // offset 96 (4B)
    float pad[3];         // offset 100 (12B) -> total 112B
};

static_assert(sizeof(RoundedThumbUniformBlock) == 112,
              "RoundedThumbUniformBlock 必须严格对齐 112 字节 std140");

class SGRoundedThumbShader final : public sg::SGShaderBase {
public:
    SGRoundedThumbShader()
        : SGShaderBase(QStringLiteral(":/qt/qml/MiaoPic/shaders/rounded_clip.vert.qsb"),
                       QStringLiteral(":/qt/qml/MiaoPic/shaders/rounded_clip.frag.qsb")) {}

    bool updateUniformData(RenderState& state, QSGMaterial* newMaterial,
                           QSGMaterial* oldMaterial) override {
        auto* mat = static_cast<SGRoundedThumbMaterial*>(newMaterial);
        auto* oldMat = static_cast<SGRoundedThumbMaterial*>(oldMaterial);
        auto* ubo = sg::uniformBlock<RoundedThumbUniformBlock>(state);
        if (ubo == nullptr) return false;

        const float effLut = (mat->lutEnabled() && mat->lutTexture() != nullptr) ? 1.0f : 0.0f;
        const bool forceUpload = (oldMat == nullptr || oldMat == mat);
        bool changed = sg::syncMatrixAndOpacity(state, ubo, forceUpload);
        if (forceUpload || std::abs(oldMat->itemWidth() - mat->itemWidth()) > 1e-3f ||
            std::abs(oldMat->itemHeight() - mat->itemHeight()) > 1e-3f ||
            std::abs(oldMat->imgWidth() - mat->imgWidth()) > 1e-3f ||
            std::abs(oldMat->imgHeight() - mat->imgHeight()) > 1e-3f ||
            std::abs(oldMat->fitMode() - mat->fitMode()) > 1e-3f ||
            std::abs(oldMat->topRadius() - mat->topRadius()) > 1e-3f ||
            std::abs(oldMat->bottomRadius() - mat->bottomRadius()) > 1e-3f ||
            std::abs(ubo->lutEnabled - effLut) > 1e-3f ||
            oldMat->lutEnabled() != mat->lutEnabled()) {
            ubo->itemWidth = mat->itemWidth();
            ubo->itemHeight = mat->itemHeight();
            ubo->imgWidth = mat->imgWidth();
            ubo->imgHeight = mat->imgHeight();
            ubo->fitMode = mat->fitMode();
            ubo->topRadius = mat->topRadius();
            ubo->bottomRadius = mat->bottomRadius();
            ubo->lutEnabled = effLut;
            ubo->pad[0] = ubo->pad[1] = ubo->pad[2] = 0.0f;
            changed = true;
        }
        return changed;
    }

    void updateSampledImage(RenderState& state, int binding, QSGTexture** texture,
                            QSGMaterial* newMaterial, QSGMaterial* oldMaterial) override {
        Q_UNUSED(oldMaterial);
        auto* mat = static_cast<SGRoundedThumbMaterial*>(newMaterial);
        if (binding == 1) {
            sg::commitBoundTexture(state, binding, texture, mat->texture(),
                                   /*requireRhiTexture=*/true, /*expectedBinding=*/1);
        } else if (binding == 2) {
            QSGTexture* lutTex = (mat->lutEnabled() && mat->lutTexture() != nullptr)
                                     ? mat->lutTexture()
                                     : mat->texture();
            sg::commitBoundTexture(state, binding, texture, lutTex,
                                   /*requireRhiTexture=*/true, /*expectedBinding=*/2);
        }
    }
};

}  // namespace

QSGMaterialShader* SGRoundedThumbMaterial::createShader(
    QSGRendererInterface::RenderMode renderMode) const {
    Q_UNUSED(renderMode);
    return new SGRoundedThumbShader();
}

int SGRoundedThumbMaterial::compare(const QSGMaterial* other) const {
    const auto* o = static_cast<const SGRoundedThumbMaterial*>(other);
    return sg::compareChain(
        sg::compareTexture(m_texture, o->m_texture),
        sg::compareTexture(m_lutTexture, o->m_lutTexture),
        sg::compareFloatStrict(m_itemWidth, o->m_itemWidth),
        sg::compareFloatStrict(m_itemHeight, o->m_itemHeight),
        sg::compareFloatStrict(m_imgWidth, o->m_imgWidth),
        sg::compareFloatStrict(m_imgHeight, o->m_imgHeight),
        sg::compareFloatStrict(m_fitMode, o->m_fitMode),
        sg::compareFloatStrict(m_topRadius, o->m_topRadius),
        sg::compareFloatStrict(m_bottomRadius, o->m_bottomRadius),
        sg::compareKey(m_lutEnabled, o->m_lutEnabled));
}

}  // namespace miaopic
