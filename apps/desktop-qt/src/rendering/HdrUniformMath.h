#pragma once

#include <algorithm>
#include <array>
#include <cmath>
#include <cstdint>

namespace miaopic {

constexpr float kSdrRefWhiteNits = 203.0f;
constexpr float kPqMaxNits = 10000.0f;

/// UltraHDR ISO 21496-1 / XMP `hdrgm` 增益图参数（供 `SGHdrImageMaterial` 与 `HdrViewportWindow` 共享）。
struct GainMapShaderParams {
    int32_t basePrimaries = 0;  // 0=Rec.709/sRGB, 1=Display P3, 2=BT.2020
    std::array<float, 3> gainMapMin{0.0f, 0.0f, 0.0f};
    std::array<float, 3> gainMapMax{2.0f, 2.0f, 2.0f};
    std::array<float, 3> gamma{1.0f, 1.0f, 1.0f};
    std::array<float, 3> offsetSdr{1.0f / 64.0f, 1.0f / 64.0f, 1.0f / 64.0f};
    std::array<float, 3> offsetHdr{1.0f / 64.0f, 1.0f / 64.0f, 1.0f / 64.0f};
    float hdrCapacityMin = 0.0f;
    float hdrCapacityMax = 2.0f;

    bool operator==(const GainMapShaderParams&) const = default;
};

/// `hdr_image.vert` / `hdr_image.frag` 共享的 std140 224 字节 Uniform 块。
struct alignas(16) HdrUniformBlock {
    float matrix[16];          // offset 0   (64B)
    float opacity;             // offset 64  (4B)
    float exposureEv;          // offset 68  (4B)
    float maxNits;             // offset 72  (4B)
    float hdrHeadroom;         // offset 76  (4B)
    int32_t toneMapMode;       // offset 80  (4B) 0=Auto, 1=AgX, 2=BT.2390, 3=ACES, 4=Linear/HDR
    int32_t hdrKind;           // offset 84  (4B) 0=None, 1=SceneLinear, 2=PQ, 3=HLG, 4=GainMap
    float sdrScale;            // offset 88  (4B)
    int32_t hdrOutputMode;     // offset 92  (4B) 0=SDR, 1=scRGB HDR, 2=Solid Clear Fill
    float btMaxLumPq;          // offset 96  (4B)
    float btMaxLumNorm;        // offset 100 (4B)
    float btKs;                // offset 104 (4B)
    float btHeadroom;          // offset 108 (4B)
    float solidColor[4];       // offset 112 (16B)
    int32_t inputColorSpace;   // offset 128 (4B) 0=scRGB, 1=LinearDisplayP3
    int32_t lutEnabled;        // offset 132 (4B) 0=off, 1=sample 33^3 displayLut
    int32_t inputMode;         // offset 136 (4B) 0=RGBA16F linear, 1=GainMap dual RGBA8
    int32_t basePrimaries;     // offset 140 (4B) 0=Rec.709/sRGB, 1=Display P3, 2=BT.2020
    float gainMapMin[4];       // offset 144 (16B) xyz=min log2 gain, w=hdrCapacityMin
    float gainMapMax[4];       // offset 160 (16B) xyz=max log2 gain, w=hdrCapacityMax
    float gainMapGamma[4];     // offset 176 (16B) xyz=gamma, w=0
    float gainMapOffsetSdr[4]; // offset 192 (16B) xyz=offsetSdr, w=0
    float gainMapOffsetHdr[4]; // offset 208 (16B) xyz=offsetHdr, w=grayscale (0.0/1.0) -> total 224B
};

static_assert(sizeof(HdrUniformBlock) == 224, "HdrUniformBlock 必须严格对齐 224 字节 std140");

/// 视频双平面 YUV（P010 / NV12）着色器参数，复用 `HdrUniformBlock`（`inputMode == 2`）零 UBO 扩容直通线性 scRGB HDR 管线。
struct VideoYuvShaderParams {
    uint8_t colorMatrix = 0;     // 0=BT.709, 1=BT.601, 2=BT.2020
    bool fullRange = false;
    bool isP010 = false;
    uint8_t hdrTransfer = 0;     // 0=SDR, 1=PQ (ST.2084), 2=HLG
    uint8_t colorPrimaries = 0;  // MiaopicVideoAbi: 0=BT.709, 1=BT.2020, 2=Display-P3

