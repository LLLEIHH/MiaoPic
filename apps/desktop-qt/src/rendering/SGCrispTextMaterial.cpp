#include "rendering/SGCrispTextMaterial.h"

#include <algorithm>

namespace miaopic {

namespace {

struct alignas(16) CrispTextUniformBlock {
    float matrix[16];       // offset 0  (64B)
    float textColor[4];     // offset 64 (16B)
    float opacity;          // offset 80 (4B)
    float gamma;            // offset 84 (4B)
    float stemBoost;        // offset 88 (4B)
    float pad;              // offset 92 (4B)
    float snapViewport[4];  // offset 96 (16B: vpW*0.5, vpH*0.5, snapEnabled, dpr) -> total 112B
};

static_assert(sizeof(CrispTextUniformBlock) == 112, "std140 uniform 块必须严格为 112 字节");

class SGCrispTextMaterialShader final : public sg::SGShaderBase {
public:
    SGCrispTextMaterialShader()
        : SGShaderBase(QStringLiteral(":/qt/qml/MiaoPic/shaders/crisp_text.vert.qsb"),
                       QStringLiteral(":/qt/qml/MiaoPic/shaders/crisp_text.frag.qsb")) {}

    bool updateUniformData(RenderState& state, QSGMaterial* newMaterial,
                           QSGMaterial* oldMaterial) override {
        auto* mat = static_cast<SGCrispTextMaterial*>(newMaterial);
        auto* oldMat = static_cast<SGCrispTextMaterial*>(oldMaterial);
        auto* ubo = sg::uniformBlock<CrispTextUniformBlock>(state);
        if (ubo == nullptr) return false;

        bool changed = sg::syncMatrixAndOpacity(state, ubo, oldMat == nullptr);

        const QRect vp = state.viewportRect();
        const float halfW = static_cast<float>(std::max(1, vp.width())) * 0.5f;
        const float halfH = static_cast<float>(std::max(1, vp.height())) * 0.5f;
        const float snapOn = mat->snapToPixels() ? 1.0f : 0.0f;
        const float dpr = std::max(0.5f, state.devicePixelRatio());
        if (oldMat == nullptr || ubo->snapViewport[0] != halfW || ubo->snapViewport[1] != halfH ||
            ubo->snapViewport[2] != snapOn || ubo->snapViewport[3] != dpr) {
            ubo->snapViewport[0] = halfW;
            ubo->snapViewport[1] = halfH;
            ubo->snapViewport[2] = snapOn;
            ubo->snapViewport[3] = dpr;
            changed = true;
        }

        if (oldMat == nullptr || oldMat->textColor() != mat->textColor()) {
            sg::writeColorRgba(ubo->textColor, mat->textColor());
            changed = true;
        }

        if (oldMat == nullptr ||
            sg::quantizeUniform1e4(oldMat->gamma()) != sg::quantizeUniform1e4(mat->gamma()) ||
            sg::quantizeUniform1e4(oldMat->stemBoost()) !=
                sg::quantizeUniform1e4(mat->stemBoost())) {
            ubo->gamma = mat->gamma();
            ubo->stemBoost = mat->stemBoost();
            ubo->pad = 0.0f;
            changed = true;
        }
        return changed;
    }

    void updateSampledImage(RenderState& state, int binding, QSGTexture** texture,
                            QSGMaterial* newMaterial, QSGMaterial* oldMaterial) override {
        Q_UNUSED(oldMaterial);
        sg::commitBoundTexture(state, binding, texture,
                               static_cast<SGCrispTextMaterial*>(newMaterial)->texture());
    }
};

}  // namespace

QSGMaterialShader* SGCrispTextMaterial::createShader(
    QSGRendererInterface::RenderMode renderMode) const {
    Q_UNUSED(renderMode);
    return new SGCrispTextMaterialShader();
}

int SGCrispTextMaterial::compare(const QSGMaterial* other) const {
    const auto* o = static_cast<const SGCrispTextMaterial*>(other);
    return sg::compareChain(
        sg::compareTexture(m_texture, o->m_texture),
        sg::compareKey(m_snapToPixels ? 1 : 0, o->m_snapToPixels ? 1 : 0),
        sg::compareKey(m_color.rgba(), o->m_color.rgba()),
        sg::compareKey(sg::quantizeUniform1e4(m_gamma), sg::quantizeUniform1e4(o->m_gamma)),
        sg::compareKey(sg::quantizeUniform1e4(m_stemBoost),
                       sg::quantizeUniform1e4(o->m_stemBoost)));
}

}  // namespace miaopic
