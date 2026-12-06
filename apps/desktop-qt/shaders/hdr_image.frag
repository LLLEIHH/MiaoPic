#version 440

layout(location = 0) in vec2 vTexCoord;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float exposureEv;
    float maxNits;
    float hdrHeadroom;
    int toneMapMode;   // 0=Auto, 1=AgX, 2=BT.2390, 3=ACES, 4=Linear/HDR
    int hdrKind;       // 0=None, 1=SceneLinear, 2=PQ, 3=HLG, 4=GainMap
    float sdrScale;    // Windows scRGB: sdrWhiteLevelNits / 80.0 (1.0 = 80 nits)
    int hdrOutputMode; // 0=SDR 交换链(色调映射+sRGB OETF), 1=scRGB HDR 交换链直出
};

layout(binding = 1) uniform sampler2D hdrTex;

const float SDR_REF_WHITE_NITS = 203.0;
const float PQ_MAX_NITS = 10000.0;

float nitsToPq(float nits) {
    const float m1 = 2610.0 / 16384.0;
    const float m2 = (2523.0 / 4096.0) * 128.0;
    const float c1 = 3424.0 / 4096.0;
    const float c2 = (2413.0 / 4096.0) * 32.0;
    const float c3 = (2392.0 / 4096.0) * 32.0;
    float y = clamp(nits / PQ_MAX_NITS, 0.0, 1.0);
    float ym = pow(y, m1);
    return pow((c1 + c2 * ym) / (1.0 + c3 * ym), m2);
}

float pqToScrgb(float v) {
    const float m1 = 2610.0 / 16384.0;
    const float m2 = (2523.0 / 4096.0) * 128.0;
    const float c1 = 3424.0 / 4096.0;
    const float c2 = (2413.0 / 4096.0) * 32.0;
    const float c3 = (2392.0 / 4096.0) * 32.0;
    float vp = pow(clamp(v, 0.0, 1.0), 1.0 / m2);
    float num = max(vp - c1, 0.0);
    float den = max(c2 - c3 * vp, 1e-7);
    return pow(num / den, 1.0 / m1) * (PQ_MAX_NITS / SDR_REF_WHITE_NITS);
}

// 软色域压缩：将 BT.2020 / Display P3 转到 Rec.709 产生的负值分量沿亮度平滑拉回 sRGB 色域，避免高饱和红/绿断层
vec3 softGamutCompress(vec3 rgb) {
    float minC = min(rgb.r, min(rgb.g, rgb.b));
    if (minC >= 0.0) {
        return rgb;
    }
    float lum = max(dot(rgb, vec3(0.2126, 0.7152, 0.0722)), 0.0);
    float denom = lum - minC;
    if (denom <= 1e-6) {
        return max(rgb, vec3(0.0));
    }
    float t = clamp(lum / denom, 0.0, 1.0);
    return max(mix(vec3(lum), rgb, t), vec3(0.0));
}

vec3 toneMapAgx(vec3 rgb) {
    const mat3 inset = mat3(
        0.84247905, 0.04232824, 0.04237565,
        0.07843360, 0.87846863, 0.07843360,
        0.07922375, 0.07916613, 0.87914294
    );
    const mat3 outset = mat3(
        1.19687900, -0.09802088, -0.09902975,
        -0.05289685, 1.15190310, -0.09896118,
        -0.05297164, -0.09804345, 1.15107370
    );
    const float minEv = -12.47393;
    const float maxEv = 4.026069;

    vec3 v = inset * softGamutCompress(rgb);
    v = clamp(log2(max(v, vec3(1e-10))), minEv, maxEv);
    vec3 x = (v - minEv) / (maxEv - minEv);
    vec3 x2 = x * x;
    vec3 x4 = x2 * x2;
    vec3 y = 15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4
           - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x - 0.00232;
    vec3 outCol = clamp(outset * clamp(y, 0.0, 1.0), 0.0, 1.0);
    return pow(outCol, vec3(2.2));
}

