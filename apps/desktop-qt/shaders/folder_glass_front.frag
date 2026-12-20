#version 440

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float blurEnabled;
    float darkMode;
    float hoverAmount;
    float texelY;
    float itemWidth;
    float itemHeight;
};

layout(binding = 1) uniform sampler2D backdropSource;
layout(binding = 2) uniform sampler2D maskSource;
layout(binding = 3) uniform sampler2D overlaySource;

vec4 computeGlassTint(vec2 uv, bool dark, bool blurOn, float hover) {
    vec3 cTop = dark ? vec3(0.21, 0.215, 0.245) : vec3(1.00, 1.00, 1.00);
    vec3 cMid = dark ? vec3(0.11, 0.113, 0.136) : vec3(0.975, 0.978, 0.990);
    vec3 cBot = dark ? vec3(0.066, 0.068, 0.086) : vec3(0.935, 0.940, 0.960);

    vec3 baseRgb = (uv.y <= 0.44)
        ? mix(cTop, cMid, clamp(uv.y / 0.44, 0.0, 1.0))
        : mix(cMid, cBot, clamp((uv.y - 0.44) / 0.56, 0.0, 1.0));

    // 侧翼柔暗塑造立体厚度感（浅色保持清透珠光，不发灰）
    float sideFactor = smoothstep(0.0, 0.18, uv.x) * smoothstep(1.0, 0.82, uv.x);
    baseRgb *= mix(dark ? 0.70 : 0.915, 1.0, sideFactor);

    // 中上部丝滑磨砂柔光带
    float sheenY = exp(-pow((uv.y - 0.28) / 0.24, 2.0));
    float sheenX = smoothstep(0.02, 0.26, uv.x) * smoothstep(0.98, 0.74, uv.x);
    float sheen = sheenY * sheenX;
    vec3 sheenTint = dark ? vec3(0.92, 0.94, 1.0) : vec3(1.0);
    float sheenStrength = dark
        ? (sheen * (blurOn ? 0.11 : 0.16) + 0.045 * hover)
        : (sheen * (blurOn ? 0.08 : 0.12) + 0.03 * hover);
    baseRgb = clamp(baseRgb + sheenTint * sheenStrength, 0.0, 1.0);

    float a0 = dark ? (blurOn ? 0.42 : 0.86) : (blurOn ? 0.44 : 0.84);
    float a1 = dark ? (blurOn ? 0.68 : 0.94) : (blurOn ? 0.68 : 0.93);
    float a2 = dark ? (blurOn ? 0.93 : 0.98) : (blurOn ? 0.94 : 0.98);
    float tintA = (uv.y <= 0.44)
        ? mix(a0, a1, clamp(uv.y / 0.44, 0.0, 1.0))
        : mix(a1, a2, clamp((uv.y - 0.44) / 0.56, 0.0, 1.0));
    tintA = clamp(tintA + (dark ? 0.10 : 0.08) * (1.0 - sideFactor), 0.0, 1.0);

    return vec4(baseRgb, tintA);
}

void main() {
    vec2 uv = qt_TexCoord0;
    float mask = texture(maskSource, uv).a;

    if (mask < 0.002) {
        fragColor = vec4(0.0);
        return;
    }

    bool dark = darkMode > 0.5;
    bool blurOn = blurEnabled > 0.5;
    float hover = clamp(hoverAmount, 0.0, 1.0);

    vec4 tint = computeGlassTint(uv, dark, blurOn, hover);
    vec4 glassPremul = vec4(tint.rgb * tint.a, tint.a);

    if (blurOn) {
        float ty = max(texelY, 0.0005);
        float minY = ty * 0.5;
        float maxY = 1.0 - minY;
        const float kOff[4] = float[4](1.463444, 3.415373, 5.368859, 7.324663);
        const float kWt[4] = float[4](0.222985, 0.138473, 0.058725, 0.017002);

        vec4 blurred = texture(backdropSource, vec2(uv.x, clamp(uv.y, minY, maxY))) * 0.125631;
        for (int i = 0; i < 4; ++i) {
            float o = kOff[i] * ty;
            blurred += texture(backdropSource, vec2(uv.x, clamp(uv.y + o, minY, maxY))) * kWt[i];
            blurred += texture(backdropSource, vec2(uv.x, clamp(uv.y - o, minY, maxY))) * kWt[i];
        }

        float bgA = clamp(blurred.a, 0.0, 1.0);
        if (bgA > 0.001) {
            vec3 straightBg = clamp(blurred.rgb / bgA, 0.0, 1.0);
            float luma = dot(straightBg, vec3(0.2126, 0.7152, 0.0722));
            vec3 satBg = clamp(mix(vec3(luma), straightBg, dark ? 1.15 : 1.22), 0.0, 1.0);
            glassPremul.rgb = tint.rgb * tint.a + (satBg * bgA) * (1.0 - tint.a);
            glassPremul.a = tint.a + bgA * (1.0 - tint.a);
        }
    }

    vec2 px = floor(uv * max(vec2(itemWidth, itemHeight), vec2(1.0)));
    float ign = fract(52.9829189 * fract(dot(px, vec2(0.06711056, 0.00583715))));
    float grain = (ign - 0.5) * (dark ? 0.014 : 0.010);
    glassPremul.rgb = clamp(glassPremul.rgb + vec3(grain * glassPremul.a), vec3(0.0), vec3(glassPremul.a));
    glassPremul *= mask;

    // 双通道边缘：G=菲涅尔方向性内倒角高光，R=1px 利落外轮廓发丝边（严格裁切于 mask 内）
    vec4 ov = texture(overlaySource, uv);
    float outerRim = ov.r * mask;
    float innerRim = ov.g * mask;
    float sideSoft = smoothstep(0.0, 0.14, uv.x) * smoothstep(1.0, 0.86, uv.x);
    float topSpec = pow(max(1.0 - smoothstep(0.0, 0.44, uv.y), 0.0), 1.65) * mix(0.45, 1.0, sideSoft);
    float botBounce = smoothstep(0.80, 1.0, uv.y) * sideSoft;

    vec3 innerCol = dark ? vec3(0.97, 0.98, 1.0) : vec3(1.0);
    float innerAlpha = dark
        ? clamp(innerRim * (0.05 + topSpec * 0.48 + botBounce * 0.12) * mix(1.0, 1.30, hover), 0.0, 0.85)
        : clamp(innerRim * (0.18 + topSpec * 0.74 + botBounce * 0.18) * mix(1.0, 1.16, hover), 0.0, 0.94);

    vec3 outerCol = dark ? vec3(0.96, 0.97, 1.0) : vec3(0.06, 0.07, 0.12);
    float outerAlpha = dark
        ? clamp(outerRim * (0.16 + topSpec * 0.40 + botBounce * 0.12) * mix(1.0, 1.30, hover), 0.0, 0.88)
        : clamp(outerRim * (mix(0.12, 0.07, topSpec) + 0.05 * hover), 0.0, 0.24);

    vec4 res = glassPremul;
    vec4 innerPremul = vec4(innerCol * innerAlpha, innerAlpha);
    res = innerPremul + res * (1.0 - innerPremul.a);
    vec4 outerPremul = vec4(outerCol * outerAlpha, outerAlpha);
    res = outerPremul + res * (1.0 - outerPremul.a);
    fragColor = res * qt_Opacity;
}
