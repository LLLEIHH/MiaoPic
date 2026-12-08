#include "rendering/SGBoardGridMaterial.h"

#include <QByteArray>

#include <cmath>
#include <cstring>

namespace miaopic {

namespace {

struct alignas(16) BoardBgUniformBlock {
    float matrix[16];     // offset 0  (64B)
    float bgColor[4];     // offset 64 (16B)
    float dotColor[4];    // offset 80 (16B)
    float viewport[4];    // offset 96 (16B): vpX, vpY, zoom, bgMode
    float opacity;        // offset 112 (4B)
    float pad[3];         // offset 116 (12B) -> total 128B
};

static_assert(sizeof(BoardBgUniformBlock) == 128, "std140 uniform 块必须严格为 128 字节");

class SGBoardGridShader final : public QSGMaterialShader {
public:
    SGBoardGridShader() {
        setShaderFileName(VertexStage, QStringLiteral(":/qt/qml/MiaoPic/shaders/board_bg.vert.qsb"));
        setShaderFileName(FragmentStage, QStringLiteral(":/qt/qml/MiaoPic/shaders/board_bg.frag.qsb"));
    }

    bool updateUniformData(RenderState& state, QSGMaterial* newMaterial,
                           QSGMaterial* oldMaterial) override {
        auto* mat = static_cast<SGBoardGridMaterial*>(newMaterial);
        auto* oldMat = static_cast<SGBoardGridMaterial*>(oldMaterial);

        QByteArray* buf = state.uniformData();
        if (buf == nullptr || buf->size() < static_cast<qsizetype>(sizeof(BoardBgUniformBlock))) {
            return false;
        }

        bool changed = false;
        auto* ubo = reinterpret_cast<BoardBgUniformBlock*>(buf->data());

        if (state.isMatrixDirty() || oldMat == nullptr) {
            const QMatrix4x4 m = state.combinedMatrix();
            std::memcpy(ubo->matrix, m.constData(), sizeof(ubo->matrix));
            changed = true;
        }

        if (oldMat == nullptr || oldMat->bgColor() != mat->bgColor()) {
            const QColor c = mat->bgColor();
            ubo->bgColor[0] = static_cast<float>(c.redF());
            ubo->bgColor[1] = static_cast<float>(c.greenF());
            ubo->bgColor[2] = static_cast<float>(c.blueF());
            ubo->bgColor[3] = static_cast<float>(c.alphaF());
            changed = true;
        }

        if (oldMat == nullptr || oldMat->dotColor() != mat->dotColor()) {
            const QColor c = mat->dotColor();
            ubo->dotColor[0] = static_cast<float>(c.redF());
            ubo->dotColor[1] = static_cast<float>(c.greenF());
            ubo->dotColor[2] = static_cast<float>(c.blueF());
            ubo->dotColor[3] = static_cast<float>(c.alphaF());
            changed = true;
        }

        if (oldMat == nullptr || std::abs(oldMat->vpX() - mat->vpX()) > 1e-4f ||
            std::abs(oldMat->vpY() - mat->vpY()) > 1e-4f ||
            std::abs(oldMat->zoom() - mat->zoom()) > 1e-4f || oldMat->bgMode() != mat->bgMode()) {
            ubo->viewport[0] = mat->vpX();
            ubo->viewport[1] = mat->vpY();
            ubo->viewport[2] = mat->zoom();
            ubo->viewport[3] = static_cast<float>(mat->bgMode());
            changed = true;
        }

        if (state.isOpacityDirty() || oldMat == nullptr) {
            ubo->opacity = state.opacity();
            ubo->pad[0] = ubo->pad[1] = ubo->pad[2] = 0.0f;
            changed = true;
        }

        return changed;
    }
};

}  // namespace

SGBoardGridMaterial::SGBoardGridMaterial() {
    // 片段着色器输出 premultiplied qt_Opacity，启用 Blending 避免半透明过渡期发黑
    setFlag(Blending, true);
}

QSGMaterialType* SGBoardGridMaterial::type() const {
    static QSGMaterialType s_type;
    return &s_type;
}

QSGMaterialShader* SGBoardGridMaterial::createShader(
    QSGRendererInterface::RenderMode renderMode) const {
    Q_UNUSED(renderMode);
    return new SGBoardGridShader();
}

int SGBoardGridMaterial::compare(const QSGMaterial* other) const {
    auto cmpFloat = [](float a, float b) noexcept -> int {
        if (a == b) return 0;
        const bool aNan = std::isnan(a);
        const bool bNan = std::isnan(b);
        if (aNan || bNan) return (aNan == bNan) ? 0 : (aNan ? 1 : -1);
        return a < b ? -1 : 1;
    };
    const auto* o = static_cast<const SGBoardGridMaterial*>(other);
    if (m_bgMode != o->m_bgMode) return m_bgMode < o->m_bgMode ? -1 : 1;
    if (m_bgColor.rgba() != o->m_bgColor.rgba()) return m_bgColor.rgba() < o->m_bgColor.rgba() ? -1 : 1;
    if (m_dotColor.rgba() != o->m_dotColor.rgba()) return m_dotColor.rgba() < o->m_dotColor.rgba() ? -1 : 1;
    if (const int c = cmpFloat(m_vpX, o->m_vpX); c != 0) return c;
    if (const int c = cmpFloat(m_vpY, o->m_vpY); c != 0) return c;
    if (const int c = cmpFloat(m_zoom, o->m_zoom); c != 0) return c;
    return 0;
}

}  // namespace miaopic
