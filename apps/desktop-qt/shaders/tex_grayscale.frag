#version 440

layout(location = 0) in vec2 vTexCoord;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float grayscale;
    vec2 _pad;
};

layout(binding = 1) uniform sampler2D tex;

void main() {
    vec4 c = texture(tex, vTexCoord);
    if (grayscale > 0.5) {
        // 输入纹理已为预乘 Alpha RGBA8：Rec.709 亮度线性组合保持预乘不变，夹紧 <= c.a 防舍入越界
        float lum = min(dot(c.rgb, vec3(0.2126, 0.7152, 0.0722)), c.a);
        c.rgb = vec3(lum);
    }
    fragColor = c * qt_Opacity;
}
