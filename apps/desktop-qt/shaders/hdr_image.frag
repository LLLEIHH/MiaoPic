#version 440

layout(location = 0) in vec2 vTexCoord;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float exposureEv;
    float maxNits;
    float hdrHeadroom;
    int toneMapMode;    // 0=Auto, 1=AgX, 2=BT.2390, 3=ACES, 4=Linear/HDR
    int hdrKind;        // 0=None, 1=SceneLinear, 2=PQ, 3=HLG, 4=GainMap
    float sdrScale;     // Windows scRGB: sdrWhiteLevelNits / 80.0
    int hdrOutputMode;  // 0=SDR, 1=scRGB HDR, 2=Solid Clear Fill
    float btMaxLumPq;
    float btMaxLumNorm;
    float btKs;
    float btHeadroom;
    vec4 solidColor;
    int inputColorSpace; // 0=scRGB (Linear Rec.709), 1=Linear Display P3
    int lutEnabled;      // 0=旁路, 1=启用 33^3 屏幕校准/软打样 3D LUT
    int inputMode;       // 0=RGBA16F 线性主纹理, 1=UltraHDR 双纹理, 2=视频双平面 YUV (P010/NV12)
    int basePrimaries;   // 0=Rec.709/sRGB, 1=Display P3, 2=BT.2020
    vec4 gainMapMin;     // inputMode==1: xyz=min log2 gain, w=hdrCapacityMin; inputMode==2: (colorMatrix, fullRange, isP010, hdrTransfer)
    vec4 gainMapMax;     // xyz = max log2 gain, w = hdrCapacityMax (log2)
    vec4 gainMapGamma;   // xyz = gamma
    vec4 gainMapOffsetSdr;
    vec4 gainMapOffsetHdr; // xyz = offsetHdr, w = grayscale (0.0=彩色, 1.0=黑白灰度)
};

layout(binding = 1) uniform sampler2D hdrTex;
layout(binding = 2) uniform sampler3D displayLut;
layout(binding = 3) uniform sampler2D gainmapTex;

// GLSL 列主序 Linear Display P3 / BT.2020 <-> Linear Rec.709 原色转换矩阵
const mat3 P3_TO_REC709 = mat3(
    1.2249402,  -0.04205695, -0.01963755,
   -0.2249402,   1.0420570,  -0.07863604,
    0.0,         0.0,         1.0982736
);

const mat3 REC709_TO_P3 = mat3(
    0.82246197, 0.03319420, 0.01708263,
    0.17753803, 0.96680580, 0.07239744,
    0.0,        0.0,        0.91051993
);

const mat3 BT2020_TO_REC709 = mat3(
    1.6604910,  -0.12455048, -0.01815076,
   -0.5876411,   1.1328999,  -0.10057890,
   -0.07284986, -0.00834942,  1.1187297
);

const float SDR_REF_WHITE_NITS = 203.0;
const float PQ_MAX_NITS = 10000.0;
const float PQ_M1 = 2610.0 / 16384.0;
const float PQ_M2 = (2523.0 / 4096.0) * 128.0;
const float PQ_C1 = 3424.0 / 4096.0;
const float PQ_C2 = (2413.0 / 4096.0) * 32.0;
const float PQ_C3 = (2392.0 / 4096.0) * 32.0;

float nitsToPq(float nits) {
    float ym = pow(clamp(nits / PQ_MAX_NITS, 0.0, 1.0), PQ_M1);
    return pow((PQ_C1 + PQ_C2 * ym) / (1.0 + PQ_C3 * ym), PQ_M2);
}

float pqToScrgb(float v) {
    float vp = pow(clamp(v, 0.0, 1.0), 1.0 / PQ_M2);
    float num = max(vp - PQ_C1, 0.0);
    float den = max(PQ_C2 - PQ_C3 * vp, 1e-7);
    return pow(num / den, 1.0 / PQ_M1) * (PQ_MAX_NITS / SDR_REF_WHITE_NITS);
}

vec3 hlgToScrgb(vec3 e, vec3 lumaWeights) {
    const float a = 0.17883277;
    const float b = 0.28466892;
    const float c = 0.55991073;
    vec3 clamped = clamp(e, 0.0, 1.0);
    vec3 lo = (clamped * clamped) / 3.0;
    vec3 hi = (exp((clamped - vec3(c)) / a) + vec3(b)) / 12.0;
    vec3 sceneLin = mix(lo, hi, step(vec3(0.5), clamped));
    float ys = max(dot(sceneLin, lumaWeights), 1e-6);
    return sceneLin * pow(ys, 0.2) * (1000.0 / SDR_REF_WHITE_NITS);
}

float bt2390Hermite(float e1Norm) {
    float t = clamp((e1Norm - btKs) / (1.0 - btKs), 0.0, 1.0);
    float t2 = t * t;
    float t3 = t2 * t;
    return (2.0 * t3 - 3.0 * t2 + 1.0) * btKs
         + (t3 - 2.0 * t2 + t) * (1.0 - btKs)
         + (-2.0 * t3 + 3.0 * t2) * btMaxLumNorm;
}

