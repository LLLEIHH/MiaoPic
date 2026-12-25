#version 440

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float boxWidth;
    float boxHeight;
    float pad;
    float cornerRadius;
    float ambientOffsetY;
    float ambientBlur;
    vec4 contactColor;
    vec4 ambientColor;
};

float sdRoundedBox(vec2 p, vec2 halfSize, float r) {
    vec2 q = abs(p) - halfSize + vec2(r);
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

void main() {
    vec2 boxSize = max(vec2(boxWidth, boxHeight), vec2(1.0));
    vec2 halfBox = boxSize * 0.5;
    vec2 totalSize = boxSize + vec2(pad * 2.0);
    vec2 p = (qt_TexCoord0 - 0.5) * totalSize;
    float r = clamp(cornerRadius, 0.0, min(halfBox.x, halfBox.y));

    float outside = smoothstep(-0.6, 0.5, sdRoundedBox(p, halfBox, r));
    if (outside < 0.001) {
        fragColor = vec4(0.0);
        return;
    }
    vec2 edgeDist = (totalSize * 0.5) - abs(p);
    float edgeFade = smoothstep(0.0, 4.0, min(edgeDist.x, edgeDist.y));
    if (edgeFade < 0.001) {
        fragColor = vec4(0.0);
        return;
    }

    float dContact = max(sdRoundedBox(p - vec2(0.0, 1.0), halfBox, r), 0.0);
    float cFalloff = exp(-(dContact * dContact) / (2.0 * 2.0 * 2.0));
    float cAlpha = contactColor.a * cFalloff;

    vec2 ambHalf = max(halfBox - vec2(1.5, 0.5), vec2(1.0));
    float ambR = clamp(r - 1.0, 0.0, min(ambHalf.x, ambHalf.y));
    float dAmb = max(sdRoundedBox(p - vec2(0.0, ambientOffsetY), ambHalf, ambR), 0.0);
    float sigma = max(ambientBlur * 0.48, 1.0);
    float aFalloff = exp(-(dAmb * dAmb) / (2.0 * sigma * sigma));
    float aAlpha = ambientColor.a * aFalloff;

    // Qt 6 ShaderEffect 上传的 QColor uniform 已预乘 Alpha，仅乘空间衰减因子避免双重预乘
    vec3 outRgb = contactColor.rgb * cFalloff + ambientColor.rgb * aFalloff * (1.0 - cAlpha);
    float outA = cAlpha + aAlpha * (1.0 - cAlpha);
    fragColor = vec4(outRgb, outA) * (outside * edgeFade * qt_Opacity);
}
