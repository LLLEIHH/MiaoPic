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
    float _pad0;
    float _pad1;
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

vec3 toneMapHdrToSdr709(vec3 lin709) {
    vec3 pos = max(lin709, vec3(0.0));
    float lum = dot(pos, vec3(0.2126, 0.7152, 0.0722));
    if (lum <= 0.75) {
        return clamp(pos, 0.0, 1.0);
    }
    float t = lum - 0.75;
    float mappedLum = 0.75 + 0.25 * (t / (t + 0.25));
    vec3 scaled = pos * (mappedLum / max(lum, 1e-6));
    float maxC = max(scaled.r, max(scaled.g, scaled.b));
    if (maxC > 1.0) {
        // 柔和去饱和避免高光通道偏色
        float desat = clamp((maxC - 1.0) / max(maxC, 1e-6), 0.0, 1.0);
        scaled = mix(scaled, vec3(mappedLum), desat);
    }
    return clamp(scaled, 0.0, 1.0);
}

void main() {
    float yRaw = texture(texY, vTexCoord).r;
    vec2 uvRaw = texture(texUV, vTexCoord).rg;

    float y;
    vec2 uv;
    if (fullRange > 0.5) {
        y = yRaw;
        uv = uvRaw - vec2(128.0 / 255.0);
    } else {
        y = (yRaw - 16.0 / 255.0) * (255.0 / 219.0);
        uv = (uvRaw - vec2(128.0 / 255.0)) * (255.0 / 224.0);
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
        vec3 lin = (hdrTransfer > 1.5) ? hlgToLinearSdrRef(rgb, lumaW) : pqToLinearSdrRef(rgb);
        vec3 lin709 = convertPrimariesTo709(lin, colorPrimaries);
        rgb = linearToSrgb(toneMapHdrToSdr709(lin709));
    } else if (colorPrimaries > 0.5) {
        vec3 lin709 = convertPrimariesTo709(srgbToLinear(rgb), colorPrimaries);
        rgb = linearToSrgb(clamp(lin709, 0.0, 1.0));
    }

    if (grayscale > 0.5) {
        float lum = dot(rgb, vec3(0.2126, 0.7152, 0.0722));
        rgb = vec3(lum);
    }
    fragColor = vec4(rgb, 1.0) * qt_Opacity;
}
