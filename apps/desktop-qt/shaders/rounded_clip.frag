#version 440

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float itemWidth;
    float itemHeight;
    float imgWidth;
    float imgHeight;
    float fitMode;
    float topRadius;
    float bottomRadius;
    float lutEnabled;
    float _pad0;
    float _pad1;
    float _pad2;
};

layout(binding = 1) uniform sampler2D source;
layout(binding = 2) uniform sampler2D lutTex;

vec3 sampleStrip3dLut(vec3 rgb) {
    vec3 c = clamp(rgb, vec3(0.0), vec3(1.0));
    float bScaled = c.b * 32.0;
    float b0 = floor(bScaled);
    float b1 = min(b0 + 1.0, 32.0);
    float bFrac = bScaled - b0;
    float u0 = (b0 * 33.0 + c.r * 32.0 + 0.5) / 1089.0;
    float u1 = (b1 * 33.0 + c.r * 32.0 + 0.5) / 1089.0;
    float v = (c.g * 32.0 + 0.5) / 33.0;
    vec3 s0 = textureLod(lutTex, vec2(u0, v), 0.0).rgb;
    vec3 s1 = textureLod(lutTex, vec2(u1, v), 0.0).rgb;
    return mix(s0, s1, bFrac);
}

void main() {
    vec2 size = max(vec2(itemWidth, itemHeight), vec2(1.0));
    vec2 imgSize = max(vec2(imgWidth, imgHeight), vec2(1.0));
    float containerAspect = size.x / size.y;
    float imgAspect = imgSize.x / imgSize.y;

    vec2 uv = qt_TexCoord0;
    bool scaleX = (fitMode < 0.5) ? (imgAspect > containerAspect) : (imgAspect <= containerAspect);
    if (scaleX) {
        uv.x = (uv.x - 0.5) * (containerAspect / imgAspect) + 0.5;
    } else {
        uv.y = (uv.y - 0.5) * (imgAspect / containerAspect) + 0.5;
    }

    // 必须在非一致早退分支之前于一致控制流中计算导数，保障 mipmap: true 下圆角/留白边缘 Mip LOD 精确无瑕疵
    vec2 uvDx = dFdx(uv);
    vec2 uvDy = dFdy(uv);

    float inBounds = step(0.0, uv.x) * step(uv.x, 1.0) * step(0.0, uv.y) * step(uv.y, 1.0);
    vec2 p = (qt_TexCoord0 - 0.5) * size;
    vec2 halfSize = size * 0.5;
    float rad = clamp((p.y > 0.0) ? bottomRadius : topRadius, 0.0, min(halfSize.x, halfSize.y));
    vec2 q = abs(p) - halfSize + rad;
    float dist = min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - rad;
    float mask = (1.0 - smoothstep(-0.75, 0.75, dist)) * inBounds;
    if (mask < 0.001) {
        fragColor = vec4(0.0);
        return;
    }

    vec4 texel = textureGrad(source, clamp(uv, vec2(0.0), vec2(1.0)), uvDx, uvDy);
    if (lutEnabled > 0.5 && texel.a > 0.0001) {
        vec3 straight = texel.rgb / texel.a;
        texel.rgb = sampleStrip3dLut(straight) * texel.a;
    }
    fragColor = texel * (mask * qt_Opacity);
}
