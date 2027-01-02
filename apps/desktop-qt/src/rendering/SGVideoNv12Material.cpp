#include "rendering/SGVideoNv12Material.h"

#include <algorithm>
#include <cmath>

#include "rendering/HdrUniformMath.h"

namespace miaopic {

namespace {

struct alignas(16) VideoNv12UniformBlock {
    float matrix[16];     // offset 0   (64B)
    float opacity;        // offset 64  (4B)
    float grayscale;      // offset 68  (4B)
    float colorMatrix;    // offset 72  (4B)
    float fullRange;      // offset 76  (4B)
    float hdrTransfer;    // offset 80  (4B)
    float colorPrimaries; // offset 84  (4B)
    float isP010;         // offset 88  (4B)
    float exposureEv;     // offset 92  (4B)
    float toneMapMode;    // offset 96  (4B)
    float maxNits;        // offset 100 (4B)
    float btMaxLumPq;     // offset 104 (4B)
    float btMaxLumNorm;   // offset 108 (4B)
    float btKs;           // offset 112 (4B)
    float pad0;           // offset 116 (4B)
    float pad1;           // offset 120 (4B)
    float pad2;           // offset 124 (4B) -> total 128B
};

static_assert(sizeof(VideoNv12UniformBlock) == 128,
              "VideoNv12UniformBlock 必须严格对齐 128 字节 std140");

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
            oldMat->fullRange() != mat->fullRange() ||
            oldMat->hdrTransfer() != mat->hdrTransfer() ||
            oldMat->colorPrimaries() != mat->colorPrimaries() ||
            oldMat->isP010() != mat->isP010() ||
            oldMat->exposureEv() != mat->exposureEv() ||
            oldMat->toneMapMode() != mat->toneMapMode() ||
            oldMat->maxNits() != mat->maxNits()) {
            ubo->grayscale = mat->grayscale() ? 1.0f : 0.0f;
            ubo->colorMatrix = static_cast<float>(mat->colorMatrix());
            ubo->fullRange = mat->fullRange() ? 1.0f : 0.0f;
            ubo->hdrTransfer = static_cast<float>(mat->hdrTransfer());
            ubo->colorPrimaries = static_cast<float>(mat->colorPrimaries());
            ubo->isP010 = mat->isP010() ? 1.0f : 0.0f;
            ubo->exposureEv = mat->exposureEv();
            ubo->toneMapMode = static_cast<float>(mat->toneMapMode());
            const float peakNits = std::clamp(mat->maxNits(), kSdrRefWhiteNits + 1.0f, kPqMaxNits);
            ubo->maxNits = peakNits;
            const float maxLumPq = std::max(nitsToPqCpu(peakNits), 1e-5f);
            const float maxLumNorm = std::clamp(nitsToPqCpu(kSdrRefWhiteNits) / maxLumPq, 0.0f, 1.0f);
            ubo->btMaxLumPq = maxLumPq;
            ubo->btMaxLumNorm = maxLumNorm;
            ubo->btKs = std::clamp(1.5f * maxLumNorm - 0.5f, 0.0f, maxLumNorm);
            ubo->pad0 = 0.0f;
            ubo->pad1 = 0.0f;
            ubo->pad2 = 0.0f;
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
                                   /*requireRhiTexture=*/true, /*expectedBinding=*/1);
        } else if (binding == 2) {
            sg::commitBoundTexture(state, binding, texture, mat->texUV(),
                                   /*requireRhiTexture=*/true, /*expectedBinding=*/2);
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
                            sg::compareKey(m_fullRange, o->m_fullRange),
                            sg::compareKey(m_hdrTransfer, o->m_hdrTransfer),
                            sg::compareKey(m_colorPrimaries, o->m_colorPrimaries),
                            sg::compareKey(m_isP010, o->m_isP010),
                            sg::compareKey(m_exposureEv, o->m_exposureEv),
                            sg::compareKey(m_toneMapMode, o->m_toneMapMode),
                            sg::compareKey(m_maxNits, o->m_maxNits));
}

}  // namespace miaopic
