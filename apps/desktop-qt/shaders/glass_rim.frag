#version 440

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float itemWidth;
    float itemHeight;
    float cornerRadius;
    float enableHighlight;
    vec4 borderColor;
    vec4 highlightTopColor;
    vec4 highlightBottomColor;
};

float sdRoundedBox(vec2 p, vec2 halfSize, float r) {
    vec2 q = abs(p) - halfSize + vec2(r);
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

void main() {
    vec2 size = max(vec2(itemWidth, itemHeight), vec2(1.0));
    vec2 halfSize = size * 0.5;
    vec2 p = (qt_TexCoord0 - 0.5) * size;
    float r = clamp(cornerRadius, 0.0, min(halfSize.x, halfSize.y));

    float d = sdRoundedBox(p, halfSize, r);

    // 1. 细腻抗锯齿外 1px 描边（严格贴合圆角路径）
    float outerBand = smoothstep(-1.35, -0.55, d) * (1.0 - smoothstep(-0.20, 0.45, d));
    float bAlpha = borderColor.a * outerBand;
    vec3 bPremul = borderColor.rgb * bAlpha;

    // 2. 沿圆角连续过渡的顶部镜面内高光 + 极微弱底缘反光（无生硬直白条出头）
    vec3 hPremul = vec3(0.0);
    float hAlpha = 0.0;
    if (enableHighlight > 0.5) {
        float innerBand = smoothstep(-2.15, -1.30, d) * (1.0 - smoothstep(-0.95, -0.35, d));
        float yNorm = clamp(qt_TexCoord0.y, 0.0, 1.0);
        // 顶部及左右上圆角柔和渐变高光，向两侧中部自然隐退
        float topWeight = pow(clamp(1.0 - yNorm * 1.75, 0.0, 1.0), 1.5);
        float bottomWeight = pow(clamp((yNorm - 0.58) / 0.42, 0.0, 1.0), 2.0);

        float tA = highlightTopColor.a * innerBand * topWeight;
        float btA = highlightBottomColor.a * innerBand * bottomWeight;

        // 顶部极淡玻璃表面光泽（仅限圆角内部）
        float insideMask = 1.0 - smoothstep(-1.2, -0.4, d);
        float sheenWeight = pow(clamp(1.0 - yNorm * 3.2, 0.0, 1.0), 2.2) * insideMask;
        float sA = highlightTopColor.a * 0.14 * sheenWeight;

        vec3 topP = highlightTopColor.rgb * tA;
        vec3 botP = highlightBottomColor.rgb * btA;
        vec3 sheenP = highlightTopColor.rgb * sA;

        hPremul = topP + botP * (1.0 - tA);
        hAlpha = tA + btA * (1.0 - tA);
        hPremul = hPremul + sheenP * (1.0 - hAlpha);
        hAlpha = hAlpha + sA * (1.0 - hAlpha);
    }

    // 外描边叠在内高光之上
    vec3 outRgb = bPremul + hPremul * (1.0 - bAlpha);
    float outA = bAlpha + hAlpha * (1.0 - bAlpha);

    fragColor = vec4(outRgb, outA) * qt_Opacity;
}
