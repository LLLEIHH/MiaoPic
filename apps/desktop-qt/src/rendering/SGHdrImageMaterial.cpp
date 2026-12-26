#include "rendering/SGHdrImageMaterial.h"

#include <QPoint>
#include <rhi/qrhi.h>

#include <atomic>
#include <cmath>

#include "providers/MediaRegistry.h"
#include "rendering/HdrRhiHelpers.h"

namespace miaopic {

namespace {

qint64 nextRhiTextureKey() noexcept {
    static std::atomic<qint64> s_nextKey{1};
    return s_nextKey.fetch_add(1, std::memory_order_relaxed);
}

int compareVec3Strict(const std::array<float, 3>& a, const std::array<float, 3>& b) noexcept {
    return sg::compareChain(sg::compareFloatStrict(a[0], b[0]),
                            sg::compareFloatStrict(a[1], b[1]),
                            sg::compareFloatStrict(a[2], b[2]));
}

class SGHdrImageMaterialShader final : public sg::SGShaderBase {
public:
    SGHdrImageMaterialShader()
        : SGShaderBase(QStringLiteral(":/qt/qml/MiaoPic/shaders/hdr_image.vert.qsb"),
                       QStringLiteral(":/qt/qml/MiaoPic/shaders/hdr_image.frag.qsb")) {}

    bool updateUniformData(RenderState& state, QSGMaterial* newMaterial,
                           QSGMaterial* oldMaterial) override {
        auto* mat = static_cast<SGHdrImageMaterial*>(newMaterial);
        auto* oldMat = static_cast<SGHdrImageMaterial*>(oldMaterial);
        auto* ubo = sg::uniformBlock<HdrUniformBlock>(state);
        if (ubo == nullptr) return false;

        const bool supports3dLut =
            state.rhi() != nullptr && state.rhi()->isFeatureSupported(QRhi::ThreeDimensionalTextures);
        const int effLutEnabled = (mat->lutEnabled() && supports3dLut) ? 1 : 0;

        const bool forceUpload = (oldMat == nullptr || oldMat == mat);
        bool changed = sg::syncMatrixAndOpacity(state, ubo, forceUpload);
        if (forceUpload || std::abs(oldMat->exposureEv() - mat->exposureEv()) > 1e-4f ||
            std::abs(oldMat->maxNits() - mat->maxNits()) > 1e-2f ||
            std::abs(oldMat->hdrHeadroom() - mat->hdrHeadroom()) > 1e-4f ||
            oldMat->toneMapMode() != mat->toneMapMode() || oldMat->hdrKind() != mat->hdrKind() ||
            std::abs(oldMat->sdrScale() - mat->sdrScale()) > 1e-4f ||
            oldMat->hdrOutputMode() != mat->hdrOutputMode() ||
            oldMat->inputColorSpace() != mat->inputColorSpace() ||
            ubo->lutEnabled != effLutEnabled ||
            oldMat->lutEnabled() != mat->lutEnabled() ||
            oldMat->isGainMapDual() != mat->isGainMapDual() ||
            !(oldMat->gainMapParams() == mat->gainMapParams()) ||
            std::abs(oldMat->grayscale() - mat->grayscale()) > 1e-4f) {
            ubo->exposureEv = mat->exposureEv();
            ubo->maxNits = mat->maxNits();
            ubo->hdrHeadroom = mat->hdrHeadroom();
            ubo->toneMapMode = mat->toneMapMode();
            ubo->hdrKind = mat->hdrKind();
            ubo->sdrScale = mat->sdrScale();
            ubo->hdrOutputMode = mat->hdrOutputMode();
            ubo->inputColorSpace = mat->inputColorSpace();
            ubo->lutEnabled = effLutEnabled;
            fillGainMapUniforms(*ubo, mat->isGainMapDual(), mat->gainMapParams());
            setHdrGrayscaleUniform(*ubo, mat->grayscale());
            fillBt2390Uniforms(*ubo);
            ubo->solidColor[0] = ubo->solidColor[1] = ubo->solidColor[2] = ubo->solidColor[3] = 0.0f;
            changed = true;
        }
        return changed;
    }