    bool operator==(const VideoYuvShaderParams&) const = default;
};

inline void fillVideoYuvUniforms(HdrUniformBlock& ubo, const VideoYuvShaderParams& p) noexcept {
    ubo.inputMode = 2;
    // 映射 MiaopicVideoAbi (0=BT.709, 1=BT.2020, 2=Display-P3) -> hdr_image.frag basePrimaries (0=Rec.709, 1=Display P3, 2=BT.2020)
    if (p.colorPrimaries == 2) {
        ubo.basePrimaries = 1;
    } else if (p.colorPrimaries == 1) {
        ubo.basePrimaries = 2;
    } else {
        ubo.basePrimaries = 0;
    }
    ubo.gainMapMin[0] = static_cast<float>(p.colorMatrix);
    ubo.gainMapMin[1] = p.fullRange ? 1.0f : 0.0f;
    ubo.gainMapMin[2] = p.isP010 ? 1.0f : 0.0f;
    ubo.gainMapMin[3] = static_cast<float>(p.hdrTransfer);
    for (int i = 0; i < 4; ++i) {
        ubo.gainMapMax[i] = 0.0f;
        ubo.gainMapGamma[i] = 0.0f;
        ubo.gainMapOffsetSdr[i] = 0.0f;
    }
    for (int i = 0; i < 3; ++i) {
        ubo.gainMapOffsetHdr[i] = 0.0f;
    }
}

inline void setHdrGrayscaleUniform(HdrUniformBlock& ubo, float grayscale) noexcept {
    ubo.gainMapOffsetHdr[3] = std::clamp(grayscale, 0.0f, 1.0f);
}

inline void fillGainMapUniforms(HdrUniformBlock& ubo, bool isGainMapDual,
                                const GainMapShaderParams& p) {
    ubo.inputMode = isGainMapDual ? 1 : 0;
    ubo.basePrimaries = isGainMapDual ? p.basePrimaries : 0;
    for (int i = 0; i < 3; ++i) {
        ubo.gainMapMin[i] = p.gainMapMin[static_cast<size_t>(i)];
        ubo.gainMapMax[i] = p.gainMapMax[static_cast<size_t>(i)];
        ubo.gainMapGamma[i] = std::max(p.gamma[static_cast<size_t>(i)], 1e-4f);
        ubo.gainMapOffsetSdr[i] = p.offsetSdr[static_cast<size_t>(i)];
        ubo.gainMapOffsetHdr[i] = p.offsetHdr[static_cast<size_t>(i)];
    }
    ubo.gainMapMin[3] = p.hdrCapacityMin;
    ubo.gainMapMax[3] = p.hdrCapacityMax;
    ubo.gainMapGamma[3] = 0.0f;
    ubo.gainMapOffsetSdr[3] = 0.0f;
    ubo.gainMapOffsetHdr[3] = 0.0f;
}

inline float nitsToPqCpu(float nits) {
    constexpr float m1 = 2610.0f / 16384.0f;
    constexpr float m2 = (2523.0f / 4096.0f) * 128.0f;
    constexpr float c1 = 3424.0f / 4096.0f;
    constexpr float c2 = (2413.0f / 4096.0f) * 32.0f;
    constexpr float c3 = (2392.0f / 4096.0f) * 32.0f;
    const float ym = std::pow(std::clamp(nits / kPqMaxNits, 0.0f, 1.0f), m1);
    return std::pow((c1 + c2 * ym) / (1.0f + c3 * ym), m2);
}

/// 在 CPU 侧预计算 BT.2390 曲线参数写入 UBO，避免 Fragment Shader 逐像素重复计算 `pow()`。
inline void fillBt2390Uniforms(HdrUniformBlock& ubo) {
    const float effectiveHeadroom =
        (ubo.hdrOutputMode == 1) ? std::max(ubo.hdrHeadroom, 1.0f) : 1.0f;
    const float targetNits =
        std::clamp(kSdrRefWhiteNits * effectiveHeadroom, kSdrRefWhiteNits, kPqMaxNits);
    ubo.btHeadroom = effectiveHeadroom;

    float sourcePeak = ubo.maxNits;
    if (ubo.hdrOutputMode == 1 && ubo.toneMapMode == 0) {
        sourcePeak = ubo.maxNits * std::exp2(std::max(ubo.exposureEv, 0.0f));
        if (sourcePeak <= targetNits + 1.0f) {
            ubo.btMaxLumPq = std::max(nitsToPqCpu(targetNits), 1e-5f);
            ubo.btMaxLumNorm = 1.0f;
            ubo.btKs = 1.0f;
            return;
        }
    }

    const float srcPeak = std::clamp(sourcePeak, targetNits + 1.0f, kPqMaxNits);
    const float maxLumPq = std::max(nitsToPqCpu(srcPeak), 1e-5f);
    const float maxLumNorm = std::clamp(nitsToPqCpu(targetNits) / maxLumPq, 0.0f, 1.0f);
    ubo.btMaxLumPq = maxLumPq;
    ubo.btMaxLumNorm = maxLumNorm;
    ubo.btKs = std::clamp(1.5f * maxLumNorm - 0.5f, 0.0f, maxLumNorm);
}

}  // namespace miaopic