vec3 softGamutCompress(vec3 rgb) {
    float minC = min(rgb.r, min(rgb.g, rgb.b));
    if (minC >= 0.0) return rgb;
    float lum = max(dot(rgb, vec3(0.2126, 0.7152, 0.0722)), 0.0);
    float denom = lum - minC;
    if (denom <= 1e-6) return max(rgb, vec3(0.0));
    return max(mix(vec3(lum), rgb, clamp(lum / denom, 0.0, 1.0)), vec3(0.0));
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

vec3 toneMapBt2390(vec3 rgb) {
    vec3 c = softGamutCompress(rgb);
    float lum = dot(c, vec3(0.2126, 0.7152, 0.0722));
    if (lum <= 1e-6) return vec3(0.0);
    float maxLumPq = max(btMaxLumPq, 1e-5);
    float e1Norm = clamp(nitsToPq(lum * SDR_REF_WHITE_NITS) / maxLumPq, 0.0, 1.0);
    float e2Norm = (e1Norm > btKs && (1.0 - btKs) > 1e-5) ? bt2390Hermite(e1Norm) : e1Norm;
    return clamp(c * (pqToScrgb(e2Norm * maxLumPq) / lum), 0.0, max(btHeadroom, 1.0));
}

vec3 toneMapHdrAutoRollOff(vec3 rgb) {
    float lum = dot(rgb, vec3(0.2126, 0.7152, 0.0722));
    if (lum <= 1e-6) return rgb;
    float headroom = max(btHeadroom, 1.0);
    if (btMaxLumNorm < 0.999) {
        float maxLumPq = max(btMaxLumPq, 1e-5);
        float e1Norm = clamp(nitsToPq(lum * SDR_REF_WHITE_NITS) / maxLumPq, 0.0, 1.0);
        if (e1Norm <= btKs) return rgb;
        float e2Norm = ((1.0 - btKs) > 1e-5) ? bt2390Hermite(e1Norm) : btMaxLumNorm;
        return rgb * (pqToScrgb(e2Norm * maxLumPq) / lum);
    }
    float knee = 0.9 * headroom;
    if (lum <= knee) return rgb;
    float span = max(headroom - knee, 1e-4);
    return rgb * ((knee + span * tanh((lum - knee) / span)) / lum);
}

vec3 toneMapAces(vec3 rgb) {
    vec3 v = softGamutCompress(rgb) * 0.6;
    return clamp((v * (2.51 * v + 0.03)) / (v * (2.43 * v + 0.59) + 0.14), 0.0, 1.0);
}

vec3 applyExplicitToneMap(int mode, vec3 rgb, vec3 fallback) {
    if (mode == 1) return toneMapAgx(rgb);
    if (mode == 2) return toneMapBt2390(rgb);
    if (mode == 3) return toneMapAces(rgb);
    return fallback;
}

vec3 srgbToLinear(vec3 c) {
    vec3 cl = clamp(c, 0.0, 1.0);
    return mix(pow((cl + 0.055) / 1.055, vec3(2.4)), cl / 12.92,
               lessThanEqual(cl, vec3(0.04045)));
}

vec3 linearToSrgb(vec3 c) {
    vec3 cl = clamp(c, 0.0, 1.0);
    return mix(1.055 * pow(cl, vec3(1.0 / 2.4)) - 0.055, cl * 12.92,
               lessThanEqual(cl, vec3(0.0031308)));
}

vec3 sampleDisplayLut(vec3 linearP3) {
    vec3 shaped = linearToSrgb(clamp(linearP3, 0.0, 1.0));
    vec3 coord = (shaped * 32.0 + 0.5) / 33.0;
    return texture(displayLut, coord).rgb;
}

vec3 applyGrayscale(vec3 c) {
    float gs = clamp(gainMapOffsetHdr.w, 0.0, 1.0);
    if (gs <= 0.001) return c;
    float lum = max(dot(c, vec3(0.2126, 0.7152, 0.0722)), 0.0);
    return mix(c, vec3(lum), gs);
}

void main() {
    if (hdrOutputMode == 2) {
        fragColor = solidColor;
        return;
    }

    vec4 texel = texture(hdrTex, vTexCoord);
    float alpha = clamp(texel.a, 0.0, 1.0) * qt_Opacity;
    vec3 rawRgb;
    vec3 rgb709;
    bool preserveP3Direct = (inputColorSpace == 1);

    if (inputMode == 1) {
        // UltraHDR ISO 21496-1 双纹理单趟合成：SDR 屏 headroom<=1.0 时 weight=0，100% 原样直出 SDR Base
        vec3 baseLin = srgbToLinear(texel.rgb);
        float effHeadroom = (hdrOutputMode == 1) ? max(hdrHeadroom, 1.0) : 1.0;
        float capMin = gainMapMin.w;
        float capMax = max(gainMapMax.w, capMin + 1e-4);
        float weight = (effHeadroom <= 1.0001)
            ? 0.0
            : clamp((log2(effHeadroom) - capMin) / (capMax - capMin), 0.0, 1.0);

        vec3 composed = baseLin;
        if (weight > 1e-5) {
            vec3 gSample = clamp(texture(gainmapTex, vTexCoord).rgb, 0.0, 1.0);
            vec3 invGamma = 1.0 / max(gainMapGamma.xyz, vec3(1e-4));
            vec3 logBoost = mix(gainMapMin.xyz, gainMapMax.xyz, pow(gSample, invGamma)) * weight;
            composed = max((baseLin + gainMapOffsetSdr.xyz) * exp2(logBoost) - gainMapOffsetHdr.xyz, vec3(0.0));
        }
        rawRgb = composed * exp2(exposureEv);
        if (basePrimaries == 1) {
            rgb709 = P3_TO_REC709 * rawRgb;
            preserveP3Direct = true;
        } else if (basePrimaries == 2) {
            rgb709 = BT2020_TO_REC709 * rawRgb;
            preserveP3Direct = false;
        } else {
            rgb709 = rawRgb;
            preserveP3Direct = false;
        }
    } else if (inputMode == 2) {
        // 视频双平面 YUV（binding 1 = texY R16/R8，binding 3 = texUV RG16/RG8）直通线性 scRGB HDR 管线
        alpha = qt_Opacity;
        float yRaw = texel.r;
        vec2 uvRaw = texture(gainmapTex, vTexCoord).rg;
        float colorMatrix = gainMapMin.x;
        float fullRange = gainMapMin.y;
        float isP010 = gainMapMin.z;
        float hdrTransfer = gainMapMin.w;

        float y;
        vec2 uv;
        if (isP010 > 0.5) {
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
            rgb.r = y + 1.4746 * uv.y;
            rgb.g = y - 0.164553 * uv.x - 0.571353 * uv.y;
            rgb.b = y + 1.8814 * uv.x;
        } else if (colorMatrix > 0.5) {
            rgb.r = y + 1.4020 * uv.y;
            rgb.g = y - 0.344136 * uv.x - 0.714136 * uv.y;
            rgb.b = y + 1.7720 * uv.x;
        } else {
            rgb.r = y + 1.5748 * uv.y;
            rgb.g = y - 0.187324 * uv.x - 0.468124 * uv.y;
            rgb.b = y + 1.8556 * uv.x;
        }
        rgb = clamp(rgb, 0.0, 1.0);

        vec3 lin;
        if (hdrTransfer > 1.5) {
            vec3 lumaW = (basePrimaries == 2) ? vec3(0.2627, 0.6780, 0.0593)
                                              : vec3(0.2126, 0.7152, 0.0722);
            lin = hlgToScrgb(rgb, lumaW);
        } else if (hdrTransfer > 0.5) {
            lin = vec3(pqToScrgb(rgb.r), pqToScrgb(rgb.g), pqToScrgb(rgb.b));
        } else {
            lin = srgbToLinear(rgb);
        }

        rawRgb = lin * exp2(exposureEv);
        if (basePrimaries == 1) {
            rgb709 = P3_TO_REC709 * rawRgb;
            preserveP3Direct = true;
        } else if (basePrimaries == 2) {
            rgb709 = BT2020_TO_REC709 * rawRgb;
            preserveP3Direct = false;
        } else {
            rgb709 = rawRgb;
            preserveP3Direct = false;
        }
    } else {
        rawRgb = texel.rgb * exp2(exposureEv);
        rgb709 = (inputColorSpace == 1) ? (P3_TO_REC709 * rawRgb) : rawRgb;
    }

    if (hdrOutputMode == 1) {
        vec3 mapped709 = (toneMapMode == 0) ? toneMapHdrAutoRollOff(rgb709)
                                            : applyExplicitToneMap(toneMapMode, rgb709, rgb709);
        vec3 outLin = (lutEnabled == 1)
            ? sampleDisplayLut((preserveP3Direct && toneMapMode == 0 && (hdrKind == 0 || inputMode == 1))
                                   ? rawRgb
                                   : (REC709_TO_P3 * mapped709))
            : mapped709;
        outLin = applyGrayscale(outLin);
        fragColor = vec4(outLin * max(sdrScale, 1.0) * alpha, alpha);
        return;
    }

    int mode = toneMapMode;
    if (mode == 0) {
        if (inputMode == 1) {
            // Gain Map 在 SDR 屏 weight=0 已是原装 SDR Base，避免二次 BT.2390 压暗
            mode = 4;
        } else {
            mode = (hdrKind == 1) ? 1 : ((hdrKind >= 2 && hdrKind <= 4) ? 2 : 4);
        }
    }
    if (lutEnabled == 1) {
        vec3 p3Lin = (mode >= 1 && mode <= 3)
            ? (REC709_TO_P3 * applyExplicitToneMap(mode, rgb709, rgb709))
            : (preserveP3Direct ? rawRgb : (REC709_TO_P3 * rgb709));
        vec3 outRgb = applyGrayscale(sampleDisplayLut(p3Lin));
        fragColor = vec4(outRgb * alpha, alpha);
        return;
    }
    vec3 mapped = applyGrayscale(
        applyExplicitToneMap(mode, rgb709, clamp(softGamutCompress(rgb709), 0.0, 1.0)));
    fragColor = vec4(linearToSrgb(mapped) * alpha, alpha);
}
