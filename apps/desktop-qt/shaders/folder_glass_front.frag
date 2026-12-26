#version 440

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float blurEnabled;
    float darkMode;
    float hoverAmount;
    float texelX;
    float texelY;
    float itemWidth;
    float itemHeight;
    float hasFolderTint;
    vec4 folderTintColor;
};

layout(binding = 1) uniform sampler2D backdropSource;
layout(binding = 2) uniform sampler2D maskSource;
layout(binding = 3) uniform sampler2D overlaySource;

vec4 computeGlassTint(vec2 uv, bool dark, bool blurOn, float hover, bool tinted, vec3 tintCol) {
    // 纯净零偏色 Atelier 建筑级缎面磨砂玻璃（摒弃廉价冷蓝泛白感）
    vec3 cTop = dark ? vec3(0.165, 0.167, 0.182) : vec3(0.990, 0.990, 0.994);
    vec3 cMid = dark ? vec3(0.126, 0.128, 0.142) : vec3(0.968, 0.969, 0.975);
    vec3 cBot = dark ? vec3(0.098, 0.100, 0.112) : vec3(0.946, 0.948, 0.956);

    vec3 baseRgb = (uv.y <= 0.45)
        ? mix(cTop, cMid, clamp(uv.y / 0.45, 0.0, 1.0))
        : mix(cMid, cBot, clamp((uv.y - 0.45) / 0.55, 0.0, 1.0));

    // 若用户设置了文件夹自定义颜色，仅在前袋上沿融入克制通透的大气色晕，底部保持中性以保障文字对比度
    if (tinted) {
        float upperZone = 1.0 - smoothstep(0.0, 0.72, uv.y);
        float mixAmt = dark ? mix(0.07, 0.18, upperZone) : mix(0.04, 0.12, upperZone);
        baseRgb = mix(baseRgb, tintCol, mixAmt);
    }

    // 顶部极轻柔天光玻璃漫反射
    float sideFactor = smoothstep(0.0, 0.14, uv.x) * smoothstep(1.0, 0.86, uv.x);
    float topSheen = exp(-pow(uv.y / 0.18, 2.0)) * sideFactor;
    baseRgb = clamp(baseRgb + vec3(dark ? 0.045 : 0.018) * topSheen, 0.0, 1.0);

    // 悬停时柔和提亮玻璃光泽
    baseRgb = clamp(baseRgb + vec3(dark ? 0.018 : 0.008) * hover, 0.0, 1.0);

    // 上部 42% 高透光学磨砂折射出画片色彩光晕，下部 58% 平滑沉淀为纯净缎面，确保明暗双主题字迹锐利不发浑
    float a0 = dark ? (blurOn ? 0.28 : 0.52) : (blurOn ? 0.22 : 0.54);
    float a1 = dark ? (blurOn ? 0.70 : 0.82) : (blurOn ? 0.68 : 0.82);
    float a2 = dark ? (blurOn ? 0.93 : 0.96) : (blurOn ? 0.92 : 0.96);

    float tintA = (uv.y <= 0.44)
        ? mix(a0, a1, smoothstep(0.0, 0.44, uv.y))
        : mix(a1, a2, smoothstep(0.44, 0.96, uv.y));

    // 悬停时上沿透光率微增，画片微光更鲜活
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
        // 单 Pass 4×4 双线性优化 2D 亚克力真高斯模糊（宽柔核 sigma ≈ 3.8 texels @ 0.5× FBO ≈ 8-10px 屏幕柔焦）
        float tx = max(texelX, 0.0005);
        float ty = max(texelY, 0.0005);
        float minX = tx * 0.5;
        float maxX = 1.0 - minX;
        float minY = ty * 0.5;
        float maxY = 1.0 - minY;

        const float kOff[4] = float[4](-4.20, -1.40, 1.40, 4.20);
        const float kWt[4]  = float[4](0.171, 0.329, 0.329, 0.171);

        vec4 blurred = vec4(0.0);
        for (int iy = 0; iy < 4; ++iy) {
            float sy = clamp(uv.y + kOff[iy] * ty, minY, maxY);
            float wy = kWt[iy];
            for (int ix = 0; ix < 4; ++ix) {
                float sx = clamp(uv.x + kOff[ix] * tx, minX, maxX);
                blurred += texture(backdropSource, vec2(sx, sy)) * (wy * kWt[ix]);
            }
        }

        float bgA = clamp(blurred.a, 0.0, 1.0);
        if (bgA > 0.001) {
            vec3 straightBg = clamp(blurred.rgb / bgA, 0.0, 1.0);
            float luma = dot(straightBg, vec3(0.2126, 0.7152, 0.0722));
            float tintLuma = dot(tint.rgb, vec3(0.2126, 0.7152, 0.0722));
            // 统一亚克力亮度平衡 + 克制色彩保鲜，消除高对比画片穿透引起的脏斑
            float balancedLuma = mix(luma, tintLuma, dark ? 0.42 : 0.48);
            vec3 bgChroma = straightBg - vec3(luma);
            vec3 satBg = clamp(vec3(balancedLuma) + bgChroma * (dark ? 0.86 : 0.78), 0.0, 1.0);
            glassPremul.rgb = tint.rgb * tint.a + (satBg * bgA) * (1.0 - tint.a);
            glassPremul.a = tint.a + bgA * (1.0 - tint.a);
        }
    }

    // 亚克力微米级哑光颗粒（TPDF 三角分布噪声，消除 8-bit 渐变色带并统一触觉质感）
    vec2 px = floor(uv * max(vec2(itemWidth, itemHeight), vec2(1.0)));
    float n1 = fract(52.9829189 * fract(dot(px, vec2(0.06711056, 0.00583715))));
    float n2 = fract(52.9829189 * fract(dot(px + vec2(17.0, 31.0), vec2(0.06711056, 0.00583715))));
    float grain = (n1 - n2) * (dark ? 0.014 : 0.010);
    glassPremul.rgb = clamp(glassPremul.rgb + vec3(grain * glassPremul.a), vec3(0.0), vec3(glassPremul.a));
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
