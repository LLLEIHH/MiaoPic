#version 440

layout(location = 0) in vec2 aPos;
layout(location = 0) out vec2 vLocalPos;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    vec4 bgColor;
    vec4 dotColor;
    vec4 viewport; // xy = vpOffsetPx, z = zoom, w = bgMode (0 plain, 1 dots, 2 grid)
    float qt_Opacity;
    float _pad0;
    vec2 _pad1;
};

void main() {
    vLocalPos = aPos;
    gl_Position = qt_Matrix * vec4(aPos, 0.0, 1.0);
}
