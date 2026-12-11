#version 440

layout(location = 0) in vec2 vTexCoord;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    vec4 textColor;
    float qt_Opacity;
    float gamma;
    float stemBoost;
    float _pad;
    vec4 snapViewport;
};

layout(binding = 1) uniform sampler2D atlasTex;

void main() {
    float cov = clamp(texture(atlasTex, vTexCoord).r, 0.0, 1.0);
    if (cov <= 0.0) {
        fragColor = vec4(0.0);
        return;
    }

    // Mac-style optical stem darkening (dark-on-light only) + perceptual linear-light gamma curve
    float luma = dot(textColor.rgb, vec3(0.2126, 0.7152, 0.0722));
    float effStem = stemBoost * (1.0 - luma);
    float c = clamp(cov + effStem * cov * (1.0 - cov), 0.0, 1.0);

    float invGamma = 1.0 / max(gamma, 1.0);
    float darkOnLight = 1.0 - pow(1.0 - c, invGamma);
    float lightOnDark = pow(c, invGamma);
    float shaped = mix(darkOnLight, lightOnDark, luma);

    float alpha = shaped * textColor.a * qt_Opacity;
    // Qt Scene Graph uses premultiplied alpha
    fragColor = vec4(textColor.rgb * alpha, alpha);
}
