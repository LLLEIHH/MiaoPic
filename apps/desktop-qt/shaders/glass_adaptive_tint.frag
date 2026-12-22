#version 440

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float itemWidth;
    float itemHeight;
    float cornerRadius;
    float contentBackdropOpacity;
    vec4 emptyTintColor;
    vec4 contentTintColor;
};

layout(binding = 1) uniform sampler2D blurSource;

void main() {
    float mask = 1.0;
    if (cornerRadius > 0.5) {
        vec2 size = max(vec2(itemWidth, itemHeight), vec2(1.0));
        vec2 halfSize = size * 0.5;
        float r = clamp(cornerRadius, 0.0, min(halfSize.x, halfSize.y));
        vec2 q = abs((qt_TexCoord0 - 0.5) * size) - halfSize + vec2(r);
        float d = min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
        mask = 1.0 - smoothstep(-0.6, 0.4, d);
    }
    if (mask < 0.001) {
        fragColor = vec4(0.0);
        return;
    }

    // blurSource 为 MultiEffect 输出的预乘 Alpha 高斯柔焦背景
    vec4 bg = texture(blurSource, qt_TexCoord0);
    float bgA = clamp(bg.a, 0.0, 1.0);

    // 底下无内容时保持原顶栏着色；出现文件夹图标或缩略图时按覆盖率平滑提高透明度、消除闷灰感
    float presence = smoothstep(0.02, 0.72, bgA);

    // Qt ShaderEffect 上传的 QColor uniform 已预乘 Alpha，禁止重复乘 Alpha
    vec4 tint = mix(emptyTintColor, contentTintColor, presence);

    // 整窗玻璃模式下适当收敛柔焦底图权重，让系统 Acrylic 通透光感持续呼吸穿透
    vec4 scaledBg = bg * clamp(contentBackdropOpacity, 0.0, 1.0);

    vec3 outRgb = tint.rgb + scaledBg.rgb * (1.0 - tint.a);
    float outA = tint.a + scaledBg.a * (1.0 - tint.a);
    fragColor = vec4(outRgb, outA) * (mask * qt_Opacity);
}
