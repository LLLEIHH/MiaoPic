// FolderCardAtlas.qml — 文件夹卡片共享矢量图集（全网格仅此一份 CurveRenderer 离屏缓存，仅随卡宽/主题/DPR 重绘，滚动期零重绘）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Shapes
import MiaoPic

Item {
    id: atlas

    property real cardWidth: 184
    property bool active: true

    readonly property bool dark: Theme.isDark
    readonly property real dpr: Math.max(1.0, AppShellController.windowDpr)
    readonly property real s: Math.max(0.25, atlas.cardWidth / 340.0)
    readonly property real stageW: Math.max(2, atlas.cardWidth)
    readonly property real stageH: Math.max(2, Math.round(268 * atlas.s))
    readonly property real backplateY: Math.round(42 * atlas.s)
    readonly property real backplateH: Math.max(2, atlas.stageH - atlas.backplateY)
    readonly property real frontY: Math.round(96 * atlas.s)
    readonly property real frontH: Math.max(2, atlas.stageH - atlas.frontY)
    readonly property bool ready: atlas.active && atlas.cardWidth > 10

    readonly property size backTexSize: Qt.size(
        Math.max(2, Math.ceil(atlas.stageW * atlas.dpr)),
        Math.max(2, Math.ceil(atlas.backplateH * atlas.dpr))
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

    // 1) 文件夹左侧高舌双主题背板（浅色银白 / 深色曜炭，略微内缩于前景玻璃袋以衬托预览纸页）
    Item {
        id: backplateLayer
        width: atlas.stageW
        height: atlas.backplateH
        visible: false
        layer.enabled: atlas.ready
        layer.smooth: true
        layer.textureSize: atlas.backTexSize

        readonly property real inset: 10 * atlas.s
        readonly property real xL: inset
        readonly property real xR: atlas.stageW - inset
        readonly property real yTopR: 24 * atlas.s
        readonly property real r: Math.min(20 * atlas.s, (xR - xL) * 0.22, atlas.backplateH * 0.25)
        readonly property real cStart: xL + 116 * atlas.s
        readonly property real cMid: xL + 143 * atlas.s
        readonly property real cEnd: xL + 170 * atlas.s

        Shape {
            anchors.fill: parent
            preferredRendererType: Shape.CurveRenderer

            // 浅银白 / 深曜炭渐变背板底
            ShapePath {
                strokeColor: "transparent"
                strokeWidth: 0
                fillGradient: LinearGradient {
                    x1: 0; y1: 0
                    x2: 0; y2: atlas.backplateH
                    GradientStop { position: 0.0; color: atlas.dark ? "#2D2D36" : "#DDDFE8" }
                    GradientStop { position: 0.48; color: atlas.dark ? "#1F1F26" : "#CFD2DC" }
                    GradientStop { position: 1.0; color: atlas.dark ? "#14141A" : "#C3C6D2" }
                }
                startX: backplateLayer.xL
                startY: backplateLayer.r
                PathArc {
                    x: backplateLayer.xL + backplateLayer.r; y: 0
                    radiusX: backplateLayer.r; radiusY: backplateLayer.r
                }
                PathLine { x: backplateLayer.cStart; y: 0 }
                PathCubic {
                    control1X: backplateLayer.cMid; control1Y: 0
                    control2X: backplateLayer.cMid; control2Y: backplateLayer.yTopR
                    x: backplateLayer.cEnd; y: backplateLayer.yTopR
                }
                PathLine { x: backplateLayer.xR - backplateLayer.r; y: backplateLayer.yTopR }
                PathArc {
                    x: backplateLayer.xR; y: backplateLayer.yTopR + backplateLayer.r
                    radiusX: backplateLayer.r; radiusY: backplateLayer.r
                }
                PathLine { x: backplateLayer.xR; y: atlas.backplateH - backplateLayer.r }
                PathArc {
                    x: backplateLayer.xR - backplateLayer.r; y: atlas.backplateH
                    radiusX: backplateLayer.r; radiusY: backplateLayer.r
                }
                PathLine { x: backplateLayer.xL + backplateLayer.r; y: atlas.backplateH }
                PathArc {
                    x: backplateLayer.xL; y: atlas.backplateH - backplateLayer.r
                    radiusX: backplateLayer.r; radiusY: backplateLayer.r
                }
                PathLine { x: backplateLayer.xL; y: backplateLayer.r }
            }

            // 顶光柔压与 1px 外轮廓发丝边
            ShapePath {
                strokeColor: atlas.dark ? "#24FFFFFF" : "#1A101420"
                strokeWidth: 1.0
                fillGradient: LinearGradient {
                    x1: 0; y1: 0
                    x2: 0; y2: atlas.backplateH
                    GradientStop { position: 0.0; color: atlas.dark ? "#18FFFFFF" : "#42FFFFFF" }
                    GradientStop { position: 0.28; color: "#00FFFFFF" }
                    GradientStop { position: 1.0; color: atlas.dark ? "#2C000000" : "#10000000" }
                }
                startX: backplateLayer.xL + 0.5
                startY: backplateLayer.r
                PathArc {
                    x: backplateLayer.xL + backplateLayer.r; y: 0.5
                    radiusX: Math.max(1, backplateLayer.r - 0.5); radiusY: Math.max(1, backplateLayer.r - 0.5)
                }
                PathLine { x: backplateLayer.cStart; y: 0.5 }
                PathCubic {
                    control1X: backplateLayer.cMid; control1Y: 0.5
                    control2X: backplateLayer.cMid; control2Y: backplateLayer.yTopR + 0.5
                    x: backplateLayer.cEnd; y: backplateLayer.yTopR + 0.5
                }
                PathLine { x: backplateLayer.xR - backplateLayer.r; y: backplateLayer.yTopR + 0.5 }
                PathArc {
                    x: backplateLayer.xR - 0.5; y: backplateLayer.yTopR + backplateLayer.r
                    radiusX: Math.max(1, backplateLayer.r - 0.5); radiusY: Math.max(1, backplateLayer.r - 0.5)
                }
                PathLine { x: backplateLayer.xR - 0.5; y: atlas.backplateH - backplateLayer.r }
                PathArc {
                    x: backplateLayer.xR - backplateLayer.r; y: atlas.backplateH - 0.5
                    radiusX: Math.max(1, backplateLayer.r - 0.5); radiusY: Math.max(1, backplateLayer.r - 0.5)
                }
                PathLine { x: backplateLayer.xL + backplateLayer.r; y: atlas.backplateH - 0.5 }
                PathArc {
                    x: backplateLayer.xL + 0.5; y: atlas.backplateH - backplateLayer.r
                    radiusX: Math.max(1, backplateLayer.r - 0.5); radiusY: Math.max(1, backplateLayer.r - 0.5)
                }
                PathLine { x: backplateLayer.xL + 0.5; y: backplateLayer.r }
            }

            // 浅色模式背板顶部内高光线（位于 1px 外轮廓发丝边内侧）
            ShapePath {
                fillColor: "transparent"
                strokeColor: atlas.dark ? "transparent" : "#64FFFFFF"
                strokeWidth: atlas.dark ? 0 : 1.0
                capStyle: ShapePath.RoundCap
                startX: backplateLayer.xL + 1.25
                startY: backplateLayer.r
                PathArc {
                    x: backplateLayer.xL + backplateLayer.r; y: 1.25
                    radiusX: Math.max(1, backplateLayer.r - 1.25); radiusY: Math.max(1, backplateLayer.r - 1.25)
                }
                PathLine { x: backplateLayer.cStart; y: 1.25 }
                PathCubic {
                    control1X: backplateLayer.cMid; control1Y: 1.25
                    control2X: backplateLayer.cMid; control2Y: backplateLayer.yTopR + 1.25
                    x: backplateLayer.cEnd; y: backplateLayer.yTopR + 1.25
                }
                PathLine { x: backplateLayer.xR - backplateLayer.r; y: backplateLayer.yTopR + 1.25 }
                PathArc {
                    x: backplateLayer.xR - 1.25; y: backplateLayer.yTopR + backplateLayer.r
                    radiusX: Math.max(1, backplateLayer.r - 1.25); radiusY: Math.max(1, backplateLayer.r - 1.25)
                }
            }
        }
    }

    // 2) 前景磨砂玻璃袋右侧高舌 S 曲线纯白 Alpha 轮廓蒙版（单通道 Alpha 削减 75% FBO 显存与带宽）
    Item {
        id: frontMaskLayer
        width: atlas.stageW
        height: atlas.frontH
        visible: false
        layer.enabled: atlas.ready
        layer.format: ShaderEffectSource.Alpha
        layer.smooth: true
        layer.textureSize: atlas.frontTexSize

        readonly property real leftStepY: 22 * atlas.s
        readonly property real rTop: Math.min(24 * atlas.s, atlas.stageW * 0.12, Math.max(2, atlas.frontH - leftStepY) * 0.35)
        readonly property real rBot: Math.min(28 * atlas.s, atlas.stageW * 0.14, atlas.frontH * 0.35)
        readonly property real curveStartX: 114 * atlas.s
        readonly property real curveMidX: 140 * atlas.s
        readonly property real curveEndX: 166 * atlas.s

        Shape {
            anchors.fill: parent
            preferredRendererType: Shape.CurveRenderer

            ShapePath {
                fillColor: "#FFFFFF"
                strokeColor: "transparent"
                strokeWidth: 0
                startX: 0
                startY: frontMaskLayer.leftStepY + frontMaskLayer.rTop
                PathArc {
                    x: frontMaskLayer.rTop; y: frontMaskLayer.leftStepY
                    radiusX: frontMaskLayer.rTop; radiusY: frontMaskLayer.rTop
                }
                PathLine { x: frontMaskLayer.curveStartX; y: frontMaskLayer.leftStepY }
                PathCubic {
                    control1X: frontMaskLayer.curveMidX; control1Y: frontMaskLayer.leftStepY
                    control2X: frontMaskLayer.curveMidX; control2Y: 0
                    x: frontMaskLayer.curveEndX; y: 0
                }
                PathLine { x: atlas.stageW - frontMaskLayer.rTop; y: 0 }
                PathArc {
                    x: atlas.stageW; y: frontMaskLayer.rTop
                    radiusX: frontMaskLayer.rTop; radiusY: frontMaskLayer.rTop
                }
                PathLine { x: atlas.stageW; y: atlas.frontH - frontMaskLayer.rBot }
                PathArc {
                    x: atlas.stageW - frontMaskLayer.rBot; y: atlas.frontH
                    radiusX: frontMaskLayer.rBot; radiusY: frontMaskLayer.rBot
                }
                PathLine { x: frontMaskLayer.rBot; y: atlas.frontH }
                PathArc {
                    x: 0; y: atlas.frontH - frontMaskLayer.rBot
                    radiusX: frontMaskLayer.rBot; radiusY: frontMaskLayer.rBot
                }
                PathLine { x: 0; y: frontMaskLayer.leftStepY + frontMaskLayer.rTop }
            }
        }
    }

    // 3) 前景玻璃袋双通道 RGBA 边缘蒙版（R=外轮廓 1px 发丝边，G=内倒角高光与顶部柔光晕，全网格共享单张离屏图集）
    Item {
        id: frontOverlayLayer
        width: atlas.stageW
        height: atlas.frontH
        visible: false
        layer.enabled: atlas.ready
        layer.smooth: true
        layer.textureSize: atlas.frontTexSize

        readonly property real leftStepY: frontMaskLayer.leftStepY
        readonly property real rTop: frontMaskLayer.rTop
        readonly property real rBot: frontMaskLayer.rBot
        readonly property real curveStartX: frontMaskLayer.curveStartX
        readonly property real curveMidX: frontMaskLayer.curveMidX
        readonly property real curveEndX: frontMaskLayer.curveEndX

        Shape {
            anchors.fill: parent
            preferredRendererType: Shape.CurveRenderer

            // Path 1 (最先绘制): 顶部克制柔和内倒角微光（G 通道，内缩 1.9px，避免厚重白边）
            ShapePath {
                fillColor: "transparent"
                strokeColor: "#2800FF00"
                strokeWidth: Math.max(1.4, 2.0 * atlas.s)
                capStyle: ShapePath.RoundCap
                startX: 1.9
                startY: frontOverlayLayer.leftStepY + frontOverlayLayer.rTop
                PathArc {
                    x: frontOverlayLayer.rTop; y: frontOverlayLayer.leftStepY + 1.9
                    radiusX: Math.max(1, frontOverlayLayer.rTop - 1.9); radiusY: Math.max(1, frontOverlayLayer.rTop - 1.9)
                }
                PathLine { x: frontOverlayLayer.curveStartX; y: frontOverlayLayer.leftStepY + 1.9 }
                PathCubic {
                    control1X: frontOverlayLayer.curveMidX; control1Y: frontOverlayLayer.leftStepY + 1.9
                    control2X: frontOverlayLayer.curveMidX; control2Y: 1.9
                    x: frontOverlayLayer.curveEndX; y: 1.9
                }
                PathLine { x: atlas.stageW - frontOverlayLayer.rTop; y: 1.9 }
                PathArc {
                    x: atlas.stageW - 1.9; y: frontOverlayLayer.rTop
                    radiusX: Math.max(1, frontOverlayLayer.rTop - 1.9); radiusY: Math.max(1, frontOverlayLayer.rTop - 1.9)
                }
            }

            // Path 2 (第二层): 全闭合连续玻璃内倒角高光棱线（G 通道，内缩 1.25px，零生硬断头）
            ShapePath {
                fillColor: "transparent"
                strokeColor: "#FF00FF00"
                strokeWidth: Math.max(0.85, 1.0 * atlas.s)
                startX: 1.25
                startY: frontOverlayLayer.leftStepY + frontOverlayLayer.rTop
                PathArc {
                    x: frontOverlayLayer.rTop; y: frontOverlayLayer.leftStepY + 1.25
                    radiusX: Math.max(1, frontOverlayLayer.rTop - 1.25); radiusY: Math.max(1, frontOverlayLayer.rTop - 1.25)
                }
                PathLine { x: frontOverlayLayer.curveStartX; y: frontOverlayLayer.leftStepY + 1.25 }
                PathCubic {
                    control1X: frontOverlayLayer.curveMidX; control1Y: frontOverlayLayer.leftStepY + 1.25
                    control2X: frontOverlayLayer.curveMidX; control2Y: 1.25
                    x: frontOverlayLayer.curveEndX; y: 1.25
                }
                PathLine { x: atlas.stageW - frontOverlayLayer.rTop; y: 1.25 }
                PathArc {
                    x: atlas.stageW - 1.25; y: frontOverlayLayer.rTop
                    radiusX: Math.max(1, frontOverlayLayer.rTop - 1.25); radiusY: Math.max(1, frontOverlayLayer.rTop - 1.25)
                }
                PathLine { x: atlas.stageW - 1.25; y: atlas.frontH - frontOverlayLayer.rBot }
                PathArc {
                    x: atlas.stageW - frontOverlayLayer.rBot; y: atlas.frontH - 1.25
                    radiusX: Math.max(1, frontOverlayLayer.rBot - 1.25); radiusY: Math.max(1, frontOverlayLayer.rBot - 1.25)
                }
                PathLine { x: frontOverlayLayer.rBot; y: atlas.frontH - 1.25 }
                PathArc {
                    x: 1.25; y: atlas.frontH - frontOverlayLayer.rBot
                    radiusX: Math.max(1, frontOverlayLayer.rBot - 1.25); radiusY: Math.max(1, frontOverlayLayer.rBot - 1.25)
                }
                PathLine { x: 1.25; y: frontOverlayLayer.leftStepY + frontOverlayLayer.rTop }
            }

            // Path 3 (最顶层绘制，确保不被 G 通道混合衰减): 全闭合 1px 利落外轮廓发丝边（R 通道，内缩 0.5px）
            ShapePath {
                fillColor: "transparent"
                strokeColor: "#FFFF0000"
                strokeWidth: 1.0
                startX: 0.5
                startY: frontOverlayLayer.leftStepY + frontOverlayLayer.rTop
                PathArc {
                    x: frontOverlayLayer.rTop; y: frontOverlayLayer.leftStepY + 0.5
                    radiusX: Math.max(1, frontOverlayLayer.rTop - 0.5); radiusY: Math.max(1, frontOverlayLayer.rTop - 0.5)
                }
                PathLine { x: frontOverlayLayer.curveStartX; y: frontOverlayLayer.leftStepY + 0.5 }
                PathCubic {
                    control1X: frontOverlayLayer.curveMidX; control1Y: frontOverlayLayer.leftStepY + 0.5
                    control2X: frontOverlayLayer.curveMidX; control2Y: 0.5
                    x: frontOverlayLayer.curveEndX; y: 0.5
                }
                PathLine { x: atlas.stageW - frontOverlayLayer.rTop; y: 0.5 }
                PathArc {
                    x: atlas.stageW - 0.5; y: frontOverlayLayer.rTop
                    radiusX: Math.max(1, frontOverlayLayer.rTop - 0.5); radiusY: Math.max(1, frontOverlayLayer.rTop - 0.5)
                }
                PathLine { x: atlas.stageW - 0.5; y: atlas.frontH - frontOverlayLayer.rBot }
                PathArc {
                    x: atlas.stageW - frontOverlayLayer.rBot; y: atlas.frontH - 0.5
                    radiusX: Math.max(1, frontOverlayLayer.rBot - 0.5); radiusY: Math.max(1, frontOverlayLayer.rBot - 0.5)
                }
                PathLine { x: frontOverlayLayer.rBot; y: atlas.frontH - 0.5 }
                PathArc {
                    x: 0.5; y: atlas.frontH - frontOverlayLayer.rBot
                    radiusX: Math.max(1, frontOverlayLayer.rBot - 0.5); radiusY: Math.max(1, frontOverlayLayer.rBot - 0.5)
                }
                PathLine { x: 0.5; y: frontOverlayLayer.leftStepY + frontOverlayLayer.rTop }
            }
        }
    }
}
