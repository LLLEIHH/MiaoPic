#pragma once

#include <QSGTexture>
#include <QSize>

#include <cstdint>
#include <memory>
#include <vector>

#include "rendering/HdrUniformMath.h"
#include "rendering/SGMaterialBase.h"

class QRhi;
class QRhiResourceUpdateBatch;
class QRhiTexture;

namespace miaopic {

struct HdrPixelBuffer;
struct Lut3DBuffer;
struct Rgba8Buffer;

/// 承载 `33×33×33` RGBA16F GPU 3D LUT（屏幕校准与 CMYK 印刷软打样）的 `QRhiTexture::ThreeDimensional` 封装。
class Lut3DRhiTexture final : public QSGTexture {
public:
    Lut3DRhiTexture();
    ~Lut3DRhiTexture() override;

    void setLutData(std::shared_ptr<const Lut3DBuffer> lut, uint64_t generation);
    void clearUploadedCpuCopy();
    void releaseRhiResources();

    [[nodiscard]] bool hasPendingUpload() const noexcept { return static_cast<bool>(m_pendingLut); }
    [[nodiscard]] qint64 comparisonKey() const override { return m_comparisonKey; }
    [[nodiscard]] QRhiTexture* rhiTexture() const override { return m_rhiTexture.get(); }
    [[nodiscard]] QSize textureSize() const override { return QSize(m_gridSize, m_gridSize); }
    [[nodiscard]] bool hasAlphaChannel() const override { return true; }
    [[nodiscard]] bool hasMipmaps() const override { return false; }

    void commitTextureOperations(QRhi* rhi, QRhiResourceUpdateBatch* resourceUpdates) override;

private:
    std::shared_ptr<const Lut3DBuffer> m_pendingLut;
    std::shared_ptr<const Lut3DBuffer> m_uploadedLut;
    uint64_t m_pendingGeneration = 0;
    uint64_t m_uploadedGeneration = 0;
    int m_gridSize = 1;

    std::unique_ptr<QRhiTexture> m_rhiTexture;
    std::vector<std::unique_ptr<QRhiTexture>> m_retiredTextures;
    qint64 m_comparisonKey = 0;
};

/// 承载线性 `RGBA16F` 或 UltraHDR 8-bit `RGBA8`（SDR Base / Gain Map）像素缓冲的 Qt 6 RHI GPU 纹理封装。
class HdrRhiTexture final : public QSGTexture {
public:
    explicit HdrRhiTexture(bool defaultRgba8 = false);
    ~HdrRhiTexture() override;

    void setPixelData(std::shared_ptr<const HdrPixelBuffer> rgba16fBytes, QSize size,
                      uint64_t generation);
    void setRgba8Data(std::shared_ptr<const Rgba8Buffer> rgba8Bytes, QSize size,
                      uint64_t generation);
    void clearUploadedCpuCopy();
    void releaseRhiResources();

    [[nodiscard]] bool hasPendingUpload() const noexcept {
        return static_cast<bool>(m_pendingBytes16) || static_cast<bool>(m_pendingBytes8) ||
               m_pendingClear;
    }
    [[nodiscard]] qint64 comparisonKey() const override { return m_comparisonKey; }
    [[nodiscard]] QRhiTexture* rhiTexture() const override { return m_rhiTexture.get(); }
    [[nodiscard]] QSize textureSize() const override { return m_size; }
    [[nodiscard]] bool hasAlphaChannel() const override { return true; }
    [[nodiscard]] bool hasMipmaps() const override { return false; }

    void commitTextureOperations(QRhi* rhi, QRhiResourceUpdateBatch* resourceUpdates) override;

private:
    bool m_defaultRgba8 = false;
    bool m_pendingIsRgba8 = false;
    bool m_uploadedIsRgba8 = false;
    bool m_pendingClear = false;
    std::shared_ptr<const HdrPixelBuffer> m_pendingBytes16;
    std::shared_ptr<const HdrPixelBuffer> m_uploadedBytes16;
    std::shared_ptr<const Rgba8Buffer> m_pendingBytes8;
    std::shared_ptr<const Rgba8Buffer> m_uploadedBytes8;
    QSize m_pendingSize;
    uint64_t m_pendingGeneration = 0;

    std::unique_ptr<QRhiTexture> m_rhiTexture;
    std::vector<std::unique_ptr<QRhiTexture>> m_retiredTextures;
    QSize m_size;
    uint64_t m_uploadedGeneration = 0;
    qint64 m_comparisonKey = 0;
};

/// Qt 6 Scene Graph HDR/UltraHDR 材质（支持实时 EV、AgX / BT.2390 / ACES、双纹理 Gain Map 与 33³ 3D LUT）。
class SGHdrImageMaterial final : public sg::SGBlendedMaterialBase<SGHdrImageMaterial> {
public:
    SGHdrImageMaterial() = default;
    [[nodiscard]] QSGMaterialShader* createShader(
        QSGRendererInterface::RenderMode renderMode) const override;
    [[nodiscard]] int compare(const QSGMaterial* other) const override;

    void setTexture(HdrRhiTexture* texture) { m_texture = texture; }
    [[nodiscard]] HdrRhiTexture* texture() const { return m_texture; }
    void setLutTexture(Lut3DRhiTexture* lut) { m_lutTexture = lut; }
    [[nodiscard]] Lut3DRhiTexture* lutTexture() const { return m_lutTexture; }
    void setGainMapTexture(HdrRhiTexture* gm) { m_gainMapTexture = gm; }
    [[nodiscard]] HdrRhiTexture* gainMapTexture() const { return m_gainMapTexture; }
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
    void setInputColorSpace(int cs) { m_inputColorSpace = cs; }
    [[nodiscard]] int inputColorSpace() const { return m_inputColorSpace; }
    void setLutEnabled(bool on) { m_lutEnabled = on; }
    [[nodiscard]] bool lutEnabled() const { return m_lutEnabled; }
    void setGainMapDual(bool dual, const GainMapShaderParams& params) {
        m_isGainMapDual = dual;
        m_gainMapParams = params;
    }
    [[nodiscard]] bool isGainMapDual() const { return m_isGainMapDual; }
    [[nodiscard]] const GainMapShaderParams& gainMapParams() const { return m_gainMapParams; }
    void setGrayscale(float grayscale) { m_grayscale = std::clamp(grayscale, 0.0f, 1.0f); }
    [[nodiscard]] float grayscale() const { return m_grayscale; }

private:
    HdrRhiTexture* m_texture = nullptr;
    Lut3DRhiTexture* m_lutTexture = nullptr;
    HdrRhiTexture* m_gainMapTexture = nullptr;
    float m_exposureEv = 0.0f;
    float m_maxNits = 1000.0f;
    float m_hdrHeadroom = 1.0f;
    int m_toneMapMode = 0;
    int m_hdrKind = 0;
    float m_sdrScale = 2.5375f;
    int m_hdrOutputMode = 0;
    int m_inputColorSpace = 0;
    bool m_lutEnabled = false;
    bool m_isGainMapDual = false;
    GainMapShaderParams m_gainMapParams;
    float m_grayscale = 0.0f;
};

}  // namespace miaopic
