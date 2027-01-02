#version 440

layout(location = 0) in vec2 vTexCoord;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float grayscale;
    float colorMatrix;    // 0 = BT.709, 1 = BT.601, 2 = BT.2020
    float fullRange;      // 0 = limited (TV), 1 = full (PC)
    float hdrTransfer;    // 0 = SDR, 1 = PQ (ST.2084), 2 = HLG (ARIB STD-B67)
    float colorPrimaries; // 0 = BT.709/sRGB, 1 = BT.2020, 2 = Display-P3
    float isP010;         // 0 = NV12 (R8+RG8), 1 = P010 (R16+RG16 MSB 10-bit)
    float exposureEv;     // 曝光补偿（EV）
    float toneMapMode;    // 0 = Auto(BT.2390), 1 = AgX, 2 = BT.2390, 3 = ACES, 4 = LinearClamp
    float maxNits;        // 源峰值亮度（nits）
    float btMaxLumPq;     // CPU 预计算 BT.2390 maxLumPq
    float btMaxLumNorm;   // CPU 预计算 BT.2390 maxLumNorm
    float btKs;           // CPU 预计算 BT.2390 ks
    float _pad0;
    float _pad1;
    float _pad2;
};

layout(binding = 1) uniform sampler2D texY;
layout(binding = 2) uniform sampler2D texUV;

vec3 srgbToLinear(vec3 c) {
    vec3 lo = c / 12.92;
    vec3 hi = pow((c + 0.055) / 1.055, vec3(2.4));
    return mix(lo, hi, step(vec3(0.04045), c));
}

vec3 linearToSrgb(vec3 c) {
    c = max(c, vec3(0.0));
    vec3 lo = c * 12.92;
    vec3 hi = 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055;
    return clamp(mix(lo, hi, step(vec3(0.0031308), c)), 0.0, 1.0);
}

vec3 pqToLinearSdrRef(vec3 e) {
    // ITU-R BT.2100 ST.2084 PQ EOTF，归一化到 203 nits SDR 参考白（1.0 = 203 nits）
    const float m1 = 0.1593017578125;
    const float m2 = 78.84375;
    const float c1 = 0.8359375;
    const float c2 = 18.8515625;
    const float c3 = 18.6875;
    vec3 p = pow(clamp(e, 0.0, 1.0), vec3(1.0 / m2));
    vec3 num = max(p - vec3(c1), vec3(0.0));
    vec3 den = max(vec3(c2) - c3 * p, vec3(1e-6));
    return pow(num / den, vec3(1.0 / m1)) * (10000.0 / 203.0);
}

vec3 hlgToLinearSdrRef(vec3 e, vec3 lumaWeights) {
    // ITU-R BT.2100 HLG Inverse OETF + Display OOTF (gamma=1.2) -> 203 nits 参考白
    const float a = 0.17883277;
    const float b = 0.28466892;
    const float c = 0.55991073;
    vec3 clamped = clamp(e, 0.0, 1.0);
    vec3 lo = (clamped * clamped) / 3.0;
    vec3 hi = (exp((clamped - vec3(c)) / a) + vec3(b)) / 12.0;
    vec3 sceneLin = mix(lo, hi, step(vec3(0.5), clamped));
    float ys = max(dot(sceneLin, lumaWeights), 1e-6);
    return sceneLin * pow(ys, 0.2) * (1000.0 / 203.0);
}

vec3 convertPrimariesTo709(vec3 lin, float primaries) {
    if (primaries > 1.5) {
        // Display-P3 -> BT.709 (D65)
        return vec3(
            1.224940 * lin.r - 0.224940 * lin.g,
            -0.042057 * lin.r + 1.042057 * lin.g,
            -0.019638 * lin.r - 0.078636 * lin.g + 1.098274 * lin.b
        );
    }
    if (primaries > 0.5) {
        // BT.2020 -> BT.709 (D65)
        return vec3(
            1.660491 * lin.r - 0.587641 * lin.g - 0.072850 * lin.b,
            -0.124550 * lin.r + 1.132900 * lin.g - 0.008349 * lin.b,
            -0.018151 * lin.r - 0.100579 * lin.g + 1.118730 * lin.b
        );
    }
    return lin;
}

