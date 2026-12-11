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
    const float kOff[4] = float[4](1.463444, 3.415373, 5.368859, 7.324663);
    const float kWt[4] = float[4](0.222985, 0.138473, 0.058725, 0.017002);

    vec4 acc = texture(source, vec2(clamp(uv.x, minX, maxX), uv.y)) * 0.125631;
    for (int i = 0; i < 4; ++i) {
        float o = kOff[i] * tx;
        acc += texture(source, vec2(clamp(uv.x + o, minX, maxX), uv.y)) * kWt[i];
        acc += texture(source, vec2(clamp(uv.x - o, minX, maxX), uv.y)) * kWt[i];
    }
    fragColor = acc * qt_Opacity;
}
