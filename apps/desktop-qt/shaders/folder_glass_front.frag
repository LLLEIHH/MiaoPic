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

vec4 sampleGlassTint(float y, bool dark, bool blurOn) {
    vec4 c0;
    vec4 c1;
    vec4 c2;
    if (dark) {
        if (blurOn) {
            c0 = vec4(0.07843, 0.07843, 0.09412, 0.23529); // #3C141418
            c1 = vec4(0.06275, 0.06275, 0.07843, 0.65882); // #A8101014
            c2 = vec4(0.03529, 0.03529, 0.04706, 0.94118); // #F009090C
        } else {
            c0 = vec4(0.09412, 0.09412, 0.11765, 0.76863); // #C418181E
            c1 = vec4(0.07059, 0.07059, 0.08627, 0.90196); // #E6121216
            c2 = vec4(0.03922, 0.03922, 0.05098, 0.98039); // #FA0A0A0D
        }
    } else {
        if (blurOn) {
            c0 = vec4(1.0,     1.0,     1.0,     0.21961); // #38FFFFFF
            c1 = vec4(1.0,     1.0,     1.0,     0.56471); // #90FFFFFF
            c2 = vec4(0.98824, 0.98824, 0.99216, 0.94902); // #F2FCFCFD
        } else {
            c0 = vec4(1.0,     1.0,     1.0,     0.74118); // #BDFFFFFF
            c1 = vec4(1.0,     1.0,     1.0,     0.89412); // #E4FFFFFF
            c2 = vec4(0.98824, 0.98824, 0.99216, 0.98039); // #FAFCFCFD
        }
    }
    if (y <= 0.44) {
        return mix(c0, c1, clamp(y / 0.44, 0.0, 1.0));
    }
    return mix(c1, c2, clamp((y - 0.44) / 0.56, 0.0, 1.0));
}

void main() {
    vec2 uv = qt_TexCoord0;
    float mask = texture(maskSource, uv).a;
    vec4 ov = texture(overlaySource, uv);

    // 透明缺口区域早退，零模糊纹理采样
    if (mask < 0.002 && ov.a < 0.002) {
        fragColor = vec4(0.0);
        return;
    }

    bool dark = darkMode > 0.5;
    bool blurOn = blurEnabled > 0.5;
    vec4 tint = sampleGlassTint(uv.y, dark, blurOn);
    vec4 glassPremul = vec4(tint.rgb * tint.a, tint.a);

    if (blurOn && mask >= 0.002) {
        // 纵向 9-tap = 17-tap 离散高斯（与横向缓存叠加成精确 17×17 = 289-tap 真高斯，动画零闪烁）
        float ty = max(texelY, 0.0005);
        float minY = ty * 0.5;
        float maxY = 1.0 - minY;

        vec4 blurred = texture(backdropSource, vec2(uv.x, clamp(uv.y, minY, maxY))) * 0.125631;

        float o1 = 1.463444 * ty;
        blurred += texture(backdropSource, vec2(uv.x, clamp(uv.y + o1, minY, maxY))) * 0.222985;
        blurred += texture(backdropSource, vec2(uv.x, clamp(uv.y - o1, minY, maxY))) * 0.222985;

        float o2 = 3.415373 * ty;
        blurred += texture(backdropSource, vec2(uv.x, clamp(uv.y + o2, minY, maxY))) * 0.138473;
        blurred += texture(backdropSource, vec2(uv.x, clamp(uv.y - o2, minY, maxY))) * 0.138473;

        float o3 = 5.368859 * ty;
        blurred += texture(backdropSource, vec2(uv.x, clamp(uv.y + o3, minY, maxY))) * 0.058725;
        blurred += texture(backdropSource, vec2(uv.x, clamp(uv.y - o3, minY, maxY))) * 0.058725;

        float o4 = 7.324663 * ty;
        blurred += texture(backdropSource, vec2(uv.x, clamp(uv.y + o4, minY, maxY))) * 0.017002;
        blurred += texture(backdropSource, vec2(uv.x, clamp(uv.y - o4, minY, maxY))) * 0.017002;

        float bgA = clamp(blurred.a, 0.0, 1.0);
        if (bgA > 0.001) {
            vec3 straightBg = clamp(blurred.rgb / bgA, 0.0, 1.0);
            float satBoost = dark ? 1.18 : 1.28;
            float luma = dot(straightBg, vec3(0.2126, 0.7152, 0.0722));
            vec3 satBg = clamp(mix(vec3(luma), straightBg, satBoost), 0.0, 1.0);
            vec3 bgPremul = satBg * bgA;
            glassPremul.rgb = tint.rgb * tint.a + bgPremul * (1.0 - tint.a);
            glassPremul.a = tint.a + bgA * (1.0 - tint.a);
        }
    }

    // 卡片局部坐标锁定的超细磨砂微晶纹理（Interleaved Gradient Noise，随卡刚性平移零闪烁，消除渐变色带）
    if (mask >= 0.002) {
        vec2 px = floor(uv * max(vec2(itemWidth, itemHeight), vec2(1.0)));
        float ign = fract(52.9829189 * fract(dot(px, vec2(0.06711056, 0.00583715))));
        float grain = (ign - 0.5) * (dark ? 0.020 : 0.015);
        glassPremul.rgb = clamp(glassPremul.rgb + vec3(grain * glassPremul.a), vec3(0.0), vec3(glassPremul.a));
    }

    glassPremul *= mask;

    // 叠加 1px 外轮廓与顶部倒角棱线（悬停时轻微提亮边框）
    ov *= mix(1.0, 1.35, clamp(hoverAmount, 0.0, 1.0));
    ov = clamp(ov, vec4(0.0), vec4(1.0));
    vec4 finalCol = ov + glassPremul * (1.0 - ov.a);
    fragColor = finalCol * qt_Opacity;
}
