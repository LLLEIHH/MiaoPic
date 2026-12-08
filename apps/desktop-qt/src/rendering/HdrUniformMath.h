#pragma once

#include <algorithm>
#include <cmath>
#include <cstdint>

namespace miaopic {

constexpr float kSdrRefWhiteNits = 203.0f;
constexpr float kPqMaxNits = 10000.0f;

/// `hdr_image.vert` / `hdr_image.frag` 共享的 std140 128 字节 Uniform 块。
///
/// 预计算 ITU-R BT.2390 EETF 循环不变量（`btMaxLumPq` / `btMaxLumNorm` / `btKs` / `btHeadroom`）
/// 避免 Fragment Shader 在每个像素重复计算 4 次 `pow()`；同时携带未截断线性清屏色 `solidColor`，
/// 解决 Qt `QColor` 分量截断 `[0, 1]` 导致 scRGB HDR 交换链亮色背景过暗（80 nits）的问题。
struct alignas(16) HdrUniformBlock {
    float matrix[16];      // offset 0   (64B)
    float opacity;         // offset 64  (4B)
    float exposureEv;      // offset 68  (4B)
    float maxNits;         // offset 72  (4B)
    float hdrHeadroom;     // offset 76  (4B)
    int32_t toneMapMode;   // offset 80  (4B) 0=Auto, 1=AgX, 2=BT.2390, 3=ACES, 4=Linear/HDR
    int32_t hdrKind;       // offset 84  (4B) 0=None, 1=SceneLinear, 2=PQ, 3=HLG, 4=GainMap
    float sdrScale;        // offset 88  (4B)
    int32_t hdrOutputMode; // offset 92  (4B) 0=SDR, 1=scRGB HDR, 2=Solid Clear Fill
    float btMaxLumPq;      // offset 96  (4B)
    float btMaxLumNorm;    // offset 100 (4B)
    float btKs;            // offset 104 (4B)
    float btHeadroom;      // offset 108 (4B)
    float solidColor[4];   // offset 112 (16B) -> total 128B
};

static_assert(sizeof(HdrUniformBlock) == 128, "HdrUniformBlock 必须严格对齐 128 字节 std140");

inline float nitsToPqCpu(float nits) {
    constexpr float m1 = 2610.0f / 16384.0f;
    constexpr float m2 = (2523.0f / 4096.0f) * 128.0f;
    constexpr float c1 = 3424.0f / 4096.0f;
    constexpr float c2 = (2413.0f / 4096.0f) * 32.0f;
    constexpr float c3 = (2392.0f / 4096.0f) * 32.0f;
    const float y = std::clamp(nits / kPqMaxNits, 0.0f, 1.0f);
    const float ym = std::pow(y, m1);
    return std::pow((c1 + c2 * ym) / (1.0f + c3 * ym), m2);
}

/// 在 CPU 侧预计算 BT.2390 曲线参数写入 UBO，使 CPU/GPU 曲线逐像素数学一致。
inline void fillBt2390Uniforms(HdrUniformBlock& ubo) {
    const float effectiveHeadroom =
        (ubo.hdrOutputMode == 1) ? std::max(ubo.hdrHeadroom, 1.0f) : 1.0f;
    const float targetNits =
        std::clamp(kSdrRefWhiteNits * effectiveHeadroom, kSdrRefWhiteNits, kPqMaxNits);

    ubo.btHeadroom = effectiveHeadroom;

    // HDR 交换链 Auto(0) 模式：结合曝光后的有效峰值判定是否需要 BT.2390 净空滚降
    if (ubo.hdrOutputMode == 1 && ubo.toneMapMode == 0) {
        const float effectivePeak =
            ubo.maxNits * std::exp2(std::max(ubo.exposureEv, 0.0f));
        if (effectivePeak <= targetNits + 1.0f) {
            // 显示器峰值足以容纳当前内容，shader 中低亮度完全 1:1 直出，仅对超净空异常高光做软膝滚降
            ubo.btMaxLumPq = std::max(nitsToPqCpu(targetNits), 1e-5f);
            ubo.btMaxLumNorm = 1.0f;
            ubo.btKs = 1.0f;
            return;
        }
        const float srcPeak = std::clamp(effectivePeak, targetNits + 1.0f, kPqMaxNits);
        const float maxLumPq = std::max(nitsToPqCpu(srcPeak), 1e-5f);
        const float targetPq = nitsToPqCpu(targetNits);
        const float maxLumNorm = std::clamp(targetPq / maxLumPq, 0.0f, 1.0f);
        const float ks = std::clamp(1.5f * maxLumNorm - 0.5f, 0.0f, maxLumNorm);
        ubo.btMaxLumPq = maxLumPq;
        ubo.btMaxLumNorm = maxLumNorm;
        ubo.btKs = ks;
        return;
    }

    const float srcPeak = std::clamp(ubo.maxNits, targetNits + 1.0f, kPqMaxNits);
    const float maxLumPq = std::max(nitsToPqCpu(srcPeak), 1e-5f);
    const float targetPq = nitsToPqCpu(targetNits);
    const float maxLumNorm = std::clamp(targetPq / maxLumPq, 0.0f, 1.0f);
    const float ks = std::clamp(1.5f * maxLumNorm - 0.5f, 0.0f, maxLumNorm);
    ubo.btMaxLumPq = maxLumPq;
    ubo.btMaxLumNorm = maxLumNorm;
    ubo.btKs = ks;
}

}  // namespace miaopic
