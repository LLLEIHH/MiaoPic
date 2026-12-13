// FolderCardAtlas.qml — 文件夹卡片共享矢量图集（全网格仅此一份 CurveRenderer 离屏缓存，仅随卡宽/主题/DPR 重绘，滚动期零重绘）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Shapes
import MiaoPic

Item {
    id: atlas

    property real cardWidth: 216
    property bool active: true

    readonly property bool dark: Theme.isDark
    readonly property real dpr: Math.max(1.0, AppShellController.windowDpr)
    readonly property real s: Math.max(0.45, atlas.cardWidth / 340.0)
    readonly property real stageW: Math.max(2, atlas.cardWidth)
    readonly property real stageH: Math.max(2, Math.round(272 * atlas.s))
    readonly property real frontH: Math.max(2, Math.round(198 * atlas.s))
    readonly property bool ready: atlas.active && atlas.cardWidth > 10

    readonly property size backTexSize: Qt.size(
        Math.max(2, Math.ceil(atlas.stageW * atlas.dpr)),
        Math.max(2, Math.ceil(atlas.stageH * atlas.dpr))
    )
    readonly property size frontTexSize: Qt.size(
        Math.max(2, Math.ceil(atlas.stageW * atlas.dpr)),
        Math.max(2, Math.ceil(atlas.frontH * atlas.dpr))
    )

    readonly property alias backplateTex: backplateLayer
    readonly property alias frontMaskTex: frontMaskLayer
    readonly property alias frontOverlayTex: frontOverlayLayer

    width: 0
    height: 0
    z: -100
    // 保持自身 visible=true（3 个子离屏层各自 visible=false + layer.enabled），确保 Qt 6 Scene Graph 稳定同步纹理
    visible: true

    // 1) 文件夹纯净中性背板（亮/暗默认渐变底 + 顶光柔压 + 1px 极细外轮廓，合并为单张共享纹理）
    Item {
        id: backplateLayer
        width: atlas.stageW
        height: atlas.stageH
        visible: false
        layer.enabled: atlas.ready
        layer.smooth: true
        layer.textureSize: atlas.backTexSize

        Shape {
            anchors.fill: parent
            preferredRendererType: Shape.CurveRenderer

            // 默认亮/暗渐变底
            ShapePath {
                strokeColor: "transparent"
                strokeWidth: 0
                fillGradient: LinearGradient {
                    x1: 0; y1: 0
                    x2: 0; y2: atlas.stageH
                    GradientStop { position: 0.0; color: atlas.dark ? "#2E2E35" : "#ECEEF2" }
                    GradientStop { position: 0.45; color: atlas.dark ? "#1F1E25" : "#DCE2EC" }
                    GradientStop { position: 1.0; color: atlas.dark ? "#121216" : "#E5E5EA" }
                }
                startX: 0
                startY: 56 * atlas.s
                PathArc { x: 22 * atlas.s; y: 34 * atlas.s; radiusX: 22 * atlas.s; radiusY: 22 * atlas.s }
                PathLine { x: 146 * atlas.s; y: 34 * atlas.s }
                PathCubic {
                    control1X: 170 * atlas.s; control1Y: 34 * atlas.s
                    control2X: 172 * atlas.s; control2Y: 0
                    x: 198 * atlas.s; y: 0
                }
                PathLine { x: 318 * atlas.s; y: 0 }
                PathArc { x: 340 * atlas.s; y: 22 * atlas.s; radiusX: 22 * atlas.s; radiusY: 22 * atlas.s }
                PathLine { x: 340 * atlas.s; y: 250 * atlas.s }
                PathArc { x: 318 * atlas.s; y: 272 * atlas.s; radiusX: 22 * atlas.s; radiusY: 22 * atlas.s }
                PathLine { x: 22 * atlas.s; y: 272 * atlas.s }
                PathArc { x: 0; y: 250 * atlas.s; radiusX: 22 * atlas.s; radiusY: 22 * atlas.s }
                PathLine { x: 0; y: 56 * atlas.s }
            }

            // 顶光柔压与 1px 极细外轮廓（内缩 0.5px 避免贴图边线裁切）
            ShapePath {
                strokeColor: atlas.dark ? "#22FFFFFF" : "#14101218"
                strokeWidth: 1.0
                fillGradient: LinearGradient {
                    x1: 0; y1: 0
                    x2: 0; y2: atlas.stageH
                    GradientStop { position: 0.0; color: atlas.dark ? "#24FFFFFF" : "#34FFFFFF" }
                    GradientStop { position: 0.28; color: "#00FFFFFF" }
                    GradientStop { position: 1.0; color: atlas.dark ? "#40000000" : "#10000000" }
                }
                startX: 0.5
                startY: 56 * atlas.s
                PathArc { x: 22 * atlas.s; y: 34 * atlas.s + 0.5; radiusX: 22 * atlas.s - 0.5; radiusY: 22 * atlas.s - 0.5 }
                PathLine { x: 146 * atlas.s; y: 34 * atlas.s + 0.5 }
                PathCubic {
                    control1X: 170 * atlas.s; control1Y: 34 * atlas.s + 0.5
                    control2X: 172 * atlas.s; control2Y: 0.5
                    x: 198 * atlas.s; y: 0.5
                }
                PathLine { x: 318 * atlas.s; y: 0.5 }
                PathArc { x: 340 * atlas.s - 0.5; y: 22 * atlas.s; radiusX: 22 * atlas.s - 0.5; radiusY: 22 * atlas.s - 0.5 }
                PathLine { x: 340 * atlas.s - 0.5; y: 250 * atlas.s }
                PathArc { x: 318 * atlas.s; y: 272 * atlas.s - 0.5; radiusX: 22 * atlas.s - 0.5; radiusY: 22 * atlas.s - 0.5 }
                PathLine { x: 22 * atlas.s; y: 272 * atlas.s - 0.5 }
                PathArc { x: 0.5; y: 250 * atlas.s; radiusX: 22 * atlas.s - 0.5; radiusY: 22 * atlas.s - 0.5 }
                PathLine { x: 0.5; y: 56 * atlas.s }
            }
        }
    }

    // 2) 前景磨砂玻璃袋 S 曲线纯白 Alpha 轮廓蒙版（单通道 Alpha 削减 75% FBO 显存与带宽）
    Item {
        id: frontMaskLayer
        width: atlas.stageW
        height: atlas.frontH
        visible: false
        layer.enabled: atlas.ready
        layer.format: ShaderEffectSource.Alpha
        layer.smooth: true
        layer.textureSize: atlas.frontTexSize

        Shape {
            anchors.fill: parent
            preferredRendererType: Shape.CurveRenderer

            ShapePath {
                fillColor: "#FFFFFF"
                strokeColor: "transparent"
                strokeWidth: 0
                startX: 0
                startY: 22 * atlas.s
                PathArc { x: 22 * atlas.s; y: 0; radiusX: 22 * atlas.s; radiusY: 22 * atlas.s }
                PathLine { x: 118 * atlas.s; y: 0 }
                PathCubic {
                    control1X: 144 * atlas.s; control1Y: 0
                    control2X: 146 * atlas.s; control2Y: 32 * atlas.s
                    x: 172 * atlas.s; y: 32 * atlas.s
                }
                PathLine { x: 318 * atlas.s; y: 32 * atlas.s }
                PathArc { x: 340 * atlas.s; y: 54 * atlas.s; radiusX: 22 * atlas.s; radiusY: 22 * atlas.s }
                PathLine { x: 340 * atlas.s; y: 176 * atlas.s }
                PathArc { x: 318 * atlas.s; y: 198 * atlas.s; radiusX: 22 * atlas.s; radiusY: 22 * atlas.s }
                PathLine { x: 22 * atlas.s; y: 198 * atlas.s }
                PathArc { x: 0; y: 176 * atlas.s; radiusX: 22 * atlas.s; radiusY: 22 * atlas.s }
                PathLine { x: 0; y: 22 * atlas.s }
            }
        }
    }

    // 3) 前景玻璃袋 1px 极细外轮廓 + 顶部倒角高光棱线（合入单张共享纹理）
    Item {
        id: frontOverlayLayer
        width: atlas.stageW
        height: atlas.frontH
        visible: false
        layer.enabled: atlas.ready
        layer.smooth: true
        layer.textureSize: atlas.frontTexSize

        Shape {
            anchors.fill: parent
            preferredRendererType: Shape.CurveRenderer

            // 1px 外轮廓描边
            ShapePath {
                fillColor: "transparent"
                strokeColor: atlas.dark ? "#1AFFFFFF" : "#12101218"
                strokeWidth: 1.0
                startX: 0.5
                startY: 22 * atlas.s
                PathArc { x: 22 * atlas.s; y: 0.5; radiusX: 22 * atlas.s - 0.5; radiusY: 22 * atlas.s - 0.5 }
                PathLine { x: 118 * atlas.s; y: 0.5 }
                PathCubic {
                    control1X: 144 * atlas.s; control1Y: 0.5
                    control2X: 146 * atlas.s; control2Y: 32 * atlas.s + 0.5
                    x: 172 * atlas.s; y: 32 * atlas.s + 0.5
                }
                PathLine { x: 318 * atlas.s; y: 32 * atlas.s + 0.5 }
                PathArc { x: 340 * atlas.s - 0.5; y: 54 * atlas.s; radiusX: 22 * atlas.s - 0.5; radiusY: 22 * atlas.s - 0.5 }
                PathLine { x: 340 * atlas.s - 0.5; y: 176 * atlas.s }
                PathArc { x: 318 * atlas.s; y: 198 * atlas.s - 0.5; radiusX: 22 * atlas.s - 0.5; radiusY: 22 * atlas.s - 0.5 }
                PathLine { x: 22 * atlas.s; y: 198 * atlas.s - 0.5 }
                PathArc { x: 0.5; y: 176 * atlas.s; radiusX: 22 * atlas.s - 0.5; radiusY: 22 * atlas.s - 0.5 }
                PathLine { x: 0.5; y: 22 * atlas.s }
            }

            // 顶部倒角高光棱线
            ShapePath {
                fillColor: "transparent"
                strokeColor: atlas.dark ? "#2EFFFFFF" : "#80FFFFFF"
                strokeWidth: 1.0
                startX: 1.0
                startY: 22 * atlas.s
                PathArc { x: 22 * atlas.s; y: 1.0; radiusX: 22 * atlas.s - 1.0; radiusY: 22 * atlas.s - 1.0 }
                PathLine { x: 118 * atlas.s; y: 1.0 }
                PathCubic {
                    control1X: 144 * atlas.s; control1Y: 1.0
                    control2X: 146 * atlas.s; control2Y: 32 * atlas.s + 1.0
                    x: 172 * atlas.s; y: 32 * atlas.s + 1.0
                }
                PathLine { x: 318 * atlas.s; y: 32 * atlas.s + 1.0 }
                PathArc { x: 340 * atlas.s - 1.0; y: 54 * atlas.s; radiusX: 22 * atlas.s - 1.0; radiusY: 22 * atlas.s - 1.0 }
            }
        }
    }
}
