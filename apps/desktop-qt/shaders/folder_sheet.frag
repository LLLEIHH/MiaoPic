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

    float fillMask = 1.0 - smoothstep(-0.65, 0.65, dist);
    float shadowDist = max(roundedBoxSdf(p - vec2(0.0, 1.6), halfCard, rad), 0.0);
    float shadowSigma = max(padPx * 0.40, 1.4);
    float shadowAlpha = exp(-(shadowDist * shadowDist) / (2.0 * shadowSigma * shadowSigma)) * (dark ? 0.34 : 0.16);
    vec4 shadowCol = vec4(0.03, 0.04, 0.06, 1.0) * shadowAlpha;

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
    vec3 paperRgb = dark ? mix(vec3(0.18, 0.18, 0.20), vec3(0.11, 0.11, 0.13), innerUv.y)
                         : mix(vec3(1.0, 1.0, 1.0), vec3(0.95, 0.95, 0.94), innerUv.y);
    vec3 compositedRgb = tex.rgb + paperRgb * (1.0 - clamp(tex.a, 0.0, 1.0));
    vec3 rgb = compositedRgb * (1.0 - smoothstep(0.65, 1.0, innerUv.y) * 0.14);

    float innerRing = smoothstep(-2.4, -0.8, dist) * (1.0 - smoothstep(-0.8, 0.35, dist));
    float topWeight = 1.0 - smoothstep(0.0, 0.58, innerUv.y);
    float rimAlpha = innerRing * mix(dark ? 0.10 : 0.14, dark ? 0.32 : 0.56, topWeight);
    float outerAlpha = smoothstep(-0.9, 0.0, dist) * (1.0 - smoothstep(0.0, 0.9, dist)) * 0.08;
    vec3 outerTint = dark ? vec3(1.0) : vec3(0.08, 0.09, 0.12);

    vec3 finalRgb = mix(mix(rgb, vec3(1.0), rimAlpha), outerTint, outerAlpha);
    fragColor = (vec4(finalRgb, 1.0) * fillMask + shadowCol * (1.0 - fillMask)) * qt_Opacity;
}
