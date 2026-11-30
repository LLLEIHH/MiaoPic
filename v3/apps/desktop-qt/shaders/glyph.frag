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
    float coverage = clamp(texture(atlasTex, vTexCoord).r, 0.0, 1.0);
    float adjustedAlpha = coverage * textColor.a * qt_Opacity;

    // Qt Scene Graph 默认采用预乘 Alpha (Premultiplied Alpha)
    fragColor = vec4(textColor.rgb * adjustedAlpha, adjustedAlpha);
}
