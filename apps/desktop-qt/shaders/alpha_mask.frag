#version 440

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float srcWidth;
    float srcHeight;
    float dstWidth;
    float dstHeight;
};

layout(binding = 1) uniform sampler2D source;
layout(binding = 2) uniform sampler2D maskSource;

void main() {
    vec2 uv = qt_TexCoord0;
    if (srcWidth > 0.5 && srcHeight > 0.5 && dstWidth > 0.5 && dstHeight > 0.5) {
        float containerAspect = dstWidth / dstHeight;
        float imgAspect = srcWidth / srcHeight;
        if (imgAspect > containerAspect) {
            uv.x = (uv.x - 0.5) * (containerAspect / imgAspect) + 0.5;
        } else {
            uv.y = (uv.y - 0.5) * (imgAspect / containerAspect) + 0.5;
        }
        uv = clamp(uv, vec2(0.0), vec2(1.0));
    }
    vec4 src = texture(source, uv);
    float m = texture(maskSource, qt_TexCoord0).a;
    fragColor = src * (m * qt_Opacity);
}