const float SDR_REF_WHITE_NITS = 203.0;
const float PQ_MAX_NITS = 10000.0;
const float PQ_M1 = 0.1593017578125;
const float PQ_M2 = 78.84375;
const float PQ_C1 = 0.8359375;
const float PQ_C2 = 18.8515625;
const float PQ_C3 = 18.6875;

float nitsToPq(float nits) {
    float ym = pow(clamp(nits / PQ_MAX_NITS, 0.0, 1.0), PQ_M1);
    return pow((PQ_C1 + PQ_C2 * ym) / (1.0 + PQ_C3 * ym), PQ_M2);
}

float pqToScrgbScalar(float v) {
    float vp = pow(clamp(v, 0.0, 1.0), 1.0 / PQ_M2);
    float num = max(vp - PQ_C1, 0.0);
    float den = max(PQ_C2 - PQ_C3 * vp, 1e-7);
    return pow(num / den, 1.0 / PQ_M1) * (PQ_MAX_NITS / SDR_REF_WHITE_NITS);
}

vec3 softGamutCompress(vec3 rgb) {
    float minC = min(rgb.r, min(rgb.g, rgb.b));
    if (minC >= 0.0) return rgb;
    float lum = max(dot(rgb, vec3(0.2126, 0.7152, 0.0722)), 0.0);
    float denom = lum - minC;
    if (denom <= 1e-6) return max(rgb, vec3(0.0));
    return max(mix(vec3(lum), rgb, clamp(lum / denom, 0.0, 1.0)), vec3(0.0));
}

vec3 toneMapBt2390(vec3 lin709) {
    vec3 c = softGamutCompress(lin709);
    float lum = dot(c, vec3(0.2126, 0.7152, 0.0722));
    if (lum <= 1e-6) return vec3(0.0);
    float maxLumPq = max(btMaxLumPq, 1e-5);
    float e1Norm = clamp(nitsToPq(lum * SDR_REF_WHITE_NITS) / maxLumPq, 0.0, 1.0);
    float e2Norm = e1Norm;
    if (e1Norm > btKs && (1.0 - btKs) > 1e-5) {
        float t = clamp((e1Norm - btKs) / (1.0 - btKs), 0.0, 1.0);
        float t2 = t * t;
        float t3 = t2 * t;
        e2Norm = (2.0 * t3 - 3.0 * t2 + 1.0) * btKs
               + (t3 - 2.0 * t2 + t) * (1.0 - btKs)
               + (-2.0 * t3 + 3.0 * t2) * btMaxLumNorm;
    }
    return clamp(c * (pqToScrgbScalar(e2Norm * maxLumPq) / lum), 0.0, 1.0);
}

vec3 toneMapAgx(vec3 rgb) {
    const mat3 inset = mat3(
        0.84247905, 0.04232824, 0.04237565,
        0.07843360, 0.87846863, 0.07843360,
        0.07922375, 0.07916613, 0.87914294
    );
    const mat3 outset = mat3(
        1.19687900, -0.05289685, -0.05297164,
        -0.09802088, 1.15190310, -0.09804345,
        -0.09902975, -0.09896118, 1.15107370
    );
    const float minEv = -12.47393;
    const float maxEv = 4.026069;

    vec3 v = clamp(log2(max(inset * softGamutCompress(rgb), vec3(1e-10))), minEv, maxEv);
    vec3 x = (v - minEv) / (maxEv - minEv);
    vec3 x2 = x * x;
    vec3 x4 = x2 * x2;
    vec3 y = 15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4
           - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x - 0.00232;
    return pow(clamp(outset * clamp(y, 0.0, 1.0), 0.0, 1.0), vec3(2.2));
}

