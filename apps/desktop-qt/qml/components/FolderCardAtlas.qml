// FolderCardAtlas.qml — Atelier 精装画册透视文件夹共享矢量图集（全网格仅一份 CurveRenderer 离屏缓存，滚动期零重绘）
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
    readonly property real bottomPad: Math.round(10 * atlas.s)
    readonly property real folderBottom: Math.max(4, atlas.stageH - atlas.bottomPad)
    readonly property real backplateY: Math.round(14 * atlas.s)
    readonly property real backplateH: Math.max(2, atlas.folderBottom - atlas.backplateY)
    readonly property real frontY: Math.round(124 * atlas.s)
    readonly property real frontH: Math.max(2, atlas.folderBottom - atlas.frontY)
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

    // 1) 经典单左舌建筑级中性背板（内缩于前袋两侧以承托外露画片，浅色珍珠铝 / 深色曜石炭）
    Item {
        id: backplateLayer
        width: atlas.stageW
        height: atlas.backplateH
        visible: false
        layer.enabled: atlas.ready
        layer.smooth: true
        layer.textureSize: atlas.backTexSize

        readonly property real inset: Math.max(3, Math.round(6 * atlas.s))
        readonly property real xL: inset
        readonly property real xR: atlas.stageW - inset
        readonly property real yShoulder: Math.round(24 * atlas.s)
        readonly property real rTab: Math.min(18 * atlas.s, (xR - xL) * 0.14, atlas.backplateH * 0.15)
        readonly property real rShoulder: Math.min(16 * atlas.s, (xR - xL) * 0.14, Math.max(2, atlas.backplateH - yShoulder) * 0.18)
        readonly property real rBot: Math.min(22 * atlas.s, (xR - xL) * 0.16, atlas.backplateH * 0.22)
        readonly property real cStart: Math.max(xL + rTab + 4, xL + Math.round(96 * atlas.s))
        readonly property real cEnd: Math.min(xR - rShoulder - 4, xL + Math.round(138 * atlas.s))
        readonly property real cMid: (cStart + cEnd) * 0.5

        Shape {
            anchors.fill: parent
            preferredRendererType: Shape.CurveRenderer

            // 零偏色中性背板主体（上部清晰标签面 -> 中下部柔和内腔景深，浅色增强轮廓识别度）
            ShapePath {
                strokeColor: "transparent"
                strokeWidth: 0
                fillGradient: LinearGradient {
                    x1: 0; y1: 0
                    x2: 0; y2: atlas.backplateH
                    GradientStop { position: 0.00; color: atlas.dark ? "#2E2E37" : "#E0E1E9" }
                    GradientStop { position: 0.30; color: atlas.dark ? "#23232B" : "#D4D6E0" }
                    GradientStop { position: 0.72; color: atlas.dark ? "#1A1A21" : "#C8CAD6" }
                    GradientStop { position: 1.00; color: atlas.dark ? "#141419" : "#BEC1CE" }
                }
                startX: backplateLayer.xL
                startY: backplateLayer.rTab
                PathArc {
                    x: backplateLayer.xL + backplateLayer.rTab; y: 0
                    radiusX: backplateLayer.rTab; radiusY: backplateLayer.rTab
                }
                PathLine { x: backplateLayer.cStart; y: 0 }
                PathCubic {
                    control1X: backplateLayer.cMid; control1Y: 0
                    control2X: backplateLayer.cMid; control2Y: backplateLayer.yShoulder
                    x: backplateLayer.cEnd; y: backplateLayer.yShoulder
                }
                PathLine { x: backplateLayer.xR - backplateLayer.rShoulder; y: backplateLayer.yShoulder }
                PathArc {
                    x: backplateLayer.xR; y: backplateLayer.yShoulder + backplateLayer.rShoulder
                    radiusX: backplateLayer.rShoulder; radiusY: backplateLayer.rShoulder
                }
                PathLine { x: backplateLayer.xR; y: atlas.backplateH - backplateLayer.rBot }
                PathArc {
                    x: backplateLayer.xR - backplateLayer.rBot; y: atlas.backplateH
                    radiusX: backplateLayer.rBot; radiusY: backplateLayer.rBot
                }
                PathLine { x: backplateLayer.xL + backplateLayer.rBot; y: atlas.backplateH }
                PathArc {
                    x: backplateLayer.xL; y: atlas.backplateH - backplateLayer.rBot
                    radiusX: backplateLayer.rBot; radiusY: backplateLayer.rBot
                }
                PathLine { x: backplateLayer.xL; y: backplateLayer.rTab }
            }

            // 顶部细微内倒角高光棱线
            ShapePath {
                fillColor: "transparent"
                strokeColor: atlas.dark ? "#2EFFFFFF" : "#B4FFFFFF"
                strokeWidth: 1.0
                capStyle: ShapePath.RoundCap
                startX: backplateLayer.xL + 1.4
                startY: backplateLayer.rTab
                PathArc {
                    x: backplateLayer.xL + backplateLayer.rTab; y: 1.4
                    radiusX: Math.max(1, backplateLayer.rTab - 1.4); radiusY: Math.max(1, backplateLayer.rTab - 1.4)
                }
                PathLine { x: backplateLayer.cStart; y: 1.4 }
                PathCubic {
                    control1X: backplateLayer.cMid; control1Y: 1.4
                    control2X: backplateLayer.cMid; control2Y: backplateLayer.yShoulder + 1.4
                    x: backplateLayer.cEnd; y: backplateLayer.yShoulder + 1.4
                }
                PathLine { x: backplateLayer.xR - backplateLayer.rShoulder; y: backplateLayer.yShoulder + 1.4 }
                PathArc {
                    x: backplateLayer.xR - 1.4; y: backplateLayer.yShoulder + backplateLayer.rShoulder
                    radiusX: Math.max(1, backplateLayer.rShoulder - 1.4); radiusY: Math.max(1, backplateLayer.rShoulder - 1.4)
                }
            }

            // 利落 1px 外轮廓建筑发丝边
            ShapePath {
                fillColor: "transparent"
                strokeColor: atlas.dark ? "#22FFFFFF" : "#22121218"
                strokeWidth: 1.0
                startX: backplateLayer.xL + 0.5
                startY: backplateLayer.rTab
                PathArc {
                    x: backplateLayer.xL + backplateLayer.rTab; y: 0.5
                    radiusX: Math.max(1, backplateLayer.rTab - 0.5); radiusY: Math.max(1, backplateLayer.rTab - 0.5)
                }
                PathLine { x: backplateLayer.cStart; y: 0.5 }
                PathCubic {
                    control1X: backplateLayer.cMid; control1Y: 0.5
                    control2X: backplateLayer.cMid; control2Y: backplateLayer.yShoulder + 0.5
                    x: backplateLayer.cEnd; y: backplateLayer.yShoulder + 0.5
                }
                PathLine { x: backplateLayer.xR - backplateLayer.rShoulder; y: backplateLayer.yShoulder + 0.5 }
                PathArc {
                    x: backplateLayer.xR - 0.5; y: backplateLayer.yShoulder + backplateLayer.rShoulder
                    radiusX: Math.max(1, backplateLayer.rShoulder - 0.5); radiusY: Math.max(1, backplateLayer.rShoulder - 0.5)
                }
                PathLine { x: backplateLayer.xR - 0.5; y: atlas.backplateH - backplateLayer.rBot }
                PathArc {
                    x: backplateLayer.xR - backplateLayer.rBot; y: atlas.backplateH - 0.5
                    radiusX: Math.max(1, backplateLayer.rBot - 0.5); radiusY: Math.max(1, backplateLayer.rBot - 0.5)
                }
                PathLine { x: backplateLayer.xL + backplateLayer.rBot; y: atlas.backplateH - 0.5 }
                PathArc {
                    x: backplateLayer.xL + 0.5; y: atlas.backplateH - backplateLayer.rBot
                    radiusX: Math.max(1, backplateLayer.rBot - 0.5); radiusY: Math.max(1, backplateLayer.rBot - 0.5)
                }
                PathLine { x: backplateLayer.xL + 0.5; y: backplateLayer.rTab }
            }
        }
    }

    // 2) 前景缎面磨砂玻璃袋纯白 Alpha 轮廓蒙版（居中精密浅弧指槽，端庄对称、零视觉冲突）
    Item {
        id: frontMaskLayer
        width: atlas.stageW
        height: atlas.frontH
        visible: false
        layer.enabled: atlas.ready
        layer.format: ShaderEffectSource.Alpha
        layer.smooth: true
        layer.textureSize: atlas.frontTexSize

        readonly property real rTop: Math.min(18 * atlas.s, atlas.stageW * 0.10, atlas.frontH * 0.24)
        readonly property real rBot: Math.min(24 * atlas.s, atlas.stageW * 0.13, atlas.frontH * 0.32)
        readonly property real midX: atlas.stageW * 0.5
        readonly property real notchHalfW: Math.min(54 * atlas.s, Math.max(10 * atlas.s, (atlas.stageW - rTop * 2) * 0.30))
        readonly property real notchL: midX - notchHalfW
        readonly property real notchR: midX + notchHalfW
        readonly property real notchDepth: Math.min(9.5 * atlas.s, atlas.frontH * 0.10)
        readonly property real ctrl: notchHalfW * 0.46

        Shape {
            anchors.fill: parent
            preferredRendererType: Shape.CurveRenderer

            ShapePath {
                fillColor: "#FFFFFF"
                strokeColor: "transparent"
                strokeWidth: 0
                startX: 0
                startY: frontMaskLayer.rTop
                PathArc {
                    x: frontMaskLayer.rTop; y: 0
                    radiusX: frontMaskLayer.rTop; radiusY: frontMaskLayer.rTop
                }
                PathLine { x: frontMaskLayer.notchL; y: 0 }
                PathCubic {
                    control1X: frontMaskLayer.notchL + frontMaskLayer.ctrl; control1Y: 0
                    control2X: frontMaskLayer.midX - frontMaskLayer.ctrl; control2Y: frontMaskLayer.notchDepth
                    x: frontMaskLayer.midX; y: frontMaskLayer.notchDepth
                }
                PathCubic {
                    control1X: frontMaskLayer.midX + frontMaskLayer.ctrl; control1Y: frontMaskLayer.notchDepth
                    control2X: frontMaskLayer.notchR - frontMaskLayer.ctrl; control2Y: 0
                    x: frontMaskLayer.notchR; y: 0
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
                PathLine { x: 0; y: frontMaskLayer.rTop }
            }
        }
    }

    // 3) 前景玻璃袋三通道精密边缘图（B=底沿柔反光，G=顶沿与浅弧指槽 1px 切面折射高光，R=全周 1px 利落发丝边）
    Item {
        id: frontOverlayLayer
        width: atlas.stageW
        height: atlas.frontH
        visible: false
        layer.enabled: atlas.ready
        layer.smooth: true
        layer.textureSize: atlas.frontTexSize

        readonly property real rTop: frontMaskLayer.rTop
        readonly property real rBot: frontMaskLayer.rBot
        readonly property real midX: frontMaskLayer.midX
        readonly property real notchL: frontMaskLayer.notchL
        readonly property real notchR: frontMaskLayer.notchR
        readonly property real notchDepth: frontMaskLayer.notchDepth
        readonly property real ctrl: frontMaskLayer.ctrl

        Shape {
            anchors.fill: parent
            preferredRendererType: Shape.CurveRenderer

            // Path 1 (B 通道): 底沿微弱环境反光（内缩 1.45px）
            ShapePath {
                fillColor: "transparent"
                strokeColor: "#FF0000FF"
                strokeWidth: 1.0
                capStyle: ShapePath.RoundCap
                startX: atlas.stageW - 1.45
                startY: atlas.frontH - frontOverlayLayer.rBot
                PathArc {
                    x: atlas.stageW - frontOverlayLayer.rBot; y: atlas.frontH - 1.45
                    radiusX: Math.max(1, frontOverlayLayer.rBot - 1.45); radiusY: Math.max(1, frontOverlayLayer.rBot - 1.45)
                }
                PathLine { x: frontOverlayLayer.rBot; y: atlas.frontH - 1.45 }
                PathArc {
                    x: 1.45; y: atlas.frontH - frontOverlayLayer.rBot
                    radiusX: Math.max(1, frontOverlayLayer.rBot - 1.45); radiusY: Math.max(1, frontOverlayLayer.rBot - 1.45)
                }
            }

            // Path 2 (G 通道): 顶沿与居中浅弧指槽 1px 精密玻璃切面高光（内缩 1.45px，彻底摒弃厚重双框塑料边）
            ShapePath {
                fillColor: "transparent"
                strokeColor: "#FF00FF00"
                strokeWidth: Math.max(1.0, 1.15 * atlas.s)
                capStyle: ShapePath.RoundCap
                startX: 1.45
                startY: frontOverlayLayer.rTop
                PathArc {
                    x: frontOverlayLayer.rTop; y: 1.45
                    radiusX: Math.max(1, frontOverlayLayer.rTop - 1.45); radiusY: Math.max(1, frontOverlayLayer.rTop - 1.45)
                }
                PathLine { x: frontOverlayLayer.notchL; y: 1.45 }
                PathCubic {
                    control1X: frontOverlayLayer.notchL + frontOverlayLayer.ctrl; control1Y: 1.45
                    control2X: frontOverlayLayer.midX - frontOverlayLayer.ctrl; control2Y: frontOverlayLayer.notchDepth + 1.45
                    x: frontOverlayLayer.midX; y: frontOverlayLayer.notchDepth + 1.45
                }
                PathCubic {
                    control1X: frontOverlayLayer.midX + frontOverlayLayer.ctrl; control1Y: frontOverlayLayer.notchDepth + 1.45
                    control2X: frontOverlayLayer.notchR - frontOverlayLayer.ctrl; control2Y: 1.45
                    x: frontOverlayLayer.notchR; y: 1.45
                }
                PathLine { x: atlas.stageW - frontOverlayLayer.rTop; y: 1.45 }
                PathArc {
                    x: atlas.stageW - 1.45; y: frontOverlayLayer.rTop
                    radiusX: Math.max(1, frontOverlayLayer.rTop - 1.45); radiusY: Math.max(1, frontOverlayLayer.rTop - 1.45)
                }
            }

            // Path 3 (R 通道，最顶层绘制避免混合衰减): 全周闭合 1px 建筑发丝外框（内缩 0.5px）
            ShapePath {
                fillColor: "transparent"
                strokeColor: "#FFFF0000"
                strokeWidth: 1.0
                startX: 0.5
                startY: frontOverlayLayer.rTop
                PathArc {
                    x: frontOverlayLayer.rTop; y: 0.5
                    radiusX: Math.max(1, frontOverlayLayer.rTop - 0.5); radiusY: Math.max(1, frontOverlayLayer.rTop - 0.5)
                }
                PathLine { x: frontOverlayLayer.notchL; y: 0.5 }
                PathCubic {
                    control1X: frontOverlayLayer.notchL + frontOverlayLayer.ctrl; control1Y: 0.5
                    control2X: frontOverlayLayer.midX - frontOverlayLayer.ctrl; control2Y: frontOverlayLayer.notchDepth + 0.5
                    x: frontOverlayLayer.midX; y: frontOverlayLayer.notchDepth + 0.5
                }
                PathCubic {
                    control1X: frontOverlayLayer.midX + frontOverlayLayer.ctrl; control1Y: frontOverlayLayer.notchDepth + 0.5
                    control2X: frontOverlayLayer.notchR - frontOverlayLayer.ctrl; control2Y: 0.5
                    x: frontOverlayLayer.notchR; y: 0.5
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
                PathLine { x: 0.5; y: frontOverlayLayer.rTop }
            }
        }
    }
}
