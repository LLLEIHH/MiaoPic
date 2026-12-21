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
};

layout(binding = 1) uniform sampler2D backdropSource;
layout(binding = 2) uniform sampler2D maskSource;
layout(binding = 3) uniform sampler2D overlaySource;

vec4 computeGlassTint(vec2 uv, bool dark, bool blurOn, float hover) {
    // 浅色采用清冷薄雾银蓝玻璃底而非纯白，避免将遮挡区缩略图洗白；深色保持烟熏曜石玻璃质感
    vec3 cTop = dark ? vec3(0.155, 0.164, 0.200) : vec3(0.940, 0.952, 0.980);
    vec3 cMid = dark ? vec3(0.102, 0.108, 0.135) : vec3(0.922, 0.934, 0.964);
    vec3 cBot = dark ? vec3(0.066, 0.070, 0.090) : vec3(0.932, 0.940, 0.964);

    vec3 baseRgb = (uv.y <= 0.50)
        ? mix(cTop, cMid, clamp(uv.y / 0.50, 0.0, 1.0))
        : mix(cMid, cBot, clamp((uv.y - 0.50) / 0.50, 0.0, 1.0));

    // 侧翼轻微收敛塑造玻璃厚度
    float sideFactor = smoothstep(0.0, 0.16, uv.x) * smoothstep(1.0, 0.84, uv.x);
    baseRgb *= mix(dark ? 0.78 : 0.955, 1.0, sideFactor);

    // 仅在顶部边缘保留极克制的玻璃折射微光，不往缩略图遮挡区叠加白色泛白层
    float topSheen = exp(-pow(uv.y / 0.16, 2.0)) * sideFactor;
    vec3 sheenTint = dark ? vec3(0.86, 0.90, 1.0) : vec3(0.96, 0.98, 1.0);
    baseRgb = clamp(baseRgb + sheenTint * (topSheen * (dark ? 0.055 : 0.025)), 0.0, 1.0);

    // 悬停时浅色微收冷润度、深色微提层次感，彻底摒弃发白高亮
    baseRgb = clamp(baseRgb + vec3(dark ? 0.016 : -0.014) * hover, 0.0, 1.0);

    // 上半部缩略图重叠区高透（浅色 16%→34%、深色 20%→44%），底部文字区平缓过渡到清晰磨砂承托
    float a0 = dark ? (blurOn ? 0.20 : 0.40) : (blurOn ? 0.16 : 0.34);
    float a1 = dark ? (blurOn ? 0.44 : 0.62) : (blurOn ? 0.34 : 0.54);
    float a2 = dark ? (blurOn ? 0.82 : 0.88) : (blurOn ? 0.74 : 0.84);
    float tintA = (uv.y <= 0.50)
        ? mix(a0, a1, clamp(uv.y / 0.50, 0.0, 1.0))
        : mix(a1, a2, clamp((uv.y - 0.50) / 0.50, 0.0, 1.0));

    // 悬停时上半部玻璃略增通透度，使内藏缩略图更鲜活
    float upperFade = 1.0 - smoothstep(0.45, 0.92, uv.y);
    tintA = clamp(tintA + (dark ? 0.05 : 0.035) * (1.0 - sideFactor) - hover * (blurOn ? 0.045 : 0.035) * upperFade, 0.0, 1.0);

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
    float hover = clamp(hoverAmount, 0.0, 1.0);

    vec4 tint = computeGlassTint(uv, dark, blurOn, hover);
    vec4 glassPremul = vec4(tint.rgb * tint.a, tint.a);

    if (blurOn) {
        // 单 Pass 4×4 双线性优化 2D 真高斯模糊（sigma ≈ 2.2 texels @ 0.5× = ~14px 逻辑直径）
        // 直接消费单张静态背景捕获 FBO，消除双 Pass 异步链竞态与 50% 显存占用
        float tx = max(texelX, 0.0005);
        float ty = max(texelY, 0.0005);
        float minX = tx * 0.5;
        float maxX = 1.0 - minX;
        float minY = ty * 0.5;
        float maxY = 1.0 - minY;

        const float kOff[4] = float[4](-2.849819, -0.948530, 0.948530, 2.849819);
        const float kWt[4]  = float[4](0.156676, 0.343324, 0.343324, 0.156676);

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
            // 适度提升透出色彩饱和度，避免磨砂层把缩略图拉灰发白
            vec3 satBg = clamp(mix(vec3(luma), straightBg, dark ? 1.22 : 1.30), 0.0, 1.0);
            glassPremul.rgb = tint.rgb * tint.a + (satBg * bgA) * (1.0 - tint.a);
            glassPremul.a = tint.a + bgA * (1.0 - tint.a);
        }
    }

    // 极细微磨砂颗粒（消除渐变带）
    vec2 px = floor(uv * max(vec2(itemWidth, itemHeight), vec2(1.0)));
    float ign = fract(52.9829189 * fract(dot(px, vec2(0.06711056, 0.00583715))));
    float grain = (ign - 0.5) * (dark ? 0.012 : 0.008);
    glassPremul.rgb = clamp(glassPremul.rgb + vec3(grain * glassPremul.a), vec3(0.0), vec3(glassPremul.a));
    glassPremul *= mask;

    // 双通道边缘：G=克制细腻的内倒角折射边，R=1px 利落外轮廓发丝边（悬停加深轮廓清晰度而非泛白）
    vec4 ov = texture(overlaySource, uv);
    float outerRim = ov.r * mask;
    float innerRim = ov.g * mask;
    float sideSoft = smoothstep(0.0, 0.14, uv.x) * smoothstep(1.0, 0.86, uv.x);
    float topSpec = pow(max(1.0 - smoothstep(0.0, 0.36, uv.y), 0.0), 1.8) * mix(0.40, 1.0, sideSoft);
    float botBounce = smoothstep(0.82, 1.0, uv.y) * sideSoft;

    vec3 innerCol = dark ? vec3(0.90, 0.93, 1.0) : vec3(1.0);
    float innerAlpha = dark
        ? clamp(innerRim * (0.04 + topSpec * 0.34 + botBounce * 0.08), 0.0, 0.48)
        : clamp(innerRim * (0.08 + topSpec * 0.40 + botBounce * 0.08), 0.0, 0.52);

    vec3 outerCol = dark ? vec3(0.84, 0.88, 0.96) : vec3(0.07, 0.09, 0.15);
    float outerAlpha = dark
        ? clamp(outerRim * (0.16 + topSpec * 0.22 + botBounce * 0.08 + 0.18 * hover), 0.0, 0.54)
        : clamp(outerRim * (mix(0.15, 0.10, topSpec) + 0.17 * hover), 0.0, 0.36);

    vec4 res = glassPremul;
    vec4 innerPremul = vec4(innerCol * innerAlpha, innerAlpha);
    res = innerPremul + res * (1.0 - innerPremul.a);
    vec4 outerPremul = vec4(outerCol * outerAlpha, outerAlpha);
    res = outerPremul + res * (1.0 - outerPremul.a);
    fragColor = res * qt_Opacity;
}