vec3 toneMapBt2390(vec3 rgb, float peakNits, float headroom) {
    vec3 c = softGamutCompress(rgb);
    float lum = dot(c, vec3(0.2126, 0.7152, 0.0722));
    if (lum <= 1e-6) {
        return vec3(0.0);
    }
    float targetNits = clamp(SDR_REF_WHITE_NITS * max(headroom, 1.0), SDR_REF_WHITE_NITS, PQ_MAX_NITS);
    float srcPeak = clamp(peakNits, targetNits + 1.0, PQ_MAX_NITS);
    float maxLumPq = max(nitsToPq(srcPeak), 1e-5);
    float targetPq = nitsToPq(targetNits);
    // ITU-R BT.2390 EETF：以源峰值 maxLumPq 归一化至 [0, 1] 后再计算膝点与 Hermite 样条
    float maxLumNorm = clamp(targetPq / maxLumPq, 0.0, 1.0);
    float ks = clamp(1.5 * maxLumNorm - 0.5, 0.0, maxLumNorm);
    float e1Norm = clamp(nitsToPq(lum * SDR_REF_WHITE_NITS) / maxLumPq, 0.0, 1.0);

    float e2Norm = e1Norm;
    if (e1Norm > ks && (1.0 - ks) > 1e-5) {
        float t = clamp((e1Norm - ks) / (1.0 - ks), 0.0, 1.0);
        float t2 = t * t;
        float t3 = t2 * t;
        e2Norm = (2.0 * t3 - 3.0 * t2 + 1.0) * ks
               + (t3 - 2.0 * t2 + t) * (1.0 - ks)
               + (-2.0 * t3 + 3.0 * t2) * maxLumNorm;
    }
    float mappedLum = pqToScrgb(e2Norm * maxLumPq);
    float scale = mappedLum / lum;
    return clamp(c * scale, 0.0, max(headroom, 1.0));
}

vec3 toneMapAces(vec3 rgb) {
    vec3 v = softGamutCompress(rgb) * 0.6;
    return clamp((v * (2.51 * v + 0.03)) / (v * (2.43 * v + 0.59) + 0.14), 0.0, 1.0);
}

vec3 linearToSrgb(vec3 c) {
    vec3 cl = clamp(c, 0.0, 1.0);
    vec3 lo = cl * 12.92;
    vec3 hi = 1.055 * pow(cl, vec3(1.0 / 2.4)) - 0.055;
    return mix(hi, lo, lessThanEqual(cl, vec3(0.0031308)));
}

void main() {
    vec4 texel = texture(hdrTex, vTexCoord);
    vec3 rgb = texel.rgb * exp2(exposureEv);
    float alpha = clamp(texel.a, 0.0, 1.0) * qt_Opacity;

    // 分支 1：Windows 线性 scRGB HDR 交换链直出（保留 >1.0 高光与广色域负值，不做 sRGB OETF）
    if (hdrOutputMode == 1) {
        float whiteScale = max(sdrScale, 1.0);
        // 若用户在 HDR 屏上手动选了 AgX / BT.2390 / ACES，仍允许在 HDR 净空内查看该算子效果；
        // 默认 Auto(0) 或 线性直出(4) 直接把完整 scRGB 高光送交 DWM 合成器真 HDR 显示。
        vec3 outScrgb;
        if (toneMapMode == 1) {
            outScrgb = toneMapAgx(rgb) * whiteScale;
        } else if (toneMapMode == 2) {
            outScrgb = toneMapBt2390(rgb, maxNits, max(hdrHeadroom, 1.0)) * whiteScale;
        } else if (toneMapMode == 3) {
            outScrgb = toneMapAces(rgb) * whiteScale;
        } else {
            outScrgb = rgb * whiteScale;
        }
        fragColor = vec4(outScrgb * alpha, alpha);
        return;
    }

    // 分支 2：SDR 显示器或“模拟 SDR 预览”模式（实时色调映射 + sRGB Gamma）
    int mode = toneMapMode;
    if (mode == 0) {
        if (hdrKind == 1) {
            mode = 1; // SceneLinear -> AgX
        } else if (hdrKind == 2 || hdrKind == 3 || hdrKind == 4) {
            mode = 2; // PQ / HLG / GainMap -> BT.2390
        } else {
            mode = 4; // SDR linear passthrough
        }
    }

    vec3 mapped;
    if (mode == 1) {
        mapped = toneMapAgx(rgb);
    } else if (mode == 2) {
        mapped = toneMapBt2390(rgb, maxNits, 1.0);
    } else if (mode == 3) {
        mapped = toneMapAces(rgb);
    } else {
        mapped = clamp(softGamutCompress(rgb), 0.0, 1.0);
    }

    vec3 outSrgb = linearToSrgb(mapped);
    fragColor = vec4(outSrgb * alpha, alpha);
}
