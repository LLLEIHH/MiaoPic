#include "rendering/SGBoardGridMaterial.h"

#include <cmath>

namespace miaopic {

namespace {

struct alignas(16) BoardBgUniformBlock {
    float matrix[16];   // offset 0   (64B)
    float bgColor[4];   // offset 64  (16B)
    float dotColor[4];  // offset 80  (16B)
    float viewport[4];  // offset 96  (16B): vpX, vpY, zoom, bgMode
    float opacity;      // offset 112 (4B)
    float pad[3];       // offset 116 (12B) -> total 128B
};

static_assert(sizeof(BoardBgUniformBlock) == 128, "std140 uniform 块必须严格为 128 字节");

class SGBoardGridShader final : public sg::SGShaderBase {
public:
    SGBoardGridShader()
        : SGShaderBase(QStringLiteral(":/qt/qml/MiaoPic/shaders/board_bg.vert.qsb"),
                       QStringLiteral(":/qt/qml/MiaoPic/shaders/board_bg.frag.qsb")) {}

    bool updateUniformData(RenderState& state, QSGMaterial* newMaterial,
                           QSGMaterial* oldMaterial) override {
        auto* mat = static_cast<SGBoardGridMaterial*>(newMaterial);
        auto* oldMat = static_cast<SGBoardGridMaterial*>(oldMaterial);
        auto* ubo = sg::uniformBlock<BoardBgUniformBlock>(state);
        if (ubo == nullptr) return false;

        const bool forceUpload = (oldMat == nullptr || oldMat == mat);
        bool changed = sg::syncMatrixAndOpacity(state, ubo, forceUpload);
        if (forceUpload) {
            ubo->pad[0] = ubo->pad[1] = ubo->pad[2] = 0.0f;
        }
        if (forceUpload || oldMat->bgColor() != mat->bgColor()) {
            sg::writeColorRgba(ubo->bgColor, mat->bgColor());
            changed = true;
        }
        if (forceUpload || oldMat->dotColor() != mat->dotColor()) {
            sg::writeColorRgba(ubo->dotColor, mat->dotColor());
            changed = true;
        }
        if (forceUpload || std::abs(oldMat->vpX() - mat->vpX()) > 1e-4f ||
            std::abs(oldMat->vpY() - mat->vpY()) > 1e-4f ||
            std::abs(oldMat->zoom() - mat->zoom()) > 1e-4f || oldMat->bgMode() != mat->bgMode()) {
            ubo->viewport[0] = mat->vpX();
            ubo->viewport[1] = mat->vpY();
            ubo->viewport[2] = mat->zoom();
            ubo->viewport[3] = static_cast<float>(mat->bgMode());
            changed = true;
        }
        return changed;
    }
};

}  // namespace

QSGMaterialShader* SGBoardGridMaterial::createShader(
    QSGRendererInterface::RenderMode renderMode) const {
    Q_UNUSED(renderMode);
    return new SGBoardGridShader();
}

int SGBoardGridMaterial::compare(const QSGMaterial* other) const {
    const auto* o = static_cast<const SGBoardGridMaterial*>(other);
    return sg::compareChain(sg::compareKey(m_bgMode, o->m_bgMode),
                            sg::compareKey(m_bgColor.rgba(), o->m_bgColor.rgba()),
                            sg::compareKey(m_dotColor.rgba(), o->m_dotColor.rgba()),
                            sg::compareFloatStrict(m_vpX, o->m_vpX),
                            sg::compareFloatStrict(m_vpY, o->m_vpY),
                            sg::compareFloatStrict(m_zoom, o->m_zoom));
}

}  // namespace miaopic
