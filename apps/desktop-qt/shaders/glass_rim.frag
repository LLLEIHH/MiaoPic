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
    float r = clamp(cornerRadius, 0.0, min(halfSize.x, halfSize.y));
    float d = sdRoundedBox((qt_TexCoord0 - 0.5) * size, halfSize, r);
    if (d >= 0.45) {
        fragColor = vec4(0.0);
        return;
    }
    float yNorm = clamp(qt_TexCoord0.y, 0.0, 1.0);
    if (d <= -2.15 && (enableHighlight <= 0.5 || yNorm >= 0.32)) {
        fragColor = vec4(0.0);
        return;
    }

    // Qt ShaderEffect 上传的 QColor uniform 已预乘 Alpha，禁止再乘 color.a
    float outerBand = smoothstep(-1.35, -0.55, d) * (1.0 - smoothstep(-0.20, 0.45, d));
    float bAlpha = borderColor.a * outerBand;
    vec3 bPremul = borderColor.rgb * outerBand;

    vec3 hPremul = vec3(0.0);
    float hAlpha = 0.0;
    if (enableHighlight > 0.5) {
        float innerBand = smoothstep(-2.15, -1.30, d) * (1.0 - smoothstep(-0.95, -0.35, d));
        float topFactor = (innerBand > 0.001 && yNorm < 0.58)
            ? innerBand * pow(clamp(1.0 - yNorm * 1.75, 0.0, 1.0), 1.5)
            : 0.0;
        float botFactor = (innerBand > 0.001 && yNorm > 0.58)
            ? innerBand * pow(clamp((yNorm - 0.58) / 0.42, 0.0, 1.0), 2.0)
            : 0.0;
        float insideMask = 1.0 - smoothstep(-1.2, -0.4, d);
        float sheenFactor = (insideMask > 0.001 && yNorm < 0.32)
            ? 0.14 * pow(clamp(1.0 - yNorm * 3.2, 0.0, 1.0), 2.2) * insideMask
            : 0.0;

        float tA = highlightTopColor.a * topFactor;
        float btA = highlightBottomColor.a * botFactor;
        float sA = highlightTopColor.a * sheenFactor;

        hPremul = highlightTopColor.rgb * topFactor + highlightBottomColor.rgb * botFactor * (1.0 - tA);
        hAlpha = tA + btA * (1.0 - tA);
        hPremul += highlightTopColor.rgb * sheenFactor * (1.0 - hAlpha);
        hAlpha += sA * (1.0 - hAlpha);
    }

    vec3 outRgb = bPremul + hPremul * (1.0 - bAlpha);
    float outA = bAlpha + hAlpha * (1.0 - bAlpha);
    fragColor = vec4(outRgb, outA) * qt_Opacity;
}
