#version 440

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float itemWidth;
    float itemHeight;
    float imgWidth;
    float imgHeight;
    float radius;
    float padPx;
    float darkMode;
};

layout(binding = 1) uniform sampler2D source;

float roundedBoxSdf(vec2 p, vec2 halfSize, float r) {
    vec2 q = abs(p) - halfSize + r;
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

void main() {
    vec2 size = max(vec2(itemWidth, itemHeight), vec2(4.0));
    vec2 cardSize = max(size - vec2(padPx * 2.0), vec2(2.0));
    vec2 halfCard = cardSize * 0.5;
    float rad = clamp(radius, 1.0, min(halfCard.x, halfCard.y));

    vec2 p = (qt_TexCoord0 - 0.5) * size;
    float dist = roundedBoxSdf(p, halfCard, rad);

    // 卡片本体分析式平滑抗锯齿遮罩（外侧留 padPx 透明安全边，任意倾角旋转零锯齿）
    float fillMask = 1.0 - smoothstep(-0.65, 0.65, dist);

    // 柔和分析式外投影（落在 padPx 透明边距内）
    float shadowDist = roundedBoxSdf(p - vec2(0.0, 1.2), halfCard, rad);
    float shadowAlpha = (1.0 - smoothstep(-0.5, max(padPx, 1.5), shadowDist)) * (darkMode > 0.5 ? 0.36 : 0.14);
    vec4 shadowCol = vec4(0.03, 0.04, 0.06, 1.0) * shadowAlpha;

    // PreserveAspectCrop 映射原生 Image 纹理，彻底免除中间离屏 FBO，防止 D3D11 嵌套 FBO 丢帧变黑
    vec2 innerUv = clamp((p + halfCard) / cardSize, vec2(0.0), vec2(1.0));
    vec2 sampleUv = innerUv;
    if (imgWidth > 0.5 && imgHeight > 0.5) {
        float containerAspect = cardSize.x / cardSize.y;
        float imgAspect = imgWidth / imgHeight;
        if (imgAspect > containerAspect) {
            sampleUv.x = (sampleUv.x - 0.5) * (containerAspect / imgAspect) + 0.5;
        } else {
            sampleUv.y = (sampleUv.y - 0.5) * (imgAspect / containerAspect) + 0.5;
        }
        sampleUv = clamp(sampleUv, vec2(0.0), vec2(1.0));
    }

    vec4 tex = texture(source, sampleUv);
    // 透明 PNG/WebP 或任意低 Alpha 像素安全合入纸页底色（杜绝黑底）
    vec3 paperRgb = (darkMode > 0.5)
        ? mix(vec3(0.18, 0.18, 0.20), vec3(0.11, 0.11, 0.13), innerUv.y)
        : mix(vec3(1.0, 1.0, 1.0), vec3(0.95, 0.95, 0.94), innerUv.y);
    vec3 compositedRgb = tex.rgb + paperRgb * (1.0 - clamp(tex.a, 0.0, 1.0));

    // 极轻顶部暗角增强层次感（严格遵守 GLSL smoothstep edge0 < edge1 规范）
    float topShade = (1.0 - smoothstep(0.0, 0.32, innerUv.y)) * (darkMode > 0.5 ? 0.20 : 0.12);
    vec3 rgb = compositedRgb * (1.0 - topShade);

    // 分析式柔和内高光边（顶缘亮、两侧渐变柔和过渡）
    float innerRing = smoothstep(-2.4, -0.8, dist) * (1.0 - smoothstep(-0.8, 0.35, dist));
    float topWeight = 1.0 - smoothstep(0.0, 0.58, innerUv.y);
    float rimAlpha = innerRing * mix(darkMode > 0.5 ? 0.10 : 0.14, darkMode > 0.5 ? 0.32 : 0.56, topWeight);

    // 极细柔和外轮廓
    float outerRing = smoothstep(-0.9, 0.0, dist) * (1.0 - smoothstep(0.0, 0.9, dist));
    vec3 outerTint = (darkMode > 0.5) ? vec3(1.0) : vec3(0.08, 0.09, 0.12);
    float outerAlpha = outerRing * 0.10;

    vec3 finalRgb = mix(rgb, vec3(1.0), rimAlpha);
    finalRgb = mix(finalRgb, outerTint, outerAlpha);

    // 预乘输出合成：卡片本体覆盖在柔和外投影之上
    vec4 cardPremul = vec4(finalRgb, 1.0) * fillMask;
    vec4 outCol = cardPremul + shadowCol * (1.0 - fillMask);
    fragColor = outCol * qt_Opacity;
}
