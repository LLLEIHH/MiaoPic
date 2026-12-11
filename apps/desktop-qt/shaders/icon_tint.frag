#version 440

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    vec4 tintColor;
};

layout(binding = 1) uniform sampler2D source;

void main() {
    float mask = texture(source, qt_TexCoord0).a;
    // Qt 6 ShaderEffect 上传的 QColor uniform 已预乘 Alpha，禁止再乘 tintColor.a
    fragColor = tintColor * (mask * qt_Opacity);
}
