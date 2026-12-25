#version 440

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

// 与 icon_tint.vert 共享完全一致的 uniform 布局，直接复用物理像素网格对齐顶点着色器
layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    vec4 tintColor;
    vec4 snapViewport; // (vpW * 0.5, vpH * 0.5, snapEnabled, dpr)
    vec4 crispParams;  // (gamma, stemBoost, 0.0, 0.0)
};

layout(binding = 1) uniform sampler2D source;

void main() {
    vec4 tex = texture(source, qt_TexCoord0);
    if (tex.a <= 0.0) {
        fragColor = vec4(0.0);
        return;
    }

    // Qt Quick Image 上传纹理已预乘 Alpha；仅叠加外部不透明度与 tintColor.a 淡入淡出通道
    float alphaScale = clamp(tintColor.a, 0.0, 1.0) * qt_Opacity;
    fragColor = tex * alphaScale;
}
