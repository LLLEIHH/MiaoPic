#version 440

layout(location = 0) in vec2 vLocalPos;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    vec4 bgColor;
    vec4 dotColor;
    vec4 viewport; // xy = vpOffsetPx, z = zoom, w = bgMode (0 plain, 1 dots, 2 grid)
    float qt_Opacity;
    float _pad0;
    vec2 _pad1;
};

void main() {
    float zoom = max(viewport.z, 0.05);
    int mode = int(viewport.w + 0.5);
    vec3 col = bgColor.rgb;

    if (mode == 1 || mode == 2) {
        vec2 world = (vLocalPos - viewport.xy) / zoom;
        float stepW = 24.0;
        if (zoom < 0.45) {
            stepW = 96.0;
        } else if (zoom < 0.85) {
            stepW = 48.0;
        }

        if (mode == 1) {
            vec2 nearest = round(world / stepW) * stepW;
            float distPx = length((world - nearest) * zoom);
            float mask = 1.0 - smoothstep(0.95, 1.65, distPx);
            col = mix(col, dotColor.rgb, mask * dotColor.a);
        } else {
            vec2 cell = abs(fract(world / stepW + 0.5) - 0.5) * stepW * zoom;
            float lineDist = min(cell.x, cell.y);
            float minorMask = 1.0 - smoothstep(0.35, 1.05, lineDist);

            float majorStep = stepW * 4.0;
            vec2 majorCell = abs(fract(world / majorStep + 0.5) - 0.5) * majorStep * zoom;
            float majorDist = min(majorCell.x, majorCell.y);
            float majorMask = 1.0 - smoothstep(0.45, 1.25, majorDist);

            float combined = max(minorMask * 0.45, majorMask * 0.95);
            col = mix(col, dotColor.rgb, combined * dotColor.a);
        }
    }

    fragColor = vec4(col * qt_Opacity, qt_Opacity);
}
