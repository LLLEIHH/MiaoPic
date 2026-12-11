#version 440

layout(location = 0) in vec2 aPos;
layout(location = 1) in vec2 aTexCoord;

layout(location = 0) out vec2 vTexCoord;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    vec4 textColor;
    float qt_Opacity;
    float gamma;
    float stemBoost;
    float _pad;
    vec4 snapViewport; // (vpW * 0.5, vpH * 0.5, snapEnabled, dpr)
};

void main() {
    vTexCoord = aTexCoord;
    vec4 pos = qt_Matrix * vec4(aPos, 0.0, 1.0);
    // 批处理兼容的顶点级物理像素网格对齐：仅在纯正交 1:1 缩放且启用 snapToPixels 时生效，
    // 允许全屏 ~250 个 CrispTextItem 由 Qt SceneGraph 自动合批为数次 GPU Draw Call。
    if (snapViewport.z > 0.5 && snapViewport.x > 0.5 && snapViewport.y > 0.5 && abs(pos.w - 1.0) < 1e-5) {
        vec2 halfVp = snapViewport.xy;
        bool pureOrtho1x = abs(qt_Matrix[0].y) < 1e-5
                        && abs(qt_Matrix[1].x) < 1e-5
                        && abs(abs(qt_Matrix[0].x * halfVp.x) - snapViewport.w) < 1e-3
                        && abs(abs(qt_Matrix[1].y * halfVp.y) - snapViewport.w) < 1e-3;
        if (pureOrtho1x) {
            vec2 px = (pos.xy + 1.0) * halfVp;
            pos.xy = floor(px + 0.5) / halfVp - 1.0;
        }
    }
    gl_Position = pos;
}
