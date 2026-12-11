#pragma once

#include <QByteArray>
#include <QColor>
#include <QMatrix4x4>
#include <QSGMaterial>
#include <QSGMaterialShader>
#include <QSGTexture>
#include <QString>

#include <algorithm>
#include <cmath>
#include <cstring>
#include <initializer_list>

namespace miaopic::sg {

template <typename T>
[[nodiscard]] inline int compareKey(T a, T b) noexcept {
    return (a == b) ? 0 : (a < b ? -1 : 1);
}

/// 严格弱序浮点比较（`+0 == -0`，NaN 安全）。
[[nodiscard]] inline int compareFloatStrict(float a, float b) noexcept {
    if (a == b) return 0;
    const bool aNan = std::isnan(a);
    const bool bNan = std::isnan(b);
    if (aNan || bNan) return (aNan == bNan) ? 0 : (aNan ? 1 : -1);
    return a < b ? -1 : 1;
}

/// 1e-4 量化整数转换（用于材质排序与 uniform 脏检测的严格弱序，NaN 安全）。
[[nodiscard]] inline int quantizeUniform1e4(float v) noexcept {
    if (!std::isfinite(v)) return 0;
    return static_cast<int>(std::lround(std::clamp(v, -10000.0f, 10000.0f) * 10000.0f));
}

[[nodiscard]] inline int compareTexture(const QSGTexture* a, const QSGTexture* b) noexcept {
    return compareKey(a ? a->comparisonKey() : qint64(0), b ? b->comparisonKey() : qint64(0));
}

template <typename... Ints>
[[nodiscard]] inline int compareChain(Ints... results) noexcept {
    for (int r : {results...}) {
        if (r != 0) return r;
    }
    return 0;
}

inline void writeColorRgba(float (&dst)[4], const QColor& c) noexcept {
    dst[0] = static_cast<float>(c.redF());
    dst[1] = static_cast<float>(c.greenF());
    dst[2] = static_cast<float>(c.blueF());
    dst[3] = static_cast<float>(c.alphaF());
}

template <typename Ubo>
[[nodiscard]] inline Ubo* uniformBlock(QSGMaterialShader::RenderState& state) noexcept {
    QByteArray* buf = state.uniformData();
    if (buf == nullptr || buf->size() < static_cast<qsizetype>(sizeof(Ubo))) {
        return nullptr;
    }
    return reinterpret_cast<Ubo*>(buf->data());
}

template <typename Ubo>
inline bool syncMatrixAndOpacity(QSGMaterialShader::RenderState& state, Ubo* ubo, bool force) {
    bool changed = false;
    if (state.isMatrixDirty() || force) {
        const QMatrix4x4 m = state.combinedMatrix();
        std::memcpy(ubo->matrix, m.constData(), sizeof(ubo->matrix));
        changed = true;
    }
    if (state.isOpacityDirty() || force) {
        ubo->opacity = state.opacity();
        changed = true;
    }
    return changed;
}

inline void commitBoundTexture(QSGMaterialShader::RenderState& state, int binding,
                               QSGTexture** outTexture, QSGTexture* tex,
                               bool requireRhiTexture = false, int expectedBinding = 1) {
    if (binding != expectedBinding) return;
    if (tex != nullptr) {
        tex->commitTextureOperations(state.rhi(), state.resourceUpdateBatch());
    }
    *outTexture = (tex != nullptr && (!requireRhiTexture || tex->rhiTexture() != nullptr))
                      ? tex
                      : nullptr;
}

class SGShaderBase : public QSGMaterialShader {
protected:
    SGShaderBase(const QString& vertPath, const QString& fragPath) {
        setShaderFileName(VertexStage, vertPath);
        setShaderFileName(FragmentStage, fragPath);
    }
};

template <typename Derived>
class SGBlendedMaterialBase : public QSGMaterial {
public:
    SGBlendedMaterialBase() { setFlag(Blending, true); }

    [[nodiscard]] QSGMaterialType* type() const override {
        static QSGMaterialType s_type;
        return &s_type;
    }
};

}  // namespace miaopic::sg