vec3 toneMapAces(vec3 rgb) {
    vec3 v = softGamutCompress(rgb) * 0.6;
    return clamp((v * (2.51 * v + 0.03)) / (v * (2.43 * v + 0.59) + 0.14), 0.0, 1.0);
}

vec3 toneMapHdrToSdr709(vec3 lin709, float mode) {
    if (mode > 3.5) return clamp(softGamutCompress(lin709), 0.0, 1.0);
    if (mode > 2.5) return toneMapAces(lin709);
    if (mode > 0.5 && mode < 1.5) return toneMapAgx(lin709);
    return toneMapBt2390(lin709);
}

void main() {
    float yRaw = texture(texY, vTexCoord).r;
    vec2 uvRaw = texture(texUV, vTexCoord).rg;

    float y;
    vec2 uv;
    if (isP010 > 0.5) {
        // 10-bit P010（MSB 左对齐至 16-bit UNORM）：Limited Y 64..940 (4096..60160), UV 64..960 中心 512 (32768)
        if (fullRange > 0.5) {
            y = yRaw * (65535.0 / 65472.0);
            uv = (uvRaw - vec2(32768.0 / 65535.0)) * (65535.0 / 65472.0);
        } else {
            y = (yRaw - 4096.0 / 65535.0) * (65535.0 / 56064.0);
            uv = (uvRaw - vec2(32768.0 / 65535.0)) * (65535.0 / 57344.0);
        }
    } else {
        if (fullRange > 0.5) {
            y = yRaw;
            uv = uvRaw - vec2(128.0 / 255.0);
        } else {
            y = (yRaw - 16.0 / 255.0) * (255.0 / 219.0);
            uv = (uvRaw - vec2(128.0 / 255.0)) * (255.0 / 224.0);
        }
    }

    vec3 rgb;
    if (colorMatrix > 1.5) {
        // BT.2020 NCL
        rgb.r = y + 1.4746 * uv.y;
        rgb.g = y - 0.164553 * uv.x - 0.571353 * uv.y;
        rgb.b = y + 1.8814 * uv.x;
    } else if (colorMatrix > 0.5) {
        // BT.601
        rgb.r = y + 1.4020 * uv.y;
        rgb.g = y - 0.344136 * uv.x - 0.714136 * uv.y;
        rgb.b = y + 1.7720 * uv.x;
    } else {
        // BT.709
        rgb.r = y + 1.5748 * uv.y;
        rgb.g = y - 0.187324 * uv.x - 0.468124 * uv.y;
        rgb.b = y + 1.8556 * uv.x;
    }

    rgb = clamp(rgb, 0.0, 1.0);

    if (hdrTransfer > 0.5) {
        vec3 lumaW = (colorPrimaries > 0.5 && colorPrimaries < 1.5)
                         ? vec3(0.2627, 0.6780, 0.0593)
                         : vec3(0.2126, 0.7152, 0.0722);
        vec3 lin = ((hdrTransfer > 1.5) ? hlgToLinearSdrRef(rgb, lumaW) : pqToLinearSdrRef(rgb))
                 * exp2(exposureEv);
        vec3 lin709 = convertPrimariesTo709(lin, colorPrimaries);
        rgb = linearToSrgb(toneMapHdrToSdr709(lin709, toneMapMode));
    } else if (colorPrimaries > 0.5 || abs(exposureEv) > 0.001) {
        vec3 lin709 = convertPrimariesTo709(srgbToLinear(rgb) * exp2(exposureEv), colorPrimaries);
        rgb = linearToSrgb(clamp(lin709, 0.0, 1.0));
    }

    if (grayscale > 0.5) {
        float lum = dot(rgb, vec3(0.2126, 0.7152, 0.0722));
        rgb = vec3(lum);
    }
    fragColor = vec4(rgb, 1.0) * qt_Opacity;
}
