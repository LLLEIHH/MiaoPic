// GlassFolderCard.qml — 磨砂玻璃拟物文件夹卡片（共享矢量图集 + 单通道高斯磨砂着色器 + 零 MultiEffect / 零 CurveRenderer）
pragma ComponentBehavior: Bound

import QtQuick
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
    property var folderAtlas: null
    property bool scrolling: false
    property bool galleryActive: true

    signal clicked(string folderId)
    signal contextMenuRequested(string folderId, string folderName, string folderColor, Item anchorItem, real localX, real localY)

    readonly property bool hasCustomColor: card.folderColor.length > 0
    // 名称前圆点严格跟随左侧文件夹树图标颜色（有自定义颜色用自定义色，默认用 Theme.textSecondary）
    readonly property color treeDotColor: card.hasCustomColor ? card.folderColor : Theme.textSecondary

    // 基准比例 340 × 272（外加顶部 28*s 悬停扇形纸页预留空间，零裁切，与虚拟网格精确行高公式一致）
    readonly property real s: Math.max(0.45, width / 340.0)
    readonly property real topHeadroom: Math.round(28 * s)
    readonly property real stageW: width
    readonly property real stageH: Math.round(272 * s)
    readonly property real frontY: Math.round(74 * s)
    readonly property real frontH: Math.round(198 * s)
    readonly property int blurTexW: Math.max(24, Math.round(stageW * 0.5))
    readonly property int blurTexH: Math.max(24, Math.round(frontH * 0.5))

    implicitWidth: 216
    implicitHeight: topHeadroom + stageH + Math.round(10 * s)

    property bool hoverActive: false
    property bool backdropAnimating: false
    property bool backdropDirty: true

    // 滚动期间屏蔽悬停上扬与实时模糊重绘，静止悬停时恢复完整扇形动效
    readonly property bool hovered: card.hoverActive && !card.scrolling && !AppShellController.galleryFastScrolling
    readonly property bool dark: Theme.isDark
    readonly property bool blurOn: AppShellController.glassBlurEnabled && card.galleryActive && width > 10 && height > 10

    // 独立使用兜底图集（在 SubfolderGridSection 中复用外部单一共享图集，不实例化此 Loader）
    Loader {
        id: localAtlasLoader
        active: card.folderAtlas === null
        sourceComponent: Component {
            FolderCardAtlas {
                cardWidth: card.stageW
                active: card.visible && card.width > 10
            }
        }
    }

    readonly property var effectiveAtlas: card.folderAtlas !== null ? card.folderAtlas : localAtlasLoader.item
    readonly property bool atlasReady: Boolean(card.effectiveAtlas && card.effectiveAtlas.ready)
    readonly property bool allowMotion: card.hovered || card.backdropAnimating

    // 悬停叠页动画期间短时开启 live，其余时刻采用两阶段错帧静态抓拍（先捕背板、下一帧烘焙横向高斯）；滚动期仅标脏零 FBO 重绘
    function scheduleStaticBackdrop(): void {
        if (!card.blurOn) {
            return
        }
        if (!card.visible || card.scrolling || AppShellController.galleryFastScrolling) {
            card.backdropDirty = true
            backdropOneShotTimer.stop()
            blurHOneShotTimer.stop()
            return
        }
        card.backdropDirty = false
        backdropOneShotTimer.restart()
    }

    function wakeBackdropForHover(): void {
        if (!card.blurOn || !card.visible || card.scrolling || AppShellController.galleryFastScrolling) {
            return
        }
        card.backdropDirty = false
        card.backdropAnimating = true
        backdropSettleTimer.restart()
        frontBackdropCapture.scheduleUpdate()
        frontBlurHCache.scheduleUpdate()
    }

    Timer {
        id: backdropOneShotTimer
        interval: 24
        repeat: false
        onTriggered: {
            if (card.blurOn && card.visible && !card.scrolling && !AppShellController.galleryFastScrolling) {
                card.backdropDirty = false
                frontBackdropCapture.scheduleUpdate()
                blurHOneShotTimer.restart()
            } else if (card.blurOn) {
                card.backdropDirty = true
            }
        }
    }

    Timer {
        id: blurHOneShotTimer
        interval: 32
        repeat: false
        onTriggered: {
            if (card.blurOn && card.visible && !card.scrolling && !AppShellController.galleryFastScrolling) {
                frontBlurHCache.scheduleUpdate()
            } else if (card.blurOn) {
                card.backdropDirty = true
            }
        }
    }

    Timer {
        id: backdropSettleTimer
        interval: 460
        repeat: false
        onTriggered: {
            card.backdropAnimating = false
            if (card.blurOn && card.visible && !card.scrolling && !AppShellController.galleryFastScrolling) {
                card.scheduleStaticBackdrop()
            }
        }
    }

    Component.onCompleted: card.scheduleStaticBackdrop()
    onHoveredChanged: {
        if (!card.scrolling && !AppShellController.galleryFastScrolling) {
            card.wakeBackdropForHover()
        }
    }
    onScrollingChanged: {
        if (card.scrolling) {
            if (card.backdropAnimating || card.hoverActive) {
                card.backdropDirty = true
            }
            card.hoverActive = false
            card.backdropAnimating = false
            backdropSettleTimer.stop()
            backdropOneShotTimer.stop()
            blurHOneShotTimer.stop()
        } else if (card.backdropDirty && card.blurOn && card.visible && !AppShellController.galleryFastScrolling) {
            card.scheduleStaticBackdrop()
        }
    }
    onDarkChanged: card.scheduleStaticBackdrop()
    onStageWChanged: card.scheduleStaticBackdrop()
    onAtlasReadyChanged: {
        if (card.atlasReady) {
            card.scheduleStaticBackdrop()
        }
    }
    onFolderIdChanged: {
        card.hoverActive = false
        card.backdropAnimating = false
        backdropSettleTimer.stop()
        card.scheduleStaticBackdrop()
    }
    onSamplesChanged: card.scheduleStaticBackdrop()
    onBlurOnChanged: {
        if (card.blurOn) {
            card.scheduleStaticBackdrop()
        } else {
            card.backdropAnimating = false
            backdropSettleTimer.stop()
            backdropOneShotTimer.stop()
            blurHOneShotTimer.stop()
        }
    }
    onVisibleChanged: {
        if (card.visible) {
            if (card.backdropDirty) {
                card.scheduleStaticBackdrop()
            }
        } else {
            card.hoverActive = false
            card.backdropAnimating = false
            backdropSettleTimer.stop()
            backdropOneShotTimer.stop()
            blurHOneShotTimer.stop()
        }
    }

    Connections {
        target: AppShellController
        function onGalleryFastScrollingChanged(): void {
            if (!AppShellController.galleryFastScrolling && !card.scrolling && card.visible && card.backdropDirty) {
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

    readonly property int sampleLen: card.samples ? card.samples.length : 0
    readonly property var sheetItems: {
        const n = card.sampleLen
        if (n >= 3) {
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

        // ═════════ Layer 0: 轻量零 FBO 底部柔影 ═════════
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

            // --- 1. 纯净中性文件夹背板（始终使用共享中性背板纹理，绝不铺放图片缩略图；0 CurveRenderer / 0 独立 FBO） ---
            ShaderEffect {
                id: backplateEffect
                x: 0
                y: card.topHeadroom
                width: card.stageW
                height: card.stageH
                visible: card.atlasReady && width > 2 && height > 2
                property var baseTex: card.atlasReady ? card.effectiveAtlas.backplateTex : null
                fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/folder_back.frag.qsb"
            }

            // --- 2. 固定 3 槽堆叠预览页（零 clip 剪裁破批、零动态 Repeater 重建、单通道 SDF 抗锯齿） ---
            Item {
                id: filesPocketLayer
                x: -Math.round(28 * card.s)
                y: 0
                width: card.stageW + Math.round(56 * card.s)
                height: card.topHeadroom + card.stageH

                Repeater {
                    model: 3

                    delegate: Item {
                        id: sheetDelegate
                        required property int index

                        readonly property int count: card.sheetItems.length
                        readonly property bool slotActive: sheetDelegate.index < count
                        readonly property var slotData: slotActive ? card.sheetItems[sheetDelegate.index] : null

                        property int artRetry: 0
                        readonly property bool hasArt: Boolean(slotData && slotData.hasArt)
                        readonly property string baseThumbUrl: (slotData && slotData.thumb)
                            ? String(slotData.thumb) : ""
                        readonly property real slot: count <= 1 ? 0.0 : (sheetDelegate.index / (count - 1)) * 2.0 - 1.0
                        readonly property int depth: Math.max(0, count - 1 - sheetDelegate.index)
                        readonly property real jx: (card.hashFrac(sheetDelegate.index * 17 + 3) - 0.5) * 9.0 * card.s
                        readonly property real jr: (card.hashFrac(sheetDelegate.index * 31 + 11) - 0.5) * 3.0

                        readonly property real targetLift: card.hovered ? (-20 * card.s) : (16 * card.s)
                        readonly property real targetSpread: card.hovered ? (10 * card.s) : (2.5 * card.s)
                        readonly property real targetFan: card.hovered ? 3.0 : 0.85
                        readonly property real targetStack: card.hovered ? (10 * card.s) : (12 * card.s)

                        readonly property real padPx: 4.0
                        readonly property real innerW: Math.round(268 * card.s)
                        // 底边收敛在 258*s（低于原 260*s 裁切线且完全落于前袋不透明底部之后），免除 clip 剪裁破批
                        readonly property real innerH: Math.round(164 * card.s)
                        readonly property real baseX: Math.round(28 * card.s) + Math.round(36 * card.s) - padPx
                        readonly property real baseY: card.topHeadroom + Math.round(78 * card.s) - padPx

                        visible: slotActive
                        width: innerW + padPx * 2
                        height: innerH + padPx * 2
                        z: sheetDelegate.index + 1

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
                                if (card.galleryActive && sheetDelegate.hasArt && sheetArtImg.status === Image.Error && sheetDelegate.artRetry < 1) {
                                    sheetDelegate.artRetry = 1
                                }
                            }
                        }

                        Behavior on x {
                            enabled: card.allowMotion
                            NumberAnimation {
                                duration: 360 + sheetDelegate.depth * 30
                                easing.type: Easing.OutCubic
                            }
                        }
                        Behavior on y {
                            enabled: card.allowMotion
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
                                enabled: card.allowMotion
                                NumberAnimation {
                                    duration: 380 + sheetDelegate.depth * 30
                                    easing.type: Easing.OutCubic
                                }
                            }
                        }

                        // 零 FBO 原生纹理源（对齐 MasonryCardItem 稳定管线；滚出视口不卸载）
                        Image {
                            id: sheetArtImg
                            x: 0
                            y: 0
                            width: 1
                            height: 1
                            z: -10
                            opacity: 0.001
                            // 零 FBO 原生纹理源（开启 mipmap 三线性预滤波，彻底根治缩略图移动/缩放闪烁）
                            asynchronous: true
                            cache: false
                            smooth: true
                            mipmap: true
                            visible: card.galleryActive && card.visible && sheetDelegate.slotActive && sheetDelegate.hasArt && status === Image.Ready
                            source: (card.galleryActive && card.folderId.length > 0 && sheetDelegate.slotActive && sheetDelegate.hasArt)
                                ? (sheetDelegate.artRetry > 0
                                    ? (sheetDelegate.baseThumbUrl + "&retry=" + sheetDelegate.artRetry)
                                    : sheetDelegate.baseThumbUrl)
                                : ""
                            onStatusChanged: {
                                if (status === Image.Ready) {
                                    sheetRetryTimer.stop()
                                    card.scheduleStaticBackdrop()
                                } else if (status === Image.Error && card.galleryActive && sheetDelegate.artRetry < 1) {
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

        // ═════════ Layer 3: 前景细磨砂玻璃袋（0.5× 捕获 + 可分离 17×17 真高斯细磨砂，滚动期零 FBO 重绘、悬停动画零闪烁） ═════════
        Item {
            id: frontGlassFlap
            x: 0
            y: card.topHeadroom + card.frontY
            width: card.stageW
            height: card.frontH
            z: 6

            readonly property bool liveCapture: card.blurOn && card.visible && card.backdropAnimating
                && !card.scrolling && !AppShellController.galleryFastScrolling

            // 第一步：0.5× 分辨率捕获后方背板与叠放纸页（静态时关闭 live，滚动期零 FBO 重绘）
            ShaderEffectSource {
                id: frontBackdropCapture
                anchors.fill: parent
                sourceItem: card.blurOn ? behindGlassContainer : null
                live: frontGlassFlap.liveCapture
                hideSource: false
                sourceRect: Qt.rect(0, card.topHeadroom + card.frontY, card.stageW, card.frontH)
                textureSize: Qt.size(card.blurTexW, card.blurTexH)
                smooth: true
                visible: false
            }

            // 第二步：横向 9-tap = 17-tap 精确高斯卷积（缓存在同尺寸静态 FBO，仅悬停动画时 live）
            ShaderEffect {
                id: frontBlurHPass
                width: card.blurTexW
                height: card.blurTexH
                visible: card.blurOn
                property var source: card.blurOn
                    ? frontBackdropCapture
                    : (card.atlasReady ? card.effectiveAtlas.frontMaskTex : null)
                property real texelX: 1.0 / card.blurTexW
                fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/folder_blur_h.frag.qsb"
            }

            ShaderEffectSource {
                id: frontBlurHCache
                anchors.fill: parent
                sourceItem: card.blurOn ? frontBlurHPass : null
                live: frontGlassFlap.liveCapture
                hideSource: true
                textureSize: Qt.size(card.blurTexW, card.blurTexH)
                smooth: true
                visible: false
            }

            // 第三步：纵向 9-tap = 17-tap 精确高斯（合成 17×17 真高斯）+ 卡片锁定细磨砂微晶 + 三段玻璃渐变 + S 曲线轮廓与高光
            ShaderEffect {
                id: frontGlassEffect
                anchors.fill: parent
                visible: card.atlasReady && width > 2 && height > 2
                property var backdropSource: card.blurOn
                    ? frontBlurHCache
                    : (card.atlasReady ? card.effectiveAtlas.frontMaskTex : null)
                property var maskSource: card.atlasReady ? card.effectiveAtlas.frontMaskTex : null
                property var overlaySource: card.atlasReady ? card.effectiveAtlas.frontOverlayTex : null
                property real blurEnabled: card.blurOn ? 1.0 : 0.0
                property real darkMode: card.dark ? 1.0 : 0.0
                property real hoverAmount: card.hovered ? 1.0 : 0.0
                property real texelY: 1.0 / card.blurTexH
                property real itemWidth: width
                property real itemHeight: height
                fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/folder_glass_front.frag.qsb"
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

        onEntered: {
            if (!card.scrolling && !AppShellController.galleryFastScrolling) {
                card.hoverActive = true
            }
        }
        onExited: card.hoverActive = false
        onClicked: (mouse) => {
            if (mouse.button === Qt.RightButton) {
                card.contextMenuRequested(card.folderId, card.folderName, card.folderColor, hitArea, mouse.x, mouse.y)
            } else {
                card.clicked(card.folderId)
            }
        }
    }
}
