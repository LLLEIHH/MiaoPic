// GlassFolderCard.qml — 静态黑白双主题磨砂玻璃拟物文件夹卡片（共享矢量图集 + 静态单通道高斯磨砂着色器 + 解析式 SDF 柔影）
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

    // 基准比例 340 × 268（与 FolderCardAtlas / SubfolderGridSection 严格一致）
    readonly property real s: Math.max(0.25, width / 340.0)
    readonly property real stageW: width
    readonly property real stageH: Math.round(268 * s)
    readonly property real backplateY: Math.round(42 * s)
    readonly property real backplateH: Math.max(2, stageH - backplateY)
    readonly property real frontY: Math.round(96 * s)
    readonly property real frontH: Math.max(2, stageH - frontY)
    readonly property int blurTexW: Math.max(24, Math.round(stageW * 0.5))
    readonly property int blurTexH: Math.max(24, Math.round(frontH * 0.5))

    implicitWidth: AppShellController.folderIconSize
    implicitHeight: stageH + Math.round(12 * s)

    property bool hoverActive: false
    property bool backdropDirty: true
    property bool pendingStaticBlurH: false

    readonly property bool hovered: card.hoverActive && !card.scrolling && !AppShellController.galleryFastScrolling
    readonly property bool dark: Theme.isDark
    readonly property bool blurOn: AppShellController.glassBlurEnabled && card.galleryActive && card.visible && width > 10 && height > 10
    readonly property bool canCaptureNow: card.blurOn && card.visible && !card.scrolling && !AppShellController.galleryFastScrolling

    Loader {
        id: localAtlasLoader
        active: card.folderAtlas === null
        sourceComponent: Component { FolderCardAtlas { cardWidth: card.stageW; active: card.visible && card.width > 10 } }
    }

    readonly property var effectiveAtlas: card.folderAtlas !== null ? card.folderAtlas : localAtlasLoader.item
    readonly property bool atlasReady: Boolean(card.effectiveAtlas && card.effectiveAtlas.ready)

    function stopBackdropTimers(clearHover: bool): void {
        if (clearHover) card.hoverActive = false
        card.pendingStaticBlurH = false
        resizeCaptureTimer.stop()
    }

    // 严格采用 ShaderEffectSource.onScheduledUpdateCompleted 链式静态抓拍；悬停与滚动期均零 FBO 重绘
    function scheduleStaticBackdrop(): void {
        if (!card.blurOn) return
        if (!card.canCaptureNow) {
            card.backdropDirty = true
            card.pendingStaticBlurH = false
            return
        }
        card.backdropDirty = false
        card.pendingStaticBlurH = true
        frontBackdropCapture.scheduleUpdate()
    }

    Timer {
        id: resizeCaptureTimer
        interval: 32
        repeat: false
        onTriggered: if (card.canCaptureNow) card.scheduleStaticBackdrop()
    }

    Component.onCompleted: card.scheduleStaticBackdrop()
    onScrollingChanged: {
        if (card.scrolling) {
            card.stopBackdropTimers(true)
        } else if (card.backdropDirty && card.canCaptureNow) {
            card.scheduleStaticBackdrop()
        }
    }
    onDarkChanged: {
        card.scheduleStaticBackdrop()
        if (card.blurOn) resizeCaptureTimer.restart()
    }
    onStageWChanged: if (card.blurOn) resizeCaptureTimer.restart()
    onStageHChanged: if (card.blurOn) resizeCaptureTimer.restart()
    onAtlasReadyChanged: if (card.atlasReady) card.scheduleStaticBackdrop()
    onFolderIdChanged: { card.hoverActive = false; card.scheduleStaticBackdrop() }
    onSamplesChanged: card.scheduleStaticBackdrop()
    onBlurOnChanged: card.blurOn ? card.scheduleStaticBackdrop() : card.stopBackdropTimers(false)
    onVisibleChanged: {
        if (card.visible) { if (card.backdropDirty) card.scheduleStaticBackdrop() }
        else card.stopBackdropTimers(true)
    }

    Connections {
        target: AppShellController
        function onGalleryFastScrollingChanged(): void {
            if (!AppShellController.galleryFastScrolling && !card.scrolling && card.visible && card.backdropDirty) card.scheduleStaticBackdrop()
        }
    }

    function sampleThumbUrl(idx: int): string {
        if (!card.samples || idx < 0 || idx >= card.samples.length) return ""
        const item = card.samples[idx]
        const base = (item && item.thumbUrl) ? String(item.thumbUrl) : ""
        return base.length > 0 ? (base + (base.indexOf("?") >= 0 ? "&" : "?") + "tier=speed&bucket=384&prio=med") : ""
    }

    function makeSheet(idx: int): var {
        const u = idx >= 0 ? card.sampleThumbUrl(idx) : ""
        return { thumb: u, hasArt: u.length > 0 }
    }

    readonly property var sheetItems: {
        const n = card.samples ? card.samples.length : 0
        if (n >= 2) return [card.makeSheet(0), card.makeSheet(1)]
        if (n === 1) return [card.makeSheet(0), card.makeSheet(-1)]
        return [card.makeSheet(-1), card.makeSheet(-1)]
    }

    readonly property string pillSummary: {
        if (card.totalCount > 0) {
            if (card.childFolderCount > 0 && card.stageW >= 232) return card.childFolderCount + " 目录 · " + card.totalCount + " 项"
            return card.totalCount + " 项"
        }
        if (card.childFolderCount > 0) return card.childFolderCount + " 目录"
        return card.stageW < 160 ? "空" : "空文件夹"
    }

    Item {
        id: stageRoot
        width: card.stageW
        height: card.stageH

        // Layer 0: 零 FBO 解析式 2D SDF 高斯接触影与环境柔影
        ShaderEffect {
            id: folderShadowEffect
            readonly property real pad: Math.max(20, Math.round(34 * card.s))
            readonly property real boxW: Math.max(10, card.stageW - Math.round(6 * card.s))
            readonly property real boxH: Math.max(10, card.frontH - Math.round(24 * card.s))

            x: Math.round(3 * card.s) - pad
            y: card.frontY + Math.round(24 * card.s) - pad
            width: boxW + pad * 2
            height: boxH + pad * 2
            z: 0

            readonly property real boxWidth: boxW
            readonly property real boxHeight: boxH
            readonly property real cornerRadius: Math.min(26 * card.s, boxW * 0.14, boxH * 0.35)
            readonly property real ambientOffsetY: Math.max(3, Math.round(7 * card.s))
            readonly property real ambientBlur: Math.max(9, Math.round(18 * card.s))
            readonly property color contactColor: card.dark ? "#5E000000" : "#1A101420"
            readonly property color ambientColor: card.dark ? "#74000000" : "#22101422"

            fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/glass_shadow.frag.qsb"
        }

        // Layer 1 + Layer 2: 共享双主题背板纹理 + 静态双卡片微倾堆叠
        Item {
            id: behindGlassContainer
            width: card.stageW
            height: card.stageH
            z: 2

            ShaderEffect {
                id: backplateEffect
                x: 0
                y: card.backplateY
                width: card.stageW
                height: card.backplateH
                visible: card.atlasReady && width > 2 && height > 2
                property var source: card.atlasReady ? card.effectiveAtlas.backplateTex : null
            }

            Repeater {
                model: 2
                delegate: Item {
                    id: sheetDelegate
                    required property int index

                    readonly property bool isRight: sheetDelegate.index === 1
                    readonly property var slotData: sheetDelegate.index < card.sheetItems.length ? card.sheetItems[sheetDelegate.index] : null

                    property int artRetry: 0
                    readonly property bool hasArt: Boolean(slotData && slotData.hasArt)
                    readonly property string baseThumbUrl: (slotData && slotData.thumb) ? String(slotData.thumb) : ""
                    readonly property real padPx: 7.0
                    readonly property real innerW: Math.round(146 * card.s)
                    readonly property real innerH: Math.round(158 * card.s)

                    width: innerW + padPx * 2
                    height: innerH + padPx * 2
                    z: sheetDelegate.index + 1
                    x: Math.round((isRight ? 156 : 38) * card.s) - padPx
                    y: Math.round((isRight ? 28 : 18) * card.s) - padPx

                    transform: Rotation {
                        origin.x: sheetDelegate.width * 0.5
                        origin.y: sheetDelegate.height * 0.5
                        angle: sheetDelegate.isRight ? 9.5 : -11.5
                    }

                    onBaseThumbUrlChanged: { sheetDelegate.artRetry = 0; sheetRetryTimer.stop() }

                    Timer {
                        id: sheetRetryTimer
                        interval: 260; repeat: false
                        onTriggered: if (card.galleryActive && sheetDelegate.hasArt && sheetArtImg.status === Image.Error && sheetDelegate.artRetry < 1) sheetDelegate.artRetry = 1
                    }

                    // 零 FBO 原生纹理源（mipmap 三线性预滤波防闪烁）
                    Image {
                        id: sheetArtImg
                        width: 1; height: 1; z: -10; opacity: 0.001
                        asynchronous: true; cache: false; smooth: true; mipmap: true
                        visible: card.galleryActive && card.visible && sheetDelegate.hasArt && status === Image.Ready
                        source: (card.galleryActive && card.folderId.length > 0 && sheetDelegate.hasArt)
                            ? (sheetDelegate.artRetry > 0 ? (sheetDelegate.baseThumbUrl + "&retry=" + sheetDelegate.artRetry) : sheetDelegate.baseThumbUrl)
                            : ""
                        onStatusChanged: {
                            if (status === Image.Ready) { sheetRetryTimer.stop(); card.scheduleStaticBackdrop() }
                            else if (status === Image.Error && card.galleryActive && sheetDelegate.artRetry < 1) sheetRetryTimer.restart()
                        }
                    }

                    // 空目录/加载态白银文档骨架卡片（匹配参考图三行排版）
                    Item {
                        visible: !sheetDelegate.hasArt || sheetArtImg.status !== Image.Ready
                        x: sheetDelegate.padPx
                        y: sheetDelegate.padPx
                        width: sheetDelegate.innerW
                        height: sheetDelegate.innerH

                        ShaderEffect {
                            readonly property real pad: Math.max(6, Math.round(10 * card.s))
                            x: -pad
                            y: -pad
                            width: sheetDelegate.innerW + pad * 2
                            height: sheetDelegate.innerH + pad * 2
                            z: -1

                            readonly property real boxWidth: sheetDelegate.innerW
                            readonly property real boxHeight: sheetDelegate.innerH
                            readonly property real cornerRadius: Math.max(4, Math.round(14 * card.s))
                            readonly property real ambientOffsetY: Math.max(1, Math.round(2.5 * card.s))
                            readonly property real ambientBlur: Math.max(5, Math.round(8 * card.s))
                            readonly property color contactColor: card.dark ? "#38000000" : "#12101420"
                            readonly property color ambientColor: card.dark ? "#4C000000" : "#16101420"

                            fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/glass_shadow.frag.qsb"
                        }

                        Rectangle {
                            anchors.fill: parent
                            radius: Math.max(4, Math.round(14 * card.s))
                            border.width: 1
                            border.color: card.dark ? "#28FFFFFF" : "#1A101420"
                            antialiasing: true
                            gradient: Gradient {
                                GradientStop { position: 0.0; color: card.dark ? "#D2D4DE" : "#FFFFFF" }
                                GradientStop { position: 1.0; color: card.dark ? "#B5B8C6" : "#F5F6FA" }
                            }

                            Column {
                                visible: !sheetDelegate.hasArt
                                anchors {
                                    left: parent.left
                                    right: parent.right
                                    top: parent.top
                                    leftMargin: Math.max(6, Math.round(18 * card.s))
                                    rightMargin: Math.max(6, Math.round(18 * card.s))
                                    topMargin: Math.max(8, Math.round(26 * card.s))
                                }
                                spacing: Math.max(4, Math.round(12 * card.s))

                                Rectangle {
                                    width: parent.width * 0.58
                                    height: Math.max(3, Math.round(10 * card.s))
                                    radius: height * 0.5
                                    color: card.dark ? "#42242632" : "#26242632"
                                }
                                Rectangle {
                                    width: parent.width * 0.80
                                    height: Math.max(2, Math.round(7 * card.s))
                                    radius: height * 0.5
                                    color: card.dark ? "#2C242632" : "#1A242632"
                                }
                                Row {
                                    width: parent.width
                                    spacing: Math.max(3, Math.round(8 * card.s))
                                    Rectangle {
                                        width: parent.width * 0.44
                                        height: Math.max(2, Math.round(7 * card.s))
                                        radius: height * 0.5
                                        color: card.dark ? "#2C242632" : "#1A242632"
                                    }
                                    Rectangle {
                                        width: parent.width * 0.18
                                        height: Math.max(2, Math.round(7 * card.s))
                                        radius: height * 0.5
                                        color: card.dark ? "#2C242632" : "#1A242632"
                                    }
                                }
                            }
                        }
                    }

                    // 真实样本缩略图卡片
                    ShaderEffect {
                        anchors.fill: parent
                        visible: sheetDelegate.hasArt && sheetArtImg.status === Image.Ready && width > 2 && height > 2
                        smooth: true; antialiasing: true
                        property var source: sheetArtImg
                        property real itemWidth: width; property real itemHeight: height
                        property real imgWidth: Math.max(1, sheetArtImg.implicitWidth); property real imgHeight: Math.max(1, sheetArtImg.implicitHeight)
                        property real radius: Math.max(4, Math.round(14 * card.s))
                        property real padPx: sheetDelegate.padPx
                        property real darkMode: card.dark ? 1.0 : 0.0
                        fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/folder_sheet.frag.qsb"
                    }
                }
            }
        }

        // Layer 3: 前景黑白双主题磨砂玻璃袋（0.5× 静态捕获 + 可分离 17×17 真高斯）
        Item {
            id: frontGlassFlap
            x: 0
            y: card.frontY
            width: card.stageW
            height: card.frontH
            z: 6

            ShaderEffectSource {
                id: frontBackdropCapture
                anchors.fill: parent
                sourceItem: card.blurOn ? behindGlassContainer : null
                live: false
                hideSource: false
                sourceRect: Qt.rect(0, card.frontY, card.stageW, card.frontH)
                textureSize: Qt.size(card.blurTexW, card.blurTexH)
                smooth: true
                visible: false
                onScheduledUpdateCompleted: {
                    if (card.pendingStaticBlurH) {
                        card.pendingStaticBlurH = false
                        if (card.canCaptureNow) frontBlurHCache.scheduleUpdate()
                        else if (card.blurOn) card.backdropDirty = true
                    }
                }
            }

            ShaderEffect {
                id: frontBlurHPass
                width: card.blurTexW
                height: card.blurTexH
                visible: card.blurOn
                property var source: card.blurOn ? frontBackdropCapture : (card.atlasReady ? card.effectiveAtlas.frontMaskTex : null)
                property real texelX: 1.0 / card.blurTexW
                fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/folder_blur_h.frag.qsb"
            }

            ShaderEffectSource {
                id: frontBlurHCache
                anchors.fill: parent
                sourceItem: card.blurOn ? frontBlurHPass : null
                live: false
                hideSource: true
                textureSize: Qt.size(card.blurTexW, card.blurTexH)
                smooth: true
                visible: false
            }

            ShaderEffect {
                anchors.fill: parent
                visible: card.atlasReady && width > 2 && height > 2
                property var backdropSource: card.blurOn ? frontBlurHCache : (card.atlasReady ? card.effectiveAtlas.frontMaskTex : null)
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

        // Layer 4: 文件夹标题与右下角统计胶囊同行严格水平居中对齐
        Item {
            id: labelBar
            readonly property real padH: Math.max(10, Math.round(18 * card.s))
            readonly property real padB: Math.max(8, Math.round(16 * card.s))
            readonly property real gap: Math.max(6, Math.round(8 * card.s))
            readonly property real barH: Math.max(20, Math.round(28 * card.s))

            x: padH
            width: Math.max(20, card.stageW - padH * 2)
            height: barH
            y: card.stageH - barH - padB
            z: 10

            MText {
                id: nameLabel
                anchors.left: parent.left
                anchors.right: pillRect.left
                anchors.rightMargin: labelBar.gap
                anchors.verticalCenter: parent.verticalCenter
                height: labelBar.height
                verticalAlignment: Text.AlignVCenter
                text: card.folderName
                color: card.dark ? "#F4F4F7" : "#141419"
                fontSize: card.stageW < 156 ? Theme.fontSizeXs : (card.stageW >= 260 ? Theme.fontSizeLg : Theme.fontSizeMd)
                fontWeight: Theme.weightEmphasis
                elideRight: true
            }

            Rectangle {
                id: pillRect
                readonly property real pillPadH: Math.max(10, Math.round(18 * card.s))
                readonly property real maxPillW: Math.max(28, Math.round(labelBar.width * 0.46))

                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                height: labelBar.barH
                width: Math.min(maxPillW, pillText.implicitWidth + pillPadH)
                radius: height * 0.5
                color: card.dark ? "#1FFFFFFF" : "#0F101420"
                border.width: 1
                border.color: card.dark ? "#24FFFFFF" : "#14101420"

                MText {
                    id: pillText
                    anchors.centerIn: parent
                    width: Math.min(implicitWidth, Math.max(0, pillRect.width - pillRect.pillPadH))
                    horizontalAlignment: Text.AlignHCenter
                    verticalAlignment: Text.AlignVCenter
                    text: card.pillSummary
                    color: card.dark ? "#DCF4F4F7" : "#C4141419"
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }
        }
    }

    MouseArea {
        id: hitArea
        x: 0
        y: 0
        width: card.stageW
        height: card.stageH
        z: 20
        hoverEnabled: true
        acceptedButtons: Qt.LeftButton | Qt.RightButton
        cursorShape: Qt.PointingHandCursor
        onEntered: if (!card.scrolling && !AppShellController.galleryFastScrolling) card.hoverActive = true
        onExited: card.hoverActive = false
        onClicked: (m) => m.button === Qt.RightButton
            ? card.contextMenuRequested(card.folderId, card.folderName, card.folderColor, hitArea, m.x, m.y)
            : card.clicked(card.folderId)
    }
}
