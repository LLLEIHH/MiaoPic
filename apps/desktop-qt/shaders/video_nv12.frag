#version 440

layout(location = 0) in vec2 vTexCoord;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float grayscale;
    float colorMatrix; // 0 = BT.709, 1 = BT.601, 2 = BT.2020
    float fullRange;   // 0 = limited (TV), 1 = full (PC)
};

layout(binding = 1) uniform sampler2D texY;
layout(binding = 2) uniform sampler2D texUV;

void main() {
    float yRaw = texture(texY, vTexCoord).r;
    vec2 uvRaw = texture(texUV, vTexCoord).rg;

    float y;
    vec2 uv;
    if (fullRange > 0.5) {
        y = yRaw;
        uv = uvRaw - vec2(0.5, 0.5);
    } else {
        y = (yRaw - 16.0 / 255.0) * (255.0 / 219.0);
        uv = (uvRaw - vec2(128.0 / 255.0)) * (255.0 / 224.0);
    }

    vec3 rgb;
    if (colorMatrix > 1.5) {
        // BT.2020 NCL
        rgb.r = y + 1.4746 * uv.y;
        rgb.g = y - 0.16455 * uv.x - 0.57135 * uv.y;
        rgb.b = y + 1.8814 * uv.x;
    } else if (colorMatrix > 0.5) {
        // BT.601
        rgb.r = y + 1.4020 * uv.y;
        rgb.g = y - 0.344136 * uv.x - 0.714136 * uv.y;
        rgb.b = y + 1.7720 * uv.x;
    } else {
        // BT.709
        rgb.r = y + 1.5748 * uv.y;
        rgb.g = y - 0.187324 * uv.x - 0.468124 * uv.y;
        rgb.b = y + 1.8556 * uv.x;
    }

    rgb = clamp(rgb, 0.0, 1.0);
    if (grayscale > 0.5) {
        float lum = dot(rgb, vec3(0.2126, 0.7152, 0.0722));
        rgb = vec3(lum);
    }
    fragColor = vec4(rgb, 1.0) * qt_Opacity;
}
