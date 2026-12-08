#version 440

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float texelX;
};

layout(binding = 1) uniform sampler2D source;

void main() {
    vec2 uv = qt_TexCoord0;
    float tx = max(texelX, 0.0005);
    float minX = tx * 0.5;
    float maxX = 1.0 - minX;

    // 精确双线性折叠 9-tap = 17-tap 离散 1D 高斯核（sigma = 3.2 texel @ 0.5x，零离散采样环与闪烁）
    vec4 acc = texture(source, vec2(clamp(uv.x, minX, maxX), uv.y)) * 0.125631;

    float o1 = 1.463444 * tx;
    acc += texture(source, vec2(clamp(uv.x + o1, minX, maxX), uv.y)) * 0.222985;
    acc += texture(source, vec2(clamp(uv.x - o1, minX, maxX), uv.y)) * 0.222985;

    float o2 = 3.415373 * tx;
    acc += texture(source, vec2(clamp(uv.x + o2, minX, maxX), uv.y)) * 0.138473;
    acc += texture(source, vec2(clamp(uv.x - o2, minX, maxX), uv.y)) * 0.138473;

    float o3 = 5.368859 * tx;
    acc += texture(source, vec2(clamp(uv.x + o3, minX, maxX), uv.y)) * 0.058725;
    acc += texture(source, vec2(clamp(uv.x - o3, minX, maxX), uv.y)) * 0.058725;

    float o4 = 7.324663 * tx;
    acc += texture(source, vec2(clamp(uv.x + o4, minX, maxX), uv.y)) * 0.017002;
    acc += texture(source, vec2(clamp(uv.x - o4, minX, maxX), uv.y)) * 0.017002;

    fragColor = acc * qt_Opacity;
}
