pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Effects
import QtQuick.Layouts
import MiaoPic

Item {
    id: lightbox

    property bool open: false
    property int currentIndex: -1
    property bool occludedByOverlay: false

    // 视图交互状态
    property real zoomScale: 1.0
    property real panX: 0.0
    property real panY: 0.0
    property bool lockZoom: false
    property int bgMode: 0       // 0: 暗黑 | 1: 中灰 | 2: 浅灰 | 3: 棋盘格透明底
    property bool mirrorX: false
    property bool mirrorY: false
    property int rotationDeg: 0
    property bool grayscaleMode: false
    property int gridMode: 0     // 0: 关 | 1: 三分 | 2: 黄金 | 3: 中心对角 | 4: 4×4
    property bool eyedropperMode: false
    property bool annotateMode: false
    property bool pinsVisible: true
    property bool slideshowActive: false
    property bool filmstripOpen: false
    property bool barVisible: true
    property string debouncedPreviewUrl: ""
    property bool previewFromRamCache: false
    property real hdrExposureEv: 0.0
    property int hdrToneMapMode: 0
    property bool rawLinearDevelop: false

    readonly property int totalCount: LibraryController.currentAssetCount
    readonly property var currentMeta: (lightbox.open && lightbox.currentIndex >= 0 && lightbox.currentIndex < lightbox.totalCount)
        ? LibraryController.assetAt(lightbox.currentIndex) : ({})
    readonly property string currentAssetId: currentMeta && currentMeta.id ? String(currentMeta.id) : ""
    readonly property string currentThumbUrl: currentMeta && currentMeta.thumbUrl ? String(currentMeta.thumbUrl) : ""
    readonly property string currentPreviewUrl: currentMeta && currentMeta.previewUrl ? String(currentMeta.previewUrl) : ""
    readonly property string currentAbsPath: currentMeta && currentMeta.absPath ? String(currentMeta.absPath) : ""
    readonly property string currentExt: currentMeta && currentMeta.ext ? String(currentMeta.ext).toUpperCase() : ""
    readonly property string currentHdrType: currentMeta && currentMeta.hdrType ? String(currentMeta.hdrType) : "none"
    readonly property bool currentIsRaw: ["DNG", "CR2", "CR3", "CRW", "NEF", "NRW", "ARW", "SRF", "SR2", "RAF", "ORF", "RW2", "PEF", "SRW", "3FR", "FFF", "IIQ", "RWL", "ERF", "DCR", "KDC", "MRW", "X3F", "RAW"].indexOf(currentExt) >= 0
    readonly property bool currentIsHdr: (currentMeta && currentMeta.isHdr === true) || (currentHdrType.length > 0 && currentHdrType !== "none")
    readonly property bool useHdrGpuPipeline: lightbox.open && !lightbox.isOffline && lightbox.currentAbsPath.length > 0 && (lightbox.currentIsHdr || lightbox.currentIsRaw)
    readonly property int naturalW: currentMeta && currentMeta.naturalWidth ? Number(currentMeta.naturalWidth) : 0
    readonly property int naturalH: currentMeta && currentMeta.naturalHeight ? Number(currentMeta.naturalHeight) : 0
    readonly property bool isOffline: currentMeta && currentMeta.isOffline === true

    readonly property real inspectorReserve: AppShellController.inspectorOpen ? Theme.inspectorWidth : 0
    readonly property real availW: Math.max(120, stageArea.width - inspectorReserve - 32)
    readonly property real availH: Math.max(120, stageArea.height - (lightbox.filmstripOpen ? 168 : 124))
    readonly property real aspect: (naturalW > 0 && naturalH > 0) ? (naturalW / naturalH) : 1.0
    readonly property real fittedW: (availW / availH > aspect) ? (availH * aspect) : availW
    readonly property real fittedH: (availW / availH > aspect) ? availH : (availW / aspect)
    readonly property real actualZoomScale: (naturalW > 0 && fittedW > 1) ? Math.max(1.0, naturalW / fittedW) : 1.0
    readonly property int displayZoomPercent: Math.round(
        (naturalW > 0 && fittedW > 1) ? ((fittedW * zoomScale / naturalW) * 100) : (zoomScale * 100)
    )
    readonly property bool isFitMode: Math.abs(lightbox.zoomScale - 1.0) < 0.03

    signal closedAtIndex(int index)

    function openAt(index: int): void {
        if (lightbox.totalCount <= 0) return
        const clamped = Math.max(0, Math.min(lightbox.totalCount - 1, index))
        if (lightbox.open && clamped === lightbox.currentIndex) {
            lightbox.wakeChrome()
            return
        }
        hdrStageItem.prepareForSwitch()
        lightbox.debouncedPreviewUrl = ""
        lightbox.currentIndex = clamped
        lightbox.zoomScale = 1.0
        lightbox.panX = 0.0
        lightbox.panY = 0.0
        lightbox.mirrorX = false
        lightbox.mirrorY = false
        lightbox.rotationDeg = 0
        lightbox.grayscaleMode = false
        lightbox.eyedropperMode = false
        lightbox.annotateMode = false
        lightbox.slideshowActive = false
        lightbox.bgMode = {
            "dark": 0,
            "mid": 1,
            "light": 2,
            "checker": 3
        }[AppShellController.lightboxDefaultBg] ?? (Theme.isDark ? 0 : 2)
        lightbox.hdrExposureEv = 0.0
        lightbox.hdrToneMapMode = 0
        lightbox.rawLinearDevelop = false
        lightbox.open = true
        lightbox.wakeChrome()
        // 首次打开 0ms 启动高清预览（若选中时已后台预解码入内存缓存，则零等待直接出高清大图）
        previewDebounceTimer.stop()
        lightbox.previewFromRamCache = TransferController.hasCachedPreview(lightbox.currentAssetId)
        lightbox.debouncedPreviewUrl = lightbox.currentPreviewUrl
        preloadTimer.restart()
        OrganizeController.loadAssetDetail(lightbox.currentAssetId)
        StudioController.loadAnnotations(lightbox.currentAssetId)
    }

    function close(): void {
        if (!lightbox.open) return
        const landed = lightbox.currentIndex
        previewDebounceTimer.stop()
        preloadTimer.stop()
        barIdleTimer.stop()
        slideshowTimer.stop()
        lightbox.slideshowActive = false
        lightbox.eyedropperMode = false
        lightbox.annotateMode = false
        lightbox.gridMode = 0
        lightbox.zoomScale = 1.0
        lightbox.panX = 0.0
        lightbox.panY = 0.0
        StudioController.clearSampleCache()
        TransferController.scheduleLightboxCacheTrim()
        hdrStageItem.prepareForSwitch()
        lightbox.open = false
        lightbox.debouncedPreviewUrl = ""
        lightbox.closedAtIndex(landed)
    }

    function goTo(index: int): void {
        if (!lightbox.open || lightbox.totalCount <= 0) return
        const clamped = Math.max(0, Math.min(lightbox.totalCount - 1, index))
        if (clamped === lightbox.currentIndex) return
        const nextMeta = LibraryController.assetAt(clamped)
        const nextAbsPath = nextMeta && nextMeta.absPath ? String(nextMeta.absPath) : ""
        if (nextAbsPath !== lightbox.currentAbsPath) {
            hdrStageItem.prepareForSwitch()
        }
        lightbox.debouncedPreviewUrl = ""
        lightbox.currentIndex = clamped
        lightbox.hdrExposureEv = 0.0
        lightbox.rawLinearDevelop = false
        if (!lightbox.lockZoom) {
            lightbox.zoomScale = 1.0
            lightbox.panX = 0.0
            lightbox.panY = 0.0
        }
        // 若目标图片已预解码驻留内存缓存则 0ms 直出；否则走 55ms 连按防抖
        if (TransferController.hasCachedPreview(lightbox.currentAssetId)) {
            previewDebounceTimer.stop()
            lightbox.previewFromRamCache = true
            lightbox.debouncedPreviewUrl = lightbox.currentPreviewUrl
        } else {
            lightbox.previewFromRamCache = false
            lightbox.debouncedPreviewUrl = ""
            previewDebounceTimer.restart()
        }
        preloadTimer.restart()
        lightbox.wakeChrome()
        OrganizeController.loadAssetDetail(lightbox.currentAssetId)
        StudioController.loadAnnotations(lightbox.currentAssetId)
    }

    function prev(): void { goTo(lightbox.currentIndex - 1) }
    function next(): void { goTo(lightbox.currentIndex + 1) }
    function rotateCw(): void { lightbox.rotationDeg = (lightbox.rotationDeg + 90) % 360 }
    function rotateCcw(): void { lightbox.rotationDeg = (lightbox.rotationDeg + 270) % 360 }
    function cycleGrid(): void { lightbox.gridMode = (lightbox.gridMode + 1) % 5 }
    function toggleEyedropper(): void {
        lightbox.eyedropperMode = !lightbox.eyedropperMode
        if (lightbox.eyedropperMode) lightbox.annotateMode = false
    }
    function toggleAnnotate(): void {
        lightbox.annotateMode = !lightbox.annotateMode
        if (lightbox.annotateMode) {
            lightbox.eyedropperMode = false
            lightbox.pinsVisible = true
        }
    }
    function toggleSlideshow(): void {
        lightbox.slideshowActive = !lightbox.slideshowActive
        if (lightbox.slideshowActive) {
            slideshowTimer.restart()
            AppShellController.showToast("已开启幻灯片自动巡检（" + AppShellController.slideshowIntervalSec + "s/张 · 按 P 暂停）", "info")
        } else {
            slideshowTimer.stop()
        }
    }

    function resetFit(): void {
        lightbox.zoomScale = 1.0
        lightbox.panX = 0.0
        lightbox.panY = 0.0
    }

    function setActualSize(): void {
        lightbox.zoomScale = Math.max(0.25, Math.min(12.0, lightbox.actualZoomScale))
        lightbox.panX = 0.0
        lightbox.panY = 0.0
    }

    function toggleFitAndActual(): void {
        if (lightbox.isFitMode) {
            lightbox.setActualSize()
        } else {
            lightbox.resetFit()
        }
    }

    function cycleBg(): void {
        lightbox.bgMode = (lightbox.bgMode + 1) % 4
    }

    function wakeChrome(): void {
        lightbox.barVisible = true
        barIdleTimer.restart()
    }

    function zoomAt(cursorX: real, cursorY: real, factor: real): void {
        const oldScale = lightbox.zoomScale
        const nextScale = Math.max(0.25, Math.min(12.0, oldScale * factor))
        if (Math.abs(nextScale - oldScale) < 0.0005) return
        const ratio = nextScale / oldScale
        const centerX = (stageArea.width - lightbox.inspectorReserve) * 0.5
        const dx = cursorX - centerX - lightbox.panX
        const dy = cursorY - stageArea.height * 0.5 - lightbox.panY
        lightbox.panX -= dx * (ratio - 1.0)
        lightbox.panY -= dy * (ratio - 1.0)
        lightbox.zoomScale = nextScale
        if (nextScale <= 1.01) {
            lightbox.panX = 0.0
            lightbox.panY = 0.0
        }
    }

    Connections {
        target: LibraryController
        function onSnapshotChanged(): void {
            if (!lightbox.open) return
            if (LibraryController.currentAssetCount <= 0) {
                lightbox.close()
            } else if (lightbox.currentIndex >= LibraryController.currentAssetCount) {
                lightbox.goTo(LibraryController.currentAssetCount - 1)
            }
        }
    }

    visible: opacity > 0.01
    opacity: lightbox.open ? 1.0 : 0.0
    Behavior on opacity {
        enabled: !lightbox.useHdrGpuPipeline && !hdrStageItem.nativeHdrWindowActive
        NumberAnimation { duration: 140 }
    }

    Timer {
        id: previewDebounceTimer
        interval: 55
        repeat: false
        onTriggered: {
            if (lightbox.open) {
                lightbox.debouncedPreviewUrl = lightbox.currentPreviewUrl
            }
        }
    }

    // N±1 双向预加载（停稳 120ms 后在后台低优先级预热相邻两张高清预览缓存）
    Timer {
        id: preloadTimer
        interval: 120
        repeat: false
        onTriggered: {
            if (!lightbox.open || lightbox.totalCount <= 1) return
            const neighbors = []
            if (lightbox.currentIndex > 0) {
                const pm = LibraryController.assetAt(lightbox.currentIndex - 1)
                if (pm && pm.id) neighbors.push(String(pm.id))
            }
            if (lightbox.currentIndex + 1 < lightbox.totalCount) {
                const nm = LibraryController.assetAt(lightbox.currentIndex + 1)
                if (nm && nm.id) neighbors.push(String(nm.id))
            }
            if (neighbors.length > 0) {
                TransferController.preloadPreviewNeighbors(neighbors)
            }
        }
    }

    Timer {
        id: barIdleTimer
        interval: 1800
        repeat: false
        onTriggered: {
            if (lightbox.open && !bottomBar.hovered && !filmstrip.hovered && !hdrControlBar.hovered
                && !lightbox.annotateMode && !lightbox.eyedropperMode) {
                lightbox.barVisible = false
            }
        }
    }

    Timer {
        id: slideshowTimer
        interval: Math.max(1, AppShellController.slideshowIntervalSec) * 1000
        repeat: true
        running: lightbox.open && lightbox.slideshowActive
        onTriggered: {
            if (lightbox.currentIndex + 1 < lightbox.totalCount) lightbox.next()
            else lightbox.goTo(0)
        }
    }

    // 4 态纯色背景（暗黑 / 中灰 / 浅灰 / 棋盘格）
    Rectangle {
        anchors.fill: parent
        color: {
            if (lightbox.bgMode === 1) return Theme.lightboxBgMid
            if (lightbox.bgMode === 2) return Theme.lightboxBgLight
            return Theme.lightboxBgDark
        }

        ShaderEffect {
            id: checkerShader
            anchors.fill: parent
            visible: lightbox.bgMode === 3
            property real itemWidth: checkerShader.width
            property real itemHeight: checkerShader.height
            property real tileSize: 16.0
            property color colorA: Theme.lightboxCheckerA
            property color colorB: Theme.lightboxCheckerB
            fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/checker_bg.frag.qsb"
        }
    }

    // 中心画布：Zoom-to-Cursor + 平移 + 0ms 缩略图底层 + 2560px 高清无缝叠层
    Item {
        id: stageArea
        anchors.fill: parent
        clip: true

        MouseArea {
            id: stageMouse
            anchors.fill: parent
            hoverEnabled: true
            acceptedButtons: Qt.LeftButton
            cursorShape: lightbox.zoomScale > 1.01
                ? (pressed ? Qt.ClosedHandCursor : Qt.OpenHandCursor)
                : Qt.ArrowCursor

            property real dragStartX: 0
            property real dragStartY: 0
            property real startPanX: 0
            property real startPanY: 0

            onPositionChanged: (m) => {
                lightbox.wakeChrome()
                if (pressed && lightbox.zoomScale > 1.01) {
                    lightbox.panX = startPanX + (m.x - dragStartX)
                    lightbox.panY = startPanY + (m.y - dragStartY)
                }
            }
            onPressed: (m) => {
                dragStartX = m.x
                dragStartY = m.y
                startPanX = lightbox.panX
                startPanY = lightbox.panY
            }
            onDoubleClicked: lightbox.toggleFitAndActual()
            onWheel: (wheel) => {
                lightbox.wakeChrome()
                const factor = wheel.angleDelta.y > 0 ? 1.18 : (1.0 / 1.18)
                lightbox.zoomAt(wheel.x, wheel.y, factor)
            }
        }

        Item {
            id: imageFrame
            width: lightbox.fittedW * lightbox.zoomScale
            height: lightbox.fittedH * lightbox.zoomScale
            x: (stageArea.width - lightbox.inspectorReserve - width) * 0.5 + lightbox.panX
            y: (stageArea.height - height) * 0.5 + lightbox.panY
            transform: [
                Scale {
                    origin.x: imageFrame.width * 0.5
                    origin.y: imageFrame.height * 0.5
                    xScale: lightbox.mirrorX ? -1.0 : 1.0
                    yScale: lightbox.mirrorY ? -1.0 : 1.0
                },
                Rotation {
                    origin.x: imageFrame.width * 0.5
                    origin.y: imageFrame.height * 0.5
                    angle: lightbox.rotationDeg
                }
            ]

            // 底层 0ms 缩略图（必须校验 status === Image.Ready 防止异步切图时闪现上一张旧纹理；高清就绪后立即隐藏）
            Image {
                id: thumbImg
                anchors.fill: parent
                asynchronous: true
                cache: false
                smooth: true
                mipmap: AppShellController.thumbMode === "quality"
                fillMode: Image.PreserveAspectFit
                visible: lightbox.open && !lightbox.isOffline && lightbox.currentThumbUrl.length > 0
                    && thumbImg.status === Image.Ready
                    && !hdrStageItem.nativeHdrWindowActive
                    && !(lightbox.useHdrGpuPipeline && hdrStageItem.status === "ready")
                    && !(!lightbox.useHdrGpuPipeline && previewImg.status === Image.Ready)
                source: lightbox.open ? lightbox.currentThumbUrl : ""
            }

            // 顶层 2560px 高清预览（普通 SDR 图走 WebP 预览；HDR/RAW 走 RGBA16F RHI GPU 管线）
            Image {
                id: previewImg
                anchors.fill: parent
                asynchronous: true
                cache: false
                smooth: true
                fillMode: Image.PreserveAspectFit
                visible: lightbox.open && !lightbox.isOffline && !lightbox.useHdrGpuPipeline
                    && lightbox.debouncedPreviewUrl.length > 0
                    && previewImg.status === Image.Ready
                    && !lightbox.grayscaleMode
                opacity: status === Image.Ready ? 1.0 : 0.0
                source: (lightbox.open && !lightbox.useHdrGpuPipeline) ? lightbox.debouncedPreviewUrl : ""
                Behavior on opacity { enabled: !lightbox.previewFromRamCache; NumberAnimation { duration: 90 } }
            }

            // 艺术家明度灰阶检视层（V 键零延迟去色检视光影与素描关系）
            MultiEffect {
                anchors.fill: previewImg
                source: previewImg
                visible: lightbox.grayscaleMode && lightbox.open && !lightbox.isOffline
                    && !lightbox.useHdrGpuPipeline && previewImg.status === Image.Ready
                saturation: -1.0
            }

            // HDR / RAW 线性 scRGB RGBA16F GPU 渲染层：
            // - SDR 屏或模拟 SDR 态：在主窗口 Scene Graph 内实时曝光与 AgX/BT.2390/ACES 映射；
            // - HDR 屏且未开启模拟 SDR：自动启用独立 scRGB 交换链子窗口真 HDR 直出，0ms 切换、离场释放显存。
            HdrImageItem {
                id: hdrStageItem
                anchors.fill: parent
                active: lightbox.useHdrGpuPipeline
                sourcePath: lightbox.useHdrGpuPipeline ? lightbox.currentAbsPath : ""
                exposureEv: lightbox.hdrExposureEv
                toneMapMode: lightbox.hdrToneMapMode
                hdrHeadroom: HdrDisplayMonitor.hdrHeadroom
                sdrScale: HdrDisplayMonitor.sdrScale
                rawLinearDevelop: lightbox.rawLinearDevelop
                bgMode: lightbox.bgMode
                mirrorX: lightbox.mirrorX
                mirrorY: lightbox.mirrorY
                nativeHdrEnabled: lightbox.useHdrGpuPipeline
                    && HdrDisplayMonitor.effectiveHdrOutput
                    && !lightbox.occludedByOverlay
                    && !lightbox.filmstripOpen
                    && !lightbox.grayscaleMode
                    && !lightbox.eyedropperMode
                    && !lightbox.annotateMode
                    && lightbox.gridMode === 0
                    && lightbox.rotationDeg === 0
                    && lightbox.bgMode !== 3
                viewportStageRect: {
                    // 全宽铺满画布（仅右侧避让展开的检查器、底部避让悬浮控制条），彻底消除左右两侧裁切漏出模糊边
                    const rightPad = AppShellController.inspectorOpen ? Theme.inspectorWidth : 0
                    const bottomPad = lightbox.barVisible ? 116 : 0
                    return Qt.rect(
                        lightbox.x,
                        lightbox.y,
                        Math.max(0, stageArea.width - rightPad),
                        Math.max(0, stageArea.height - bottomPad)
                    )
                }
                imageTargetRect: Qt.rect(
                    lightbox.x + imageFrame.x,
                    lightbox.y + imageFrame.y,
                    imageFrame.width,
                    imageFrame.height
                )
                visible: lightbox.useHdrGpuPipeline && status === "ready" && !nativeHdrWindowActive
                onViewportHovered: lightbox.wakeChrome()
                onViewportDoubleClicked: lightbox.toggleFitAndActual()
                onViewportWheelZoom: (sx, sy, deltaY) => {
                    lightbox.wakeChrome()
                    const factor = deltaY > 0 ? 1.18 : (1.0 / 1.18)
                    lightbox.zoomAt(sx - lightbox.x, sy - lightbox.y, factor)
                }
                onViewportPanDelta: (dx, dy) => {
                    if (lightbox.zoomScale > 1.01) {
                        lightbox.panX += dx
                        lightbox.panY += dy
                    }
                }
            }
        }

        // v3 创意工具层置于 imageFrame 外部同位覆盖：镜像或 90° 旋转时文字批注/吸管气泡永不倒置
        LightboxCreativeOverlay {
            readonly property bool quarterRotated: (lightbox.rotationDeg % 180) !== 0
            x: imageFrame.x + (imageFrame.width - width) * 0.5
            y: imageFrame.y + (imageFrame.height - height) * 0.5
            width: quarterRotated ? imageFrame.height : imageFrame.width
            height: quarterRotated ? imageFrame.width : imageFrame.height
            z: 15
            visible: lightbox.open && !lightbox.isOffline
            assetId: lightbox.currentAssetId
            absPath: lightbox.currentAbsPath
            gridMode: lightbox.gridMode
            pinsVisible: lightbox.pinsVisible
            annotateMode: lightbox.annotateMode
            eyedropperMode: lightbox.eyedropperMode
            readOnly: LibraryController.readOnly
        }

        // 离线卷提示态
        MText {
            anchors.centerIn: parent
            visible: lightbox.isOffline
            text: "该素材所在磁盘卷已离线，无法加载高清预览"
            color: Theme.statusBusy
            fontSize: Theme.fontSizeLg
            fontWeight: Theme.weightEmphasis
        }

        // 左右轻浮翻页箭头（独立 HDR 子窗口激活时避让原生 HWND，改由底栏 < > 与方向键翻页）
        MIconButton {
            anchors.left: parent.left
            anchors.leftMargin: 16
            anchors.verticalCenter: parent.verticalCenter
            visible: lightbox.barVisible && !hdrStageItem.nativeHdrWindowActive && lightbox.currentIndex > 0
            iconText: "‹"
            tooltipText: "上一张 (←)"
            buttonSize: 38
            onClicked: lightbox.prev()
        }

        MIconButton {
            anchors.right: parent.right
            anchors.rightMargin: AppShellController.inspectorOpen ? (Theme.inspectorWidth + 16) : 16
            anchors.verticalCenter: parent.verticalCenter
            visible: lightbox.barVisible && !hdrStageItem.nativeHdrWindowActive && lightbox.currentIndex + 1 < lightbox.totalCount
            iconText: "›"
            tooltipText: "下一张 (→)"
            buttonSize: 38
            onClicked: lightbox.next()
        }
    }

    // 底部可选胶片条 + 自动隐身三段底栏
    ColumnLayout {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 14
        spacing: 8
        z: 10

        LightboxFilmstrip {
            id: filmstrip
            Layout.alignment: Qt.AlignHCenter
            Layout.preferredWidth: Math.min(820, lightbox.width - 80)
            mounted: lightbox.open && lightbox.filmstripOpen
            open: lightbox.open && lightbox.filmstripOpen && lightbox.barVisible
            currentIndex: lightbox.currentIndex
            totalCount: lightbox.totalCount
            onSelectIndex: (idx) => lightbox.goTo(idx)
        }

        LightboxHdrBar {
            id: hdrControlBar
            Layout.alignment: Qt.AlignHCenter
            visibleBar: lightbox.barVisible && lightbox.useHdrGpuPipeline
            hdrType: hdrStageItem.hdrKind !== "none" ? hdrStageItem.hdrKind : lightbox.currentHdrType
            profileLabel: hdrStageItem.profileLabel
            isRaw: lightbox.currentIsRaw
            rawLinearDevelop: lightbox.rawLinearDevelop
            exposureEv: lightbox.hdrExposureEv
            toneMapMode: lightbox.hdrToneMapMode
            hdrStatus: hdrStageItem.status
            hdrDisplayActive: HdrDisplayMonitor.hdrDisplayActive
            simulateSdr: HdrDisplayMonitor.simulateSdr
            displayStatusLabel: HdrDisplayMonitor.displayStatusLabel
            onExposureEvEdited: (ev) => { lightbox.hdrExposureEv = ev; lightbox.wakeChrome() }
            onResetExposureClicked: { lightbox.hdrExposureEv = 0.0; lightbox.wakeChrome() }
            onCycleToneMapClicked: { lightbox.hdrToneMapMode = (lightbox.hdrToneMapMode + 1) % 5; lightbox.wakeChrome() }
            onToggleRawDevelopClicked: { lightbox.rawLinearDevelop = !lightbox.rawLinearDevelop; lightbox.wakeChrome() }
            onToggleSimulateSdrClicked: { HdrDisplayMonitor.toggleSimulateSdr(); lightbox.wakeChrome() }
        }

        LightboxBottomBar {
            id: bottomBar
            Layout.alignment: Qt.AlignHCenter
            visibleBar: lightbox.barVisible
            currentIndex: lightbox.currentIndex
            totalCount: lightbox.totalCount
            assetId: lightbox.currentAssetId
            assetExt: lightbox.currentMeta && lightbox.currentMeta.ext ? String(lightbox.currentMeta.ext) : ""
            fileName: lightbox.currentMeta && lightbox.currentMeta.fileName ? String(lightbox.currentMeta.fileName) : ""
            dimensions: lightbox.currentMeta && lightbox.currentMeta.dimensions ? String(lightbox.currentMeta.dimensions) : "—"
            zoomPercent: lightbox.displayZoomPercent
            isFitMode: lightbox.isFitMode
            lockZoom: lightbox.lockZoom
            bgMode: lightbox.bgMode
            mirrorX: lightbox.mirrorX
            grayscaleMode: lightbox.grayscaleMode
            gridMode: lightbox.gridMode
            eyedropperMode: lightbox.eyedropperMode
            annotateMode: lightbox.annotateMode
            pinCount: StudioController.annotations.length
            slideshowActive: lightbox.slideshowActive
            filmstripOpen: lightbox.filmstripOpen
            isOffline: lightbox.isOffline
            onPrevClicked: lightbox.prev()
            onNextClicked: lightbox.next()
            onFitClicked: lightbox.resetFit()
            onActualSizeClicked: lightbox.setActualSize()
            onToggleLockZoom: lightbox.lockZoom = !lightbox.lockZoom
            onCycleBg: lightbox.cycleBg()
            onToggleMirror: lightbox.mirrorX = !lightbox.mirrorX
            onRotateCwClicked: lightbox.rotateCw()
            onToggleGrayscale: lightbox.grayscaleMode = !lightbox.grayscaleMode
            onCycleGrid: lightbox.cycleGrid()
            onToggleEyedropper: lightbox.toggleEyedropper()
            onToggleAnnotate: lightbox.toggleAnnotate()
            onToggleSlideshow: lightbox.toggleSlideshow()
            onToggleFilmstrip: lightbox.filmstripOpen = !lightbox.filmstripOpen
            onCloseClicked: lightbox.close()
        }
    }
}
