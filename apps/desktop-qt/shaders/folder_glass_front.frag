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
    vec4 c0 = dark ? (blurOn ? vec4(0.07843, 0.07843, 0.09412, 0.23529)
                             : vec4(0.09412, 0.09412, 0.11765, 0.76863))
                   : (blurOn ? vec4(1.0, 1.0, 1.0, 0.21961)
                             : vec4(1.0, 1.0, 1.0, 0.74118));
    vec4 c1 = dark ? (blurOn ? vec4(0.06275, 0.06275, 0.07843, 0.65882)
                             : vec4(0.07059, 0.07059, 0.08627, 0.90196))
                   : (blurOn ? vec4(1.0, 1.0, 1.0, 0.56471)
                             : vec4(1.0, 1.0, 1.0, 0.89412));
    vec4 c2 = dark ? (blurOn ? vec4(0.03529, 0.03529, 0.04706, 0.94118)
                             : vec4(0.03922, 0.03922, 0.05098, 0.98039))
                   : (blurOn ? vec4(0.98824, 0.98824, 0.99216, 0.94902)
                             : vec4(0.98824, 0.98824, 0.99216, 0.98039));
    return (y <= 0.44) ? mix(c0, c1, clamp(y / 0.44, 0.0, 1.0))
                       : mix(c1, c2, clamp((y - 0.44) / 0.56, 0.0, 1.0));
}

void main() {
    vec2 uv = qt_TexCoord0;
    float mask = texture(maskSource, uv).a;
    vec4 ov = texture(overlaySource, uv);

    if (mask < 0.002 && ov.a < 0.002) {
        fragColor = vec4(0.0);
        return;
    }

    bool dark = darkMode > 0.5;
    bool blurOn = blurEnabled > 0.5;
    vec4 tint = sampleGlassTint(uv.y, dark, blurOn);
    vec4 glassPremul = vec4(tint.rgb * tint.a, tint.a);

    if (blurOn && mask >= 0.002) {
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
            vec3 satBg = clamp(mix(vec3(luma), straightBg, dark ? 1.18 : 1.28), 0.0, 1.0);
            glassPremul.rgb = tint.rgb * tint.a + (satBg * bgA) * (1.0 - tint.a);
            glassPremul.a = tint.a + bgA * (1.0 - tint.a);
        }
    }

    if (mask >= 0.002) {
        vec2 px = floor(uv * max(vec2(itemWidth, itemHeight), vec2(1.0)));
        float ign = fract(52.9829189 * fract(dot(px, vec2(0.06711056, 0.00583715))));
        float grain = (ign - 0.5) * (dark ? 0.020 : 0.015);
        glassPremul.rgb = clamp(glassPremul.rgb + vec3(grain * glassPremul.a), vec3(0.0), vec3(glassPremul.a));
    }

    glassPremul *= mask;
    ov = clamp(ov * mix(1.0, 1.35, clamp(hoverAmount, 0.0, 1.0)), vec4(0.0), vec4(1.0));
    fragColor = (ov + glassPremul * (1.0 - ov.a)) * qt_Opacity;
}
