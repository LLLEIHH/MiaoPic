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
    bool dark = darkMode > 0.5;

    // 1) 单 Pass 轻柔解析投影（使前排中心主图在两侧副图与背板上形成克制自然的层级纵深）
    float dShadow = max(roundedBoxSdf(p - vec2(0.0, 1.8), halfCard, rad), 0.0);
    float dContact = max(roundedBoxSdf(p - vec2(0.0, 0.7), halfCard, rad), 0.0);
    float edgeFade = smoothstep(0.0, 2.5, min(size.x * 0.5 - abs(p.x), size.y * 0.5 - abs(p.y)));
    float ambShadow = exp(-(dShadow * dShadow) / (2.0 * 2.8 * 2.8)) * (dark ? 0.26 : 0.09);
    float contactShadow = exp(-(dContact * dContact) / (2.0 * 1.15 * 1.15)) * (dark ? 0.18 : 0.06);
    float shadowA = clamp((ambShadow + contactShadow) * edgeFade, 0.0, 0.42);

    float fillMask = 1.0 - smoothstep(-0.6, 0.6, dist);
    if (fillMask < 0.001) {
        if (shadowA < 0.001) {
            fragColor = vec4(0.0);
            return;
        }
        vec3 shadowRgb = dark ? vec3(0.0) : vec3(0.05, 0.05, 0.08);
        fragColor = vec4(shadowRgb * shadowA, shadowA) * qt_Opacity;
        return;
    }

    // 2) Cover 居中无变形裁剪采样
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
    // 透明图底层采用零偏色中性画纸背衬
    vec3 paperRgb = dark ? mix(vec3(0.16, 0.16, 0.19), vec3(0.11, 0.11, 0.13), innerUv.y)
                         : mix(vec3(1.0, 1.0, 1.0), vec3(0.955, 0.955, 0.962), innerUv.y);
    vec3 compositedRgb = tex.rgb + paperRgb * (1.0 - clamp(tex.a, 0.0, 1.0));

    // 底部进入玻璃袋的轻微环境遮蔽，增强立体纵深
    vec3 rgb = compositedRgb * (1.0 - smoothstep(0.66, 1.0, innerUv.y) * 0.11);

    // 3) 精密画片微高光内沿与 1px 轮廓保护（确保纯白/纯黑画面在明暗画布下边界依然清晰利落）
    float innerRing = smoothstep(-2.0, -0.7, dist) * (1.0 - smoothstep(-0.7, 0.3, dist));
    float topWeight = 1.0 - smoothstep(0.0, 0.52, innerUv.y);
    float rimAlpha = innerRing * mix(dark ? 0.08 : 0.18, dark ? 0.24 : 0.52, topWeight);

    float outerStroke = smoothstep(-0.85, 0.0, dist) * (1.0 - smoothstep(0.0, 0.85, dist));
    float outerAlpha = outerStroke * (dark ? 0.14 : 0.12);
    vec3 outerTint = dark ? vec3(1.0) : vec3(0.07, 0.07, 0.10);

    vec3 cardRgb = mix(mix(rgb, vec3(1.0), rimAlpha), outerTint, outerAlpha);

    // 合并卡片前景与外部解析阴影（预乘 Alpha 输出）
    vec3 shadowRgb = dark ? vec3(0.0) : vec3(0.05, 0.05, 0.08);
    vec3 outRgb = cardRgb * fillMask + (shadowRgb * shadowA) * (1.0 - fillMask);
    float outA = fillMask + shadowA * (1.0 - fillMask);
    fragColor = vec4(outRgb, outA) * qt_Opacity;
}
