#version 440

layout(location = 0) in vec2 vLocalPos;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    vec4 bgColor;
    vec4 dotColor;
    vec4 viewport;  // xy = vpOffsetPx, z = zoom, w = bgMode (0 plain, 1 dots, 2 grid)
    float qt_Opacity;
    float _pad0;
    vec2 _pad1;
};

float gridLineMask(vec2 world, float stepW, float zoom, float e0, float e1) {
    vec2 cell = abs(fract(world / stepW + 0.5) - 0.5) * stepW * zoom;
    return 1.0 - smoothstep(e0, e1, min(cell.x, cell.y));
}

void main() {
    float zoom = max(viewport.z, 0.05);
    int mode = int(viewport.w + 0.5);
    float bgA = clamp(bgColor.a, 0.0, 1.0);
    vec3 outPremul = bgColor.rgb * bgA;
    float outA = bgA;

    if (mode == 1 || mode == 2) {
        vec2 world = (vLocalPos - viewport.xy) / zoom;
        float stepW = (zoom < 0.45) ? 96.0 : ((zoom < 0.85) ? 48.0 : 24.0);
        float dotA = 0.0;
        if (mode == 1) {
            float distPx = length((world - round(world / stepW) * stepW) * zoom);
            dotA = (1.0 - smoothstep(0.95, 1.65, distPx)) * dotColor.a;
        } else {
            float minorMask = gridLineMask(world, stepW, zoom, 0.35, 1.05);
            float majorMask = gridLineMask(world, stepW * 4.0, zoom, 0.45, 1.25);
            dotA = max(minorMask * 0.45, majorMask * 0.95) * dotColor.a;
        }
        dotA = clamp(dotA, 0.0, 1.0);
        outPremul = dotColor.rgb * dotA + outPremul * (1.0 - dotA);
        outA = dotA + outA * (1.0 - dotA);
    }

    fragColor = vec4(outPremul * qt_Opacity, outA * qt_Opacity);
}
