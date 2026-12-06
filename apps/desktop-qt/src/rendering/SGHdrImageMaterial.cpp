#include "rendering/SGHdrImageMaterial.h"

#include <QPoint>
#include <rhi/qrhi.h>

#include <cmath>
#include <cstring>

#include "providers/MediaRegistry.h"

namespace miaopic {

namespace {

struct alignas(16) HdrImageUniformBlock {
    float matrix[16];      // offset 0  (64B)
    float opacity;         // offset 64 (4B)
    float exposureEv;      // offset 68 (4B)
    float maxNits;         // offset 72 (4B)
    float hdrHeadroom;     // offset 76 (4B)
    int32_t toneMapMode;   // offset 80 (4B)
    int32_t hdrKind;       // offset 84 (4B)
    float sdrScale;        // offset 88 (4B)
    int32_t hdrOutputMode; // offset 92 (4B) -> total 96B
};

static_assert(sizeof(HdrImageUniformBlock) == 96, "std140 uniform 块必须严格为 96 字节");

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
        if (buf == nullptr || buf->size() < static_cast<qsizetype>(sizeof(HdrImageUniformBlock))) {
            return false;
        }

        bool changed = false;
        auto* ubo = reinterpret_cast<HdrImageUniformBlock*>(buf->data());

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
    if (std::abs(m_exposureEv - o->m_exposureEv) > 1e-4f) {
        return m_exposureEv < o->m_exposureEv ? -1 : 1;
    }
    if (std::abs(m_maxNits - o->m_maxNits) > 1e-2f) {
        return m_maxNits < o->m_maxNits ? -1 : 1;
    }
    if (std::abs(m_hdrHeadroom - o->m_hdrHeadroom) > 1e-4f) {
        return m_hdrHeadroom < o->m_hdrHeadroom ? -1 : 1;
    }
    if (m_hdrOutputMode != o->m_hdrOutputMode) {
        return m_hdrOutputMode < o->m_hdrOutputMode ? -1 : 1;
    }
    if (std::abs(m_sdrScale - o->m_sdrScale) > 1e-4f) {
        return m_sdrScale < o->m_sdrScale ? -1 : 1;
    }
    return 0;
}

}  // namespace miaopic
