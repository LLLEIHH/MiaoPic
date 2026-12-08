#include "rendering/SGCrispTextMaterial.h"

#include <QByteArray>
#include <QMatrix4x4>

#include <algorithm>
#include <cmath>
#include <cstring>

namespace miaopic {

namespace {

struct alignas(16) CrispTextUniformBlock {
    float matrix[16];     // offset 0  (64B)
    float textColor[4];   // offset 64 (16B)
    float opacity;        // offset 80 (4B)
    float gamma;          // offset 84 (4B)
    float stemBoost;      // offset 88 (4B)
    float pad;            // offset 92 (4B) -> total 96B
};

static_assert(sizeof(CrispTextUniformBlock) == 96, "std140 uniform 块必须严格为 96 字节");

bool isPure2DTranslation(const QMatrix4x4& mv) noexcept {
    constexpr float kEps = 1e-4f;
    return std::abs(mv(0, 0) - 1.0f) < kEps && std::abs(mv(1, 1) - 1.0f) < kEps &&
           std::abs(mv(0, 1)) < kEps && std::abs(mv(1, 0)) < kEps &&
           std::abs(mv(2, 0)) < kEps && std::abs(mv(2, 1)) < kEps &&
           std::abs(mv(3, 0)) < kEps && std::abs(mv(3, 1)) < kEps &&
           std::abs(mv(3, 3) - 1.0f) < kEps;
}

class SGCrispTextMaterialShader final : public QSGMaterialShader {
public:
    SGCrispTextMaterialShader() {
        setShaderFileName(VertexStage,
                          QStringLiteral(":/qt/qml/MiaoPic/shaders/crisp_text.vert.qsb"));
        setShaderFileName(FragmentStage,
                          QStringLiteral(":/qt/qml/MiaoPic/shaders/crisp_text.frag.qsb"));
    }

    bool updateUniformData(RenderState& state, QSGMaterial* newMaterial,
                           QSGMaterial* oldMaterial) override {
        auto* mat = static_cast<SGCrispTextMaterial*>(newMaterial);
        auto* oldMat = static_cast<SGCrispTextMaterial*>(oldMaterial);

        QByteArray* buf = state.uniformData();
        if (buf == nullptr ||
            buf->size() < static_cast<qsizetype>(sizeof(CrispTextUniformBlock))) {
            return false;
        }

        bool changed = false;
        auto* ubo = reinterpret_cast<CrispTextUniformBlock*>(buf->data());

        const bool snapChanged =
            (oldMat == nullptr || oldMat->snapToPixels() != mat->snapToPixels());
        if (state.isMatrixDirty() || snapChanged) {
            QMatrix4x4 mvp;
            if (mat->snapToPixels()) {
                const QMatrix4x4 mv = state.modelViewMatrix();
                if (isPure2DTranslation(mv)) {
                    const float dpr = std::max(0.5f, state.devicePixelRatio());
                    QMatrix4x4 snappedMv = mv;
                    snappedMv(0, 3) = std::round(mv(0, 3) * dpr) / dpr;
                    snappedMv(1, 3) = std::round(mv(1, 3) * dpr) / dpr;
                    mvp = state.projectionMatrix() * snappedMv;
                } else {
                    mvp = state.combinedMatrix();
                }
            } else {
                mvp = state.combinedMatrix();
            }
            std::memcpy(ubo->matrix, mvp.constData(), sizeof(ubo->matrix));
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

        if (oldMat == nullptr || std::abs(oldMat->gamma() - mat->gamma()) > 1e-4f ||
            std::abs(oldMat->stemBoost() - mat->stemBoost()) > 1e-4f) {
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
        if (binding != 1) {
            return;
        }
        auto* mat = static_cast<SGCrispTextMaterial*>(newMaterial);
        QSGTexture* tex = mat->texture();
        if (tex != nullptr) {
            tex->commitTextureOperations(state.rhi(), state.resourceUpdateBatch());
        }
        *texture = tex;
    }
};

}  // namespace

SGCrispTextMaterial::SGCrispTextMaterial() {
    setFlag(Blending, true);
    setFlag(RequiresFullMatrix, true);
    setFlag(NoBatching, true);
}

QSGMaterialType* SGCrispTextMaterial::type() const {
    static QSGMaterialType s_type;
    return &s_type;
}

QSGMaterialShader* SGCrispTextMaterial::createShader(
    QSGRendererInterface::RenderMode renderMode) const {
    Q_UNUSED(renderMode);
    return new SGCrispTextMaterialShader();
}

int SGCrispTextMaterial::compare(const QSGMaterial* other) const {
    const auto* o = static_cast<const SGCrispTextMaterial*>(other);
    const qint64 k1 = m_texture != nullptr ? m_texture->comparisonKey() : 0;
    const qint64 k2 = o->m_texture != nullptr ? o->m_texture->comparisonKey() : 0;
    if (k1 != k2) {
        return k1 < k2 ? -1 : 1;
    }
    if (m_snapToPixels != o->m_snapToPixels) {
        return m_snapToPixels ? 1 : -1;
    }
    const QRgb c1 = m_color.rgba();
    const QRgb c2 = o->m_color.rgba();
    if (c1 != c2) {
        return c1 < c2 ? -1 : 1;
    }
    if (std::abs(m_gamma - o->m_gamma) > 1e-4f) {
        return m_gamma < o->m_gamma ? -1 : 1;
    }
    if (std::abs(m_stemBoost - o->m_stemBoost) > 1e-4f) {
        return m_stemBoost < o->m_stemBoost ? -1 : 1;
    }
    return 0;
}

}  // namespace miaopic
