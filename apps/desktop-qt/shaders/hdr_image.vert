#version 440

layout(location = 0) in vec2 aPos;
layout(location = 1) in vec2 aTexCoord;

layout(location = 0) out vec2 vTexCoord;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float exposureEv;
    float maxNits;
    float hdrHeadroom;
    int toneMapMode;
    int hdrKind;
    float sdrScale;
    int hdrOutputMode;
    float btMaxLumPq;
    float btMaxLumNorm;
    float btKs;
    float btHeadroom;
    vec4 solidColor;
    int inputColorSpace;
    int lutEnabled;
    int inputMode;
    int basePrimaries;
    vec4 gainMapMin;
    vec4 gainMapMax;
    vec4 gainMapGamma;
    vec4 gainMapOffsetSdr;
    vec4 gainMapOffsetHdr;
};

void main() {
    vTexCoord = aTexCoord;
    gl_Position = qt_Matrix * vec4(aPos, 0.0, 1.0);
}
