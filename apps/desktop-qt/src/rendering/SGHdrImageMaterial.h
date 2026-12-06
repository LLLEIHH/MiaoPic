#pragma once

#include <QByteArray>
#include <QSGMaterial>
#include <QSGTexture>
#include <QSize>

#include <cstdint>
#include <memory>

class QRhi;
class QRhiResourceUpdateBatch;
class QRhiTexture;

namespace miaopic {

struct HdrPixelBuffer;

/// 承载线性 scRGB `RGBA16F` 像素缓冲的 Qt 6 RHI GPU 纹理封装。
///
/// 离开 HDR Lightbox 预览或切换图片时显式调用 `releaseRhiResources()` 立即释放显存。
class HdrRhiTexture final : public QSGTexture {
public:
    HdrRhiTexture();
    ~HdrRhiTexture() override;

    void setPixelData(std::shared_ptr<const HdrPixelBuffer> rgba16fBytes, QSize size,
                      uint64_t generation);
    void clearUploadedCpuCopy();
    void releaseRhiResources();

    [[nodiscard]] bool hasPendingUpload() const noexcept { return static_cast<bool>(m_pendingBytes); }

    [[nodiscard]] qint64 comparisonKey() const override;
    [[nodiscard]] QRhiTexture* rhiTexture() const override { return m_rhiTexture.get(); }
    [[nodiscard]] QSize textureSize() const override { return m_size; }
    [[nodiscard]] bool hasAlphaChannel() const override { return true; }
    [[nodiscard]] bool hasMipmaps() const override { return false; }

    void commitTextureOperations(QRhi* rhi, QRhiResourceUpdateBatch* resourceUpdates) override;

private:
    std::shared_ptr<const HdrPixelBuffer> m_pendingBytes;
    std::shared_ptr<const HdrPixelBuffer> m_uploadedBytes;
    QSize m_pendingSize;
    uint64_t m_pendingGeneration = 0;

    std::unique_ptr<QRhiTexture> m_rhiTexture;
    QSize m_size;
    uint64_t m_uploadedGeneration = 0;
};

/// Qt 6 Scene Graph HDR 线性纹理材质（支持实时 EV 曝光与 AgX / BT.2390 / ACES 色调映射）。
class SGHdrImageMaterial final : public QSGMaterial {
public:
    SGHdrImageMaterial();

    [[nodiscard]] QSGMaterialType* type() const override;
    [[nodiscard]] QSGMaterialShader* createShader(
        QSGRendererInterface::RenderMode renderMode) const override;
    [[nodiscard]] int compare(const QSGMaterial* other) const override;

    void setTexture(HdrRhiTexture* texture) { m_texture = texture; }
    [[nodiscard]] HdrRhiTexture* texture() const { return m_texture; }

    void setExposureEv(float ev) { m_exposureEv = ev; }
    [[nodiscard]] float exposureEv() const { return m_exposureEv; }

    void setMaxNits(float nits) { m_maxNits = nits; }
    [[nodiscard]] float maxNits() const { return m_maxNits; }

    void setHdrHeadroom(float headroom) { m_hdrHeadroom = headroom; }
    [[nodiscard]] float hdrHeadroom() const { return m_hdrHeadroom; }

    void setToneMapMode(int mode) { m_toneMapMode = mode; }
    [[nodiscard]] int toneMapMode() const { return m_toneMapMode; }

    void setHdrKind(int kind) { m_hdrKind = kind; }
    [[nodiscard]] int hdrKind() const { return m_hdrKind; }

    void setSdrScale(float scale) { m_sdrScale = scale; }
    [[nodiscard]] float sdrScale() const { return m_sdrScale; }

    void setHdrOutputMode(int mode) { m_hdrOutputMode = mode; }
    [[nodiscard]] int hdrOutputMode() const { return m_hdrOutputMode; }

private:
    HdrRhiTexture* m_texture = nullptr;
    float m_exposureEv = 0.0f;
    float m_maxNits = 1000.0f;
    float m_hdrHeadroom = 1.0f;
    int m_toneMapMode = 0;
    int m_hdrKind = 0;
    float m_sdrScale = 2.5375f;
    int m_hdrOutputMode = 0;
};

}  // namespace miaopic
