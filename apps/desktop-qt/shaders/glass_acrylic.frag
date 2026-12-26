#version 440

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float itemWidth;
    float itemHeight;
    float cornerRadius;
    float darkMode;
    float adaptiveMode;
    float contentBackdropOpacity;
    float luminosityOpacity;
    float vibrancy;
    vec4 uvRect;
    vec4 emptyTintColor;
    vec4 contentTintColor;
};

layout(binding = 1) uniform sampler2D blurSource;

void main() {
    vec2 size = max(vec2(itemWidth, itemHeight), vec2(1.0));
    float mask = 1.0;
    if (cornerRadius > 0.5) {
        vec2 halfSize = size * 0.5;
        float r = clamp(cornerRadius, 0.0, min(halfSize.x, halfSize.y));
        vec2 q = abs((qt_TexCoord0 - 0.5) * size) - halfSize + vec2(r);
        float d = min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
        mask = 1.0 - smoothstep(-0.65, 0.45, d);
    }
    if (mask < 0.001) {
        fragColor = vec4(0.0);
        return;
    }

    // 从带安全外扩留白的高斯模糊纹理精确映回本体区域，消除面板边缘拉丝与暗边
    vec2 sampleUv = clamp(uvRect.xy + qt_TexCoord0 * uvRect.zw, vec2(0.001), vec2(0.999));
    vec4 bg = texture(blurSource, sampleUv);
    float bgA = clamp(bg.a, 0.0, 1.0);

    bool isAdaptive = adaptiveMode > 0.5;
    bool isDark = darkMode > 0.5;

    // Qt ShaderEffect 上传的 QColor uniform 已预乘 Alpha，禁止重复乘 Alpha
    vec4 tint = emptyTintColor;
    float bgScale = 1.0;
    if (isAdaptive) {
        float presence = smoothstep(0.02, 0.72, bgA);
        tint = mix(emptyTintColor, contentTintColor, presence);
        bgScale = clamp(contentBackdropOpacity, 0.0, 1.0);
    }

    float tintA = clamp(tint.a, 0.0, 1.0);
    vec3 tintStraight = tintA > 0.002
        ? clamp(tint.rgb / tintA, 0.0, 1.0)
        : (isDark ? vec3(0.085) : vec3(0.980));
    float tintLuma = dot(tintStraight, vec3(0.2126, 0.7152, 0.0722));

    vec3 acrylicStraight = tintStraight;
    if (bgA > 0.002) {
        vec3 straightBg = clamp(bg.rgb / bgA, 0.0, 1.0);
        float bgLuma = dot(straightBg, vec3(0.2126, 0.7152, 0.0722));
        vec3 bgChroma = straightBg - vec3(bgLuma);

        // Fluent Acrylic Luminosity Blend：压平底图极端明暗斑块，保留柔和环境色晕（纯净无噪点）
        float lumMix = clamp(luminosityOpacity, 0.0, 0.92);
        float balancedLuma = mix(bgLuma, tintLuma, lumMix);
        float chromaGain = (isDark ? 0.72 : 0.64) * clamp(vibrancy, 0.5, 1.4);
        acrylicStraight = clamp(vec3(balancedLuma) + bgChroma * chromaGain, 0.0, 1.0);
    }

    vec3 outRgb;
    float outA;
    if (isAdaptive) {
        // 通栏顶栏模式（外层 stageClipViewport 已物理裁掉底层原图），维持通透自适应穿透
        float effectiveBgA = bgA * bgScale;
        outRgb = tint.rgb + (acrylicStraight * effectiveBgA) * (1.0 - tintA);
        outA = tintA + effectiveBgA * (1.0 - tintA);
    } else {
        // 悬浮面板/Dock/弹窗模式：在所有模糊内容及边缘柔焦区迅速拉满遮蔽 Alpha，
        // 彻底阻断背后未模糊的锐利原图边缘穿透，同时纯空画布区保持整窗系统亚克力通透感
        float shieldA = smoothstep(0.004, 0.14, bgA);
        vec3 blendedBg = mix(tintStraight, acrylicStraight, bgA);
        outRgb = tint.rgb + (blendedBg * shieldA) * (1.0 - tintA);
        outA = tintA + shieldA * (1.0 - tintA);
    }

    fragColor = vec4(outRgb, outA) * (mask * qt_Opacity);
}
