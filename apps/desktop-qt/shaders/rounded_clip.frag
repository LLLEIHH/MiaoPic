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
};

layout(binding = 1) uniform sampler2D source;

void main() {
    vec2 size = max(vec2(itemWidth, itemHeight), vec2(1.0));
    vec2 imgSize = max(vec2(imgWidth, imgHeight), vec2(1.0));
    float containerAspect = size.x / size.y;
    float imgAspect = imgSize.x / imgSize.y;

    vec2 uv = qt_TexCoord0;
    if (fitMode < 0.5) {
        // PreserveAspectCrop：等比铺满并居中裁切超出轴
        if (imgAspect > containerAspect) {
            uv.x = (uv.x - 0.5) * (containerAspect / imgAspect) + 0.5;
        } else {
            uv.y = (uv.y - 0.5) * (imgAspect / containerAspect) + 0.5;
        }
    } else {
        // PreserveAspectFit：完整居中展示，留白区透出底层卡片背景
        if (imgAspect > containerAspect) {
            uv.y = (uv.y - 0.5) * (imgAspect / containerAspect) + 0.5;
        } else {
            uv.x = (uv.x - 0.5) * (containerAspect / imgAspect) + 0.5;
        }
    }

    float inBounds = step(0.0, uv.x) * step(uv.x, 1.0) * step(0.0, uv.y) * step(uv.y, 1.0);
    vec2 p = (qt_TexCoord0 - 0.5) * size;
    vec2 halfSize = size * 0.5;
    float maxR = min(halfSize.x, halfSize.y);
    float rad = clamp((p.y > 0.0) ? bottomRadius : topRadius, 0.0, maxR);
    vec2 q = abs(p) - halfSize + rad;
    float dist = min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - rad;
    float mask = (1.0 - smoothstep(-0.75, 0.75, dist)) * inBounds;
    vec4 tex = texture(source, clamp(uv, vec2(0.0), vec2(1.0)));
    fragColor = tex * (mask * qt_Opacity);
}
