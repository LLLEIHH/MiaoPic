#include "rendering/SGHdrImageMaterial.h"

#include <QPoint>
#include <rhi/qrhi.h>

#include <cmath>
#include <cstring>

#include "providers/MediaRegistry.h"
#include "rendering/HdrUniformMath.h"

namespace miaopic {

namespace {

class SGHdrImageMaterialShader final : public QSGMaterialShader {
public:
    SGHdrImageMaterialShader() {
        setShaderFileName(VertexStage,
                          QStringLiteral(":/qt/qml/MiaoPic/shaders/hdr_image.vert.qsb"));
        setShaderFileName(FragmentStage,
                          QStringLiteral(":/qt/qml/MiaoPic/shaders/hdr_image.frag.qsb"));
    }

    bool updateUniformData(RenderState& state, QSGMaterial* newMaterial,
                           QSGMaterial* oldMaterial) override {
        auto* mat = static_cast<SGHdrImageMaterial*>(newMaterial);
        auto* oldMat = static_cast<SGHdrImageMaterial*>(oldMaterial);

        QByteArray* buf = state.uniformData();
        if (buf == nullptr || buf->size() < static_cast<qsizetype>(sizeof(HdrUniformBlock))) {
            return false;
        }

        bool changed = false;
        auto* ubo = reinterpret_cast<HdrUniformBlock*>(buf->data());

        if (state.isMatrixDirty() || oldMat == nullptr) {
            const QMatrix4x4 m = state.combinedMatrix();
            std::memcpy(ubo->matrix, m.constData(), sizeof(ubo->matrix));
            changed = true;
        }
        if (state.isOpacityDirty() || oldMat == nullptr) {
            ubo->opacity = state.opacity();
            changed = true;
        }
        if (oldMat == nullptr || std::abs(oldMat->exposureEv() - mat->exposureEv()) > 1e-4f ||
            std::abs(oldMat->maxNits() - mat->maxNits()) > 1e-2f ||
            std::abs(oldMat->hdrHeadroom() - mat->hdrHeadroom()) > 1e-4f ||
            oldMat->toneMapMode() != mat->toneMapMode() || oldMat->hdrKind() != mat->hdrKind() ||
            std::abs(oldMat->sdrScale() - mat->sdrScale()) > 1e-4f ||
            oldMat->hdrOutputMode() != mat->hdrOutputMode()) {
            ubo->exposureEv = mat->exposureEv();
            ubo->maxNits = mat->maxNits();
            ubo->hdrHeadroom = mat->hdrHeadroom();
            ubo->toneMapMode = mat->toneMapMode();
            ubo->hdrKind = mat->hdrKind();
            ubo->sdrScale = mat->sdrScale();
            ubo->hdrOutputMode = mat->hdrOutputMode();
            fillBt2390Uniforms(*ubo);
            ubo->solidColor[0] = 0.0f;
            ubo->solidColor[1] = 0.0f;
            ubo->solidColor[2] = 0.0f;
            ubo->solidColor[3] = 0.0f;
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
        auto* mat = static_cast<SGHdrImageMaterial*>(newMaterial);
        HdrRhiTexture* tex = mat->texture();
        if (tex != nullptr) {
            tex->commitTextureOperations(state.rhi(), state.resourceUpdateBatch());
        }
        *texture = (tex != nullptr && tex->rhiTexture() != nullptr) ? tex : nullptr;
    }
};

}  // namespace

HdrRhiTexture::HdrRhiTexture() {
    setFiltering(QSGTexture::Linear);
    setMipmapFiltering(QSGTexture::None);
    setHorizontalWrapMode(QSGTexture::ClampToEdge);
    setVerticalWrapMode(QSGTexture::ClampToEdge);
}

HdrRhiTexture::~HdrRhiTexture() {
    releaseRhiResources();
}

void HdrRhiTexture::setPixelData(std::shared_ptr<const HdrPixelBuffer> rgba16fBytes, QSize size,
                                 uint64_t generation) {
    if (m_rhiTexture && m_uploadedGeneration == generation && m_size == size) {
        return;
    }
    m_pendingBytes = std::move(rgba16fBytes);
    m_pendingSize = size;
    m_pendingGeneration = generation;
}

void HdrRhiTexture::clearUploadedCpuCopy() {
    m_uploadedBytes.reset();
}

void HdrRhiTexture::releaseRhiResources() {
    m_rhiTexture.reset();
    m_pendingBytes.reset();
    m_uploadedBytes.reset();
    m_size = QSize();
    m_pendingSize = QSize();
    m_uploadedGeneration = 0;
    m_pendingGeneration = 0;
}

qint64 HdrRhiTexture::comparisonKey() const {
    return reinterpret_cast<qint64>(this);
}

void HdrRhiTexture::commitTextureOperations(QRhi* rhi, QRhiResourceUpdateBatch* resourceUpdates) {
    if (rhi == nullptr || resourceUpdates == nullptr) {
        return;
    }
    if (!m_pendingBytes || m_pendingSize.isEmpty()) {
        // 若此前纹理尚未建立（如异常尺寸），确保至少存在 1x1 透明兜底纹理防止 RHI 空解引用
        if (!m_rhiTexture) {
            m_rhiTexture.reset(
                rhi->newTexture(QRhiTexture::RGBA16F, QSize(1, 1), 1, QRhiTexture::Flags{}));
            if (m_rhiTexture && m_rhiTexture->create()) {
                static const QByteArray kZeroPixel(8, '\0');
                QRhiTextureSubresourceUploadDescription desc(kZeroPixel);
                desc.setSourceSize(QSize(1, 1));
                desc.setDestinationTopLeft(QPoint(0, 0));
                desc.setDataStride(8u);
                resourceUpdates->uploadTexture(m_rhiTexture.get(),
                                               QRhiTextureUploadEntry(0, 0, desc));
                m_size = QSize(1, 1);
            } else {
                m_rhiTexture.reset();
            }
        }
        return;
    }
    if (m_rhiTexture && m_uploadedGeneration == m_pendingGeneration && m_size == m_pendingSize) {
        m_pendingBytes.reset();
        m_uploadedBytes.reset();
        return;
    }

    const qsizetype expectedBytes =
        static_cast<qsizetype>(m_pendingSize.width()) * m_pendingSize.height() * 8;
    if (m_pendingBytes->byteLength() < expectedBytes) {
        m_pendingBytes.reset();
        return;
    }

    if (!m_rhiTexture || m_size != m_pendingSize) {
        m_rhiTexture.reset(
            rhi->newTexture(QRhiTexture::RGBA16F, m_pendingSize, 1, QRhiTexture::Flags{}));
        if (!m_rhiTexture || !m_rhiTexture->create()) {
            m_rhiTexture.reset();
            return;
        }
        m_size = m_pendingSize;
    }

    QRhiTextureSubresourceUploadDescription desc(m_pendingBytes->rawView());
    desc.setSourceSize(m_pendingSize);
    desc.setDestinationTopLeft(QPoint(0, 0));
    desc.setDataStride(static_cast<quint32>(m_pendingSize.width()) * 8u);
    resourceUpdates->uploadTexture(m_rhiTexture.get(), QRhiTextureUploadEntry(0, 0, desc));

    m_uploadedGeneration = m_pendingGeneration;
    // 保持零拷贝原始视图直到本帧 AfterRenderingStage 回调释放，确保 QRhi 提交前不悬垂
    m_uploadedBytes = std::move(m_pendingBytes);
}

SGHdrImageMaterial::SGHdrImageMaterial() {
    setFlag(Blending, true);
}

QSGMaterialType* SGHdrImageMaterial::type() const {
    static QSGMaterialType s_type;
    return &s_type;
}

QSGMaterialShader* SGHdrImageMaterial::createShader(
    QSGRendererInterface::RenderMode renderMode) const {
    Q_UNUSED(renderMode);
    return new SGHdrImageMaterialShader();
}

namespace {
inline int compareFloatStrict(float a, float b) noexcept {
    if (a == b) return 0;  // +0.0f 与 -0.0f 视为相等
    const bool aNan = std::isnan(a);
    const bool bNan = std::isnan(b);
    if (aNan || bNan) {
        return (aNan == bNan) ? 0 : (aNan ? 1 : -1);
    }
    return a < b ? -1 : 1;
}
}  // namespace

int SGHdrImageMaterial::compare(const QSGMaterial* other) const {
    const auto* o = static_cast<const SGHdrImageMaterial*>(other);
    const qint64 k1 = m_texture != nullptr ? m_texture->comparisonKey() : 0;
    const qint64 k2 = o->m_texture != nullptr ? o->m_texture->comparisonKey() : 0;
    if (k1 != k2) {
        return k1 < k2 ? -1 : 1;
    }
    if (m_toneMapMode != o->m_toneMapMode) {
        return m_toneMapMode < o->m_toneMapMode ? -1 : 1;
    }
    if (m_hdrKind != o->m_hdrKind) {
        return m_hdrKind < o->m_hdrKind ? -1 : 1;
    }
    if (const int c = compareFloatStrict(m_exposureEv, o->m_exposureEv); c != 0) {
        return c;
    }
    if (const int c = compareFloatStrict(m_maxNits, o->m_maxNits); c != 0) {
        return c;
    }
    if (const int c = compareFloatStrict(m_hdrHeadroom, o->m_hdrHeadroom); c != 0) {
        return c;
    }
    if (m_hdrOutputMode != o->m_hdrOutputMode) {
        return m_hdrOutputMode < o->m_hdrOutputMode ? -1 : 1;
    }
    if (const int c = compareFloatStrict(m_sdrScale, o->m_sdrScale); c != 0) {
        return c;
    }
    return 0;
}

}  // namespace miaopic
