#version 440

layout(location = 0) in vec4 qt_Vertex;
layout(location = 1) in vec2 qt_MultiTexCoord0;

layout(location = 0) out vec2 qt_TexCoord0;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    vec4 tintColor;
    vec4 snapViewport; // (vpW * 0.5, vpH * 0.5, snapEnabled, dpr)
    vec4 crispParams;  // (gamma, stemBoost, 0.0, 0.0)
};

void main() {
    qt_TexCoord0 = qt_MultiTexCoord0;
    vec4 pos = qt_Matrix * qt_Vertex;
    // 原点锚定式物理像素网格对齐（仅在 1:1 纯正交未缩放/未旋转状态启用）：
    // 对齐四角共享的同一偏移量，保证 quad 物理尺寸严格为整数 physSize×physSize，杜绝半像素双线性发虚。
    if (snapViewport.z > 0.5 && snapViewport.x > 0.5 && snapViewport.y > 0.5 && abs(pos.w - 1.0) < 1e-5) {
        vec2 halfVp = snapViewport.xy;
        bool pureOrtho1x = abs(qt_Matrix[0].y) < 1e-5
                        && abs(qt_Matrix[1].x) < 1e-5
                        && abs(abs(qt_Matrix[0].x * halfVp.x) - snapViewport.w) < 5e-3
                        && abs(abs(qt_Matrix[1].y * halfVp.y) - snapViewport.w) < 5e-3;
        if (pureOrtho1x) {
            vec4 origin = qt_Matrix * vec4(0.0, 0.0, 0.0, 1.0);
            vec2 originPx = (origin.xy + 1.0) * halfVp;
            vec2 snapDeltaPx = floor(originPx + 0.5) - originPx;
            pos.xy += snapDeltaPx / halfVp;
        }
    }
    gl_Position = pos;
}
