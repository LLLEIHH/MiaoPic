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

    // 严格剔除玻璃内部区域：绝不污染半透明磨砂底色，杜绝双重叠加发白/发脏
    float dBase = sdRoundedBox(p, halfBox, r);
    float outside = smoothstep(-0.6, 0.5, dBase);

    // 边界平滑归零衰减，保证外扩缓冲区四边完全无裁切硬边
    vec2 edgeDist = (totalSize * 0.5) - abs(p);
    float edgeFade = smoothstep(0.0, 4.0, min(edgeDist.x, edgeDist.y));

    // 1. 贴边接触阴影（极细腻轮廓分离感，让浅色磨砂在浅灰画布上自然浮起）
    float dContact = max(sdRoundedBox(p - vec2(0.0, 1.0), halfBox, r), 0.0);
    float cAlpha = exp(-(dContact * dContact) / (2.0 * 2.0 * 2.0)) * contactColor.a;

    // 2. 柔和悬浮环境阴影（轻盈自然向下散射，无发黑脏边）
    vec2 ambHalf = max(halfBox - vec2(1.5, 0.5), vec2(1.0));
    float ambR = clamp(r - 1.0, 0.0, min(ambHalf.x, ambHalf.y));
    float dAmb = max(sdRoundedBox(p - vec2(0.0, ambientOffsetY), ambHalf, ambR), 0.0);
    float sigma = max(ambientBlur * 0.48, 1.0);
    float aAlpha = exp(-(dAmb * dAmb) / (2.0 * sigma * sigma)) * ambientColor.a;

    // 预乘 Alpha 合成两层阴影
    vec3 cPremul = contactColor.rgb * cAlpha;
    vec3 aPremul = ambientColor.rgb * aAlpha;
    vec3 outRgb = cPremul + aPremul * (1.0 - cAlpha);
    float outA = cAlpha + aAlpha * (1.0 - cAlpha);

    float mask = outside * edgeFade * qt_Opacity;
    fragColor = vec4(outRgb, outA) * mask;
}
