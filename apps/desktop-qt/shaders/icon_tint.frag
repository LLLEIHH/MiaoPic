#version 440

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    vec4 tintColor;
    vec4 snapViewport; // (vpW * 0.5, vpH * 0.5, snapEnabled, dpr)
    vec4 crispParams;  // (gamma, stemBoost, 0.0, 0.0)
};

layout(binding = 1) uniform sampler2D source;

void main() {
    float cov = clamp(texture(source, qt_TexCoord0).a, 0.0, 1.0);
    if (cov <= 0.0) {
        fragColor = vec4(0.0);
        return;
    }

    // Qt 6 ShaderEffect 上传的 QColor uniform 已预乘 Alpha，需先反预乘计算感知亮度
    vec3 straightRgb = tintColor.a > 1e-4 ? (tintColor.rgb / tintColor.a) : vec3(0.0);
    float luma = dot(straightRgb, vec3(0.2126, 0.7152, 0.0722));

    // 与 CrispTextItem 同源的光学笔划增益（仅浅色背景深色图标）+ 线性光感知 Gamma 校正，
    // 消除 sRGB 混合导致的细线条发虚发灰，保证明暗双主题视觉粗细完全一致。
    float effStem = crispParams.y * (1.0 - luma);
    float c = clamp(cov + effStem * cov * (1.0 - cov), 0.0, 1.0);

    float invGamma = 1.0 / max(crispParams.x, 1.0);
    float darkOnLight = 1.0 - pow(1.0 - c, invGamma);
    float lightOnDark = pow(c, invGamma);
    float shaped = mix(darkOnLight, lightOnDark, luma);

    // tintColor 已预乘 tintColor.a，禁止重复乘 tintColor.a
    fragColor = tintColor * (shaped * qt_Opacity);
}
