#version 440

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float topAlpha;
    float midAlpha;
    float midPos;
    float bottomAlpha;
};

layout(binding = 1) uniform sampler2D source;

void main() {
    float y = clamp(qt_TexCoord0.y, 0.0, 1.0);
    float mp = clamp(midPos, 0.01, 0.99);
    float fade = (y < mp)
        ? mix(topAlpha, midAlpha, smoothstep(0.0, mp, y))
        : mix(midAlpha, bottomAlpha, smoothstep(mp, 1.0, y));
    vec4 tex = texture(source, qt_TexCoord0);
    fragColor = tex * (fade * qt_Opacity);
}