    void updateSampledImage(RenderState& state, int binding, QSGTexture** texture,
                            QSGMaterial* newMaterial, QSGMaterial* oldMaterial) override {
        Q_UNUSED(oldMaterial);
        auto* mat = static_cast<SGHdrImageMaterial*>(newMaterial);
        if (binding == 1) {
            sg::commitBoundTexture(state, binding, texture, mat->texture(),
                                   /*requireRhiTexture=*/true);
        } else if (binding == 2) {
            QSGTexture* lutTex = mat->lutTexture();
            if (lutTex != nullptr) {
                lutTex->commitTextureOperations(state.rhi(), state.resourceUpdateBatch());
            }
            if (lutTex != nullptr && lutTex->rhiTexture() != nullptr) {
                *texture = lutTex;
            } else if (state.rhi() != nullptr &&
                       state.rhi()->isFeatureSupported(QRhi::ThreeDimensionalTextures)) {
                // 严禁向 sampler3D 槽位回退绑定 2D 纹理：惰性创建 1×1×1 3D 占位纹理
                if (!m_fallbackLut3D) {
                    m_fallbackLut3D = std::make_unique<Lut3DRhiTexture>();
                }
                m_fallbackLut3D->commitTextureOperations(state.rhi(), state.resourceUpdateBatch());
                if (m_fallbackLut3D->rhiTexture() != nullptr) {
                    *texture = m_fallbackLut3D.get();
                }
            }
        } else if (binding == 3) {
            sg::commitBoundTexture(state, binding, texture, mat->gainMapTexture(),
                                   /*requireRhiTexture=*/true, /*expectedBinding=*/3);
        }
    }

private:
    std::unique_ptr<Lut3DRhiTexture> m_fallbackLut3D;
};

}  // namespace

HdrRhiTexture::HdrRhiTexture(bool defaultRgba8)
    : m_defaultRgba8(defaultRgba8),
      m_pendingIsRgba8(defaultRgba8),
      m_uploadedIsRgba8(defaultRgba8),
      m_comparisonKey(nextRhiTextureKey()) {
    setFiltering(QSGTexture::Linear);
    setMipmapFiltering(QSGTexture::None);
    setHorizontalWrapMode(QSGTexture::ClampToEdge);
    setVerticalWrapMode(QSGTexture::ClampToEdge);
}

HdrRhiTexture::~HdrRhiTexture() { releaseRhiResources(); }

void HdrRhiTexture::setPixelData(std::shared_ptr<const HdrPixelBuffer> rgba16fBytes, QSize size,
                                 uint64_t generation) {
    if (!rgba16fBytes || size.isEmpty()) {
        if (m_rhiTexture && m_uploadedIsRgba8 == m_defaultRgba8 && m_size == QSize(1, 1) &&
            m_uploadedGeneration == 0 && !m_pendingBytes16 && !m_pendingBytes8 && !m_pendingClear) {
            return;
        }
        m_pendingClear = true;
        m_pendingIsRgba8 = m_defaultRgba8;
        m_pendingBytes16.reset();
        m_pendingBytes8.reset();
        m_pendingSize = {};
        m_pendingGeneration = 0;
        return;
    }
    if (m_rhiTexture && !m_uploadedIsRgba8 && m_uploadedGeneration == generation && m_size == size &&
        !m_pendingClear) {
        return;
    }
    m_pendingClear = false;
    m_pendingIsRgba8 = false;
    m_pendingBytes8.reset();
    m_pendingBytes16 = std::move(rgba16fBytes);
    m_pendingSize = size;
    m_pendingGeneration = generation;
}

void HdrRhiTexture::setRgba8Data(std::shared_ptr<const Rgba8Buffer> rgba8Bytes, QSize size,
                                 uint64_t generation) {
    if (!rgba8Bytes || size.isEmpty()) {
        if (m_rhiTexture && m_uploadedIsRgba8 == m_defaultRgba8 && m_size == QSize(1, 1) &&
            m_uploadedGeneration == 0 && !m_pendingBytes16 && !m_pendingBytes8 && !m_pendingClear) {
            return;
        }
        m_pendingClear = true;
        m_pendingIsRgba8 = m_defaultRgba8;
        m_pendingBytes16.reset();
        m_pendingBytes8.reset();
        m_pendingSize = {};
        m_pendingGeneration = 0;
        return;
    }
    if (m_rhiTexture && m_uploadedIsRgba8 && m_uploadedGeneration == generation && m_size == size &&
        !m_pendingClear) {
        return;
    }
    m_pendingClear = false;
    m_pendingIsRgba8 = true;
    m_pendingBytes16.reset();
    m_pendingBytes8 = std::move(rgba8Bytes);
    m_pendingSize = size;
    m_pendingGeneration = generation;
}

void HdrRhiTexture::clearUploadedCpuCopy() {
    m_uploadedBytes16.reset();
    m_uploadedBytes8.reset();
    m_retiredTextures.clear();
}

void HdrRhiTexture::releaseRhiResources() {
    m_rhiTexture.reset();
    m_retiredTextures.clear();
    m_pendingBytes16.reset();
    m_uploadedBytes16.reset();
    m_pendingBytes8.reset();
    m_uploadedBytes8.reset();
    m_size = {};
    m_pendingSize = {};
    m_pendingIsRgba8 = m_uploadedIsRgba8 = m_defaultRgba8;
    m_pendingClear = false;
    m_uploadedGeneration = m_pendingGeneration = 0;
    m_comparisonKey = nextRhiTextureKey();
}

void HdrRhiTexture::commitTextureOperations(QRhi* rhi, QRhiResourceUpdateBatch* resourceUpdates) {
    if (rhi == nullptr || resourceUpdates == nullptr) return;
    const bool hasData = m_pendingIsRgba8 ? static_cast<bool>(m_pendingBytes8)
                                          : static_cast<bool>(m_pendingBytes16);
    if (!hasData || m_pendingSize.isEmpty()) {
        // 显式清空（如从 UltraHDR 增益图切换至常规 HDR/广色域图）时必须收缩回 1×1 哑纹理，杜绝旧 48MB 显存常驻泄漏
        const bool needShrinkToDummy =
            m_pendingClear && (m_size != QSize(1, 1) || m_uploadedIsRgba8 != m_defaultRgba8 ||
                               m_uploadedGeneration != 0);
        if (!m_rhiTexture || needShrinkToDummy) {
            const QRhiTexture::Format fmt =
                m_defaultRgba8 ? QRhiTexture::RGBA8 : QRhiTexture::RGBA16F;
            const quint32 bpp = m_defaultRgba8 ? 4u : 8u;
            std::unique_ptr<QRhiTexture> dummyTex(
                rhi->newTexture(fmt, QSize(1, 1), 1, QRhiTexture::Flags{}));
            if (dummyTex && dummyTex->create()) {
                static const QByteArray kZero8(8, '\0');
                uploadTexture2D(resourceUpdates, dummyTex.get(), kZero8.left(bpp), QSize(1, 1),
                                bpp);
                if (m_rhiTexture) m_retiredTextures.push_back(std::move(m_rhiTexture));
                m_rhiTexture = std::move(dummyTex);
                m_size = QSize(1, 1);
                m_uploadedIsRgba8 = m_defaultRgba8;
                m_uploadedGeneration = 0;
                m_uploadedBytes16.reset();
                m_uploadedBytes8.reset();
                m_comparisonKey = nextRhiTextureKey();
                m_pendingClear = false;
            }
        } else {
            m_pendingClear = false;
        }
        return;
    }
    if (m_rhiTexture && m_uploadedIsRgba8 == m_pendingIsRgba8 &&
        m_uploadedGeneration == m_pendingGeneration && m_size == m_pendingSize) {
        m_pendingBytes16.reset();
        m_pendingBytes8.reset();
        return;
    }

    const quint32 bpp = m_pendingIsRgba8 ? 4u : 8u;
    const qsizetype expectedBytes =
        static_cast<qsizetype>(m_pendingSize.width()) * m_pendingSize.height() * bpp;
    const qsizetype actualBytes =
        m_pendingIsRgba8 ? m_pendingBytes8->byteLength() : m_pendingBytes16->byteLength();
    if (actualBytes < expectedBytes) {
        m_pendingBytes16.reset();
        m_pendingBytes8.reset();
        return;
    }

    if (!m_rhiTexture || m_size != m_pendingSize || m_uploadedIsRgba8 != m_pendingIsRgba8) {
        const QRhiTexture::Format fmt =
            m_pendingIsRgba8 ? QRhiTexture::RGBA8 : QRhiTexture::RGBA16F;
        std::unique_ptr<QRhiTexture> nextTex(
            rhi->newTexture(fmt, m_pendingSize, 1, QRhiTexture::Flags{}));
        if (!nextTex || !nextTex->create()) return;
        if (m_rhiTexture) m_retiredTextures.push_back(std::move(m_rhiTexture));
        m_rhiTexture = std::move(nextTex);
        m_size = m_pendingSize;
        m_uploadedIsRgba8 = m_pendingIsRgba8;
        m_comparisonKey = nextRhiTextureKey();
    }

    const QByteArray raw =
        m_pendingIsRgba8 ? m_pendingBytes8->rawView() : m_pendingBytes16->rawView();
    uploadTexture2D(resourceUpdates, m_rhiTexture.get(), raw, m_pendingSize, bpp);
    m_uploadedGeneration = m_pendingGeneration;
    m_uploadedBytes16 = std::move(m_pendingBytes16);
    m_uploadedBytes8 = std::move(m_pendingBytes8);
}

Lut3DRhiTexture::Lut3DRhiTexture() : m_comparisonKey(nextRhiTextureKey()) {
    setFiltering(QSGTexture::Linear);
    setMipmapFiltering(QSGTexture::None);
    setHorizontalWrapMode(QSGTexture::ClampToEdge);
    setVerticalWrapMode(QSGTexture::ClampToEdge);
}

Lut3DRhiTexture::~Lut3DRhiTexture() { releaseRhiResources(); }

void Lut3DRhiTexture::setLutData(std::shared_ptr<const Lut3DBuffer> lut, uint64_t generation) {
    if (m_rhiTexture && m_uploadedGeneration == generation && generation != 0) return;
    m_pendingLut = std::move(lut);
    m_pendingGeneration = generation;
}

void Lut3DRhiTexture::clearUploadedCpuCopy() {
    m_uploadedLut.reset();
    m_retiredTextures.clear();
}

void Lut3DRhiTexture::releaseRhiResources() {
    m_rhiTexture.reset();
    m_retiredTextures.clear();
    m_pendingLut.reset();
    m_uploadedLut.reset();
    m_gridSize = 1;
    m_uploadedGeneration = m_pendingGeneration = 0;
    m_comparisonKey = nextRhiTextureKey();
}

void Lut3DRhiTexture::commitTextureOperations(QRhi* rhi, QRhiResourceUpdateBatch* resourceUpdates) {
    if (rhi == nullptr || resourceUpdates == nullptr ||
        !rhi->isFeatureSupported(QRhi::ThreeDimensionalTextures)) {
        return;
    }
    if (!m_pendingLut || !m_pendingLut->data || m_pendingLut->gridSize < 2) {
        if (!m_rhiTexture) {
            m_rhiTexture.reset(rhi->newTexture(QRhiTexture::RGBA16F, 1, 1, 1, 1,
                                               QRhiTexture::ThreeDimensional));
            if (m_rhiTexture && m_rhiTexture->create()) {
                static constexpr uint16_t kWhiteF16[4] = {0x3C00, 0x3C00, 0x3C00, 0x3C00};
                uploadLut3DRgba16f(resourceUpdates, m_rhiTexture.get(),
                                   reinterpret_cast<const char*>(kWhiteF16),
                                   static_cast<qsizetype>(sizeof(kWhiteF16)), 1);
                m_gridSize = 1;
                m_comparisonKey = nextRhiTextureKey();
            } else {
                m_rhiTexture.reset();
            }
        }
        return;
    }
    const int g = m_pendingLut->gridSize;
    const qsizetype expectedBytes = static_cast<qsizetype>(g) * g * g * 8;
    if (m_pendingLut->byteLength() < expectedBytes) {
        m_pendingLut.reset();
        return;
    }
    if (m_rhiTexture && m_uploadedGeneration == m_pendingGeneration && m_gridSize == g) {
        m_pendingLut.reset();
        m_uploadedLut.reset();
        return;
    }
    if (!m_rhiTexture || m_gridSize != g) {
        std::unique_ptr<QRhiTexture> nextTex(rhi->newTexture(
            QRhiTexture::RGBA16F, g, g, g, 1, QRhiTexture::ThreeDimensional));
        if (!nextTex || !nextTex->create()) return;
        if (m_rhiTexture) m_retiredTextures.push_back(std::move(m_rhiTexture));
        m_rhiTexture = std::move(nextTex);
        m_gridSize = g;
        m_comparisonKey = nextRhiTextureKey();
    }
    uploadLut3DRgba16f(resourceUpdates, m_rhiTexture.get(), m_pendingLut->rawBytes(),
                       m_pendingLut->byteLength(), g);
    m_uploadedGeneration = m_pendingGeneration;
    m_uploadedLut = std::move(m_pendingLut);
}

QSGMaterialShader* SGHdrImageMaterial::createShader(
    QSGRendererInterface::RenderMode renderMode) const {
    Q_UNUSED(renderMode);
    return new SGHdrImageMaterialShader();
}

int SGHdrImageMaterial::compare(const QSGMaterial* other) const {
    const auto* o = static_cast<const SGHdrImageMaterial*>(other);
    return sg::compareChain(
        sg::compareTexture(m_texture, o->m_texture),
        sg::compareTexture(m_lutTexture, o->m_lutTexture),
        sg::compareTexture(m_gainMapTexture, o->m_gainMapTexture),
        sg::compareKey(m_toneMapMode, o->m_toneMapMode),
        sg::compareKey(m_hdrKind, o->m_hdrKind),
        sg::compareFloatStrict(m_exposureEv, o->m_exposureEv),
        sg::compareFloatStrict(m_maxNits, o->m_maxNits),
        sg::compareFloatStrict(m_hdrHeadroom, o->m_hdrHeadroom),
        sg::compareKey(m_hdrOutputMode, o->m_hdrOutputMode),
        sg::compareKey(m_inputColorSpace, o->m_inputColorSpace),
        sg::compareKey(m_lutEnabled, o->m_lutEnabled),
        sg::compareKey(m_isGainMapDual, o->m_isGainMapDual),
        sg::compareKey(m_gainMapParams.basePrimaries, o->m_gainMapParams.basePrimaries),
        compareVec3Strict(m_gainMapParams.gainMapMin, o->m_gainMapParams.gainMapMin),
        compareVec3Strict(m_gainMapParams.gainMapMax, o->m_gainMapParams.gainMapMax),
        compareVec3Strict(m_gainMapParams.gamma, o->m_gainMapParams.gamma),
        compareVec3Strict(m_gainMapParams.offsetSdr, o->m_gainMapParams.offsetSdr),
        compareVec3Strict(m_gainMapParams.offsetHdr, o->m_gainMapParams.offsetHdr),
        sg::compareFloatStrict(m_gainMapParams.hdrCapacityMin, o->m_gainMapParams.hdrCapacityMin),
        sg::compareFloatStrict(m_gainMapParams.hdrCapacityMax, o->m_gainMapParams.hdrCapacityMax),
        sg::compareFloatStrict(m_grayscale, o->m_grayscale),
        sg::compareFloatStrict(m_sdrScale, o->m_sdrScale));
}

}  // namespace miaopic
