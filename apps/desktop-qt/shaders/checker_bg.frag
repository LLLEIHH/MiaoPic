#version 440

layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float itemWidth;
    float itemHeight;
    float tileSize;
    vec4 colorA;
    vec4 colorB;
};

void main() {
    vec2 px = qt_TexCoord0 * max(vec2(itemWidth, itemHeight), vec2(1.0));
    float tile = max(tileSize, 2.0);
    vec2 cell = floor(px / tile);
    float odd = mod(cell.x + cell.y, 2.0);
    vec4 col = mix(colorA, colorB, odd);
    float a = col.a * qt_Opacity;
    fragColor = vec4(col.rgb * a, a);
}
