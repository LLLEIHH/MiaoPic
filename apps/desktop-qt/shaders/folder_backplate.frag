#version 440

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float darkMode;
    float hoverAmount;
    float hasFolderTint;
    vec4 folderTintColor;
};

layout(binding = 1) uniform sampler2D source;

void main() {
    vec4 tex = texture(source, qt_TexCoord0);
    if (tex.a < 0.002) {
        fragColor = vec4(0.0);
        return;
    }

    vec3 straight = clamp(tex.rgb / tex.a, 0.0, 1.0);
    bool dark = darkMode > 0.5;
    float hover = clamp(hoverAmount, 0.0, 1.0);

    if (hasFolderTint > 0.5) {
        // 克制的建筑级文件夹染色：顶部标签与上沿显色更清晰，内腔向底部柔和收敛
        float topBias = 1.0 - smoothstep(0.0, 0.58, qt_TexCoord0.y);
        float strength = dark ? mix(0.20, 0.36, topBias) : mix(0.18, 0.34, topBias);
        straight = mix(straight, folderTintColor.rgb, strength);
    }

    // 悬停时背板微提光泽度，与前袋抬升形成统一光感响应
    straight = clamp(straight + vec3(dark ? 0.028 : 0.016) * hover, 0.0, 1.0);
    fragColor = vec4(straight * tex.a, tex.a) * qt_Opacity;
}
