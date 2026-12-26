#version 440

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float blurEnabled;
    float darkMode;
    float hoverAmount;
    float luminosityOpacity;
    float vibrancy;
    float hasFolderTint;
    vec4 uvRect;
    vec4 folderTintColor;
};

layout(binding = 1) uniform sampler2D backdropSource;
layout(binding = 2) uniform sampler2D maskSource;
layout(binding = 3) uniform sampler2D overlaySource;

vec4 computeGlassTint(vec2 uv, bool dark, bool blurOn, float hover, bool tinted, vec3 tintCol) {
    // 统一 Fluent 亚克力中性缎面色调（上沿通透折射画片色彩光晕，下部沉淀高对比雾面保障标题可读）
    vec3 cTop = dark ? vec3(0.162, 0.164, 0.180) : vec3(0.988, 0.989, 0.994);
    vec3 cMid = dark ? vec3(0.124, 0.126, 0.140) : vec3(0.966, 0.968, 0.975);
    vec3 cBot = dark ? vec3(0.096, 0.098, 0.110) : vec3(0.946, 0.948, 0.956);

    vec3 baseRgb = (uv.y <= 0.45)
        ? mix(cTop, cMid, clamp(uv.y / 0.45, 0.0, 1.0))
        : mix(cMid, cBot, clamp((uv.y - 0.45) / 0.55, 0.0, 1.0));

    // 自定义文件夹颜色：在前袋上沿融入通透色晕，底部保持中性以保障文字清晰
    if (tinted) {
        float upperZone = 1.0 - smoothstep(0.0, 0.72, uv.y);
        float mixAmt = dark ? mix(0.07, 0.18, upperZone) : mix(0.04, 0.12, upperZone);
        baseRgb = mix(baseRgb, tintCol, mixAmt);
    }

    // 顶部极轻柔天光玻璃漫反射
    float sideFactor = smoothstep(0.0, 0.14, uv.x) * smoothstep(1.0, 0.86, uv.x);
    float topSheen = exp(-pow(uv.y / 0.18, 2.0)) * sideFactor;
    baseRgb = clamp(baseRgb + vec3(dark ? 0.042 : 0.016) * topSheen, 0.0, 1.0);

    // 悬停时柔和提亮玻璃光泽
    baseRgb = clamp(baseRgb + vec3(dark ? 0.018 : 0.008) * hover, 0.0, 1.0);

    float a0 = dark ? (blurOn ? 0.34 : 0.54) : (blurOn ? 0.30 : 0.56);
    float a1 = dark ? (blurOn ? 0.72 : 0.84) : (blurOn ? 0.70 : 0.84);
    float a2 = dark ? (blurOn ? 0.92 : 0.96) : (blurOn ? 0.91 : 0.96);

    float tintA = (uv.y <= 0.44)
        ? mix(a0, a1, smoothstep(0.0, 0.44, uv.y))
        : mix(a1, a2, smoothstep(0.44, 0.96, uv.y));

    float upperFade = 1.0 - smoothstep(0.28, 0.68, uv.y);
    tintA = clamp(tintA - hover * (blurOn ? 0.06 : 0.04) * upperFade, 0.0, 1.0);

    return vec4(baseRgb, tintA);
}

void main() {
    vec2 uv = qt_TexCoord0;
    float mask = texture(maskSource, uv).a;

    if (mask < 0.002) {
        fragColor = vec4(0.0);
        return;
    }

    bool dark = darkMode > 0.5;
    bool blurOn = blurEnabled > 0.5;
    bool tinted = hasFolderTint > 0.5;
    float hover = clamp(hoverAmount, 0.0, 1.0);

    vec4 tint = computeGlassTint(uv, dark, blurOn, hover, tinted, folderTintColor.rgb);
    vec4 glassPremul = vec4(tint.rgb * tint.a, tint.a);

    if (blurOn) {
        // 单次采样下游 MultiEffect 8px 连续高斯柔焦结果（零 4×4 稀疏采样格子伪影，零噪点）
        vec2 sampleUv = clamp(uvRect.xy + uv * uvRect.zw, vec2(0.001), vec2(0.999));
        vec4 blurred = texture(backdropSource, sampleUv);
        float bgA = clamp(blurred.a, 0.0, 1.0);
        if (bgA > 0.002) {
            vec3 straightBg = clamp(blurred.rgb / bgA, 0.0, 1.0);
            float luma = dot(straightBg, vec3(0.2126, 0.7152, 0.0722));
            float tintLuma = dot(tint.rgb, vec3(0.2126, 0.7152, 0.0722));
            // Fluent Acrylic Luminosity Blend：均衡画片明暗反差，保留柔和色彩光晕
            float lumMix = clamp(luminosityOpacity, 0.0, 0.90);
            float balancedLuma = mix(luma, tintLuma, lumMix);
            vec3 bgChroma = straightBg - vec3(luma);
            float chromaGain = (dark ? 0.78 : 0.72) * clamp(vibrancy, 0.5, 1.4);
            vec3 satBg = clamp(vec3(balancedLuma) + bgChroma * chromaGain, 0.0, 1.0);

            // 边缘穿透屏蔽：防止画片与背板柔焦外沿透出未模糊锐利原图边
            float shieldA = smoothstep(0.004, 0.14, bgA);
            vec3 blendedBg = mix(tint.rgb, satBg, bgA);
            glassPremul.rgb = tint.rgb * tint.a + (blendedBg * shieldA) * (1.0 - tint.a);
            glassPremul.a = tint.a + shieldA * (1.0 - tint.a);
        }
    }

    glassPremul *= mask;

    // 三通道精密光学边缘：G=顶沿 1px 切面折射高光，B=底沿柔反光，R=全周 1px 建筑级发丝边
    vec4 ov = texture(overlaySource, uv);
    float outerRim = ov.r * mask;
    float topLip = ov.g * mask;
    float botLip = ov.b * mask;

    vec3 topCol = tinted
        ? mix(vec3(1.0), folderTintColor.rgb, dark ? 0.30 : 0.16)
        : vec3(1.0);
    float topAlpha = dark
        ? clamp(topLip * (0.22 + 0.16 * hover), 0.0, 0.44)
        : clamp(topLip * (0.78 + 0.16 * hover), 0.0, 0.94);

    vec3 botCol = vec3(1.0);
    float botAlpha = dark
        ? clamp(botLip * 0.06, 0.0, 0.10)
        : clamp(botLip * 0.32, 0.0, 0.38);

    vec3 outerCol = dark ? vec3(1.0) : vec3(0.07, 0.07, 0.10);
    if (tinted && hover > 0.01) {
        outerCol = mix(outerCol, folderTintColor.rgb, 0.35 * hover);
    }
    float outerAlpha = dark
        ? clamp(outerRim * (0.11 + 0.14 * hover), 0.0, 0.34)
        : clamp(outerRim * (0.13 + 0.11 * hover), 0.0, 0.30);

    vec4 res = glassPremul;
    vec4 botPremul = vec4(botCol * botAlpha, botAlpha);
    res = botPremul + res * (1.0 - botPremul.a);
    vec4 topPremul = vec4(topCol * topAlpha, topAlpha);
    res = topPremul + res * (1.0 - topPremul.a);
    vec4 outerPremul = vec4(outerCol * outerAlpha, outerAlpha);
    res = outerPremul + res * (1.0 - outerPremul.a);

    fragColor = res * qt_Opacity;
}
