#version 440

layout(location = 0) in vec2 vTexCoord;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    vec4 textColor;
    float qt_Opacity;
    float gammaScale;
    vec2 _pad;
};

layout(binding = 1) uniform sampler2D atlasTex;

void main() {
    float coverage = texture(atlasTex, vTexCoord).r;

    // 浅色底深字适度增强覆盖率（0.88），深色底浅字保持中性覆盖率（1.00）避免中文细笔划发虚发瘦
    float luma = dot(textColor.rgb, vec3(0.2126, 0.7152, 0.0722));
    float baseGamma = mix(0.88, 1.00, luma);
    float adjustedAlpha = pow(max(coverage, 0.0), baseGamma * gammaScale) * textColor.a * qt_Opacity;

    // Qt Scene Graph 默认采用预乘 Alpha (Premultiplied Alpha)
    fragColor = vec4(textColor.rgb * adjustedAlpha, adjustedAlpha);
}
