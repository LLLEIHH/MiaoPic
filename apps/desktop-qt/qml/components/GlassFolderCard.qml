// GlassFolderCard.qml — 磨砂玻璃拟物文件夹卡片（纯浅/深默认配色 + 固定标题与目录树同色圆点 + 零嵌套 FBO 稳定缩略图）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Effects
import QtQuick.Shapes
import MiaoPic

Item {
    id: card

    property string folderId: ""
    property string folderName: "文件夹"
    property string folderColor: ""
    property int assetCount: 0
    property int totalCount: 0
    property int childFolderCount: 0
    property var samples: []

    signal clicked(string folderId)
    signal contextMenuRequested(string folderId, string folderName, string folderColor, Item anchorItem, real localX, real localY)

    readonly property bool hasCustomColor: card.folderColor.length > 0
    // 名称前圆点严格跟随左侧文件夹树图标颜色（有自定义颜色用自定义色，默认用 Theme.textSecondary）
    readonly property color treeDotColor: card.hasCustomColor ? card.folderColor : Theme.textSecondary

    // 基准比例 340 × 272（外加顶部 28*s 悬停扇形纸页预留空间，零裁切）
    readonly property real s: Math.max(0.45, width / 340.0)
    readonly property real topHeadroom: Math.round(28 * s)
    readonly property real stageW: width
    readonly property real stageH: Math.round(272 * s)
    readonly property real frontY: Math.round(74 * s)
    readonly property real frontH: Math.round(198 * s)

    implicitWidth: 216
    implicitHeight: topHeadroom + stageH + Math.round(10 * s)

    property bool hovered: false
    property bool backdropAnimating: false
    property int coverRetry: 0

    readonly property bool dark: Theme.isDark
    readonly property bool blurOn: AppShellController.glassBlurEnabled && card.visible && width > 10 && height > 10

    // 悬停叠页动画期间短时开启 live，其余时刻采用单帧延迟捕获，杜绝首次挂载 60fps 模糊风暴与黑帧捕获
    function scheduleStaticBackdrop(): void {
        if (!card.blurOn || AppShellController.galleryFastScrolling) {
            return
        }
        backdropOneShotTimer.restart()
    }

    function wakeBackdropForHover(): void {
        if (!card.blurOn || AppShellController.galleryFastScrolling) {
            return
        }
        card.backdropAnimating = true
        backdropSettleTimer.restart()
        frontBackdropCapture.scheduleUpdate()
    }

    Timer {
        id: backdropOneShotTimer
        interval: 32
        repeat: false
        onTriggered: {
            if (card.blurOn && !AppShellController.galleryFastScrolling) {
                frontBackdropCapture.scheduleUpdate()
            }
        }
    }

    Timer {
        id: backdropSettleTimer
        interval: 460
        repeat: false
        onTriggered: {
            card.backdropAnimating = false
            if (card.blurOn && !AppShellController.galleryFastScrolling) {
                frontBackdropCapture.scheduleUpdate()
            }
        }
    }

    Timer {
        id: coverRetryTimer
        interval: 260
        repeat: false
        onTriggered: {
            if (card.visible && card.coverUrl.length > 0 && backCoverImg.status === Image.Error && card.coverRetry < 1) {
                card.coverRetry = 1
            }
        }
    }

    Component.onCompleted: card.scheduleStaticBackdrop()
    onHoveredChanged: card.wakeBackdropForHover()
    onDarkChanged: card.scheduleStaticBackdrop()
    onStageWChanged: card.scheduleStaticBackdrop()
    onVisibleChanged: {
        if (card.visible) {
            card.scheduleStaticBackdrop()
        } else {
            card.backdropAnimating = false
            backdropSettleTimer.stop()
            backdropOneShotTimer.stop()
        }
    }
    onCoverUrlChanged: {
        card.coverRetry = 0
        coverRetryTimer.stop()
    }

    Connections {
        target: AppShellController
        function onGalleryFastScrollingChanged(): void {
            if (!AppShellController.galleryFastScrolling && card.visible) {
                card.scheduleStaticBackdrop()
            }
        }
    }

    function sampleThumbUrl(idx: int): string {
        if (!card.samples || idx < 0 || idx >= card.samples.length) return ""
        const item = card.samples[idx]
        if (!item || !item.thumbUrl) return ""
        const base = String(item.thumbUrl)
        if (base.length === 0) return ""
        const sep = base.indexOf("?") >= 0 ? "&" : "?"
        return base + sep + "tier=speed&bucket=384&prio=med"
    }

    function sampleName(idx: int): string {
        if (!card.samples || idx < 0 || idx >= card.samples.length) return ""
        const item = card.samples[idx]
        return (item && item.fileName) ? String(item.fileName) : ""
    }

    function sampleExt(idx: int): string {
        if (!card.samples || idx < 0 || idx >= card.samples.length) return ""
        const item = card.samples[idx]
        return (item && item.ext) ? String(item.ext) : ""
    }

    // 决定性轻量哈希（为内部叠放纸页赋予自然微偏与微倾）
    function hashFrac(seed: int): real {
        let h = 2166136261 ^ seed
        for (let i = 0; i < card.folderId.length; ++i) {
            h = Math.imul(h ^ card.folderId.charCodeAt(i), 16777619)
        }
        return ((h >>> 0) % 1000) / 1000.0
    }

    readonly property string coverUrl: card.sampleThumbUrl(0)
    readonly property int sampleLen: card.samples ? card.samples.length : 0
    readonly property var sheetItems: {
        const n = card.sampleLen
        if (n >= 4) {
            return [
                { thumb: card.sampleThumbUrl(3), name: card.sampleName(3), ext: card.sampleExt(3), hasArt: card.sampleThumbUrl(3).length > 0 },
                { thumb: card.sampleThumbUrl(2), name: card.sampleName(2), ext: card.sampleExt(2), hasArt: card.sampleThumbUrl(2).length > 0 },
                { thumb: card.sampleThumbUrl(1), name: card.sampleName(1), ext: card.sampleExt(1), hasArt: card.sampleThumbUrl(1).length > 0 }
            ]
        }
        if (n === 3) {
            return [
                { thumb: card.sampleThumbUrl(2), name: card.sampleName(2), ext: card.sampleExt(2), hasArt: card.sampleThumbUrl(2).length > 0 },
                { thumb: card.sampleThumbUrl(1), name: card.sampleName(1), ext: card.sampleExt(1), hasArt: card.sampleThumbUrl(1).length > 0 },
                { thumb: card.sampleThumbUrl(0), name: card.sampleName(0), ext: card.sampleExt(0), hasArt: card.sampleThumbUrl(0).length > 0 }
            ]
        }
        if (n === 2) {
            return [
                { thumb: "", name: "", ext: "", hasArt: false },
                { thumb: card.sampleThumbUrl(1), name: card.sampleName(1), ext: card.sampleExt(1), hasArt: card.sampleThumbUrl(1).length > 0 },
                { thumb: card.sampleThumbUrl(0), name: card.sampleName(0), ext: card.sampleExt(0), hasArt: card.sampleThumbUrl(0).length > 0 }
            ]
        }
        if (n === 1) {
            return [
                { thumb: "", name: "", ext: "", hasArt: false },
                { thumb: card.sampleThumbUrl(0), name: card.sampleName(0), ext: card.sampleExt(0), hasArt: card.sampleThumbUrl(0).length > 0 }
            ]
        }
        return [
            { thumb: "", name: "", ext: "", hasArt: false },
            { thumb: "", name: "", ext: "", hasArt: false }
        ]
    }

    readonly property string metaSummary: {
        if (card.childFolderCount > 0 && card.totalCount > 0) {
            return card.childFolderCount + " 个子目录 · " + card.totalCount + " 项"
        }
        if (card.childFolderCount > 0) {
            return card.childFolderCount + " 个子目录"
        }
        if (card.totalCount > 0) {
            return card.totalCount + " 项"
        }
        return "空文件夹"
    }

    // 主舞台容器（零鼠标 3D 倾斜、零波纹动效）
    Item {
        id: stageRoot
        x: 0
        y: 0
        width: card.stageW
        height: card.topHeadroom + card.stageH

        // ═════════ Layer 0: 轻量零 FBO 底部柔影（替代原先每卡独立 MultiEffect 模糊通道） ═════════
        Rectangle {
            x: Math.round(14 * card.s)
            y: card.topHeadroom + card.stageH - Math.round(16 * card.s)
            width: Math.max(10, card.stageW - Math.round(28 * card.s))
            height: Math.round(22 * card.s)
            radius: Math.round(11 * card.s)
            z: 0
            color: card.dark ? "#52000000" : "#18101218"
        }

        Rectangle {
            x: Math.round(24 * card.s)
            y: card.topHeadroom + card.stageH - Math.round(12 * card.s)
            width: Math.max(10, card.stageW - Math.round(48 * card.s))
            height: Math.round(14 * card.s)
            radius: Math.round(7 * card.s)
            z: 0
            color: card.dark ? "#70000000" : "#14101218"
        }

        // ═════════ Layer 1 + Layer 2: 玻璃背板 + 堆叠文件纸页（供前方磨砂玻璃按需折射采样） ═════════
        Item {
            id: behindGlassContainer
            x: 0
            y: 0
            width: card.stageW
            height: card.topHeadroom + card.stageH
            z: 2

            // --- 1A. 背板默认亮/暗渐变底（矢量原生渲染，0 FBO，绝不受文件夹树自定义色影响） ---
            Shape {
                x: 0
                y: card.topHeadroom
                width: card.stageW
                height: card.stageH
                preferredRendererType: Shape.CurveRenderer

                ShapePath {
                    strokeColor: "transparent"
                    strokeWidth: 0
                    fillGradient: LinearGradient {
                        x1: 0; y1: 0
                        x2: 0; y2: card.stageH
                        GradientStop { position: 0.0; color: card.dark ? "#2E2E35" : "#ECEEF2" }
                        GradientStop { position: 0.45; color: card.dark ? "#1F1E25" : "#DCE2EC" }
                        GradientStop { position: 1.0; color: card.dark ? "#121216" : "#E5E5EA" }
                    }
                    startX: 0
                    startY: 56 * card.s
                    PathArc { x: 22 * card.s; y: 34 * card.s; radiusX: 22 * card.s; radiusY: 22 * card.s }
                    PathLine { x: 146 * card.s; y: 34 * card.s }
                    PathCubic {
                        control1X: 170 * card.s; control1Y: 34 * card.s
                        control2X: 172 * card.s; control2Y: 0
                        x: 198 * card.s; y: 0
                    }
                    PathLine { x: 318 * card.s; y: 0 }
                    PathArc { x: 340 * card.s; y: 22 * card.s; radiusX: 22 * card.s; radiusY: 22 * card.s }
                    PathLine { x: 340 * card.s; y: 250 * card.s }
                    PathArc { x: 318 * card.s; y: 272 * card.s; radiusX: 22 * card.s; radiusY: 22 * card.s }
                    PathLine { x: 22 * card.s; y: 272 * card.s }
                    PathArc { x: 0; y: 250 * card.s; radiusX: 22 * card.s; radiusY: 22 * card.s }
                    PathLine { x: 0; y: 56 * card.s }
                }
            }

            // --- 1B. 背板真实封面图直采源（1×1 原生 QSGTexture，仅在有图且 Ready 时启用单层 Alpha 蒙版） ---
            Image {
                id: backCoverImg
                x: 0
                y: card.topHeadroom
                width: 1
                height: 1
                z: -10
                opacity: 0.001
                asynchronous: true
                cache: false
                smooth: true
                mipmap: false
                visible: card.visible && card.coverUrl.length > 0 && status === Image.Ready
                source: (card.visible && card.coverUrl.length > 0)
                    ? (card.coverRetry > 0 ? (card.coverUrl + "&retry=" + card.coverRetry) : card.coverUrl)
                    : ""
                onStatusChanged: {
                    if (status === Image.Ready) {
                        coverRetryTimer.stop()
                        card.scheduleStaticBackdrop()
                    } else if (status === Image.Error && card.visible && card.coverRetry < 1) {
                        coverRetryTimer.restart()
                    }
                }
            }

            Item {
                id: backMaskLayer
                x: 0
                y: card.topHeadroom
                width: card.stageW
                height: card.stageH
                visible: false
                layer.enabled: card.visible && backCoverImg.status === Image.Ready && width > 2 && height > 2
                layer.smooth: true
                layer.textureSize: Qt.size(Math.max(1, Math.ceil(width)), Math.max(1, Math.ceil(height)))

                Shape {
                    anchors.fill: parent
                    preferredRendererType: Shape.CurveRenderer

                    ShapePath {
                        fillColor: "#FFFFFF"
                        strokeColor: "transparent"
                        strokeWidth: 0
                        startX: 0
                        startY: 56 * card.s
                        PathArc { x: 22 * card.s; y: 34 * card.s; radiusX: 22 * card.s; radiusY: 22 * card.s }
                        PathLine { x: 146 * card.s; y: 34 * card.s }
                        PathCubic {
                            control1X: 170 * card.s; control1Y: 34 * card.s
                            control2X: 172 * card.s; control2Y: 0
                            x: 198 * card.s; y: 0
                        }
                        PathLine { x: 318 * card.s; y: 0 }
                        PathArc { x: 340 * card.s; y: 22 * card.s; radiusX: 22 * card.s; radiusY: 22 * card.s }
                        PathLine { x: 340 * card.s; y: 250 * card.s }
                        PathArc { x: 318 * card.s; y: 272 * card.s; radiusX: 22 * card.s; radiusY: 22 * card.s }
                        PathLine { x: 22 * card.s; y: 272 * card.s }
                        PathArc { x: 0; y: 250 * card.s; radiusX: 22 * card.s; radiusY: 22 * card.s }
                        PathLine { x: 0; y: 56 * card.s }
                    }
                }
            }

            ShaderEffect {
                visible: card.visible && card.coverUrl.length > 0 && backCoverImg.status === Image.Ready && width > 2 && height > 2
                x: 0
                y: card.topHeadroom
                width: card.stageW
                height: card.stageH
                property var source: backCoverImg
                property var maskSource: backMaskLayer
                property real srcWidth: Math.max(1, backCoverImg.implicitWidth)
                property real srcHeight: Math.max(1, backCoverImg.implicitHeight)
                property real dstWidth: width
                property real dstHeight: height
                fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/alpha_mask.frag.qsb"
            }

            // 背板顶光柔压与极细外轮廓（零 FBO）
            Shape {
                x: 0
                y: card.topHeadroom
                width: card.stageW
                height: card.stageH
                preferredRendererType: Shape.CurveRenderer

                ShapePath {
                    strokeColor: card.dark ? "#22FFFFFF" : "#14101218"
                    strokeWidth: 1.0
                    fillGradient: LinearGradient {
                        x1: 0; y1: 0
                        x2: 0; y2: card.stageH
                        GradientStop { position: 0.0; color: card.dark ? "#24FFFFFF" : "#34FFFFFF" }
                        GradientStop { position: 0.28; color: "#00FFFFFF" }
                        GradientStop { position: 1.0; color: card.dark ? "#40000000" : "#10000000" }
                    }
                    startX: 0
                    startY: 56 * card.s
                    PathArc { x: 22 * card.s; y: 34 * card.s; radiusX: 22 * card.s; radiusY: 22 * card.s }
                    PathLine { x: 146 * card.s; y: 34 * card.s }
                    PathCubic {
                        control1X: 170 * card.s; control1Y: 34 * card.s
                        control2X: 172 * card.s; control2Y: 0
                        x: 198 * card.s; y: 0
                    }
                    PathLine { x: 318 * card.s; y: 0 }
                    PathArc { x: 340 * card.s; y: 22 * card.s; radiusX: 22 * card.s; radiusY: 22 * card.s }
                    PathLine { x: 340 * card.s; y: 250 * card.s }
                    PathArc { x: 318 * card.s; y: 272 * card.s; radiusX: 22 * card.s; radiusY: 22 * card.s }
                    PathLine { x: 22 * card.s; y: 272 * card.s }
                    PathArc { x: 0; y: 250 * card.s; radiusX: 22 * card.s; radiusY: 22 * card.s }
                    PathLine { x: 0; y: 56 * card.s }
                }
            }

            // --- 2. 内部堆叠预览页（直采 Image 原生 QSGTexture + 单通道分析式 SDF 着色器，0 离屏 FBO，彻底根治缩略图变黑） ---
            Item {
                id: filesPocketClip
                x: -Math.round(28 * card.s)
                y: 0
                width: card.stageW + Math.round(56 * card.s)
                height: card.topHeadroom + card.stageH - Math.round(12 * card.s)
                clip: true

                Repeater {
                    model: card.sheetItems

                    delegate: Item {
                        id: sheetDelegate
                        required property int index
                        required property var modelData

                        property int artRetry: 0
                        readonly property bool hasArt: Boolean(sheetDelegate.modelData && sheetDelegate.modelData.hasArt)
                        readonly property string baseThumbUrl: (sheetDelegate.modelData && sheetDelegate.modelData.thumb)
                            ? String(sheetDelegate.modelData.thumb) : ""
                        readonly property int count: card.sheetItems.length
                        readonly property real slot: count <= 1 ? 0.0 : (index / (count - 1)) * 2.0 - 1.0
                        readonly property int depth: count - 1 - index
                        readonly property real jx: (card.hashFrac(index * 17 + 3) - 0.5) * 9.0 * card.s
                        readonly property real jr: (card.hashFrac(index * 31 + 11) - 0.5) * 3.0

                        readonly property real targetLift: card.hovered ? (-20 * card.s) : (16 * card.s)
                        readonly property real targetSpread: card.hovered ? (10 * card.s) : (2.5 * card.s)
                        readonly property real targetFan: card.hovered ? 3.0 : 0.85
                        readonly property real targetStack: card.hovered ? (10 * card.s) : (12 * card.s)

                        readonly property real padPx: 4.0
                        readonly property real innerW: Math.round(268 * card.s)
                        readonly property real innerH: Math.round(176 * card.s)
                        readonly property real baseX: Math.round(28 * card.s) + Math.round(36 * card.s) - padPx
                        readonly property real baseY: card.topHeadroom + Math.round(78 * card.s) - padPx

                        width: innerW + padPx * 2
                        height: innerH + padPx * 2
                        z: index + 1

                        x: baseX + jx + slot * targetSpread
                        y: baseY + targetLift - depth * targetStack

                        onBaseThumbUrlChanged: {
                            sheetDelegate.artRetry = 0
                            sheetRetryTimer.stop()
                        }

                        Timer {
                            id: sheetRetryTimer
                            interval: 260
                            repeat: false
                            onTriggered: {
                                if (card.visible && sheetDelegate.hasArt && sheetArtImg.status === Image.Error && sheetDelegate.artRetry < 1) {
                                    sheetDelegate.artRetry = 1
                                }
                            }
                        }

                        Behavior on x {
                            NumberAnimation {
                                duration: 360 + sheetDelegate.depth * 30
                                easing.type: Easing.OutCubic
                            }
                        }
                        Behavior on y {
                            NumberAnimation {
                                duration: 380 + sheetDelegate.depth * 30
                                easing.type: Easing.OutCubic
                            }
                        }

                        transform: Rotation {
                            origin.x: sheetDelegate.width * 0.5
                            origin.y: sheetDelegate.height - sheetDelegate.padPx
                            angle: sheetDelegate.jr + sheetDelegate.slot * sheetDelegate.targetFan
                            Behavior on angle {
                                NumberAnimation {
                                    duration: 380 + sheetDelegate.depth * 30
                                    easing.type: Easing.OutCubic
                                }
                            }
                        }

                        // 零 FBO 原生纹理源（对齐 MasonryCardItem 稳定管线）
                        Image {
                            id: sheetArtImg
                            x: 0
                            y: 0
                            width: 1
                            height: 1
                            z: -10
                            opacity: 0.001
                            asynchronous: true
                            cache: false
                            smooth: true
                            mipmap: false
                            visible: card.visible && sheetDelegate.hasArt && status === Image.Ready
                            source: (card.visible && sheetDelegate.hasArt)
                                ? (sheetDelegate.artRetry > 0
                                    ? (sheetDelegate.baseThumbUrl + "&retry=" + sheetDelegate.artRetry)
                                    : sheetDelegate.baseThumbUrl)
                                : ""
                            onStatusChanged: {
                                if (status === Image.Ready) {
                                    sheetRetryTimer.stop()
                                    card.scheduleStaticBackdrop()
                                } else if (status === Image.Error && card.visible && sheetDelegate.artRetry < 1) {
                                    sheetRetryTimer.restart()
                                }
                            }
                        }

                        // 纸页衬底与空目录骨架（无图或解码中稳态展示，绝不变黑）
                        Rectangle {
                            visible: !sheetDelegate.hasArt || sheetArtImg.status !== Image.Ready
                            x: sheetDelegate.padPx
                            y: sheetDelegate.padPx
                            width: sheetDelegate.innerW
                            height: sheetDelegate.innerH
                            radius: Math.max(4, Math.round(14 * card.s))
                            border.width: 1
                            border.color: card.dark ? "#1EFFFFFF" : "#18101218"
                            antialiasing: true
                            gradient: Gradient {
                                GradientStop { position: 0.0; color: card.dark ? "#2E2E33" : "#FFFFFF" }
                                GradientStop { position: 1.0; color: card.dark ? "#1C1C20" : "#F2F2F0" }
                            }

                            Column {
                                visible: !sheetDelegate.hasArt
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.top: parent.top
                                anchors.leftMargin: Math.round(14 * card.s)
                                anchors.rightMargin: Math.round(14 * card.s)
                                anchors.topMargin: Math.round(16 * card.s)
                                spacing: Math.max(4, Math.round(8 * card.s))

                                Rectangle {
                                    width: parent.width * 0.62
                                    height: Math.max(4, Math.round(7 * card.s))
                                    radius: height * 0.5
                                    color: card.dark ? "#28FFFFFF" : "#2218181B"
                                }
                                Rectangle {
                                    width: parent.width * 0.88
                                    height: Math.max(3, Math.round(5 * card.s))
                                    radius: height * 0.5
                                    color: card.dark ? "#16FFFFFF" : "#1418181B"
                                }
                                Rectangle {
                                    width: parent.width * 0.72
                                    height: Math.max(3, Math.round(5 * card.s))
                                    radius: height * 0.5
                                    color: card.dark ? "#16FFFFFF" : "#1418181B"
                                }
                            }
                        }

                        // 单通道分析式 SDF 圆角缩略图（直接采样 sheetArtImg 原生纹理，0 离屏 FBO，任意倾角抗锯齿）
                        ShaderEffect {
                            anchors.fill: parent
                            visible: sheetDelegate.hasArt && sheetArtImg.status === Image.Ready && width > 2 && height > 2
                            smooth: true
                            antialiasing: true
                            property var source: sheetArtImg
                            property real itemWidth: width
                            property real itemHeight: height
                            property real imgWidth: Math.max(1, sheetArtImg.implicitWidth)
                            property real imgHeight: Math.max(1, sheetArtImg.implicitHeight)
                            property real radius: Math.max(4, Math.round(14 * card.s))
                            property real padPx: sheetDelegate.padPx
                            property real darkMode: card.dark ? 1.0 : 0.0
                            fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/folder_sheet.frag.qsb"
                        }
                    }
                }
            }
        }

        // ═════════ Layer 3: 前景磨砂玻璃袋（默认浅/深纯色玻璃，无自定义染色、无鼠标高光、无倾斜动效） ═════════
        Item {
            id: frontGlassFlap
            x: 0
            y: card.topHeadroom + card.frontY
            width: card.stageW
            height: card.frontH
            z: 6

            // 前袋轮廓蒙版（仅开启磨砂模糊时激活，1× 逻辑分辨率降低显存占用）
            Item {
                id: frontMaskLayer
                anchors.fill: parent
                visible: false
                layer.enabled: card.blurOn
                layer.smooth: true
                layer.textureSize: Qt.size(Math.max(1, Math.ceil(width)), Math.max(1, Math.ceil(height)))

                Shape {
                    anchors.fill: parent
                    preferredRendererType: Shape.CurveRenderer

                    ShapePath {
                        fillColor: "#FFFFFF"
                        strokeColor: "transparent"
                        strokeWidth: 0
                        startX: 0
                        startY: 22 * card.s
                        PathArc { x: 22 * card.s; y: 0; radiusX: 22 * card.s; radiusY: 22 * card.s }
                        PathLine { x: 118 * card.s; y: 0 }
                        PathCubic {
                            control1X: 144 * card.s; control1Y: 0
                            control2X: 146 * card.s; control2Y: 32 * card.s
                            x: 172 * card.s; y: 32 * card.s
                        }
                        PathLine { x: 318 * card.s; y: 32 * card.s }
                        PathArc { x: 340 * card.s; y: 54 * card.s; radiusX: 22 * card.s; radiusY: 22 * card.s }
                        PathLine { x: 340 * card.s; y: 176 * card.s }
                        PathArc { x: 318 * card.s; y: 198 * card.s; radiusX: 22 * card.s; radiusY: 22 * card.s }
                        PathLine { x: 22 * card.s; y: 198 * card.s }
                        PathArc { x: 0; y: 176 * card.s; radiusX: 22 * card.s; radiusY: 22 * card.s }
                        PathLine { x: 0; y: 22 * card.s }
                    }
                }
            }

            // 第一步：按需采样后方背板与叠放纸页（0.5× 边长采样降显存，静态时关闭 live 零每帧重绘）
            ShaderEffectSource {
                id: frontBackdropCapture
                anchors.fill: parent
                sourceItem: card.blurOn ? behindGlassContainer : null
                live: card.blurOn && card.backdropAnimating && !AppShellController.galleryFastScrolling
                hideSource: false
                sourceRect: Qt.rect(0, card.topHeadroom + card.frontY, card.stageW, card.frontH)
                textureSize: Qt.size(Math.max(1, Math.round(card.stageW * 0.5)), Math.max(1, Math.round(card.frontH * 0.5)))
                visible: false
            }

            // 第二步：直接融合高斯模糊与前袋 S 曲线 Alpha 蒙版（省去中间离屏 FBO 与二次 ShaderEffect）
            MultiEffect {
                id: frontBlurPass
                visible: card.blurOn
                anchors.fill: parent
                source: frontBackdropCapture
                blurEnabled: true
                blur: 0.72
                blurMax: 32
                autoPaddingEnabled: false
                saturation: card.dark ? 0.22 : 0.38
                maskEnabled: true
                maskSource: frontMaskLayer
            }

            // 前袋默认浅/深磨砂玻璃着色与中性极细轮廓（不受左侧目录树自定义颜色影响）
            Shape {
                anchors.fill: parent
                preferredRendererType: Shape.CurveRenderer

                ShapePath {
                    strokeColor: card.dark
                        ? (card.hovered ? "#28FFFFFF" : "#1AFFFFFF")
                        : (card.hovered ? "#1E101218" : "#12101218")
                    strokeWidth: 1.0
                    fillGradient: LinearGradient {
                        x1: 0; y1: 0
                        x2: 0; y2: frontGlassFlap.height
                        GradientStop {
                            position: 0.0
                            color: card.dark
                                ? (card.blurOn ? "#34141418" : "#C418181E")
                                : (card.blurOn ? "#2EFFFFFF" : "#BDFFFFFF")
                        }
                        GradientStop {
                            position: 0.44
                            color: card.dark
                                ? (card.blurOn ? "#A4101014" : "#E6121216")
                                : (card.blurOn ? "#88FFFFFF" : "#E4FFFFFF")
                        }
                        GradientStop {
                            position: 1.0
                            color: card.dark
                                ? (card.blurOn ? "#F009090C" : "#FA0A0A0D")
                                : (card.blurOn ? "#F2FCFCFD" : "#FAFCFCFD")
                        }
                    }
                    startX: 0.5
                    startY: 22 * card.s
                    PathArc { x: 22 * card.s; y: 0.5; radiusX: 22 * card.s - 0.5; radiusY: 22 * card.s - 0.5 }
                    PathLine { x: 118 * card.s; y: 0.5 }
                    PathCubic {
                        control1X: 144 * card.s; control1Y: 0.5
                        control2X: 146 * card.s; control2Y: 32 * card.s + 0.5
                        x: 172 * card.s; y: 32 * card.s + 0.5
                    }
                    PathLine { x: 318 * card.s; y: 32 * card.s + 0.5 }
                    PathArc { x: 340 * card.s - 0.5; y: 54 * card.s; radiusX: 22 * card.s - 0.5; radiusY: 22 * card.s - 0.5 }
                    PathLine { x: 340 * card.s - 0.5; y: 176 * card.s }
                    PathArc { x: 318 * card.s; y: 198 * card.s - 0.5; radiusX: 22 * card.s - 0.5; radiusY: 22 * card.s - 0.5 }
                    PathLine { x: 22 * card.s; y: 198 * card.s - 0.5 }
                    PathArc { x: 0.5; y: 176 * card.s; radiusX: 22 * card.s - 0.5; radiusY: 22 * card.s - 0.5 }
                    PathLine { x: 0.5; y: 22 * card.s }
                }
            }

            // 静态柔和玻璃顶部倒角棱线（无悬停闪烁高光、零 FBO）
            Shape {
                anchors.fill: parent
                preferredRendererType: Shape.CurveRenderer

                ShapePath {
                    fillColor: "transparent"
                    strokeColor: card.dark ? "#2EFFFFFF" : "#80FFFFFF"
                    strokeWidth: 1.0
                    startX: 1.0
                    startY: 22 * card.s
                    PathArc { x: 22 * card.s; y: 1.0; radiusX: 22 * card.s - 1.0; radiusY: 22 * card.s - 1.0 }
                    PathLine { x: 118 * card.s; y: 1.0 }
                    PathCubic {
                        control1X: 144 * card.s; control1Y: 1.0
                        control2X: 146 * card.s; control2Y: 32 * card.s + 1.0
                        x: 172 * card.s; y: 32 * card.s + 1.0
                    }
                    PathLine { x: 318 * card.s; y: 32 * card.s + 1.0 }
                    PathArc { x: 340 * card.s - 1.0; y: 54 * card.s; radiusX: 22 * card.s - 1.0; radiusY: 22 * card.s - 1.0 }
                }
            }
        }

        // ═════════ Layer 4: 固定静止的文件夹名称（含跟随左侧树图标色的圆点）与统计信息 ═════════
        Column {
            x: Math.max(12, Math.round(22 * card.s))
            width: Math.max(20, card.stageW - Math.max(12, Math.round(22 * card.s)) - Math.max(12, Math.round(20 * card.s)))
            y: card.topHeadroom + card.stageH - implicitHeight - Math.max(10, Math.round(20 * card.s))
            z: 10
            spacing: 3

            Row {
                width: parent.width
                spacing: 6

                Rectangle {
                    anchors.verticalCenter: parent.verticalCenter
                    width: 7
                    height: 7
                    radius: 4
                    color: card.treeDotColor
                }

                MText {
                    width: Math.max(0, parent.width - 13)
                    anchors.verticalCenter: parent.verticalCenter
                    text: card.folderName
                    color: card.dark ? "#F5F5F7" : "#141416"
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightEmphasis
                    elideRight: true
                }
            }

            MText {
                width: parent.width
                text: card.metaSummary
                color: card.dark ? "#96F5F5F7" : "#8F141416"
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightRegular
                elideRight: true
            }
        }
    }

    // 交互热区（单击进入子目录、右键菜单；无鼠标坐标追踪）
    MouseArea {
        id: hitArea
        x: 0
        y: card.topHeadroom
        width: card.stageW
        height: card.stageH
        z: 20
        hoverEnabled: true
        acceptedButtons: Qt.LeftButton | Qt.RightButton
        cursorShape: Qt.PointingHandCursor

        onEntered: card.hovered = true
        onExited: card.hovered = false
        onClicked: (mouse) => {
            if (mouse.button === Qt.RightButton) {
                card.contextMenuRequested(card.folderId, card.folderName, card.folderColor, hitArea, mouse.x, mouse.y)
            } else {
                card.clicked(card.folderId)
            }
        }
    }
}
